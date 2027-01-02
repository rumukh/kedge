//! A chat goes on at random, and somebody uses the transcript in every way at once.

use std::{collections::HashMap, ops::Range, sync::Arc, time::Instant};

use sepulkit_link::changes::{Summary, Undid};

use super::*;
use crate::{
    document::Content,
    drawings::{Painter, Painters},
    random::{Random, Talk, any_list, any_view},
    recording::{Heard, State},
    sample::outcome,
};

/// Knows what the user has seen of each question, but finds it out in another way than the
/// transcript does, and isn't as strict.
#[derive(Default)]
struct Witness {
    /// What a row of a question has said, its height, and the part of it that was visible.
    seen: HashMap<Key, (Arc<Content>, f32, Range<f32>)>,
    /// Where the buttons are, and since when.
    buttons: HashMap<Key, ((f32, f32), Instant)>,
}

/// Whether a row with this height was visible from its top to its bottom.
fn is_all(height: f32, part: &Range<f32>) -> bool {
    part.start < 2.0 && part.end > height - 2.0
}

impl Witness {
    /// Looks at each picture, and now and then in between.
    fn watch(user: &mut User) -> Rc<RefCell<Self>> {
        let witness = Rc::new(RefCell::new(Self::default()));
        let (frame, looks) = (user.frame.clone(), witness.clone());
        user.around(|it| {
            it.watch = Some(Rc::new(move |window, cx| {
                looks.borrow_mut().look(&frame, window, cx);
            }));
        });
        witness
    }

    fn look(&mut self, frame: &Entity<Frame>, window: &Window, cx: &App) {
        let frame = frame.read(cx);
        let is_visible = window.is_window_active() && !frame.is_hidden && !frame.is_covered;
        let transcript = frame.transcript.read(cx);
        let now = cx.background_executor().now();
        let bounds = transcript.bounds;
        let height = f32::from(bounds.size.height);
        let left = f32::from(bounds.left() + (bounds.size.width - transcript.width) * 0.5);
        let mut buttons = HashMap::new();
        for (question, rows) in transcript.document.questions() {
            let last = rows.end - 1;
            let has_buttons = !transcript.document.is_view_only();
            let choice = &transcript.document.rows()[last].content;
            if matches!(&**choice, Content::Choice(choice) if choice.answer.is_some()) {
                // What counts is what the user had seen before that.
                let before = self.buttons.get(&question);
                buttons.extend(before.map(|before| (question, *before)));
                continue;
            }
            for index in rows.filter(|_| is_visible) {
                let row = &transcript.document.rows()[index];
                let Some(placed) = transcript.scroll.find(index) else {
                    continue;
                };
                // There's nothing to see in the space at its top.
                let space = f32::from(transcript.shared.palette.gap(row.gap));
                let above = Some(-placed.top).filter(|above| *above > space + 2.0);
                let part = above.unwrap_or(0.0)..(height - placed.top).min(placed.height);
                let new = (row.content.clone(), placed.height, part.clone());
                let (content, before, all) = self.seen.entry(row.key).or_insert(new.clone());
                let is_same = Arc::ptr_eq(content, &row.content);
                if is_same && (*before - placed.height).abs() < 2.0 {
                    *all = all.start.min(part.start)..all.end.max(part.end);
                } else if is_same && is_all(*before, all) {
                    // Its lines are at other places now, but none of them is new.
                    (*before, *all) = (placed.height, 0.0..placed.height);
                } else {
                    self.seen.insert(row.key, new);
                }
                if index == last && has_buttons && placed.top >= 0.0 && placed.bottom() <= height {
                    let place = (left, f32::from(bounds.top()) + placed.top);
                    let same = self.buttons.get(&question).filter(|(before, _)| {
                        (before.0 - place.0).abs() < 2.0 && (before.1 - place.1).abs() < 2.0
                    });
                    buttons.insert(question, same.copied().unwrap_or((place, now)));
                }
            }
        }
        self.buttons = buttons;
    }

