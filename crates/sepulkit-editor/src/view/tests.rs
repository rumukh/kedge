//! The view without a window on the screen. GPUI's test platform stands in for the system, but the
//! fonts are the real ones.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, LazyLock},
};

use bytes::Bytes;
use futures_channel::oneshot;
use gpui_kit::{
    AppContext as _, Entity, EntityInputHandler as _, FileDropEvent, Keystroke, Modifiers,
    PlatformTextSystem, ScrollDelta, TestAppContext, TestDispatcher, UTF16Selection,
    VisualTestContext, point, px, size,
};

use super::{
    clipboard::{Content, System, Text, answered},
    *,
};
use sepulkit_core::blob::BlobId;

use crate::{
    content::{Image, Outgoing, Part, Session},
    field::Command,
    fragment::{Chip, Picture},
    layout::{Face, Shaper as _},
    suggest::{Choice, Query},
    testing::{Random, image, rounds},
};

fn text_system() -> Arc<dyn PlatformTextSystem> {
    static SYSTEM: LazyLock<Arc<dyn PlatformTextSystem>> = LazyLock::new(find_text_system);
    SYSTEM.clone()
}

#[cfg(target_os = "macos")]
fn find_text_system() -> Arc<dyn PlatformTextSystem> {
    Arc::new(gpui_platform_apple::AppleTextSystem::new())
}

#[cfg(not(target_os = "macos"))]
fn find_text_system() -> Arc<dyn PlatformTextSystem> {
    // On Windows, there's no text without a display.
    let is_headless = !cfg!(windows);
    let platform = gpui_kit::platform::current_platform(is_headless);
    let system = platform.text_system();
    // What it has made belongs to this thread, which may end before the others.
    std::mem::forget(platform);
    system
}

/// The key that does the same on this system.
fn native(key: &str) -> String {
    let Some(key_with_ctrl) = key
        .strip_prefix("ctrl-")
        .filter(|_| cfg!(target_os = "macos"))
    else {
        return key.to_owned();
    };
    let (shift, name) = match key_with_ctrl.strip_prefix("shift-") {
        Some(name) => ("shift-", name),
        None => ("", key_with_ctrl),
    };
    match name {
        "home" => format!("cmd-{shift}up"),
        "end" => format!("cmd-{shift}down"),
        "left" | "right" | "up" | "down" | "backspace" | "delete" => format!("alt-{shift}{name}"),
        "y" => "cmd-shift-z".to_owned(),
        "insert" => key.to_owned(),
        _ => format!("cmd-{shift}{name}"),
    }
}

struct Test {
    editor: Entity<Editor>,
    cx: VisualTestContext,
    events: Rc<RefCell<Vec<Event>>>,
}

/// Stands in for the app.
struct Host(Entity<Editor>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().flex().flex_col().child(self.0.clone())
    }
}

/// An editor with the focus, in a window of 400 by 600 pixels.
fn open(prompt: &str) -> Test {
    let mut cx =
        TestAppContext::build_with_text_system(TestDispatcher::new(0), None, text_system());
    cx.update(|cx| {
        gpui_kit::init(cx);
        init_for_tests(cx);
    });
    let window = cx.add_window(|window, cx| Host(cx.new(|cx| Editor::new(window, cx))));
    let host = window.root(&mut cx).expect("the window is open");
    let editor = host.read_with(&cx, |host, _| host.0.clone());
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut cx = VisualTestContext::from_window(window.into(), &cx);
    cx.simulate_resize(size(px(400.), px(600.)));
    let log = events.clone();
    cx.update(|window, cx| {
        cx.subscribe(&editor, move |_, event: &Event, _| {
            log.borrow_mut().push(event.clone());
        })
        .detach();
        window.activate_window();
        window.focus(&editor.focus_handle(cx), cx);
        editor.update(cx, |editor, cx| {
            editor.restore(Prompt::from(prompt).into(), cx)
        });
    });
    let mut test = Test { editor, cx, events };
    test.cx.run_until_parked();
    test.keys("ctrl-end");
    test.events.take();
    test
}

impl Test {
    /// With the names that the keys have on Windows.
    fn keys(&mut self, keys: &'static str) {
        for key in keys.split(' ') {
            self.hold(key);
            let system = self.cx.update(|_, cx| cx.platform_info().os);
            let keystroke = Keystroke::parse_with_os(&native(key), system).unwrap();
            self.cx.simulate_event(KeyUpEvent { keystroke });
        }
    }

    /// Presses a key without releasing it.
    fn hold(&mut self, key: &str) {
        self.cx.simulate_keystrokes(&native(key));
    }

    fn update<R>(
        &mut self,
        work: impl FnOnce(&mut Editor, &mut Window, &mut Context<Editor>) -> R,
    ) -> R {
        let result = self.cx.update(|window, cx| {
            self.editor
                .update(cx, |editor, cx| work(editor, window, cx))
        });
        self.cx.run_until_parked();
        result
    }

