//! Recordings on the screen: what a click and a key do, and how one shows where it is.

use super::*;
use crate::recording::{Heard, Recording, Source, State};

const LENGTH: Duration = Duration::from_secs(20);

fn seconds(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

/// A conversation with two recordings in an answer.
fn hear(cx: &mut TestAppContext) -> User<'_> {
    User::new(cx, |chat| {
        chat.prompt("Make two sounds");
        chat.say("Above\n![One](one.ogg)\n![Two](two.ogg)\nBelow");
        chat.find_recording("one.ogg", "x:/one", Some(20_000));
        chat.find_recording("two.ogg", "x:/two", Some(20_000));
        chat.end(10);
    })
}

/// What the user wants to hear, and from where.
#[track_caller]
fn play(user: &mut User) -> (Recording, Duration) {
    match &user.wants()[..] {
        [Want::Play { recording, from }] => (recording.clone(), *from),
        wants => panic!("{wants:?}"),
    }
}

fn say(user: &mut User, source: &Source, state: impl FnOnce(std::time::Instant) -> State) {
    user.update(|transcript, cx| {
        let state = state(cx.background_executor().now());
        let heard = Heard {
            source: source.clone(),
            state,
            length: None,
        };
        transcript.set_heard(Some(heard), cx);
    });
}

#[gpui::test]
fn one_click_plays_and_one_pauses(cx: &mut TestAppContext) {
    let mut user = hear(cx);
    // Nobody loads it before that.
    assert_eq!(user.wants(), []);
    let place = user.button("recording 0");
    user.press("Play 0");
    let (one, from) = play(&mut user);
    assert_eq!((&*one.name, from), ("One", Duration::ZERO));
    assert_eq!(user.selected(), None);

    say(&mut user, &one.source, |_| State::Coming {
        at: Duration::ZERO,
        is_slow: false,
    });
    assert!(user.button("Play 1").is_some());
    user.press("Pause 0");
    assert_eq!(user.wants(), [Want::Pause]);

    say(&mut user, &one.source, |since| State::Plays {
        at: Duration::ZERO,
        since,
    });
    // Nothing moves while it plays.
    user.wait(4_000);
    assert_eq!(user.button("recording 0"), place);
    user.press("Pause 0");
    assert_eq!(user.wants(), [Want::Pause]);
    // Another one begins at its start.
    user.press("Play 1");
    let (two, from) = play(&mut user);
    assert_eq!((&*two.name, from), ("Two", Duration::ZERO));

    say(&mut user, &one.source, |_| State::Paused(seconds(4)));
    user.press("Play 0");
    assert_eq!(play(&mut user), (one, seconds(4)));

    user.update(|transcript, cx| transcript.set_heard(None, cx));
    user.press("Play 0");
    assert_eq!(play(&mut user).1, Duration::ZERO);
}

#[gpui::test]
fn a_click_on_the_track_goes_there(cx: &mut TestAppContext) {
    let mut user = hear(cx);
    // Before it has started, a click anywhere starts it at its start.
    assert!(user.button("track 1").is_none());
    user.press("recording 1");
    let (two, from) = play(&mut user);
    assert_eq!((&*two.name, from), ("Two", Duration::ZERO));
    say(&mut user, &two.source, |_| State::Paused(seconds(3)));
    let track = user.button("track 1").unwrap();
    for (share, expected) in [(0.0, 0.0), (0.25, 5.0), (0.5, 10.0), (0.9999, 20.0)] {
        user.click(point(
            track.left() + track.size.width * share,
            track.center().y,
        ));
        let (two, from) = play(&mut user);
        assert_eq!(two.name, "Two");
        let is_there = (from.as_secs_f32() - expected).abs() < 0.1 && from <= LENGTH;
        assert!(is_there, "{share}: {from:?}");
        // It's the same while that one plays, and when it waits.
        say(&mut user, &two.source, |since| match expected > 5.0 {
            true => State::Plays { at: from, since },
            false => State::Paused(from),
        });
        assert_eq!(user.button("track 1"), Some(track));
    }
}

#[gpui::test]
fn everything_works_with_the_keyboard(cx: &mut TestAppContext) {
    let mut user = hear(cx);
    user.keys("home tab");
    user.wait(100);
    assert_eq!(
        user.current().map(|(_, spot)| spot),
        Some(Spot::Recording(0))
    );
    // Before it has started, there's nowhere to go.
    user.keys("right left");
    assert_eq!(user.wants(), []);
    user.keys("space");
    let (one, _) = play(&mut user);
    let plays = |at: u64| {
        move |since| State::Plays {
            at: seconds(at),
            since,
        }
    };
    say(&mut user, &one.source, plays(0));
    // Before that, the next press could be the same one. Nobody lets go of a key here.
    user.wait(3_000);
    for (key, expected) in [("right", 8), ("left", 0)] {
        user.keys(key);
        assert_eq!(play(&mut user), (one.clone(), seconds(expected)), "{key}");
    }
    say(&mut user, &one.source, plays(18));
    user.keys("right");
    assert_eq!(play(&mut user).1, LENGTH);
    // Whoever holds the key down doesn't want to hear it stutter.
    user.keys("space space space");
    assert_eq!(user.wants(), [Want::Pause]);
    // It's another one, so these keys aren't about the one that plays.
    user.keys("tab right");
    assert_eq!(
        user.current().map(|(_, spot)| spot),
        Some(Spot::Recording(1))
    );
    assert_eq!(user.wants(), []);
}

