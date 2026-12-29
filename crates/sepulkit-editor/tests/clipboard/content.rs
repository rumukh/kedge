// Plain calls into Windows. Memory is only written and read while it's locked, and never beyond its
// size. The window that gives out slow content is only used by the thread that made it.
#![allow(unsafe_code)]

use std::{io::Cursor, ptr, slice, sync::mpsc, thread, time::Duration};

use gpui_kit::AsyncApp;
use sepulkit_editor::{Part, Prompt};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard,
            RegisterClipboardFormatW, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT},
    },
    UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
        RegisterClassW, WM_RENDERFORMAT, WNDCLASSW,
    },
};

use crate::window::Subject;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn bytes(units: &[u16]) -> Vec<u8> {
    units.iter().flat_map(|unit| unit.to_le_bytes()).collect()
}

fn format(name: &str) -> u32 {
    unsafe { RegisterClipboardFormatW(wide(name).as_ptr()) }
}

fn open(owner: HWND) {
    for _ in 0..200 {
        if unsafe { OpenClipboard(owner) } != 0 {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("the clipboard is in use");
}

/// Only while it's open.
fn give(format: u32, content: &[u8]) {
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, content.len());
        let start = GlobalLock(memory).cast::<u8>();
        assert!(!start.is_null());
        ptr::copy_nonoverlapping(content.as_ptr(), start, content.len());
        GlobalUnlock(memory);
        assert!(!SetClipboardData(format, memory).is_null());
    }
}

fn copy(content: &[(u32, Vec<u8>)]) {
    open(ptr::null_mut());
    unsafe { EmptyClipboard() };
    for (format, content) in content {
        give(*format, content);
    }
    unsafe { CloseClipboard() };
}

/// What's on the clipboard in this format.
fn read(format: u32) -> Vec<u8> {
    open(ptr::null_mut());
    let content = unsafe {
        let memory = GetClipboardData(format);
        assert!(!memory.is_null(), "there's nothing like that");
        let start = GlobalLock(memory).cast::<u8>();
        let content = slice::from_raw_parts(start, GlobalSize(memory)).to_vec();
        GlobalUnlock(memory);
        content
    };
    unsafe { CloseClipboard() };
    content
}

fn text() -> String {
    let content = read(CF_UNICODETEXT.into());
    let units = content.as_chunks().0.iter();
    let units = units.map(|unit| u16::from_le_bytes(*unit));
    let units: Vec<u16> = units.take_while(|unit| *unit != 0).collect();
    String::from_utf16_lossy(&units)
}

/// A PNG that's three pixels wide and two high.
fn drawing() -> Vec<u8> {
    let mut content = Cursor::new(Vec::new());
    let drawn = image::RgbImage::from_pixel(3, 2, image::Rgb([200, 40, 0]));
    let written = drawn.write_to(&mut content, image::ImageFormat::Png);
    written.expect("it can be written");
    content.into_inner()
}

/// Three pixels wide and two high. The rows go from bottom to top, and take 12 bytes each.
fn bitmap() -> Vec<u8> {
    let mut bitmap = Vec::new();
    for value in [40_u32, 3, 2, 1 | 24 << 16, 0, 24, 0, 0, 0, 0] {
        bitmap.extend(value.to_le_bytes());
    }
    bitmap.extend([200; 24]);
    bitmap
}

fn page(html: &str) -> Vec<u8> {
    let page = format!("<html><body><!--StartFragment-->{html}<!--EndFragment--></body></html>");
    let header = "Version:0.9\r\nStartHTML:00000055\r\nEndHTML:00000000\r\n";
    format!("{header}{page}\0").into()
}

/// The list of files as the Explorer copies it.
fn files(paths: &[&str]) -> Vec<u8> {
    // Where the paths start, a point that nobody needs, and that they're in UTF-16.
    let mut list: Vec<u8> = Vec::new();
    for value in [20_u32, 0, 0, 0, 1] {
        list.extend(value.to_le_bytes());
    }
    for path in paths {
        list.extend(bytes(&wide(path)));
    }
    list.extend([0, 0]);
    list
}

/// Gives its text a second after somebody has asked for it.
unsafe extern "system" fn slow_owner(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_RENDERFORMAT {
        thread::sleep(Duration::from_secs(1));
        give(wparam as u32, &bytes(&wide("slow")));
        return 0;
    }
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

fn copy_from_slow_program() {
    let (ready, is_ready) = mpsc::channel();
    thread::spawn(move || unsafe {
        let name = wide("sepulkit-slow-owner");
        let class = WNDCLASSW {
            lpfnWndProc: Some(slow_owner),
            lpszClassName: name.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            0,
            name.as_ptr(),
            ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null(),
        );
        assert!(!window.is_null());
        open(window);
        EmptyClipboard();
        SetClipboardData(CF_UNICODETEXT.into(), ptr::null_mut());
        CloseClipboard();
        ready.send(()).expect("the test waits for it");
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&message);
        }
    });
    is_ready.recv().expect("the owner is ready");
}

impl Subject {
    /// Waits until something is in the editor, but not forever.
    async fn wait_for(&mut self, what: &str, expected: &str, cx: &mut AsyncApp) {
        for _ in 0..100 {
            self.settle(cx).await;
            if self.prompt(cx).plain_text() == expected {
                break;
            }
        }
        self.check(what, expected, cx);
    }

    /// Copies an image as the app does it. Returns whether that has worked.
    async fn copy_image(&self, content: Vec<u8>, cx: &mut AsyncApp) -> bool {
        let done = self.window.update(cx, |_, window, cx| {
            sepulkit_editor::copy_image(content.into(), window, cx)
        });
        done.expect("the window is open").await.unwrap_or(false)
    }