    /// With `|` for the cursor, or around the selection.
    fn text(&mut self) -> String {
        self.update(|editor, _, _| {
            let document = editor.field.document();
            let mut text = document.text().as_str().to_owned();
            let selected = document.selected();
            if !selected.is_empty() {
                text.insert(selected.end, '|');
            }
            text.insert(selected.start, '|');
            text
        })
    }

    /// The point in the middle of the character after a position.
    fn point_at(&mut self, position: usize) -> Point<Pixels> {
        self.update(|editor, window, cx| {
            let text = editor.field.document().text();
            let start = text.utf16_at(position);
            let bounds = Bounds::default();
            let at = editor
                .bounds_for_range(start..start, bounds, window, cx)
                .expect("the text is visible");
            at.center() + point(px(3.), px(0.))
        })
    }

    fn click(&mut self, position: Point<Pixels>, count: usize, modifiers: Modifiers) {
        self.cx.simulate_event(MouseDownEvent {
            position,
            modifiers,
            button: MouseButton::Left,
            click_count: count,
            first_mouse: false,
        });
        self.cx
            .simulate_mouse_up(position, MouseButton::Left, modifiers);
    }

    fn sent(&mut self) -> Vec<Outgoing> {
        let events = self.events.take().into_iter();
        let sent = events.filter_map(|event| match event {
            Event::Send(outgoing) => Some(outgoing),
            _ => None,
        });
        sent.collect()
    }

    fn query(&mut self) -> Query {
        let events = self.events.take().into_iter();
        let queries = events.filter_map(|event| match event {
            Event::Query(query) => Some(query),
            _ => None,
        });
        queries.last().expect("the editor has asked for something")
    }

    fn height(&mut self) -> f32 {
        self.update(|editor, _, _| editor.view.expect("it was drawn").size.height.into())
    }

    fn wait(&mut self, milliseconds: u64) {
        let executor = self.cx.executor();
        executor.advance_clock(Duration::from_millis(milliseconds));
        self.cx.run_until_parked();
    }
}

fn suggestion(name: &str) -> Suggestion {
    Suggestion {
        label: name.into(),
        detail: "src".into(),
        choice: Choice::File(File {
            path: format!("src/{name}"),
            label: name.into(),
            is_here: false,
        }),
    }
}

#[test]
fn keys_arrive() {
    let mut test = open("");
    test.cx.simulate_input("one two");
    assert_eq!(test.text(), "one two|");
    test.keys("ctrl-shift-left");
    assert_eq!(test.text(), "one |two|");
    test.keys("ctrl-b");
    assert_eq!(test.text(), "one **|two|**");
    test.keys("ctrl-z ctrl-z");
    assert_eq!(test.text(), "one |");
    test.keys("ctrl-y ctrl-a backspace");
    assert_eq!(test.text(), "|");
    test.keys("a shift-enter b enter");
    let sent = test.sent();
    assert_eq!(sent[0].prompt, "a\nb".into());
    assert_eq!(sent[0].replaces, None);
}

#[test]
fn the_app_decides_when_and_how_to_send() {
    let mut test = open("a");
    test.update(|editor, _, cx| editor.set_obstacle(Some("Not yet.".into()), cx));
    test.keys("enter");
    assert_eq!(test.sent(), []);
    assert_eq!(test.text(), "a|");
    test.update(|editor, _, cx| {
        editor.set_obstacle(None, cx);
        editor.set_enter_sends(false);
    });
    test.keys("enter");
    assert_eq!(test.text(), "a\n|");
    test.keys("shift-enter");
    let id = test.sent()[0].id;
    test.update(|editor, _, cx| editor.failed(id, "No connection.", cx));
    assert_eq!(test.text(), "a\n|");
}

#[test]
fn a_key_that_stays_down_sends_once() {
    let mut test = open("draft");
    test.update(|editor, _, cx| editor.change("7", "waiting".into(), cx));
    for _ in 0..3 {
        test.hold("enter");
    }
    assert_eq!(test.sent().len(), 1);
    assert_eq!(test.text(), "draft|");
    let notice = |test: &mut Test| test.update(|it, _, _| it.field.notice().map(str::to_owned));
    assert_eq!(
        notice(&mut test),
        None,
        "the user hasn't asked for anything else"
    );
    let keystroke = Keystroke::parse("enter").unwrap();
    test.cx.simulate_event(KeyUpEvent { keystroke });
    test.hold("enter");
    assert_eq!(test.sent().len(), 0);
    assert!(notice(&mut test).is_some());
}

#[test]
fn a_click_goes_to_where_the_letter_is() {
    for text in [
        "some words, **bold** and `code` and # signs",
        "Привет, κόσμε, 日本語の文章です",
        "שלום עולם abc 123 עברית",
        "👨‍👩‍👧 é e\u{301} 👍🏽 office fi",
        "```\nlet a = \"code\";\n```",
    ] {
        let mut test = open(text);
        for (at, _) in text.char_indices() {
            let position = crate::boundaries::floor_character(text, at);
            let character = crate::boundaries::next_character(text, position);
            if text[position..].starts_with('\n') {
                continue;
            }
            let found = test.update(|editor, _, _| {
                let caret = crate::layout::Caret {
                    position,
                    is_before: true,
                };
                let (location, y) = editor.field.locate(caret);
                let hit = |x: f32, editor: &mut Editor| editor.field.hit(x, y + 0.5).character;
                let is_there = |under: &crate::layout::Under| under.range == (position..character);
                let after = hit(location.x + 0.5, editor).filter(is_there);
                after.or_else(|| hit(location.x - 0.5, editor).filter(is_there))
            });
            assert!(found.is_some(), "{:?} of {text:?}", &text[position..]);
        }
    }
}

