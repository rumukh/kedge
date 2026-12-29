//! What GPUI doesn't offer on Windows: formatted text on the clipboard, reading it without holding
//! up the window, an end for the preview of an input method, and which key is held.

// These are plain calls into Windows. Memory from the clipboard is only read while the clipboard is
// open and the memory is locked, and never beyond the size that Windows gives for it. All pointers
// that are passed on point to local values that live until the call has returned.
#![allow(unsafe_code)]

use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt as _,
    path::PathBuf,
    ptr, slice,
    sync::{Mutex, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};

use bytes::Bytes;
use futures_channel::oneshot;
use gpui_kit::{App, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HANDLE, HWND},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
            OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT},
    },
    UI::{
        Input::{
            Ime::{CPS_CANCEL, ImmGetContext, ImmNotifyIME, ImmReleaseContext, NI_COMPOSITIONSTR},
            KeyboardAndMouse::{GetFocus, GetKeyState, VK_ESCAPE, VK_RETURN},
        },
        Shell::DragQueryFileW,
        WindowsAndMessaging::IsWindow,
    },
};

use super::clipboard::{Content, System, Text};
use crate::{
    html,
    images::{self, Source},
};

/// The clipboard that all programs share.
pub struct Shared;

type Job = Box<dyn FnOnce() + Send>;

/// Does one thing after the other, so that a paste after a copy gets what was copied.
static THREAD: Mutex<Option<mpsc::Sender<Job>>> = Mutex::new(None);

impl Shared {
    fn run<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> oneshot::Receiver<T> {
        let (sender, receiver) = oneshot::channel();
        let job: Job = Box::new(move || {
            // Maybe nobody waits for it any more.
            let _ = sender.send(work());
        });
        let mut thread = THREAD.lock().unwrap_or_else(PoisonError::into_inner);
        let jobs = thread.get_or_insert_with(|| {
            let (sender, jobs) = mpsc::channel::<Job>();
            thread::spawn(move || jobs.into_iter().for_each(|job| job()));
            sender
        });
        let _ = jobs.send(job);
        receiver
    }
}

impl System for Shared {
    fn read(&self, window: &Window, _: &App) -> oneshot::Receiver<Option<Content>> {
        let window = Handle::of(window);
        Self::run(move || read_clipboard(window))
    }

    fn write(
        &self,
        text: String,
        ticket: String,
        window: &Window,
        _: &App,
    ) -> oneshot::Receiver<bool> {
        let window = Handle::of(window);
        Self::run(move || write_clipboard(&text, &ticket, window))
    }

    fn write_image(&self, content: Bytes, window: &Window, _: &App) -> oneshot::Receiver<bool> {
        let window = Handle::of(window);
        Self::run(move || write_image(content, window))
    }

    /// Leaves a thread alone that some other program doesn't let go on.
    fn give_up(&self) {
        *THREAD.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// What Windows calls a window.
#[derive(Clone, Copy)]
struct Handle(isize);

impl Handle {
    fn of(window: &Window) -> Self {
        let handle = HasWindowHandle::window_handle(window).map(|handle| handle.as_raw());
        Self(match handle {
            Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
            _ => 0,
        })
    }

    /// Nothing if the window was closed in the meantime.
    fn get(self) -> HWND {
        let window = self.0 as HWND;
        if unsafe { IsWindow(window) } == 0 {
            return ptr::null_mut();
        }
        window
    }
}

/// If a key is held down, it repeats after this time at the latest. People can choose up to a
/// second.
pub const FIRST_REPETITION: Duration = Duration::from_millis(1_200);

/// Windows can be asked at any time.
pub fn listen(_: &mut App) {}

/// Enter or Escape, if the user holds it at the moment.
pub fn held_key() -> Option<&'static str> {
    if cfg!(test) {
        // That would be the keyboard of whoever works here.
        return None;
    }
    let keys = [("enter", VK_RETURN), ("escape", VK_ESCAPE)];
    // The highest bit says it.
    let is_held = |code: u16| unsafe { GetKeyState(code.into()) } < 0;
    let key = keys.into_iter().find(|(_, code)| is_held(*code));
    key.map(|(key, _)| key)
}

/// Keeps the clipboard open, so nobody else can use it for as long.
struct Clipboard;

impl Clipboard {
    /// Often some other program has it for a moment, for example one that keeps a history. Windows
    /// only keeps two of them apart if they say for which window it is.
    fn open(window: Handle) -> Option<Self> {
        let start = Instant::now();
        let mut pause = Duration::from_millis(1);
        loop {
            if unsafe { OpenClipboard(window.get()) } != 0 {
                return Some(Self);
            }
            if start.elapsed() > Duration::from_secs(1) {
                return None;
            }
            thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(50));
        }
    }

    fn has(&self, format: u32) -> bool {
        unsafe { IsClipboardFormatAvailable(format) != 0 }
    }

    /// The program that something was copied from may only make it now, so this can take a while.
    fn read(&self, format: u32) -> Option<Vec<u8>> {
        if !self.has(format) {
            return None;
        }
        unsafe {
            let memory = GetClipboardData(format);
            if memory.is_null() {
                return None;
            }
            let start = GlobalLock(memory).cast::<u8>();
            if start.is_null() {
                return None;
            }
            let content = slice::from_raw_parts(start, GlobalSize(memory)).to_vec();
            GlobalUnlock(memory);
            Some(content)
        }
    }

