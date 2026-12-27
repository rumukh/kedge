// Plain calls into Windows with values and with pointers to local arrays. They only concern this
// thread and its own window.
#![allow(unsafe_code)]

use std::{cell::RefCell, ptr, time::Duration};

use gpui_kit::{
    AnyWindowHandle, AppContext as _, AsyncApp, Context, Entity, Focusable as _, IntoElement,
    ParentElement as _, QuitMode, Render, Styled as _, Window, WindowOptions, div, px, size,
};
use kedge_editor::{Editor, Event, Prompt};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Input::KeyboardAndMouse::{
            ActivateKeyboardLayout, GetKeyboardLayoutList, HKL, KLF_NOTELLSHELL,
            LoadKeyboardLayoutW, SetKeyboardState, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT,
            VK_MENU, VK_RMENU, VK_SHIFT,
        },
        WindowsAndMessaging::{PostMessageW, WM_CHAR, WM_KEYDOWN, WM_KEYUP},
    },
};

use crate::desktop;

struct Host(Entity<Editor>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

thread_local! {
    /// The way out of the closure that builds the window.
    static EDITOR: RefCell<Option<Entity<Editor>>> = const { RefCell::new(None) };
    static SENT: RefCell<Vec<Prompt>> = const { RefCell::new(Vec::new()) };
}

pub fn test() {
    let application = gpui_kit::application().with_quit_mode(QuitMode::Explicit);
    application.run(|cx| {
        gpui_kit::init(cx);
        kedge_editor::init_for_tests(cx);
        cx.spawn(async move |cx| {
            let mut keyboard = Keyboard::open(cx).await;
            keyboard.test_all(cx).await;
            let failures = keyboard.failures;
            println!("{} checks, {failures} failed", keyboard.checks);
            std::process::exit(i32::from(failures > 0));
        })
        .detach();
    });
}

struct Keyboard {
    window: AnyWindowHandle,
    handle: HWND,
    editor: Entity<Editor>,
    layout: &'static str,
    checks: usize,
    failures: usize,
}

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

impl Keyboard {
    async fn open(cx: &mut AsyncApp) -> Self {
        desktop::assert_hidden();
        let opened = cx.update(|cx| {
            let options = WindowOptions {
                show: false,
                focus: false,
                ..WindowOptions::default()
            };
            cx.open_window(options, |window, cx| {
                window.resize(size(px(600.), px(400.)));
                let editor = cx.new(|cx| Editor::new(window, cx));
                window.focus(&editor.focus_handle(cx), cx);
                desktop::activate(window);
                cx.subscribe(&editor, |_, event: &Event, _| {
                    if let Event::Send(outgoing) = event {
                        SENT.with_borrow_mut(|sent| sent.push(outgoing.prompt.clone()));
                    }
                })
                .detach();
                EDITOR.set(Some(editor.clone()));
                cx.new(|_| Host(editor))
            })
        });
        let window: AnyWindowHandle = opened.await.expect("the window can be opened").into();
        let handle = window.update(cx, |_, window, _| desktop::handle(window));
        Self {
            window,
            handle: handle.expect("the window is open"),
            editor: EDITOR.take().expect("the window was just built"),
            layout: "",
            checks: 0,
            failures: 0,
        }
    }

    /// Lets the window take in all messages, and draws it, because Windows doesn't ask for that
    /// while it's hidden.
    async fn settle(&self, cx: &mut AsyncApp) {
        let time = Duration::from_millis(30);
        cx.background_executor().timer(time).await;
        let _ = self
            .window
            .update(cx, |_, window, cx| window.draw(cx).clear(cx));
    }

    /// Returns false if the user doesn't have the layout.
    fn choose(&mut self, name: &'static str, id: u32) -> bool {
        self.layout = name;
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

    async fn press(&self, Key { code, scan }: Key, with: With, cx: &mut AsyncApp) {
        let held: &[u16] = match with {
            With::Nothing => &[],
            With::Shift => &[VK_SHIFT, VK_LSHIFT],
            With::Control => &[VK_CONTROL, VK_LCONTROL],
            With::AltGr => &[VK_CONTROL, VK_LCONTROL, VK_MENU, VK_RMENU, VK_LMENU],
        };
        let mut state = [0_u8; 256];
        for modifier in held {
            state[usize::from(*modifier)] = 0x80;
        }
        if matches!(with, With::AltGr) {
            state[usize::from(VK_LMENU)] = 0;
        }
        let alt = isize::from(matches!(with, With::AltGr)) << 29;
        let down = 1 | scan << 16 | alt;
        let up = down | 0b11 << 30;
        unsafe {
            SetKeyboardState(state.as_ptr());
            PostMessageW(self.handle, WM_KEYDOWN, code.into(), down);
            PostMessageW(self.handle, WM_KEYUP, code.into(), up);
        }
        self.settle(cx).await;
        unsafe { SetKeyboardState([0_u8; 256].as_ptr()) };
    }

    fn check(&mut self, what: &str, expected: &str, cx: &mut AsyncApp) {
        let draft = self.editor.read_with(cx, |editor, _| editor.draft());
        let found = draft.prompt().plain_text();
        self.compare(what, &found, expected);
    }

    fn compare(&mut self, what: &str, found: &str, expected: &str) {
        self.checks += 1;
        if found != expected {
            self.failures += 1;
            println!("{}, {what}: {found:?} instead of {expected:?}", self.layout);
        }
    }

    async fn clear(&self, cx: &mut AsyncApp) {
        self.press(A, With::Control, cx).await;
        self.press(BACKSPACE, With::Nothing, cx).await;
    }

    async fn test_all(&mut self, cx: &mut AsyncApp) {
        self.settle(cx).await;
        for (name, id, letter) in [
            ("American", 0x0409, "z"),
            ("Russian", 0x0419, "я"),
            ("Greek", 0x0408, "ζ"),
        ] {
            if self.choose(name, id) {
                self.test_shortcuts(letter, cx).await;
            }
        }
        if self.choose("German", 0x0407) {
            self.press(ACCENT, With::Nothing, cx).await;
            self.check("an accent alone", "", cx);
            self.press(E, With::Nothing, cx).await;
            self.check("an accent and a letter", "é", cx);
            self.press(ACCENT, With::Nothing, cx).await;
            self.press(SPACE, With::Nothing, cx).await;
            self.check("an accent and a space", "é´", cx);
            self.clear(cx).await;
            self.press(Q, With::AltGr, cx).await;
            self.check("AltGr+Q", "@", cx);
            self.clear(cx).await;
        }

        self.layout = "Emoji panel";
        for unit in "👍🏽".encode_utf16() {
            unsafe { PostMessageW(self.handle, WM_CHAR, unit.into(), 1) };
        }
        self.settle(cx).await;
        self.check("two characters that are one", "👍🏽", cx);
        self.press(BACKSPACE, With::Nothing, cx).await;
        self.check("one Backspace", "", cx);
    }

    async fn test_shortcuts(&mut self, letter: &str, cx: &mut AsyncApp) {
        self.press(Z, With::Nothing, cx).await;
        self.check("the key Z", letter, cx);
        self.press(Z, With::Control, cx).await;
        self.check("Ctrl+Z", "", cx);
        self.press(Y, With::Control, cx).await;
        self.check("Ctrl+Y", letter, cx);
        self.press(A, With::Control, cx).await;
        self.press(X, With::Control, cx).await;
        self.check("Ctrl+A, Ctrl+X", "", cx);
        self.press(V, With::Control, cx).await;
        self.press(V, With::Control, cx).await;
        self.check("Ctrl+V twice", &letter.repeat(2), cx);
        self.press(BACKSPACE, With::Control, cx).await;
        self.check("Ctrl+Backspace", "", cx);
        self.press(B, With::Control, cx).await;
        self.press(Z, With::Nothing, cx).await;
        self.check("Ctrl+B and a letter", &format!("**{letter}**"), cx);
        self.press(ENTER, With::Shift, cx).await;
        self.press(ENTER, With::Nothing, cx).await;
        self.check("Enter", "", cx);
        let sent = SENT
            .take()
            .iter()
            .map(Prompt::plain_text)
            .collect::<String>();
        self.compare("what was sent", &sent, &format!("**{letter}\n**"));
    }
}