#[test]
fn glyphs_are_where_the_layout_says() {
    let mut test = open("");
    test.update(|editor, _, _| {
        let fonts = editor.field.shaper();
        for (text, is_rtl) in [
            ("The quick brown fox, AVAVA fi", false),
            ("Привет κόσμε", false),
            ("日本語の文章", false),
            ("שלום עולם", true),
            ("مرحبا بالعالم", true),
        ] {
            let shaped = fonts.shape(text, Face::default(), is_rtl);
            let total: f32 = shaped.widths.iter().map(|(_, width)| width).sum();
            assert!(total > 20., "{text}");
            let mut starts: Vec<(usize, f32)> = Vec::new();
            let mut x = 0.;
            for (start, width) in &shaped.widths {
                starts.push((*start, x));
                x += width;
            }
            for glyph in &shaped.glyphs {
                let (_, start) = starts.iter().rfind(|(at, _)| *at <= glyph.index).unwrap();
                let index = starts.iter().position(|(_, x)| x == start).unwrap();
                let end = starts.get(index + 1).map_or(total, |(_, x)| *x);
                let (left, right) = if is_rtl {
                    (total - end, total - start)
                } else {
                    (*start, end)
                };
                let x = f32::from(glyph.x);
                assert!(left - 1.5 <= x && x <= right + 1.5, "{x} in {text}");
            }
            let guess = fonts.estimate(text, Face::default());
            let guess: f32 = guess.iter().map(|(_, width)| width).sum();
            assert!((0.6..1.7).contains(&(guess / total)), "{guess} for {total}");
        }
    });
}

#[test]
fn the_mouse_selects() {
    let mut test = open("one two three\nfour");
    let (two, three) = (test.point_at(5), test.point_at(9));
    test.click(two, 1, Modifiers::none());
    assert_eq!(test.text(), "one t|wo three\nfour");
    test.click(three, 1, Modifiers::shift());
    assert_eq!(test.text(), "one t|wo t|hree\nfour");
    test.click(two, 2, Modifiers::none());
    assert_eq!(test.text(), "one |two| three\nfour");
    test.click(two, 3, Modifiers::none());
    assert_eq!(test.text(), "|one two three\n|four");

    test.cx
        .simulate_mouse_down(two, MouseButton::Left, Modifiers::none());
    test.cx
        .simulate_mouse_move(three, MouseButton::Left, Modifiers::none());
    assert_eq!(test.text(), "one t|wo t|hree\nfour");
    // Released outside of the window.
    test.cx.simulate_mouse_move(two, None, Modifiers::none());
    test.cx
        .simulate_mouse_move(three, MouseButton::Left, Modifiers::none());
    assert_eq!(test.text(), "one t|wo t|hree\nfour");
}

#[test]
fn dragging_out_of_the_view_scrolls_until_the_button_is_released() {
    let mut test = open(&"line\n".repeat(50));
    let start = test.point_at(250 - 5 * 3);
    test.cx
        .simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    let above = point(start.x, px(-100.));
    test.cx
        .simulate_mouse_move(above, MouseButton::Left, Modifiers::none());
    for _ in 0..200 {
        test.wait(16);
    }
    let selection = test.update(|editor, _, _| editor.field.document().selection());
    assert!(selection.head < 5, "{selection:?}");
    test.cx
        .simulate_mouse_up(above, MouseButton::Left, Modifiers::none());
}

#[test]
fn the_wheel_only_scrolls_if_there_is_more() {
    let mut test = open("short");
    let above = |test: &mut Test| test.update(|editor, _, _| editor.field.extent().0);
    let wheel = |rows: f32| ScrollEvent {
        position: point(px(50.), px(30.)),
        delta: ScrollDelta::Lines(point(0., rows)),
        ..ScrollEvent::default()
    };
    test.cx.simulate_event(wheel(-1.));
    assert_eq!(above(&mut test), 0.);

    let mut test = open(&"line\n".repeat(50));
    let end = above(&mut test);
    test.cx.simulate_event(wheel(3.));
    assert!((above(&mut test) - end + 3.).abs() < 0.01);
    test.cx.simulate_event(wheel(-99.));
    assert!((above(&mut test) - end).abs() < 0.01);
}