    /// Whether the user can have wanted to answer this question.
    fn agrees(&self, user: &mut User, call: &str) -> bool {
        let transcript = user.transcript.clone();
        user.cx.update(|_, cx| {
            let document = &transcript.read(cx).document;
            let is_about = |content: &Content| {
                matches!(content, Content::Choice(choice) if choice.call == call)
            };
            let mut questions = document.questions().into_iter();
            let question = questions
                .find(|(_, rows)| is_about(&document.rows()[rows.end - 1].content));
            let Some((question, rows)) = question else {
                return false;
            };
            let is_seen = document.rows()[rows].iter().all(|row| {
                let seen = self.seen.get(&row.key);
                seen.is_some_and(|(_, height, all)| is_all(*height, all))
            });
            let now = cx.background_executor().now();
            // It should be 900. Between two looks, it has missed some of that.
            let pause = Duration::from_millis(800);
            let since = self.buttons.get(&question).map(|(_, since)| *since);
            is_seen && since.is_some_and(|since| now - since >= pause)
        })
    }
}

/// The first visible row, and where it starts.
fn top(user: &mut User) -> Option<(Key, f32)> {
    let transcript = user.transcript.clone();
    user.cx.update(|_, cx| {
        let transcript = transcript.read(cx);
        let first = transcript.scroll.placed().first()?;
        Some((transcript.document.rows()[first.index].key, first.top))
    })
}