    fn read_text(&self) -> Option<String> {
        let content = self.read(CF_UNICODETEXT.into())?;
        let units = content.as_chunks().0.iter();
        let units = units.map(|unit| u16::from_le_bytes(*unit));
        let units: Vec<u16> = units.take_while(|unit| *unit != 0).collect();
        Some(String::from_utf16_lossy(&units))
    }

    fn read_files(&self) -> Vec<PathBuf> {
        if !self.has(CF_HDROP.into()) {
            return Vec::new();
        }
        unsafe {
            let list = GetClipboardData(CF_HDROP.into());
            if list.is_null() {
                return Vec::new();
            }
            let count = DragQueryFileW(list, u32::MAX, ptr::null_mut(), 0);
            let paths = (0..count).map(|index| {
                let length = DragQueryFileW(list, index, ptr::null_mut(), 0);
                let mut path = vec![0_u16; length as usize + 1];
                let length = DragQueryFileW(list, index, path.as_mut_ptr(), length + 1);
                OsString::from_wide(&path[..length as usize]).into()
            });
            paths.collect()
        }
    }

    fn write(&self, format: u32, content: &[u8]) -> bool {
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, content.len());
            if memory.is_null() {
                return false;
            }
            let start = GlobalLock(memory).cast::<u8>();
            let is_done = !start.is_null() && {
                ptr::copy_nonoverlapping(content.as_ptr(), start, content.len());
                GlobalUnlock(memory);
                !SetClipboardData(format, memory as HANDLE).is_null()
            };
            if !is_done {
                // Otherwise it belongs to Windows now.
                GlobalFree(memory);
            }
            is_done
        }
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn format(name: &str) -> u32 {
    unsafe { RegisterClipboardFormatW(wide(name).as_ptr()) }
}

/// Tells which copy it was, so that chips can survive.
fn ticket_format() -> u32 {
    format("Sepulkit prompt")
}

/// `None` if some other program doesn't let go of the clipboard.
fn read_clipboard(window: Handle) -> Option<Content> {
    let clipboard = Clipboard::open(window)?;
    let files = clipboard.read_files();
    if !files.is_empty() {
        return Some(Content::Files(files));
    }
    let html = || {
        let content = clipboard.read(format("HTML Format"))?;
        Some(html::from_clipboard(&content))
    };
    let plain = clipboard.read_text().unwrap_or_default();
    let is_blank = plain.trim().is_empty();
    let ticket = clipboard.read(ticket_format());
    let ticket = ticket.and_then(|ticket| String::from_utf8(ticket).ok());
    let ticket = ticket.map(|ticket| ticket.trim_end_matches('\0').to_owned());
    if !is_blank {
        return Some(Content::Text(Text {
            plain,
            html: html(),
            ticket,
        }));
    }
    if let Some(png) = clipboard.read(format("PNG")) {
        return Some(Content::Image(Source::File(png.into())));
    }
    for bitmap in [CF_DIBV5, CF_DIB] {
        if let Some(bitmap) = clipboard.read(bitmap.into()) {
            return Some(Content::Image(Source::Bitmap(bitmap.into())));
        }
    }
    // Only an indentation or an empty line, or a program that only gives formatted text.
    let html = html();
    if plain.is_empty() && html.is_none() {
        return Some(Content::Nothing);
    }
    Some(Content::Text(Text {
        plain,
        html,
        ticket,
    }))
}

/// Returns false if some other program doesn't let go of the clipboard.
fn write_clipboard(text: &str, ticket: &str, window: Handle) -> bool {
    let Some(clipboard) = Clipboard::open(window) else {
        return false;
    };
    unsafe { EmptyClipboard() };
    let text = wide(&text.replace('\n', "\r\n"));
    let text: Vec<u8> = text.iter().flat_map(|unit| unit.to_le_bytes()).collect();
    let is_written = clipboard.write(CF_UNICODETEXT.into(), &text);
    // Without the ticket, it's still a text.
    clipboard.write(ticket_format(), ticket.as_bytes());
    is_written
}

/// The same for an image. It's there in two ways: some programs only understand one of them.
fn write_image(content: Bytes, window: Handle) -> bool {
    let Some(image) = images::for_others(content) else {
        return false;
    };
    let Some(clipboard) = Clipboard::open(window) else {
        return false;
    };
    unsafe { EmptyClipboard() };
    let has_png = clipboard.write(format("PNG"), &image.png);
    // Windows makes other kinds of bitmaps from this one.
    clipboard.write(CF_DIB.into(), &image.bitmap) || has_png
}

/// Tells the input method that its preview is history.
///
/// It answers right away with messages to the window, so don't call this while GPUI is busy with
/// something.
pub fn cancel_composition() {
    unsafe {
        let window = GetFocus();
        if window.is_null() {
            return;
        }
        let context = ImmGetContext(window);
        if !context.is_null() {
            ImmNotifyIME(context, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
            ImmReleaseContext(window, context);
        }
    }
}