#[test]
fn it_grows_with_its_text_up_to_a_limit() {
    let mut test = open("");
    let empty = test.height();
    test.keys("a shift-enter b shift-enter c");
    assert_eq!(test.height(), empty);
    test.keys("shift-enter");
    assert_eq!(test.height(), empty / 3. * 4.);
    for _ in 0..40 {
        test.keys("shift-enter");
    }
    let most = test.height();
    assert!(most <= 600. * LARGEST_SHARE && most > 200., "{most}");
    test.keys("ctrl-a backspace");
    assert_eq!(test.height(), empty);
}

#[test]
fn input_methods_count_in_utf16() {
    let mut test = open("👍 a");
    test.update(|editor, window, cx| {
        editor.replace_and_mark_text_in_range(None, "に👍ほ", Some(3..3), window, cx);
        assert_eq!(editor.marked_text_range(window, cx), Some(4..8));
        let Some(UTF16Selection { range, reversed }) =
            editor.selected_text_range(false, window, cx)
        else {
            panic!("there's always a cursor");
        };
        assert_eq!((range, reversed), (7..7, false));
        let mut adjusted = None;
        let text = editor.text_for_range(1..5, &mut adjusted, window, cx);
        assert_eq!((text.as_deref(), adjusted), (Some("👍 aに"), Some(0..5)));
    });
    assert_eq!(test.text(), "👍 aに👍|ほ");
    test.update(|editor, window, cx| editor.replace_text_in_range(None, "日本", window, cx));
    assert_eq!(test.text(), "👍 a日本|");
    test.update(|editor, window, cx| {
        assert_eq!(editor.marked_text_range(window, cx), None);
        // The correction of an earlier word.
        editor.replace_text_in_range(Some(3..4), "b", window, cx);
    });
    assert_eq!(test.text(), "👍 b|日本");
}

#[test]
fn a_click_ends_the_preview_of_an_input_method() {
    let mut test = open("ab ");
    test.update(|editor, window, cx| {
        editor.replace_and_mark_text_in_range(None, "한", None, window, cx);
    });
    let start = test.point_at(0) - point(px(3.), px(0.));
    test.click(start, 1, Modifiers::none());
    assert_eq!(test.text(), "|ab 한");
    test.update(|editor, window, cx| {
        // What Windows says when it has thrown its own preview away.
        editor.replace_text_in_range(None, "", window, cx);
        editor.replace_and_mark_text_in_range(None, "", None, window, cx);
    });
    assert_eq!(test.text(), "|ab 한");
}

#[test]
fn copy_and_paste_keeps_chips() {
    let mut test = open("see ");
    test.update(|editor, _, cx| {
        editor.add_files(
            vec![File {
                path: "src/a.rs".into(),
                label: "a.rs".into(),
                is_here: false,
            }],
            cx,
        );
    });
    test.keys("ctrl-a ctrl-c end ctrl-v");
    assert_eq!(test.text(), "see \u{fffc} see \u{fffc} |");
    test.keys("ctrl-a ctrl-x");
    assert_eq!(test.text(), "|");
    test.keys("ctrl-shift-v");
    assert_eq!(test.text(), "see src/a.rs see src/a.rs |");
    test.keys("shift-home shift-delete shift-insert ctrl-insert");
    assert_eq!(
        test.text(),
        "see \u{fffc} see \u{fffc} |".replace("\u{fffc}", "src/a.rs")
    );
}

/// Answers when the test wants it to.
#[derive(Clone, Default)]
struct Slow(Rc<RefCell<Vec<oneshot::Sender<Option<Content>>>>>);

impl System for Slow {
    fn read(&self, _: &Window, _: &App) -> oneshot::Receiver<Option<Content>> {
        let (sender, receiver) = oneshot::channel();
        self.0.borrow_mut().push(sender);
        receiver
    }

    fn write(&self, _: String, _: String, _: &Window, _: &App) -> oneshot::Receiver<bool> {
        answered(false)
    }

    fn write_image(&self, _: Bytes, _: &Window, _: &App) -> oneshot::Receiver<bool> {
        answered(false)
    }
}

impl Slow {
    fn answer(&self, test: &mut Test, content: Content) {
        let sender = self.0.borrow_mut().remove(0);
        assert!(sender.send(Some(content)).is_ok());
        test.cx.run_until_parked();
    }
}

fn open_with_slow_clipboard(prompt: &str) -> (Test, Slow) {
    let mut test = open(prompt);
    let slow = Slow::default();
    let system = slow.clone();
    test.cx.update(|_, cx| Clipboard::install(system, cx));
    (test, slow)
}

#[test]
fn a_slow_clipboard_holds_up_nobody() {
    let (mut test, slow) = open_with_slow_clipboard("a ");
    test.keys("ctrl-v b");
    assert_eq!(test.text(), "a b|");
    let notice = |test: &mut Test| test.update(|it, _, _| it.field.notice().map(str::to_owned));
    assert_eq!(notice(&mut test), None);
    test.wait(500);
    assert!(notice(&mut test).unwrap().starts_with("Waiting"));
    let html = Some("<b>x</b>".into());
    let text = Text {
        plain: "x".into(),
        html,
        ticket: None,
    };
    slow.answer(&mut test, Content::Text(text));
    assert_eq!(test.text(), "a **x**b|");
    assert_eq!(notice(&mut test), None);
}

