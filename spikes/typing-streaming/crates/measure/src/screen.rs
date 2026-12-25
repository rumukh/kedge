//! Reads a window's marker strip from the real screen, using desktop duplication.
//!
//! Desktop duplication hands over the whole desktop. Only pixels of the measured window are ever
//! copied out of it, and none are stored.

#![allow(unsafe_code)]

use anyhow::{Context as _, Result, bail};
use windows::{
    Win32::{
        Foundation::{E_ACCESSDENIED, HWND, POINT, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::{
                D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
                D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
                ID3D11Texture2D,
            },
            Dxgi::{
                Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT,
                DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1,
                IDXGIOutputDuplication, IDXGIResource,
            },
            Gdi::{ClientToScreen, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint},
        },
        System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, SetThreadExecutionState},
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
            WindowsAndMessaging::GetClientRect,
        },
    },
    core::Interface as _,
};

use crate::{
    analysis::ScreenFrame,
    marker::{self, Marker},
};

/// Largest offset of the strip from the point it is expected at, for windows whose frame size
/// isn't known yet.
const SEARCH: u32 = 64;

/// Makes window coordinates physical pixels, as the screen capture uses them. Call it first.
pub fn use_physical_pixels() {
    // SAFETY: no pointers. Fails harmlessly if the process already chose.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Keeps the display from turning off while nobody uses the PC, for as long as the calling thread
/// lives.
pub fn keep_display_on() {
    // SAFETY: no pointers. Windows drops the request together with the thread.
    unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED) };
}

/// The physical screen area of a window's content.
pub fn client_area(hwnd: isize) -> Result<RECT> {
    let hwnd = HWND(hwnd as _);
    let mut size = RECT::default();
    let mut origin = POINT::default();
    // SAFETY: both pointers are valid for the calls, and a stale handle only makes them fail.
    unsafe {
        GetClientRect(hwnd, &mut size)?;
        ClientToScreen(hwnd, &mut origin).ok()?;
    }
    Ok(RECT {
        left: origin.x,
        top: origin.y,
        right: origin.x + size.right,
        bottom: origin.y + size.bottom,
    })
}

pub struct ScreenReader {
    monitor: HMONITOR,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    output: IDXGIOutput1,
    duplication: IDXGIOutputDuplication,
    /// Where the output lies on the desktop.
    desktop: RECT,
    /// Where the strip is, relative to the output, once found.
    strip: Option<(u32, u32)>,
    /// Where to look for it, relative to the output.
    search_from: (u32, u32),
    strip_pixels: ID3D11Texture2D,
    search_pixels: ID3D11Texture2D,
}

// SAFETY: the Direct3D device is created without the single-threaded flag, and the reader is
// moved to the capture thread as a whole, never shared.
unsafe impl Send for ScreenReader {}

