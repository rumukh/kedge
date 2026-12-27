// Plain calls into Windows with values and with pointers to local arrays. They only concern this
// thread and its own window.
#![allow(unsafe_code)]

use std::ptr;

use gpui_kit::AsyncApp;
use windows_sys::Win32::UI::{
    Input::KeyboardAndMouse::{
        ActivateKeyboardLayout, GetKeyboardLayoutList, HKL, KLF_NOTELLSHELL, LoadKeyboardLayoutW,
        SetKeyboardState, VK_CONTROL, VK_LCONTROL, VK_LSHIFT, VK_MENU, VK_RMENU, VK_SHIFT,
    },
    WindowsAndMessaging::{PostMessageW, WM_CHAR, WM_KEYDOWN, WM_KEYUP},
};

use crate::window::Subject;

/// A key by where it is and by what Windows calls it, which depends on the layout.
#[derive(Clone, Copy)]
struct Key {
    code: u16,
    scan: isize,
}

const fn key(code: u8, scan: isize) -> Key {
    Key {
        code: code as u16,
        scan,
    }
}

const A: Key = key(b'A', 0x1e);
const B: Key = key(b'B', 0x30);
const E: Key = key(b'E', 0x12);
const Q: Key = key(b'Q', 0x10);
const V: Key = key(b'V', 0x2f);
const X: Key = key(b'X', 0x2d);
const Y: Key = key(b'Y', 0x15);
const Z: Key = key(b'Z', 0x2c);
const BACKSPACE: Key = key(0x08, 0x0e);
const ENTER: Key = key(0x0d, 0x1c);
const SPACE: Key = key(0x20, 0x39);
/// The key right of P. In German, it's an accent for the next letter.
const ACCENT: Key = key(0xdd, 0x0d);

#[derive(Clone, Copy)]
enum With {
    Nothing,
    Shift,
    Control,
    /// Windows takes it for Ctrl and Alt together.
    AltGr,
}

/// Returns false if the user doesn't have the layout.
fn choose(name: &str, id: u32) -> bool {
    let is_ci = std::env::var_os("GITHUB_ACTIONS").is_some();
    let layout: Option<HKL> = unsafe {
        if is_ci {
            let id: Vec<u16> = format!("{id:08x}").encode_utf16().chain([0]).collect();
            Some(LoadKeyboardLayoutW(id.as_ptr(), KLF_NOTELLSHELL))
        } else {
            let mut layouts = [ptr::null_mut(); 32];
            let count = GetKeyboardLayoutList(layouts.len() as i32, layouts.as_mut_ptr());
            let mut layouts = layouts.into_iter().take(count as usize);
            // The upper half tells which layout, the lower half for which language.
            layouts.find(|layout: &HKL| *layout as usize >> 16 == id as usize)
        }
    };
    let Some(layout) = layout.filter(|layout| !layout.is_null()) else {
        println!("skipped, because it isn't installed: {name}");
        return false;
    };
    unsafe { ActivateKeyboardLayout(layout, 0) };
    true
}

async fn press(subject: &Subject, Key { code, scan }: Key, with: With, cx: &mut AsyncApp) {
    let held: &[u16] = match with {
        With::Nothing => &[],
        With::Shift => &[VK_SHIFT, VK_LSHIFT],
        With::Control => &[VK_CONTROL, VK_LCONTROL],
        With::AltGr => &[VK_CONTROL, VK_LCONTROL, VK_MENU, VK_RMENU],
    };
    let mut state = [0_u8; 256];
    for modifier in held {
        state[usize::from(*modifier)] = 0x80;
    }
    let alt = isize::from(matches!(with, With::AltGr)) << 29;
    let down = 1 | scan << 16 | alt;
    let up = down | 0b11 << 30;
    unsafe {
        SetKeyboardState(state.as_ptr());
        PostMessageW(subject.handle, WM_KEYDOWN, code.into(), down);
        PostMessageW(subject.handle, WM_KEYUP, code.into(), up);
    }
    subject.settle(cx).await;
    unsafe { SetKeyboardState([0_u8; 256].as_ptr()) };
}

async fn clear(subject: &Subject, cx: &mut AsyncApp) {
    press(subject, A, With::Control, cx).await;
    press(subject, BACKSPACE, With::Nothing, cx).await;
}

pub async fn test(subject: &mut Subject, cx: &mut AsyncApp) {
    for (name, id, letter) in [
        ("American", 0x0409, "z"),
        ("Russian", 0x0419, "я"),
        ("Greek", 0x0408, "ζ"),
    ] {
        if choose(name, id) {
            test_shortcuts(subject, name, letter, cx).await;
        }
    }
    if choose("German", 0x0407) {
        press(subject, ACCENT, With::Nothing, cx).await;
        subject.check("German, an accent alone", "", cx);
        press(subject, E, With::Nothing, cx).await;
        subject.check("German, an accent and a letter", "é", cx);
        press(subject, ACCENT, With::Nothing, cx).await;
        press(subject, SPACE, With::Nothing, cx).await;
        subject.check("German, an accent and a space", "é´", cx);
        clear(subject, cx).await;
        press(subject, Q, With::AltGr, cx).await;
        subject.check("German, AltGr+Q", "@", cx);
        clear(subject, cx).await;
    }

    // That's what the emoji panel sends.
    for unit in "👍🏽".encode_utf16() {
        unsafe { PostMessageW(subject.handle, WM_CHAR, unit.into(), 1) };
    }
    subject.settle(cx).await;
    subject.check("An emoji of two characters", "👍🏽", cx);
    press(subject, BACKSPACE, With::Nothing, cx).await;
    subject.check("One Backspace after it", "", cx);
}

async fn test_shortcuts(subject: &mut Subject, name: &str, letter: &str, cx: &mut AsyncApp) {
    let what = |keys: &str| format!("{name}, {keys}");
    press(subject, Z, With::Nothing, cx).await;
    subject.check(&what("the key Z"), letter, cx);
    press(subject, Z, With::Control, cx).await;
    subject.check(&what("Ctrl+Z"), "", cx);
    press(subject, Y, With::Control, cx).await;
    subject.check(&what("Ctrl+Y"), letter, cx);
    press(subject, A, With::Control, cx).await;
    press(subject, X, With::Control, cx).await;
    subject.check(&what("Ctrl+A, Ctrl+X"), "", cx);
    press(subject, V, With::Control, cx).await;
    press(subject, V, With::Control, cx).await;
    subject.check(&what("Ctrl+V twice"), &letter.repeat(2), cx);
    press(subject, BACKSPACE, With::Control, cx).await;
    subject.check(&what("Ctrl+Backspace"), "", cx);
    press(subject, B, With::Control, cx).await;
    press(subject, Z, With::Nothing, cx).await;
    subject.check(&what("Ctrl+B and a letter"), &format!("**{letter}**"), cx);
    press(subject, ENTER, With::Shift, cx).await;
    press(subject, ENTER, With::Nothing, cx).await;
    subject.check(&what("Enter"), "", cx);
    let sent = subject.sent();
    subject.compare(&what("what was sent"), &sent, &format!("**{letter}\n**"));
}