#[test]
fn a_clipboard_that_never_answers_is_given_up() {
    let (mut test, _slow) = open_with_slow_clipboard("a");
    test.keys("ctrl-v enter");
    test.wait(9_000);
    assert_eq!(test.sent(), []);
    test.wait(2_000);
    let notice = test.update(|editor, _, _| editor.field.notice().map(str::to_owned));
    assert!(notice.unwrap().starts_with("Another program"));
    test.keys("enter");
    assert_eq!(test.sent().len(), 1);
}

#[test]
fn a_failed_copy_is_noticed() {
    let (mut test, _slow) = open_with_slow_clipboard("a");
    test.keys("ctrl-a ctrl-x");
    let notice = test.update(|editor, _, _| editor.field.notice().map(str::to_owned));
    assert!(notice.unwrap().starts_with("Another program"));
    test.keys("ctrl-z");
    assert_eq!(test.text(), "|a|");
}

fn png() -> Vec<u8> {
    let pixels = image::RgbaImage::from_pixel(8, 4, image::Rgba([1, 2, 3, 255]));
    let mut content = std::io::Cursor::new(Vec::new());
    pixels
        .write_to(&mut content, image::ImageFormat::Png)
        .unwrap();
    content.into_inner()
}

#[test]
fn a_pasted_image_becomes_a_chip() {
    let (mut test, slow) = open_with_slow_clipboard("see");
    test.keys("ctrl-v");
    let source = crate::images::Source::File(png().into());
    slow.answer(&mut test, Content::Image(source));
    assert_eq!(test.text(), "see \u{fffc} |");
    test.keys("enter");
    let prompt = test.sent().remove(0).prompt;
    let Part::Image(Image {
        width,
        height,
        content,
        ..
    }) = &prompt.parts[1]
    else {
        panic!("{prompt:?}");
    };
    assert_eq!((*width, *height), (8, 4));
    assert_eq!(content.as_deref(), Some(&png()[..]));

    test.keys("ctrl-v");
    let source = crate::images::Source::File("broken".into());
    slow.answer(&mut test, Content::Image(source));
    assert_eq!(test.text(), " |");
}

#[test]
fn an_image_that_the_app_has_copied_can_be_pasted() {
    let mut test = open("see");
    let copied = test
        .cx
        .update(|window, cx| copy_image(png().into(), window, cx));
    assert_eq!(test.cx.foreground_executor().block_test(copied), Ok(true));
    test.keys("ctrl-v");
    assert_eq!(test.text(), "see \u{fffc} |");
}

#[test]
fn an_image_arrives_even_if_the_editor_that_reads_it_is_gone() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("good.png");
    std::fs::write(&path, png()).unwrap();
    let mut test = open("see");
    let mut chip = None;
    test.cx.update(|window, cx| {
        // That of another session, from where the user has copied the chip.
        let other = cx.new(|cx| Editor::new(window, cx));
        chip = Some(other.update(cx, |editor, cx| editor.chip_for(file(&path), cx)));
    });
    let chips = vec![chip.unwrap()];
    test.cx.update(|_, cx| {
        test.editor.update(cx, |editor, cx| {
            editor.field.insert_chips(chips);
            editor.send(cx);
        });
    });
    assert_eq!(test.sent(), []);
    assert_eq!(test.text(), "|");
    test.cx.run_until_parked();
    let prompt = test.sent().remove(0).prompt;
    assert!(matches!(&prompt.parts[1], Part::Image(_)), "{prompt:?}");
}

#[test]
fn the_user_learns_that_a_prompt_waits_for_its_image() {
    let mut test = open("see");
    let picture = Arc::new(Picture::loading(None));
    let chips = vec![Chip::Image(picture.clone())];
    test.update(|editor, _, _| editor.field.insert_chips(chips));
    test.keys("enter");
    let notice =
        |test: &mut Test| test.update(|editor, _, _| editor.field.notice().map(str::to_owned));
    assert_eq!(notice(&mut test), None);
    test.wait(500);
    assert_eq!(notice(&mut test).as_deref(), Some(LEAVING));
    picture.arrived(Some(image()));
    test.update(|editor, _, cx| editor.picture_arrived(&picture, cx));
    assert_eq!(notice(&mut test), None);
    assert_eq!(test.sent().len(), 1);
}

/// Otherwise they would push each other out, and be made again and again.
#[test]
fn all_previews_in_view_are_kept() {
    let mut test = open("");
    let images = (0..30).map(|number| {
        Part::Image(Image {
            blob: BlobId(number.to_string()),
            content: Some(png().into()),
            ..image()
        })
    });
    let prompt = Prompt {
        parts: images.collect(),
    };
    test.update(|editor, _, cx| editor.restore(prompt.into(), cx));
    let count = |test: &mut Test| test.update(|editor, _, _| editor.previews.count());
    assert_eq!(count(&mut test), 30);
    // The others can go when new ones come.
    test.keys("ctrl-a backspace");
    let one = Prompt {
        parts: vec![Part::Image(Image {
            content: Some(png().into()),
            blob: BlobId("new".into()),
            ..image()
        })],
    };
    test.update(|editor, _, cx| editor.restore(one.into(), cx));
    assert_eq!(count(&mut test), 20);
}