impl ScreenReader {
    /// Reads the display that shows the desktop point `x`, `y`. The strip is expected at that
    /// point or up to 64 pixels to the right and below.
    pub fn new(x: i32, y: i32) -> Result<Self> {
        // SAFETY: no pointers.
        let monitor = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTOPRIMARY) };
        let (adapter, output, desktop) = find_output(monitor)?;
        let (mut device, mut context) = (None, None);
        // SAFETY: the out pointers are valid for the call.
        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let device: ID3D11Device = device.context("no Direct3D device")?;
        Ok(Self {
            monitor,
            duplication: duplicate(&output, &device)?,
            context: context.context("no Direct3D context")?,
            strip_pixels: readable_texture(&device, marker::WIDTH, 1)?,
            search_pixels: readable_texture(&device, marker::WIDTH + SEARCH, SEARCH)?,
            strip: None,
            search_from: (
                (x - desktop.left).max(0) as u32,
                (y - desktop.top).max(0) as u32,
            ),
            device,
            output,
            desktop,
        })
    }

    pub fn output(&self) -> IDXGIOutput {
        self.output.clone().into()
    }

    /// Waits for the next change of the screen. `None` if nothing changed in time or only the
    /// mouse pointer moved.
    pub fn next(&mut self, timeout_ms: u32) -> Result<Option<ScreenFrame>> {
        self.next_with(timeout_ms, |_, _| Ok(()))
            .map(|frame| frame.map(|(frame, ())| frame))
    }

    /// Like [`Self::next`], and also hashes the pixels of `area` in the same image. Lets a run
    /// prove that what the strip claims is really visible.
    pub fn next_with_hash(
        &mut self,
        timeout_ms: u32,
        area: RECT,
    ) -> Result<Option<(ScreenFrame, u64)>> {
        self.next_with(timeout_ms, |reader, image| reader.hash(image, area))
    }

    fn next_with<T>(
        &mut self,
        timeout_ms: u32,
        extra: impl FnOnce(&Self, &ID3D11Texture2D) -> Result<T>,
    ) -> Result<Option<(ScreenFrame, T)>> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut image: Option<IDXGIResource> = None;
        // SAFETY: both out pointers are valid for the call.
        match unsafe {
            self.duplication
                .AcquireNextFrame(timeout_ms, &mut info, &mut image)
        } {
            Ok(()) => {}
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let frame = if info.LastPresentTime == 0 {
            Ok(None)
        } else {
            self.read(&info, image, extra).map(Some)
        };
        // SAFETY: a frame is held at this point, and nothing keeps a reference to its image.
        unsafe { self.duplication.ReleaseFrame()? };
        frame
    }

    fn read<T>(
        &mut self,
        info: &DXGI_OUTDUPL_FRAME_INFO,
        image: Option<IDXGIResource>,
        extra: impl FnOnce(&Self, &ID3D11Texture2D) -> Result<T>,
    ) -> Result<(ScreenFrame, T)> {
        let image: ID3D11Texture2D = image.context("a frame without an image")?.cast()?;
        let marker = match self.strip {
            Some((x, y)) => {
                self.copy(&image, &self.strip_pixels, x, y, marker::WIDTH, 1)?;
                let marker = self.map(&self.strip_pixels, |pixels, _| Marker::from_bgra(pixels))?;
                // The window may have moved, as it does while Windows animates its opening.
                match marker {
                    Some(marker) => Some(marker),
                    None => self.search(&image)?,
                }
            }
            None => self.search(&image)?,
        };
        let extra = extra(self, &image)?;
        Ok((
            ScreenFrame {
                presented_at: info.LastPresentTime,
                updates: info.AccumulatedFrames,
                marker,
            },
            extra,
        ))
    }

    /// Whether an error means that the capture has to be set up again, as after a mode change.
    pub fn is_lost(error: &anyhow::Error) -> bool {
        error
            .downcast_ref::<windows::core::Error>()
            .is_some_and(|error| [DXGI_ERROR_ACCESS_LOST, E_ACCESSDENIED].contains(&error.code()))
    }

    pub fn restart(&mut self) -> Result<()> {
        self.duplication = duplicate(&self.output, &self.device)?;
        Ok(())
    }

    fn search(&mut self, image: &ID3D11Texture2D) -> Result<Option<Marker>> {
        let (left, top) = self.search_from;
        self.copy(
            image,
            &self.search_pixels,
            left,
            top,
            marker::WIDTH + SEARCH,
            SEARCH,
        )?;
        let found = self.map(&self.search_pixels, |pixels, pitch| {
            (0..SEARCH).find_map(|y| {
                (0..SEARCH).find_map(|x| {
                    let row = pixels.get(y as usize * pitch + x as usize * 4..)?;
                    Some((x, y, Marker::from_bgra(row)?))
                })
            })
        })?;
        Ok(found.map(|(x, y, marker)| {
            // Read the middle of the strip from now on.
            self.strip = Some((left + x, top + y + marker::HEIGHT / 2));
            marker
        }))
    }

    fn hash(&self, image: &ID3D11Texture2D, area: RECT) -> Result<u64> {
        let (width, height) = (
            (area.right - area.left) as u32,
            (area.bottom - area.top) as u32,
        );
        let pixels = readable_texture(&self.device, width, height)?;
        self.copy(
            image,
            &pixels,
            (area.left - self.desktop.left) as u32,
            (area.top - self.desktop.top) as u32,
            width,
            height,
        )?;
        self.map(&pixels, |bytes, pitch| {
            // FNV-1a over whole pixels.
            bytes
                .chunks(pitch)
                .take(height as usize)
                .flat_map(|row| row.as_chunks::<4>().0.iter().take(width as usize))
                .fold(0xcbf2_9ce4_8422_2325, |hash, pixel| {
                    let pixel = u32::from_le_bytes([pixel[0], pixel[1], pixel[2], 0]);
                    (hash ^ u64::from(pixel)).wrapping_mul(0x0100_0000_01b3)
                })
        })
    }

    fn copy(
        &self,
        from: &ID3D11Texture2D,
        to: &ID3D11Texture2D,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let output_width = (self.desktop.right - self.desktop.left) as u32;
        let output_height = (self.desktop.bottom - self.desktop.top) as u32;
        if x + width > output_width || y + height > output_height {
            bail!("the area to read isn't completely on the display");
        }
        let area = D3D11_BOX {
            left: x,
            top: y,
            front: 0,
            right: x + width,
            bottom: y + height,
            back: 1,
        };
        // SAFETY: both textures belong to this device, and the box was checked above.
        unsafe {
            self.context
                .CopySubresourceRegion(to, 0, 0, 0, 0, from, 0, Some(&area))
        };
        Ok(())
    }

    /// Calls `read` with the pixels and the bytes per row.
    fn map<T>(&self, texture: &ID3D11Texture2D, read: impl FnOnce(&[u8], usize) -> T) -> Result<T> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the texture was created readable, and it stays mapped while the slice, which
        // covers exactly its rows, is in use.
        unsafe {
            texture.GetDesc(&mut desc);
            self.context
                .Map(texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let pitch = mapped.RowPitch as usize;
            let length = pitch * (desc.Height as usize - 1) + desc.Width as usize * 4;
            let result = read(
                std::slice::from_raw_parts(mapped.pData.cast(), length),
                pitch,
            );
            self.context.Unmap(texture, 0);
            Ok(result)
        }
    }

    pub fn monitor(&self) -> isize {
        self.monitor.0 as isize
    }
}

fn duplicate(output: &IDXGIOutput1, device: &ID3D11Device) -> Result<IDXGIOutputDuplication> {
    // SAFETY: plain COM call on live objects.
    unsafe { output.DuplicateOutput(device) }
        .context("can't read the screen. Is it locked, or a remote session?")
}

fn find_output(monitor: HMONITOR) -> Result<(IDXGIAdapter1, IDXGIOutput1, RECT)> {
    // SAFETY: plain COM calls. The enumerations end with an error.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for adapter in (0..).map_while(|ix| factory.EnumAdapters1(ix).ok()) {
            for output in (0..).map_while(|ix| adapter.EnumOutputs(ix).ok()) {
                let desc = output.GetDesc()?;
                if desc.Monitor == monitor {
                    return Ok((adapter, output.cast()?, desc.DesktopCoordinates));
                }
            }
        }
    }
    bail!("no graphics adapter drives this display")
}

fn readable_texture(device: &ID3D11Device, width: u32, height: u32) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut texture = None;
    // SAFETY: the description and the out pointer are valid for the call.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    texture.context("no texture")
}