/// It's the same as with a picture that isn't there: the words say why, and the next click tries it again.
#[gpui::test]
fn it_says_why_nobody_hears_it(cx: &mut TestAppContext) {
    let mut user = hear(cx);
    user.press("Play 0");
    let (one, _) = play(&mut user);
    let place = user.button("recording 0").unwrap();
    let below = user.place("Below");
    let words = "This computer has nothing to hear it with. ".repeat(5);
    say(&mut user, &one.source, |_| State::Said {
        words,
        is_problem: true,
    });
    // There's space for all of it.
    let with_words = user.button("recording 0").unwrap();
    assert!(with_words.size.height > place.size.height * 1.5);
    let space = with_words.size.height - place.size.height;
    assert_eq!(user.place("Below").y - below.y, space);
    assert!(user.button("track 0").is_none());
    user.press("Play 0");
    assert_eq!(play(&mut user).1, Duration::ZERO);
    user.update(|transcript, cx| transcript.set_heard(None, cx));
    assert_eq!(user.button("recording 0"), Some(place));
    assert_eq!(user.place("Below"), below);
}

#[gpui::test]
fn only_one_that_plays_needs_new_pictures(cx: &mut TestAppContext) {
    let mut user = hear(cx);
    assert_eq!(user.count_pictures(3), 0);
    user.press("Play 0");
    let (one, _) = play(&mut user);
    say(&mut user, &one.source, |since| State::Plays {
        at: Duration::ZERO,
        since,
    });
    // The track has about a pixel for each of them.
    assert_eq!(user.count_pictures(3), 60);
    say(&mut user, &one.source, |_| State::Paused(seconds(3)));
    assert_eq!(user.count_pictures(3), 0);

    // Whoever goes to another conversation pauses it, too. Nobody draws this one then.
    say(&mut user, &one.source, |since| State::Plays {
        at: seconds(3),
        since,
    });
    let goes_on = |user: &mut User| {
        let transcript = user.transcript.clone();
        user.cx.update(|_, cx| transcript.read(cx).step.is_some())
    };
    assert!(goes_on(&mut user));
    user.around(|frame| frame.is_hidden = true);
    say(&mut user, &one.source, |_| State::Paused(seconds(4)));
    assert!(!goes_on(&mut user));
}

/// The window can be narrow and the text large.
#[gpui::test]
fn nothing_sticks_out_of_a_narrow_line(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Make a sound");
        chat.say("![The end of the second level](end.ogg)");
        chat.find_recording("end.ogg", "x:/end", Some(3_756_000));
        chat.end(10);
    });
    user.press("Play 0");
    let (end, _) = play(&mut user);
    for is_slow in [false, true] {
        let at = seconds(97);
        say(&mut user, &end.source, |_| match is_slow {
            true => State::Coming { at, is_slow },
            false => State::Paused(at),
        });
        let button = if is_slow { "Pause 0" } else { "Play 0" };
        for text in [14.0, 19.0] {
            let change = |_: &mut Window, cx: &mut App| Theme::global_mut(cx).font_size = px(text);
            user.cx.update(change);
            for width in [800.0, 360.0, 240.0] {
                user.cx.simulate_resize(size(px(width), px(600.0)));
                user.wait(20);
                let parts = ["recording 0", button, "track 0", "time 0"];
                let [line, button, track, time] = parts.map(|part| user.button(part).unwrap());
                let is_right = button.right() < track.left()
                    && track.size.width >= px(text * 2.0)
                    && track.right() < time.left()
                    && time.right() < line.right()
                    && line.right() < px(width);
                assert!(is_right, "{text} {width}: {line:?} {track:?} {time:?}");
            }
        }
    }
}

/// While the agent works, others can come, and only the newest ones are there.
#[gpui::test]
fn a_key_never_starts_another_one_by_accident(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Compare them");
        for number in 0..3 {
            chat.hear(&format!("{number}.ogg"), &format!("x:/{number}"));
        }
    });
    user.keys("home tab tab");
    user.wait(100);
    let spot = |user: &mut User| user.current().map(|(_, spot)| spot);
    assert_eq!(spot(&mut user), Some(Spot::Recording(0)));
    user.keys("space");
    let (first, _) = play(&mut user);
    assert_eq!(first.name, "0.ogg");
    say(&mut user, &first.source, |since| State::Plays {
        at: Duration::ZERO,
        since,
    });
    user.change(|chat| _ = chat.hear("3.ogg", "x:/3"));
    assert_eq!(spot(&mut user), Some(Spot::Toggle));
    user.keys("space");
    assert_eq!(user.wants(), []);
    // It's in a row of its own now, and can be paused there.
    user.keys("tab");
    user.press("Pause 0");
    assert_eq!(user.wants(), [Want::Pause]);
}

/// In a closed group of steps, only the newest ones are there.
#[gpui::test]
fn the_others_are_one_click_away(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Compare them");
        for number in 0..5 {
            chat.hear(&format!("{number}.ogg"), &format!("x:/{number}"));
        }
        chat.say("Below");
        chat.end(10);
    });
    assert!(user.button("recording 1").is_none() && user.button("recording 2").is_some());
    user.press("Play 4");
    assert_eq!(play(&mut user).0.name, "4.ogg");
    user.press("Toggle");
    // Now, each of them is in a row of its own.
    user.press("Play 0");
    assert_eq!(play(&mut user).0.name, "4.ogg");
    let rows = user.transcript.clone();
    let rows = user.cx.update(|_, cx| {
        let rows = rows.read(cx).document.rows().iter();
        rows.filter(|row| !row.content.recordings().is_empty())
            .count()
    });
    assert_eq!(rows, 5);
}