#[test]
fn copied_files_become_chips_or_paths() {
    let (mut test, slow) = open_with_slow_clipboard("");
    let paths = vec!["C:\\a\\one.rs".into(), "C:\\a\\two.rs".into()];
    test.keys("ctrl-v");
    slow.answer(&mut test, Content::Files(paths.clone()));
    assert_eq!(test.text(), "\u{fffc} \u{fffc} |");
    test.keys("ctrl-a backspace ctrl-shift-v");
    slow.answer(&mut test, Content::Files(paths));
    assert_eq!(test.text(), "C:\\a\\one.rs\nC:\\a\\two.rs|");
}

#[test]
fn dropped_images_are_read_and_other_files_stay_files() {
    let folder = tempfile::tempdir().unwrap();
    let (good, bad) = (
        folder.path().join("good.png"),
        folder.path().join("bad.png"),
    );
    std::fs::write(&good, png()).unwrap();
    std::fs::write(&bad, "text").unwrap();
    let other = folder.path().join("notes.txt");

    let mut test = open("one two");
    let position = test.point_at(4) - point(px(3.), px(0.));
    let paths = ExternalPaths([good, bad, other].into_iter().collect());
    test.cx.simulate_event(FileDropEvent::Entered {
        position,
        paths: paths.clone(),
    });
    test.cx.simulate_event(FileDropEvent::Pending { position });
    let is_shown = test.update(|editor, _, _| editor.dropping.is_some());
    assert!(is_shown);
    test.cx.simulate_event(FileDropEvent::Exited);
    test.cx.simulate_event(FileDropEvent::Submit { position });
    assert_eq!(test.text(), "one two|");
    test.cx.simulate_event(FileDropEvent::Entered {
        position,
        paths: paths.clone(),
    });
    test.cx.simulate_event(FileDropEvent::Submit { position });
    assert_eq!(test.text(), "one \u{fffc} \u{fffc} \u{fffc} |two");
    test.keys("enter");
    let prompt = test.sent().remove(0).prompt;
    let parts = prompt.parts.iter().filter_map(|part| match part {
        Part::Image(image) => image.name.clone().map(|name| format!("image {name}")),
        Part::File(file) => Some(format!("file {}", file.label)),
        _ => None,
    });
    let parts: Vec<String> = parts.collect();
    assert_eq!(parts, ["image good.png", "file bad.png", "file notes.txt"]);
}

/// Otherwise the agent would get a path that means nothing on its device, or that of another file.
#[test]
fn files_from_here_are_marked_if_the_agent_is_elsewhere() {
    let folder = tempfile::tempdir().unwrap();
    let (good, bad) = (
        folder.path().join("good.png"),
        folder.path().join("bad.png"),
    );
    std::fs::write(&good, png()).unwrap();
    std::fs::write(&bad, "text").unwrap();

    let (mut test, slow) = open_with_slow_clipboard("");
    let add = |test: &mut Test, path: &str| {
        let files = vec![file(Path::new(path))];
        test.update(|editor, _, cx| editor.add_files(files, cx));
    };
    add(&mut test, "/a/before.rs");
    test.update(|editor, _, _| editor.set_is_elsewhere(true));
    add(&mut test, "/a/added.rs");
    test.keys("ctrl-v");
    slow.answer(&mut test, Content::Files(vec!["/a/pasted.rs".into()]));
    let position = test.point_at(0);
    let paths = ExternalPaths([good, bad].into_iter().collect());
    test.cx
        .simulate_event(FileDropEvent::Entered { position, paths });
    test.cx.simulate_event(FileDropEvent::Submit { position });
    // This one is already there.
    test.keys("@");
    let id = test.query().id;
    test.update(|editor, _, cx| editor.answer(id, vec![suggestion("there.rs")], true, cx));
    test.keys("enter enter");

    let prompt = test.sent().remove(0).prompt;
    let files = prompt.parts.iter().filter_map(|part| match part {
        Part::File(file) => Some((file.label.as_str(), file.is_here)),
        _ => None,
    });
    let mut files: Vec<_> = files.collect();
    files.sort_unstable();
    let expected = [
        ("added.rs", true),
        ("bad.png", true),
        ("before.rs", false),
        ("pasted.rs", true),
        ("there.rs", false),
    ];
    assert_eq!(files, expected);
    assert_eq!(prompt.images().count(), 1);
}

/// Another session in the same app.
fn session(test: &mut Test, is_elsewhere: bool, parts: Vec<Part>) -> Entity<Editor> {
    test.cx.update(|window, cx| {
        let editor = cx.new(|cx| Editor::new(window, cx));
        editor.update(cx, |editor, cx| {
            editor.set_is_elsewhere(is_elsewhere);
            editor.restore(Prompt { parts }.into(), cx);
        });
        editor
    })
}