    async fn clear(&self, cx: &mut AsyncApp) {
        self.key("ctrl-a", cx).await;
        self.key("backspace", cx).await;
    }
}

fn kinds(prompt: &Prompt) -> String {
    let kinds = prompt.parts.iter().map(|part| match part {
        Part::Text(text) => format!("{text:?}"),
        Part::Image(image) => format!("image {}x{}", image.width, image.height),
        Part::File(file) => format!("file {}", file.path),
        Part::Session(_) => "session".into(),
        Part::Pasted(_) => "pasted".into(),
    });
    kinds.collect::<Vec<_>>().join(", ")
}

pub async fn test(subject: &mut Subject, cx: &mut AsyncApp) {
    let plain = |text: &str| (u32::from(CF_UNICODETEXT), bytes(&wide(text)));

    copy(&[plain("one\r\ntwo")]);
    subject.key("ctrl-v", cx).await;
    subject.wait_for("text", "one\ntwo", cx).await;

    subject.key("ctrl-a", cx).await;
    subject.key("ctrl-c", cx).await;
    subject.settle(cx).await;
    subject.compare("what other programs get", &text(), "one\r\ntwo");
    subject.clear(cx).await;

    // An indentation is something, too.
    subject.key("space", cx).await;
    subject.key("space", cx).await;
    subject.key("ctrl-a", cx).await;
    subject.key("ctrl-x", cx).await;
    subject.settle(cx).await;
    subject.compare("spaces for other programs", &text(), "  ");
    subject.key("ctrl-v", cx).await;
    subject.wait_for("spaces", "  ", cx).await;
    subject.clear(cx).await;
    copy(&[plain("\t")]);
    subject.key("ctrl-v", cx).await;
    subject
        .wait_for("a tab from another program", "\t", cx)
        .await;
    subject.clear(cx).await;

    // Code editors and browsers also say what it looks like.
    let html = (format("HTML Format"), page("<span>    </span>"));
    copy(&[plain("    "), html]);
    subject.key("ctrl-v", cx).await;
    subject.wait_for("formatted spaces", "    ", cx).await;
    subject.clear(cx).await;

    let html = (format("HTML Format"), page("a <b>bold</b> word"));
    copy(&[plain("a bold word"), html.clone()]);
    subject.key("ctrl-v", cx).await;
    subject
        .wait_for("formatted text", "a **bold** word", cx)
        .await;
    subject.clear(cx).await;
    subject.key("ctrl-shift-v", cx).await;
    subject
        .wait_for("without formatting", "a bold word", cx)
        .await;
    subject.clear(cx).await;
    copy(&[html]);
    subject.key("ctrl-v", cx).await;
    subject
        .wait_for("only formatted text", "a **bold** word", cx)
        .await;
    subject.clear(cx).await;

    let paths = ["C:\\Windows\\win.ini", "C:\\Windows"];
    copy(&[(CF_HDROP.into(), files(&paths))]);
    subject.key("ctrl-v", cx).await;
    subject.wait_for("files", "win.ini Windows ", cx).await;
    let found = kinds(&subject.prompt(cx));
    let expected = "file C:\\Windows\\win.ini, \" \", file C:\\Windows, \" \"";
    subject.compare("what the files are", &found, expected);

    // Chips survive within Sepulkit.
    subject.key("ctrl-a", cx).await;
    subject.key("ctrl-x", cx).await;
    subject.settle(cx).await;
    let paths = "C:\\Windows\\win.ini C:\\Windows ";
    subject.compare("the paths for other programs", &text(), paths);
    subject.key("ctrl-v", cx).await;
    subject
        .wait_for("the files again", "win.ini Windows ", cx)
        .await;
    subject.clear(cx).await;

    copy(&[(CF_DIB.into(), bitmap())]);
    subject.key("ctrl-v", cx).await;
    subject.wait_for("an image", "image ", cx).await;
    let found = kinds(&subject.prompt(cx));
    subject.compare("what the image is", &found, "image 3x2, \" \"");
    subject.clear(cx).await;

    // The other way round, it's there in two ways, because some programs only understand one.
    let is_copied = subject.copy_image(drawing(), cx).await;
    subject.compare("whether it's copied", &is_copied.to_string(), "true");
    let is_png = read(format("PNG")).starts_with(b"\x89PNG");
    subject.compare("whether it's a PNG, too", &is_png.to_string(), "true");
    let bitmap = read(CF_DIB.into());
    let size = format!("{}x{}", bitmap[4], bitmap[8]);
    subject.compare("the bitmap for other programs", &size, "3x2");
    subject.key("ctrl-v", cx).await;
    subject
        .wait_for("an image from Sepulkit", "image ", cx)
        .await;
    let found = kinds(&subject.prompt(cx));
    subject.compare("what that image is", &found, "image 3x2, \" \"");
    subject.clear(cx).await;

    // While another program has the clipboard, the user goes on typing.
    copy(&[plain("late")]);
    open(ptr::null_mut());
    subject.key("ctrl-v", cx).await;
    subject.key("x", cx).await;
    subject.check("typing in the meantime", "x", cx);
    unsafe { CloseClipboard() };
    subject.wait_for("a late paste", "latex", cx).await;
    subject.clear(cx).await;

    copy_from_slow_program();
    subject.key("ctrl-v", cx).await;
    subject.key("y", cx).await;
    subject.check("typing while a program is slow", "y", cx);
    subject.wait_for("what it gave", "slowy", cx).await;
}