/// Does something. Returns how long to wait after that.
fn act(user: &mut User, talk: &mut Talk, random: &mut Random) -> u64 {
    let size_now = user.cx.update(|window, _| window.viewport_size());
    let place = |random: &mut Random| {
        point(
            size_now.width * (random.below(100) as f32 / 100.0),
            size_now.height * (random.below(100) as f32 / 100.0),
        )
    };
    match random.below(52) {
        0..12 => {
            let before = user.current();
            user.change(|chat| talk.go_on(chat, random));
            // The keyboard never gets to an answer by itself.
            let is_answer = |(_, spot): &(Key, Spot)| {
                matches!(spot, Spot::Approve | Spot::ApproveAll | Spot::Deny)
            };
            let after = user.current().filter(is_answer);
            assert!(after.is_none() || after == before, "{before:?} {after:?}");
        }
        12 if user.chat.borrow().is_live() => user.change(|chat| talk.publish(chat, random)),
        13 if user.chat.borrow().is_live() => {
            let lines = [1, 3, 60][random.below(3)];
            let command: Vec<String> = (0..lines).map(|line| format!("echo {line}")).collect();
            user.change(|chat| talk.ask(chat, &command.join("\n")));
        }
        14 if user.chat.borrow().is_live() => user.change(|chat| talk.finish_large(chat)),
        15..18 => user.scroll(random.below(1_200) as f32 - 600.0),
        18..20 => {
            let place = place(random);
            user.click(place);
        }
        20 => {
            let (from, to) = (place(random), place(random));
            user.drag(from, to);
        }
        21..25 => {
            let name = [
                "Approve",
                "ApproveAll",
                "Deny",
                "Resume",
                "Load",
                "LoadOlder",
                "Toggle",
                "Toggle",
                "image 0",
                "1 more",
                "recording 0",
                "track 1",
                "end",
            ];
            let name = name[random.below(name.len())];
            if user.button(name).is_some() {
                user.press(name);
            }
        }
        25..29 => {
            const KEYS: [&str; 18] = [
                "tab",
                "tab",
                "shift-tab",
                "enter",
                "enter",
                "space",
                "up",
                "down",
                "left",
                "right",
                "pageup",
                "pagedown",
                "home",
                "end",
                "alt-up",
                "alt-down",
                "escape",
                "ctrl-a",
            ];
            user.keys(KEYS[random.below(KEYS.len())]);
        }
        29..31 => user.press_key(random.below(2) == 0),
        31..35 => return [10, 100, 500, 1_000][random.below(4)],
        35 => {
            let sizes = [
                (800.0, 600.0),
                (300.0, 200.0),
                (1_400.0, 900.0),
                (40.0, 30.0),
            ];
            let (width, height) = sizes[random.below(sizes.len())];
            user.cx.simulate_resize(size(px(width), px(height)));
        }
        36 => {
            let change = random.below(3);
            user.around(|frame| match change {
                0 => frame.is_hidden = !frame.is_hidden,
                1 => frame.is_covered = !frame.is_covered,
                _ => frame.left = px(if frame.left == px(0.0) { 30.0 } else { 0.0 }),
            });
        }
        37 => {
            let is_active = random.below(2) == 0;
            match is_active {
                true => user.cx.update(|window, _| window.activate_window()),
                false => user.cx.deactivate_window(),
            }
        }
        38 => {
            let (dark, scale) = (random.below(2) == 0, [1.0, 1.25, 1.6, 2.0][random.below(4)]);
            let mode = if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            };
            user.cx
                .update(|window, cx| Theme::change(mode, Some(window), cx));
            user.cx.simulate_scale_factor_change(scale);
        }
        39 | 40 => {
            let device = [None, Some("server"), Some("laptop")][random.below(3)];
            user.update(|transcript, cx| transcript.set_device(device.map(Into::into), cx));
        }
        41 => {
            let is_view_only = random.below(2) == 0;
            user.update(|transcript, cx| transcript.set_view_only(is_view_only, cx));
            let offers_all = random.below(2) == 0;
            user.update(|transcript, cx| transcript.set_offers_all(offers_all, cx));
        }
        42 | 43 => {
            let painter = |version| {
                let extension = "charts".to_owned();
                ("csv".to_owned(), Painter { extension, version })
            };
            let painters = match random.below(4) {
                0 => None,
                1 => Some(Painters::new()),
                version => Some(Painters::from([painter(version as u32)])),
            };
            user.update(|transcript, cx| transcript.set_painters(painters, cx));
        }
        45..49 => {
            const TEXTS: [&str; 8] = ["line", "e", "ls", "echo 5", "text", "way", "zz", ""];
            let text = TEXTS[random.below(TEXTS.len())];
            match random.below(4) {
                0 => user.again(text, random.below(2) == 0),
                // As if it's in a field, and the user has pressed the keys for that.
                1 => user.update(|transcript, cx| {
                    transcript.find_from_here();
                    transcript.find_selected(cx);
                }),
                _ => user.look_for(text),
            }
        }
        49..51 => user.next(random.below(2) == 0),
        51 if random.below(2) == 0 => user.end(),
        44 => {
            // The host would refuse answers to what isn't up to date, but nobody plays it here.
            let is_decided = {
                let chat = user.chat.borrow();
                !chat.is_live() && !Talk::has_failed(&chat)
            };
            if is_decided {
                user.open_again(1 + random.below(3));
            }
        }
        _ => {
            let focus = user.cx.update(|_, cx| user.transcript.focus_handle(cx));
            user.cx.update(|window, cx| window.focus(&focus, cx));
        }
    }
    user.cx.run_until_parked();
    0
}

/// The steps of somebody who really wants to answer a question, but isn't always patient enough.
/// Something else can happen between them. Returns how long to wait after that.
fn answer(user: &mut User, random: &mut Random, step: usize) -> u64 {
    match step {
        0 => {
            let height = [600.0, 300.0][random.below(2)];
            user.cx.simulate_resize(size(px(800.0), px(height)));
            user.around(|frame| (frame.is_hidden, frame.is_covered) = (false, false));
            let focus = user.cx.update(|_, cx| user.transcript.focus_handle(cx));
            user.cx.update(|window, cx| {
                window.activate_window();
                window.focus(&focus, cx);
            });
            user.keys("end");
            // Some questions need more space than there is.
            if random.below(2) == 0 {
                user.keys("pageup");
                user.keys("end");
            }
        }
        1 => return [500, 1_300, 1_300][random.below(3)],
        _ => {
            let name = ["Approve", "ApproveAll", "Deny"][random.below(3)];
            match random.below(3) {
                0 => user.press_key(name != "Deny"),
                1 => {
                    user.keys(["tab enter", "tab tab enter", "tab tab tab enter"][random.below(3)])
                }
                _ if user.button(name).is_some() => user.press(name),
                _ => {}
            }
        }
    }
    user.cx.run_until_parked();
    0
}