/// Copies everything from one session, and puts it in the place of everything in another one.
fn carry(test: &mut Test, from: &Entity<Editor>, to: &Entity<Editor>) -> Vec<Part> {
    test.cx.update(|window, cx| {
        from.update(cx, |editor, cx| {
            editor.field.run(Command::SelectAll);
            editor.copy(window, cx);
        });
        to.update(cx, |editor, cx| {
            editor.field.run(Command::SelectAll);
            editor.paste(false, window, cx);
        });
    });
    test.cx.run_until_parked();
    to.read_with(&test.cx, |editor, _| editor.draft().prompt().parts.clone())
}

#[test]
fn a_copied_chip_never_stands_for_another_file() {
    let mut test = open("");
    let (here, elsewhere) = (false, true);
    let file = |is_here| {
        Part::File(File {
            path: "/a/b".into(),
            label: "b".into(),
            is_here,
        })
    };
    let path = || Part::Text("/a/b".into());
    for (from, to, copied, pasted) in [
        (here, here, file(false), file(false)),
        (here, elsewhere, file(false), file(true)),
        (elsewhere, here, file(true), file(false)),
        (elsewhere, here, file(false), path()),
        (elsewhere, elsewhere, file(true), file(true)),
        // Their agents may be on different devices.
        (elsewhere, elsewhere, file(false), path()),
    ] {
        let case = format!("{copied:?}, from elsewhere: {from}, to elsewhere: {to}");
        let from = session(&mut test, from, vec![copied.clone()]);
        let to = session(&mut test, to, vec![]);
        assert_eq!(carry(&mut test, &from, &to), [pasted], "{case}");
        // In its own session, it stays as it is.
        assert_eq!(carry(&mut test, &from, &from), [copied], "{case}");
    }
}

#[test]
fn a_prompt_takes_its_chips_to_another_device() {
    let mut test = open("");
    let file = |is_here| {
        Part::File(File {
            path: "/a/b".into(),
            label: "b".into(),
            is_here,
        })
    };
    let session = Part::Session(Session {
        id: "7".into(),
        title: "Fix it".into(),
    });
    let text = |text: &str| Part::Text(text.into());
    let prompt = Prompt {
        parts: vec![text("see "), file(false), text(" and "), session],
    };
    let parts = |test: &mut Test| test.update(|it, _, _| it.draft().prompt().parts.clone());
    test.update(|editor, _, cx| editor.restore(prompt.into(), cx));
    test.keys("ctrl-a ctrl-c ctrl-end");
    test.events.take();

    test.update(|editor, _, cx| editor.move_to(true, cx));
    assert_eq!(test.events.take(), [Event::Changed]);
    let on_server = [text("see "), file(true), text(" and Fix it")];
    assert_eq!(parts(&mut test), on_server);
    // The same for what was copied before.
    test.keys("ctrl-a ctrl-v");
    assert_eq!(parts(&mut test), on_server);
    let there = |test: &mut Test| {
        let id = test.query().id;
        test.update(|editor, _, cx| editor.answer(id, vec![suggestion("there.rs")], true, cx));
        test.keys("enter ctrl-a ctrl-c");
    };
    test.keys("space @");
    there(&mut test);

    // From there to a third one, which has neither the file nor what was copied.
    test.update(|editor, _, cx| editor.move_to(true, cx));
    let on_laptop = [text("see "), file(true), text(" and Fix it src/there.rs ")];
    assert_eq!(parts(&mut test), on_laptop);
    test.keys("ctrl-a ctrl-v");
    assert_eq!(parts(&mut test), on_laptop);
    for _ in 0..9 {
        test.keys("ctrl-z");
        let parts = parts(&mut test);
        let is_known = |part: &Part| match part {
            Part::File(file) => file.is_here,
            part => !matches!(part, Part::Session(_)),
        };
        assert!(parts.iter().all(is_known), "{parts:?}");
    }
}

/// Until it's there, and if it can't be read, an image is a file as well.
#[test]
fn a_copied_image_is_the_right_file_until_it_arrives() {
    let mut test = open("");
    let from = session(&mut test, false, vec![]);
    let to = session(&mut test, true, vec![]);
    let picture = Arc::new(Picture::loading(Some(file(Path::new("/a/b.png")))));
    let chips = vec![Chip::Image(picture.clone())];
    test.cx
        .update(|_, cx| from.update(cx, |editor, _| editor.field.insert_chips(chips)));
    let pasted = carry(&mut test, &from, &to);
    assert!(matches!(&pasted[..], [Part::File(file), ..] if file.is_here));

    picture.arrived(Some(image()));
    for editor in [from, to] {
        let is_known =
            |editor: &mut Editor, _: &mut Context<_>| editor.field.picture_arrived(&picture);
        assert!(test.cx.update(|_, cx| editor.update(cx, is_known)));
        let draft = editor.read_with(&test.cx, |editor, _| editor.draft());
        assert_eq!(draft.prompt().images().count(), 1);
    }
}

