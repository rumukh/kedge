//! A window with an editor that nobody sees.

// Each test only needs a part of this.
#![allow(dead_code)]

use std::{cell::RefCell, time::Duration};

use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Context, Entity, Focusable as _, IntoElement,
    Keystroke, ParentElement as _, QuitMode, Render, Styled as _, Window, WindowOptions, div, px,
    size,
};
use sepulkit_editor::{Editor, Event, Prompt};
use windows_sys::Win32::Foundation::HWND;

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

pub struct Subject {
    pub window: AnyWindowHandle,
    pub handle: HWND,
    pub editor: Entity<Editor>,
    checks: usize,
    failures: usize,
}

/// Runs a test with one window, and ends the process with its result.
pub fn run(init: fn(&mut App), test: impl AsyncFnOnce(&mut Subject, &mut AsyncApp) + 'static) {
    let application = gpui_kit::application().with_quit_mode(QuitMode::Explicit);
    application.run(move |cx| {
        gpui_kit::init(cx);
        init(cx);
        cx.spawn(async move |cx| {
            let mut subject = Subject::open(cx).await;
            test(&mut subject, cx).await;
            let Subject {
                checks, failures, ..
            } = subject;
            println!("{checks} checks, {failures} failed");
            std::process::exit(i32::from(failures > 0));
        })
        .detach();
    });
}

impl Subject {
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
        let subject = Self {
            window,
            handle: handle.expect("the window is open"),
            editor: EDITOR.take().expect("the window was just built"),
            checks: 0,
            failures: 0,
        };
        subject.settle(cx).await;
        subject
    }

    /// Lets the window take in all messages, and draws it, because Windows doesn't ask for that
    /// while it's hidden.
    pub async fn settle(&self, cx: &mut AsyncApp) {
        let time = Duration::from_millis(30);
        cx.background_executor().timer(time).await;
        let _ = self
            .window
            .update(cx, |_, window, cx| window.draw(cx).clear(cx));
    }

    /// Presses a key without Windows.
    pub async fn key(&self, key: &'static str, cx: &mut AsyncApp) {
        let _ = self.window.update(cx, |_, window, cx| {
            let key = Keystroke::parse(key).expect("the key exists");
            window.dispatch_keystroke(key, cx);
        });
        self.settle(cx).await;
    }

    /// Gives the editor the focus or takes it away.
    pub async fn focus(&self, has_focus: bool, cx: &mut AsyncApp) {
        let _ = self.window.update(cx, |_, window, cx| {
            if has_focus {
                window.focus(&self.editor.focus_handle(cx), cx);
            } else {
                window.blur(cx);
            }
        });
        self.settle(cx).await;
    }

    pub fn prompt(&self, cx: &mut AsyncApp) -> Prompt {
        let draft = self.editor.read_with(cx, |editor, _| editor.draft());
        draft.prompt().clone()
    }

    pub fn sent(&self) -> String {
        SENT.take().iter().map(Prompt::plain_text).collect()
    }

    pub fn check(&mut self, what: &str, expected: &str, cx: &mut AsyncApp) {
        let found = self.prompt(cx).plain_text();
        self.compare(what, &found, expected);
    }

    pub fn compare(&mut self, what: &str, found: &str, expected: &str) {
        self.checks += 1;
        if found != expected {
            self.failures += 1;
            println!("{what}: {found:?} instead of {expected:?}");
        }
    }
}