/// What the app and the host do with what the user wants. Returns how many answers there were.
fn follow(
    user: &mut User,
    talk: &mut Talk,
    random: &mut Random,
    witness: &RefCell<Witness>,
) -> usize {
    let mut answers = 0;
    for want in user.wants() {
        if let Want::Approve { call, .. }
        | Want::ApproveAll { call, .. }
        | Want::Deny { call, .. } = &want
        {
            assert!(witness.borrow().agrees(user, call), "{want:?}");
            answers += 1;
        }
        let fails = random.below(4) == 0;
        if fails && !matches!(want, Want::Open(_) | Want::Look(_) | Want::SignIn) {
            user.update(|transcript, cx| transcript.failed(&want, "Lost".into(), cx));
            continue;
        }
        match want {
            Want::Approve { call, .. } | Want::ApproveAll { call, .. } => {
                user.change(|chat| talk.answer(chat, &call, true));
            }
            Want::Deny { call, .. } => user.change(|chat| talk.answer(chat, &call, false)),
            Want::Stop { .. } => user.change(|chat| chat.stop(10)),
            Want::Resume { .. } => user.change(|chat| {
                assert!(Talk::has_failed(chat));
                chat.resume();
            }),
            Want::LoadOlder { .. } => user.change(|chat| chat.load_older(3)),
            Want::Read(read) => {
                let result = ResourceReadResult {
                    data: match read.uri.split('/').nth(1) {
                        Some("view") => json!({ "view": any_view(random) }).to_string(),
                        Some("list") => any_list(random).to_string(),
                        _ => "line\n".repeat(1 + random.below(300)),
                    },
                    encoding: ContentEncoding::Utf8,
                    content_type: None,
                    size: None,
                };
                user.update(|transcript, cx| transcript.loaded(&read, Ok(result), cx));
            }
            Want::ReadForSearch(read) => {
                let result = ResourceReadResult {
                    data: "line\n".repeat(1 + random.below(300)),
                    encoding: ContentEncoding::Utf8,
                    content_type: None,
                    size: None,
                };
                user.update(|transcript, cx| transcript.read_for_search(&read, Ok(result), cx));
            }
            Want::Image(order) => {
                let result = match random.below(3) {
                    0 => images::damaged(),
                    _ => images::content(1 + random.below(90) as u32, 30),
                };
                user.update(|transcript, cx| transcript.image_loaded(&order, Ok(result), cx));
            }
            Want::Draw(order) => {
                let tree = (random.below(4) > 0).then(|| any_view(random).to_string());
                user.update(|transcript, cx| transcript.drawn(&order, tree, cx));
            }
            Want::Look(look) => assert!(look.at < look.images.len(), "{look:?}"),
            Want::Play { recording, from } => {
                let length = Duration::from_secs(20);
                assert!(from <= length, "{recording:?} {from:?}");
                user.update(|transcript, cx| {
                    let since = cx.background_executor().now();
                    let state = match random.below(4) {
                        0 => State::Coming {
                            at: from,
                            is_slow: random.below(2) == 0,
                        },
                        1 => State::Said {
                            words: "This is why. ".repeat(1 + random.below(30)),
                            is_problem: true,
                        },
                        _ => State::Plays { at: from, since },
                    };
                    let heard = Heard {
                        source: recording.source,
                        state,
                        length: (random.below(2) == 0).then_some(length),
                    };
                    transcript.set_heard(Some(heard), cx);
                });
            }
            Want::Pause => user.update(|transcript, cx| {
                let now = cx.background_executor().now();
                let heard = transcript.heard.clone().filter(|_| random.below(3) > 0);
                let heard = heard.map(|heard| Heard {
                    state: State::Paused(heard.at(now)),
                    ..heard
                });
                transcript.set_heard(heard, cx);
            }),
            Want::Undo(order) => {
                let text = "Somebody has changed `a.rs` since.".to_owned();
                let answer = match random.below(3) {
                    0 => Undid::Asks { text },
                    1 => Undid::Stopped { text, lines: None },
                    _ => Undid::Done { text, list: None },
                };
                let new = Summary {
                    list: format!("x:/list/{}?{}", random.below(3), random.below(9)),
                    ..outcome::summary("1 file changed", "a part of `a.rs` was taken back")
                };
                user.change(|chat| _ = new.put_into(&mut chat.state));
                user.update(|transcript, cx| transcript.undone(&order, Ok(answer), cx));
            }
            Want::Open(_) | Want::SignIn => {}
        }
    }
    answers
}