#[test]
fn a_list_can_be_used_with_the_mouse() {
    let mut test = open("");
    test.keys("@ m");
    let id = test.query().id;
    test.wait(300);
    let names = ["main.rs", "mod.rs", "more.rs"];
    test.update(|editor, _, cx| {
        editor.answer(
            id,
            names.iter().map(|name| suggestion(name)).collect(),
            true,
            cx,
        );
    });
    // The list is right below the sign, because there's no room above it.
    let sign = test.point_at(0);
    let second = sign + point(px(30.), px(12. + 4. + 4. + 28. * 1.5));
    test.cx.simulate_mouse_move(second, None, Modifiers::none());
    test.click(second, 1, Modifiers::none());
    assert_eq!(test.text(), "\u{fffc} |");
    test.keys("enter");
    let prompt = test.sent().remove(0).prompt;
    assert_eq!(prompt.plain_text(), "mod.rs");
}

#[test]
fn the_cursor_blinks_but_not_while_typing() {
    let mut test = open("");
    let is_on = |test: &mut Test| test.update(|editor, _, _| editor.is_cursor_on);
    let mut seen = Vec::new();
    for _ in 0..4 {
        test.wait(500);
        seen.push(is_on(&mut test));
    }
    assert_eq!(seen, [false, true, false, true]);
    test.wait(400);
    test.keys("a");
    test.wait(400);
    assert!(is_on(&mut test));
}

#[test]
fn other_fonts_change_the_layout() {
    let mut test = open("some words that fill more than one row of this small window");
    let height = |test: &mut Test| {
        test.cx.update(|window, _| window.refresh());
        test.cx.run_until_parked();
        test.update(|editor, _, _| editor.field.shaper().row_height())
    };
    let before = height(&mut test);
    test.cx.update(|_, cx| {
        gpui_kit::component::Theme::update(cx, |theme| theme.font_size = px(24.));
    });
    assert_eq!(height(&mut test), before * 1.5);
}

#[test]
fn a_draft_keeps_everything() {
    let mut test = open("first");
    test.keys("enter s e c o n d left");
    let sent = test.sent();
    let draft = test.update(|editor, _, _| editor.draft());
    let mut again = open("");
    again.update(|editor, _, cx| editor.restore(draft, cx));
    assert_eq!(again.text(), "secon|d");
    assert_eq!(again.sent(), sent);
}

/// Whatever happens in whatever order, it can be drawn, and nothing panics.
#[test]
fn everything_can_be_drawn_in_any_order() {
    let keys = [
        "left",
        "right",
        "up",
        "down",
        "home",
        "end",
        "pageup",
        "pagedown",
        "shift-left",
        "shift-down",
        "ctrl-shift-right",
        "ctrl-shift-home",
        "ctrl-home",
        "ctrl-end",
        "enter",
        "shift-enter",
        "tab",
        "shift-tab",
        "escape",
        "backspace",
        "ctrl-backspace",
        "delete",
        "ctrl-z",
        "ctrl-z",
        "ctrl-y",
        "ctrl-b",
        "ctrl-e",
        "ctrl-a",
        "ctrl-c",
        "ctrl-x",
        "ctrl-v",
        "ctrl-shift-v",
    ];
    let mut random = Random::new(41);
    for _ in 0..rounds(20) {
        let text = random.text(30);
        let mut test = open(&text);
        for _ in 0..60 {
            let place = point(
                px(random.below(440) as f32 - 20.),
                px(random.below(250) as f32),
            );
            match random.below(12) {
                0..=3 => {
                    let text = random.text(4);
                    test.update(|it, window, cx| it.replace_text_in_range(None, &text, window, cx));
                }
                4..=6 => test.keys(random.one_of(&keys)),
                7 => {
                    let text = random.text(2);
                    let cursor = Some(0..text.encode_utf16().count());
                    test.update(|editor, window, cx| {
                        editor.replace_and_mark_text_in_range(None, &text, cursor, window, cx);
                    });
                }
                8 => test.click(place, 1 + random.below(3), Modifiers::none()),
                9 => {
                    let modifiers = Modifiers::none();
                    test.cx
                        .simulate_mouse_down(place, MouseButton::Left, modifiers);
                    let place = place + point(px(-90.), px(140.));
                    test.cx
                        .simulate_mouse_move(place, MouseButton::Left, modifiers);
                    test.wait(40);
                    test.cx
                        .simulate_mouse_up(place, MouseButton::Left, modifiers);
                }
                10 => {
                    let size = size(px(random.below(500) as f32), px(random.below(700) as f32));
                    test.cx.simulate_resize(size);
                }
                _ => {
                    let file = File {
                        path: "a/b.rs".into(),
                        label: "b.rs".into(),
                        is_here: false,
                    };
                    test.update(|editor, _, cx| editor.add_files(vec![file], cx));
                }
            }
            for event in test.events.take() {
                match event {
                    Event::Query(query) => test.update(|editor, _, cx| {
                        editor.answer(query.id, vec![suggestion("a.rs")], true, cx);
                    }),
                    Event::Send(outgoing) => {
                        test.update(|editor, _, cx| editor.arrived(outgoing.id, cx));
                    }
                    _ => {}
                }
            }
        }
    }
}