fn check(user: &mut User) {
    // Without a picture, nothing has a place.
    if user.cx.update(|_, cx| user.frame.read(cx).is_hidden) {
        return;
    }
    let transcript = user.transcript.clone();
    let position = user.cx.update(|_, cx| {
        let transcript = transcript.read(cx);
        let rows = transcript.document.rows();
        let placed = transcript.scroll.placed();
        for pair in placed.windows(2) {
            assert_eq!(pair[0].index + 1, pair[1].index);
            assert!((pair[0].bottom() - pair[1].top).abs() < 0.01, "{pair:?}");
        }
        assert_eq!(placed.is_empty(), rows.is_empty());
        let is_older = |row: usize| matches!(&*rows[row].content, Content::Older(_));
        let position = transcript.position();
        let has_place = rows.len() > 1 || !rows.is_empty() && !is_older(0);
        assert!(position.is_some() || transcript.scroll.is_following() || !has_place);
        // The row that stands for older turns isn't a place.
        let is_place = placed.first().is_some_and(|row| !is_older(row.index));
        position.filter(|_| is_place && !transcript.is_going())
    });
    // Going to where it is changes nothing.
    if let Some(position) = position {
        let before = top(user).unwrap();
        user.update(|transcript, cx| transcript.go_to(position, cx));
        let after = top(user).unwrap();
        assert_eq!(before.0, after.0);
        assert!((before.1 - after.1).abs() < 1.0, "{before:?} {after:?}");
    }
}

/// `SEEDS` can be the number of different runs, and `SEED` a single one that has failed.
#[gpui::test]
fn anything_can_happen_at_any_time(cx: &mut TestAppContext) {
    let number = |name: &str| {
        let number = std::env::var(name).ok()?;
        Some(number.parse::<u64>().unwrap())
    };
    let seeds = match number("SEED") {
        Some(seed) => seed..=seed,
        None => 1..=number("SEEDS").unwrap_or(2),
    };
    let mut answers = 0;
    for seed in seeds {
        println!("seed {seed}");
        let mut random = Random(seed * 1_000_003);
        let mut user = User::new(cx, |chat| chat.prompt("Go"));
        let mut talk = Talk::default();
        let witness = Witness::watch(&mut user);
        let look = |user: &mut User| {
            let frame = user.frame.clone();
            user.cx
                .update(|window, cx| witness.borrow_mut().look(&frame, window, cx));
        };
        let mut next = None;
        for step in 0..200 {
            println!("step {step}");
            look(&mut user);
            let is_asked = user.cx.update(|_, cx| {
                let document = &user.transcript.read(cx).document;
                document.question().is_some()
            });
            if next.is_none() && is_asked && random.below(4) == 0 {
                next = Some(0);
            }
            let pause = match next {
                Some(step) if random.below(4) > 0 => {
                    next = (step < 2).then_some(step + 1);
                    answer(&mut user, &mut random, step)
                }
                _ => act(&mut user, &mut talk, &mut random),
            };
            answers += follow(&mut user, &mut talk, &mut random, &witness);
            for _ in 0..pause / 20 {
                user.wait(20);
                look(&mut user);
            }
            check(&mut user);
        }
        // Whatever has happened, it's up to date in the end.
        user.wait(10_000);
        assert!(!user.is_behind());
    }
    println!("answers {answers}");
    assert!(answers > 0 || number("SEED").is_some());
}
