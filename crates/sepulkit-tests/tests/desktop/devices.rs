//! The window of a laptop, with the sessions of a server in it.

use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

use ahp_types::state::{SessionStatus, SessionSummary};
use gpui_kit::{App, test::TestWindowExt as _};
use sepulkit_desktop::{
    folder::Folder,
    host::Host,
    link::Connection,
    sessions::State,
    store::Saved,
    view::{frame::Frame, pane::Pane},
};
use sepulkit_editor::Outgoing;
use sepulkit_link::{
    client::{NOT_WELCOME, Target},
    devices::{
        CHANGE_DEVICE, ChangeDevice, DEVICES, PAIR, PairingCode, REMOVE_DEVICE, RemoveDevice,
        Rights, StartPairing,
    },
    extension::READ_IMAGE,
    remote::{
        key::DeviceKey,
        known::Known,
        pairing,
        reach::{Way, knock},
    },
};
use sepulkit_tests::{
    Flavour,
    script::{call, prompt, say},
};
use serde_json::{Value, json};
use tokio::runtime;

use crate::{
    driver::{Driver, Part, Test, play as play_with},
    pair::{self, Pair, Weather, introduce},
    pictures, published,
    rig::{Follower, Rig, calls, eventually, options},
    tests::{
        asked, beside_the_text, change_first_line, draft, install, into_the_text, is_called, marks,
        project, send, start, state_of, tell_the_rig, until_told,
    },
};

pub const ALL: &[Test] = &[
    ("sessions_of_another_device_are_in_the_list", || {
        with_server(Rights::Full, async |pair| {
            let mut owner = pair.server.client().await;
            make_session(&mut owner, &pair.server, "Made there").await;
            pair.server.file("only-there.txt", "");
            let page = pictures::window(3, 1_200, 800);
            fs::write(pair.server.project().join("page.png"), page).unwrap();
            let part = Part::start(&pair.laptop, "devices/there");
            pair.laptop.wait_for_file("works");
            assert!(pair.server.ledger().contains_key("mark"));
            assert!(pair.laptop.ledger().is_empty());
            // The image came in the size in which it was shown.
            let log = pair.laptop.place.logs().join("desktop.log");
            assert!(fs::read_to_string(log).unwrap().contains(READ_IMAGE));
            pair.line.set(Weather::Gone);
            pair.laptop.wait_for_file("waits");
            assert!(!pair.server.ledger().contains_key("later"));
            pair.line.set(Weather::Fine);
            part.finish();
            assert_eq!(pair.server.ledger()["later"], (1, 1));

            pair.line.set(Weather::Gone);
            let part = Part::start(&pair.laptop, "devices/away");
            pair.laptop.wait_for_file("alone");
            pair.line.set(Weather::Fine);
            part.finish();
        });
    }),
    ("prompts_wait_for_a_device", || {
        with_server(Rights::Full, async |pair| {
            let mut owner = pair.server.client().await;
            make_session(&mut owner, &pair.server, "Made there").await;
            let part = Part::start(&pair.laptop, "devices/write");
            pair.laptop.wait_for_file("open");
            pair.line.set(Weather::Gone);
            pair.laptop.wait_for_file("written");
            let is_last = |it: &Saved| it.draft.prompt().plain_text() == "And then";
            pair.laptop.wait_for_draft(is_last);
            part.kill();
            let part = Part::start(&pair.laptop, "devices/arrive");
            pair.laptop.wait_for_file("shown");
            pair.line.set(Weather::Fine);
            part.finish();
        });
    }),
    ("new_sessions_start_on_another_device", || {
        in_the_background(async || {
            let pair = pair_with_home().await;
            let part = Part::start(&pair.laptop, "devices/begin");
            pair.laptop.wait_for_file("done");
            assert!(pair.server.ledger().contains_key("mark"));
            pair.line.set(Weather::Gone);
            pair.laptop.wait_for_file("sent");
            pair.laptop.wait_for_draft(|it| {
                let is_last = |it: &Outgoing| it.prompt.plain_text().starts_with("Begin later");
                it.start.is_some() && it.draft.sent().iter().any(is_last)
            });
            part.kill();
            let part = Part::start(&pair.laptop, "devices/begun");
            pair.laptop.wait_for_file("shown");
            pair.line.set(Weather::Fine);
            pair.laptop.wait_for_file("arrived");
            let home = pair.server.project().with_file_name("home");
            fs::create_dir(home.join("work/website/src")).unwrap();
            for (before, after) in [("arrived", "elsewhere"), ("again", "without")] {
                pair.laptop.wait_for_file(before);
                pair.line.set(Weather::Gone);
                pair.laptop.wait_for_file(after);
                pair.line.set(Weather::Fine);
            }
            part.finish();
            assert_eq!(pair.server.ledger()["later"], (1, 1));
            assert!(pair.laptop.ledger().is_empty());
        });
    }),
    ("a_device_that_comes_late_shows_its_own_folders", || {
        in_the_background(async || {
            let pair = pair_with_home().await;
            pair.line.set(Weather::Gone);
            let home = pair.laptop.project().with_file_name("home");
            fs::create_dir_all(home.join("only-here")).unwrap();
            let variables = ["USERPROFILE", "HOME"].map(|name| (name, home.as_os_str()));
            let part = Part::start_with(&pair.laptop, "devices/late", &variables);
            pair.laptop.wait_for_file("waits");
            pair.line.set(Weather::Fine);
            part.finish();
        });
    }),
    ("trust_only_waits_with_a_prompt", || {
        in_the_background(async || {
            let pair = pair_with_home().await;
            let part = Part::start(&pair.laptop, "devices/trust");
            for (before, after) in [("asked", "left"), ("asked-again", "sent")] {
                pair.laptop.wait_for_file(before);
                pair.line.set(Weather::Gone);
                pair.laptop.wait_for_file(after);
                pair.line.set(Weather::Fine);
            }
            part.finish();
        });
    }),
    ("full_control_does_not_wait_for_a_device", || {
        with_server(Rights::Full, async |pair| {
            let address = &pair.line.address;
            introduce(&pair.server, address, &Rig::new(), Rights::ViewOnly).await;
            let part = Part::start(&pair.laptop, "devices/rights");
            pair.laptop.wait_for_file("there");
            // Nobody in the window knows yet that nothing gets through any more.
            pair.line.forget();
            pair.line.set(Weather::Gone);
            pair.laptop.tell("gone");
            pair.laptop.wait_for_file("heard");
            pair.line.set(Weather::Fine);
            part.finish();
        });
    }),
    ("a_prompt_takes_its_file_along", || {
        in_the_background(async || {
            let pair = pair_with_home().await;
            Part::start(&pair.laptop, "devices/along").finish();
        });
    }),
    ("a_session_there_gets_another_folder", || {
        in_the_background(async || {
            let (server, line) = pair::server().await;
            server.start_host();
            let mut owner = server.client().await;
            make_session(&mut owner, &server, "Made there").await;
            drop(owner);
            server.kill_host();
            let folder = server.project();
            let other = folder.with_file_name("other");
            fs::create_dir(&other).unwrap();
            fs::rename(&folder, other.join("moved")).unwrap();
            server.start_host();
            let pair = Pair::between(server, line, Rights::Full).await;
            pair.laptop.start_host();
            Part::start(&pair.laptop, "devices/move").finish();
        });
    }),
    ("whoever_only_watches_changes_nothing", || {
        with_server(Rights::ViewOnly, async |pair| {
            let mut owner = pair.server.client().await;
            make_session(&mut owner, &pair.server, "Watch me").await;
            let part = Part::start(&pair.laptop, "devices/watch");
            pair.laptop.wait_for_file("watched");
            let [session] = &owner.list().await[..] else {
                panic!("there's no session any more, or another one");
            };
            assert_eq!(session.title, "Watch me");
            let status = SessionStatus(session.status);
            assert!(!status.contains(SessionStatus::IsRead), "{status:?}");
            assert!(!status.contains(SessionStatus::IsArchived), "{status:?}");

            // From now on, the user may do more there, so the host hears what they've seen.
            let params = ChangeDevice {
                channel: DEVICES.into(),
                device: pair.laptop_id(),
                name: None,
                rights: Some(Rights::Full),
            };
            let changed = owner.client.request::<Value>(CHANGE_DEVICE, params);
            changed.await.unwrap();
            eventually("a session that isn't new any more", || async {
                let status = SessionStatus(owner.list().await[0].status);
                status.contains(SessionStatus::IsRead).then_some(())
            })
            .await;
            pair.laptop.tell("heard");
            part.finish();
        });
    }),
    ("devices_are_paired_in_the_window", || {
        in_the_background(async || {
            let (server, line) = pair::server().await;
            server.start_host();
            let mut owner = server.client().await;
            make_session(&mut owner, &server, "Made there").await;
            let code = make_code(&owner).await;
            // The laptop also has something to offer, but nobody outside of this computer sees it.
            let laptop = Rig::new();
            #[cfg(windows)]
            crate::lists::add_launcher(&laptop.place.folder);
            let way = pair::only_way_to(&laptop, json!({})).await;
            laptop.start_host();
            let shown = format!("{}\n{code}", line.address);
            fs::write(laptop.marks().join("server.txt"), shown).unwrap();
            let part = Part::start(&laptop, "devices/pair");

            laptop.wait_for_file("shown");
            let code = fs::read_to_string(laptop.marks().join("laptop.txt")).unwrap();
            let phone = Rig::new();
            let folder = &phone.place.folder;
            let addresses = std::slice::from_ref(&way.address);
            let code = code.parse().unwrap();
            let laptop_there = pairing::pair(folder, addresses, &code, "phone").await;
            let laptop_there = laptop_there.unwrap();
            let me = DeviceKey::load(folder).unwrap();
            let key = laptop_there.key;
            laptop.wait_for_file("let-in");
            assert!(knock(&way.address, &me, key).await.is_ok());

            // What the phone starts here ends when it's locked out.
            let there = Way {
                folder: folder.clone(),
                device: laptop_there.id(),
            };
            let mut from_phone = Follower::connect(options(Target::There(there))).await;
            let talk = from_phone.new_session(&laptop).await;
            laptop.hold("phone");
            let run = call("run", json!({ "id": "phone" }));
            let first = prompt("From the phone", &[run, say("Done")]);
            from_phone.prompt(&talk, "a", &first).await.unwrap();
            laptop.command("phone").await;
            from_phone.prompt(&talk, "b", "And then?").await.unwrap();
            laptop.tell("works");
            laptop.wait_for_file("locked");
            let mut stream = knock(&way.address, &me, key).await.unwrap();
            let end = tokio::io::AsyncReadExt::read_u8(&mut stream).await;
            assert!(end.is_err(), "it's locked out");
            part.finish();
        });
    }),
    ("whoever_is_locked_out_can_pair_again", || {
        with_server(Rights::Full, async |pair| {
            let mut owner = pair.server.client().await;
            make_session(&mut owner, &pair.server, "Made there").await;
            let part = Part::start(&pair.laptop, "devices/again");
            pair.laptop.wait_for_file("open");
            let params = RemoveDevice {
                channel: DEVICES.into(),
                device: pair.laptop_id(),
            };
            let done = owner.client.request::<Value>(REMOVE_DEVICE, params);
            done.await.unwrap();
            pair.laptop.wait_for_file("waits");
            let code = make_code(&owner).await;
            fs::write(pair.laptop.marks().join("server.txt"), code).unwrap();
            part.finish();
        });
    }),
    ("another_device_changes_to_the_latest_release", || {
        in_the_background(async || {
            let (server, line, releases) = published::server().await;
            releases.publish(&server, "0.2.0");
            releases.hold(true);
            let pair = Pair::between(server, line, Rights::Full).await;
            pair.laptop.start_host();
            let part = Part::start(&pair.laptop, "devices/update");
            pair.laptop.wait_for_file("asked");
            releases.hold(false);
            pair.laptop.wait_for_file("changed");
            releases.publish_with(&pair.server, "0.3.0", Flavour::FailsItsCheck);
            pair.laptop.tell("published");
            part.finish();
        });
    }),
    ("a_device_comes_and_goes", || {
        in_the_background(async || {
            let (server, line) = pair::server().await;
            server.start_host();
            let mut owner = server.client().await;
            make_session(&mut owner, &server, "Made there").await;
            let laptop = Rig::with_host();
            let part = Part::start(&laptop, "devices/new");
            laptop.wait_for_file("alone");
            let id = introduce(&server, &line.address, &laptop, Rights::Full).await;
            laptop.wait_for_file("paired");
            let known = Known::new(&laptop.place.folder);
            known.rename(&id, "attic").unwrap();
            laptop.wait_for_file("renamed");
            line.set(Weather::Gone);
            laptop.wait_for_file("waits");
            known.forget(&id).unwrap();
            part.finish();
        });
    }),
];

/// Plays the part with this name.
pub fn play(part: &str) {
    match part {
        "devices/there" => play_with(work_there),
        "devices/away" => play_with(start_without_it),
        "devices/write" => play_with(write_without_it),
        "devices/arrive" => play_with(see_them_arrive),
        "devices/begin" => play_with(begin_there),
        "devices/along" => play_with(take_along),
        "devices/late" => play_with(look_before_it_answers),
        "devices/trust" => play_with(trust_without_it),
        "devices/rights" => play_with(give_rights),
        "devices/begun" => play_with(see_it_begin),
        "devices/move" => play_with(choose_another_folder),
        "devices/watch" => play_with(only_watch),
        "devices/pair" => play_with(pair_by_hand),
        "devices/again" => play_with(pair_again),
        "devices/update" => play_with(update_it),
        "devices/new" => play_with(pair_and_forget),
        "devices/remember" => play_with(remember),
        _ => panic!("nobody knows the part {part}"),
    }
}

/// The network between the devices goes on while the test waits for something.
pub fn in_the_background(work: impl AsyncFnOnce()) {
    let runtime = runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build();
    runtime.unwrap().block_on(work());
}

pub fn with_server(rights: Rights, work: impl AsyncFnOnce(&Pair)) {
    in_the_background(async || {
        let pair = Pair::with_rights(rights).await;
        pair.laptop.start_host();
        work(&pair).await;
    });
}

/// In their home folder on the server, people see `infra`, `notes` and `work/website`.
pub async fn pair_with_home() -> Pair {
    pair_of(Rig::new(), Rig::new()).await
}

pub async fn pair_of(server: Rig, laptop: Rig) -> Pair {
    let line = pair::only_way_to(&server, json!({})).await;
    let home = server.project().with_file_name("home");
    for folder in [".config", "infra", "notes", "work/website"] {
        fs::create_dir_all(home.join(folder)).unwrap();
    }
    start_server(&server);
    let pair = Pair::with_laptop(laptop, server, line, Rights::Full).await;
    // If the user lets somebody in here, too, that's still only for this computer. Otherwise, Windows
    // would ask whoever works here about the network.
    pair::only_way_to(&pair.laptop, json!({})).await;
    pair.laptop.start_host();
    pair
}

/// Starts the host of [`pair_with_home`].
pub fn start_server(server: &Rig) {
    let home = server.project().with_file_name("home");
    let home = home.to_str().unwrap();
    server.start_host_with(&[("USERPROFILE", home), ("HOME", home)]);
}

pub async fn make_session(owner: &mut Follower, rig: &Rig, title: &str) {
    let talk = owner.new_session(rig).await;
    owner.ask(&talk, &prompt(title, &[say("Hello")])).await;
    let is_there = |session: &SessionSummary| session.title == title;
    while !owner.list().await.iter().any(is_there) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Whoever has it gets into this host.
async fn make_code(owner: &Follower) -> String {
    let params = StartPairing {
        channel: DEVICES.into(),
        rights: Rights::Full,
    };
    let code: PairingCode = owner.client.request(PAIR, params).await.unwrap();
    code.code
}

/// The host on the other device.
pub fn server<'a>(frame: &Frame, cx: &'a App) -> Option<&'a Host> {
    let mut hosts = frame.hosts().read(cx).iter();
    hosts.find(|host| host.device.is_some())
}

fn is_there(frame: &Frame, cx: &App) -> bool {
    server(frame, cx).is_some_and(|host| host.is_there(Instant::now()))
}

/// The device that the session in the window is on. `None` if it's on this computer.
pub fn place(pane: &Pane, cx: &App) -> Option<String> {
    pane.host(cx).place().map(str::to_owned)
}

/// Opens the first session that fits to this, as soon as it's in the list.
pub async fn find(app: &mut Driver, words: &str, title: &str) {
    let what = format!("{title} in the list");
    app.until_it(&what, |frame, cx| state_of(frame, title, cx).is_some())
        .await;
    app.press("ctrl-k");
    app.write(words);
    app.press("enter");
    app.until_pane(title, |pane, cx| is_called(pane, title, cx))
        .await;
}

async fn work_there(app: &mut Driver) {
    start(app).await;
    send(app, "Made here", &[say("Hi")]).await;
    app.until_turns(1).await;
    app.until_it("the session of the server", |frame, cx| {
        state_of(frame, "Made there", cx).is_some()
    })
    .await;
    assert!(!app.is_there("device"));
    app.picture("list");
    find(app, "server", "Made there").await;
    app.until_turns(1).await;
    assert_eq!(app.look(place).as_deref(), Some("server"));
    assert!(app.is_there("device"));

    let ask = call("run", json!({ "id": "mark", "ask": true }));
    let answer = say("This is the page there:\n\n![The page](page.png)");
    send(app, "Do it there", &[ask, answer]).await;
    app.until_it("a question", |frame, cx| {
        state_of(frame, "Made there", cx) == Some(State::Asks)
    })
    .await;
    app.until_chat("a question", |chat| {
        let turn = chat.active_turn.as_ref();
        turn.is_some_and(|turn| calls(&turn.response_parts).next().is_some())
    })
    .await;
    app.picture("question");
    app.answer(true).await;
    app.until_turns(2).await;
    app.until_images(1).await;
    app.picture("image");

    // The files are those of the server.
    app.write("@only-th");
    app.until_pane("a file there", |pane, cx| {
        let suggested = pane.editor.read(cx).suggested();
        suggested
            .first()
            .is_some_and(|it| it.label == "only-there.txt")
    })
    .await;
    app.picture("file");
    app.press("escape");
    for _ in 0.."@only-th".len() {
        app.press("backspace");
    }
    app.until_pane("empty prompt", |pane, cx| draft(pane, cx).is_empty())
        .await;

    // A file from here goes along. Both devices are on this computer, so the test can look at it.
    let project = PathBuf::from(project());
    fs::write(project.join("note.txt"), "From the laptop").unwrap();
    app.drop_files(std::slice::from_ref(&project), beside_the_text);
    app.press("enter");
    app.until_pane("folder that comes back", |pane, cx| {
        draft(pane, cx).trim() == "project"
    })
    .await;
    app.picture("a-folder");
    app.press("backspace");
    app.press("backspace");
    app.until_pane("empty prompt", |pane, cx| draft(pane, cx).is_empty())
        .await;
    app.drop_files(&[project.join("note.txt")], into_the_text);
    app.picture("a-file");
    app.press("enter");
    app.until_turns(3).await;
    let text = app.look(|pane, cx| {
        let chat = pane.state(cx).unwrap();
        chat.turns.last().unwrap().message.text.clone()
    });
    let there = text.trim().trim_matches('`');
    assert!(!there.starts_with(&*project.to_string_lossy()), "{text}");
    assert_eq!(fs::read_to_string(there).unwrap(), "From the laptop");

    tell_the_rig("works");
    app.until_it("lost connection", |frame, cx| !is_there(frame, cx))
        .await;
    let later = call("run", json!({ "id": "later" }));
    send(app, "Do it later", &[later, say("Late")]).await;
    app.until_pane("a prompt that waits", |pane, cx| {
        draft(pane, cx).is_empty() && !pane.is_blank(cx)
    })
    .await;
    app.wait(Duration::from_millis(600)).await;
    app.picture("away");
    // Nothing changes there while it's away, so nobody finds that out later.
    app.press("ctrl-shift-a");
    app.press("f2");
    app.wait(Duration::from_millis(100)).await;
    app.picture("refused");

    // Here, everything goes on.
    app.press("ctrl-n");
    app.until_pane("page for a new session", |pane, _| pane.is_new())
        .await;
    app.press("enter");
    app.until_editor().await;
    send(app, "All is well here", &[say("Yes")]).await;
    app.until_turns(1).await;
    assert_eq!(app.look(place), None);
    app.press("ctrl-tab");
    app.until_pane("the session there", |pane, cx| {
        is_called(pane, "Made there", cx)
    })
    .await;
    tell_the_rig("waits");
    app.until_turns(4).await;
    app.until_it("a quiet list", |frame, cx| {
        state_of(frame, "Made there", cx) == Some(State::Quiet)
    })
    .await;
}

/// The app starts, but the server isn't there.
async fn start_without_it(app: &mut Driver) {
    app.until_it("what was there the last time", |frame, cx| {
        state_of(frame, "Made there", cx).is_some()
    })
    .await;
    find(app, "well", "All is well here").await;
    app.until_turns(1).await;
    find(app, "server", "Made there").await;
    app.until_it("lost connection", |frame, cx| !is_there(frame, cx))
        .await;
    app.write("Half a sen");
    app.wait(Duration::from_millis(600)).await;
    app.picture("empty");
    tell_the_rig("alone");
    app.until_turns(4).await;
    assert_eq!(app.look(draft), "Half a sen");
    app.picture("back");
}

async fn write_without_it(app: &mut Driver) {
    app.until_it("the session of the server", |frame, cx| {
        state_of(frame, "Made there", cx).is_some()
    })
    .await;
    find(app, "server", "Made there").await;
    app.until_turns(1).await;
    tell_the_rig("open");
    app.until_it("lost connection", |frame, cx| !is_there(frame, cx))
        .await;
    for title in ["One", "Never mind", "Two"] {
        send(app, title, &[say(title)]).await;
    }
    app.until_pane("empty prompt", |pane, cx| draft(pane, cx).is_empty())
        .await;
    app.wait(Duration::from_millis(600)).await;
    app.press("alt-up");
    app.press("up");
    app.press("delete");
    app.press("up");
    change_first_line(app, "?").await;
    app.write("And then");
    app.picture("written");
    tell_the_rig("written");
    app.wait(Duration::from_secs(60)).await;
}

/// The app has crashed, and the server still isn't there.
async fn see_them_arrive(app: &mut Driver) {
    app.until_pane("the draft", |pane, cx| draft(pane, cx) == "And then")
        .await;
    app.wait(Duration::from_millis(800)).await;
    app.picture("shown");
    assert!(app.is_there(("remove", 1_usize)) && !app.is_there(("remove", 2_usize)));
    tell_the_rig("shown");
    app.until_turns(3).await;
    assert_eq!(app.look(asked), ["Made there", "One?", "Two"]);
    assert_eq!(app.look(draft), "And then");
    // Nothing comes twice.
    app.wait(Duration::from_secs(1)).await;
    app.until_turns(3).await;
    app.picture("arrived");
}

fn is_on(name: &str) -> impl Fn(&Pane, &App) -> bool {
    move |pane, cx| place(pane, cx).as_deref() == Some(name)
}

/// Waits until there are so many folders to choose from, or one less if "No folder" is above them. Before that, the
/// list still has the ones from before, or nothing if it takes longer.
async fn until_rows(app: &mut Driver, count: usize) {
    app.until_drawn(|window, _| {
        let is_there = |place: usize| window.try_find(("found", place)).is_some();
        match is_there(count - 1) && !is_there(count) {
            true => Ok(()),
            false => Err(format!("there aren't {count} rows")),
        }
    })
    .await;
}

/// The user is faster than the first connection to the device, so nobody here knows yet where its user is at
/// home.
async fn look_before_it_answers(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.press("ctrl-shift-n");
    app.until_pane("page for the server", is_on("server")).await;
    app.until_it("a missing device", |frame, cx| !is_there(frame, cx))
        .await;
    app.picture("waits");
    tell_the_rig("waits");
    until_rows(app, 4).await;
    app.picture("there");
}

/// Goes there from the home folder, and trusts it.
async fn choose_website(app: &mut Driver) {
    find_website(app).await;
    app.press("alt-y");
    app.until_editor().await;
}

async fn find_website(app: &mut Driver) {
    until_rows(app, 4).await;
    app.press("down");
    app.press("down");
    app.press("enter");
    until_rows(app, 2).await;
    app.picture("work");
    app.press("down");
    app.press("enter");
    until_rows(app, 1).await;
    app.press("enter");
    app.until_pane("folder", |pane, cx| {
        let folder = pane.folder(cx);
        folder.is_some_and(|folder| folder.name() == "website")
    })
    .await;
    app.until_there("trust").await;
    app.picture("trust");
}

/// The server is away when they trust a folder there. Without a prompt, they don't expect any more that
/// it counts once it's back.
async fn trust_without_it(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.until_it("the server", is_there).await;
    app.press("ctrl-shift-n");
    app.until_pane("page for the server", is_on("server")).await;
    find_website(app).await;
    tell_the_rig("asked");
    app.until_it("lost connection", |frame, cx| !is_there(frame, cx))
        .await;
    app.press("alt-y");
    app.until_gone("trust").await;
    app.until_editor().await;
    app.picture("trusted");
    app.press("ctrl-n");
    app.until_pane("page for this computer", |pane, cx| {
        place(pane, cx).is_none()
    })
    .await;
    tell_the_rig("left");
    app.until_it("the server", is_there).await;
    let trusted = |frame: &Frame, cx: &App| {
        let about = server(frame, cx).and_then(|host| host.about.as_ref());
        about.map(|about| about.trusted_folders.len())
    };
    // Whatever has waited goes out before this.
    let link = app.frame_now(|frame, cx| server(frame, cx).unwrap().link.clone());
    let another = Folder::new(project());
    link.trust(&another, false).await.unwrap();
    link.arrived().await;
    assert_eq!(app.frame_now(trusted), Some(0));

    // A prompt that waits takes it along. The user sees that one, and can take it back.
    app.press("ctrl-shift-n");
    app.until_pane("page for the server", is_on("server")).await;
    find_website(app).await;
    tell_the_rig("asked-again");
    app.until_it("lost connection", |frame, cx| !is_there(frame, cx))
        .await;
    app.press("alt-y");
    app.until_editor().await;
    send(app, "Work there", &[say("Done")]).await;
    app.until_pane("a prompt that waits", |pane, cx| {
        draft(pane, cx).is_empty() && !pane.is_blank(cx)
    })
    .await;
    tell_the_rig("sent");
    app.until_turns(1).await;
    app.until_it("trust", |frame, cx| trusted(frame, cx) == Some(1))
        .await;
}

/// Nothing gets through any more when they give another device full control there.
async fn give_rights(app: &mut Driver) {
    let guest = |frame: &Frame, cx: &App| {
        let guests = server(frame, cx)?.guests.as_ref()?;
        let guest = guests.devices.last()?;
        Some((guest.name.clone(), guest.rights))
    };
    app.until_it("the server", is_there).await;
    app.press("ctrl-shift-d");
    // First come the two that the user works with, and then this one, which can't change itself.
    let (rights, rename) = (("rights", 3_usize), ("rename", 3_usize));
    app.until_there(rights).await;
    app.wait(Duration::from_millis(400)).await;
    tell_the_rig("there");
    until_told(app, "gone").await;
    app.click(rights);
    app.until_there("outcome").await;
    let outcome = app.label("outcome");
    let lost = "The connection was lost before there was an answer.";
    assert!(outcome.starts_with(lost), "{outcome}");
    app.wait(Duration::from_millis(400)).await;
    app.picture("lost");
    assert!(!app.is_there(rights));
    tell_the_rig("heard");
    // Whatever has waited goes out before this.
    app.until_there(rename).await;
    app.click(rename);
    app.write("phone");
    app.press("enter");
    app.until_it("the new name", |frame, cx| {
        guest(frame, cx).is_some_and(|(name, _)| name == "phone")
    })
    .await;
    let (_, now) = app.frame_now(guest).unwrap();
    assert_eq!(now, Rights::ViewOnly);
    app.click(rights);
    app.until_it("full control", |frame, cx| {
        guest(frame, cx).is_some_and(|(_, rights)| rights == Rights::Full)
    })
    .await;
    app.picture("full");
}

/// The user drops a file, and only then chooses the device.
async fn take_along(app: &mut Driver) {
    let is_from_here = |pane: &Pane, cx: &App| {
        let draft = pane.editor.read(cx).draft();
        let mut parts = draft.prompt().parts.iter();
        parts.any(|part| matches!(part, sepulkit_editor::Part::File(file) if file.is_here))
    };
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.until_it("the server", is_there).await;
    app.press("f6");
    app.until_editor().await;
    let note = PathBuf::from(project()).join("note.txt");
    fs::write(&note, "From the laptop").unwrap();
    app.drop_files(std::slice::from_ref(&note), into_the_text);
    app.write(&prompt("Look at it", &[say("Done")]));
    for next in [Some("server"), None, Some("server")] {
        app.press("ctrl-shift-n");
        app.until_pane("page for the next device", |pane, cx| {
            place(pane, cx).as_deref() == next
        })
        .await;
        assert_eq!(app.look(is_from_here), next.is_some(), "{next:?}");
    }
    app.picture("moved");
    choose_website(app).await;
    app.press("enter");
    app.until_turns(1).await;
    app.picture("sent");
    let text = app.look(|pane, cx| {
        let chat = pane.state(cx).unwrap();
        chat.turns.last().unwrap().message.text.clone()
    });
    let there = text.split('`').nth(1).unwrap();
    assert!(!there.starts_with(&project()), "{text}");
    assert_eq!(fs::read_to_string(there).unwrap(), "From the laptop");
    // Nobody wants to see all of that path in the list.
    app.until_pane("a short title", |pane, cx| {
        is_called(pane, "note.txt Look at it", cx)
    })
    .await;

    // The settings also show what the user trusts there.
    let is_trusted = |pane: &Pane, cx: &App| pane.extra(cx).trusted;
    app.until_pane("trust", |pane, cx| is_trusted(pane, cx) == Some(true))
        .await;
    app.press("ctrl-,");
    app.until_there(("forget", 0_usize)).await;
    // The page still moves for a moment.
    app.wait(Duration::from_millis(500)).await;
    app.picture("settings");
    app.click(("forget", 0_usize));
    app.until_pane("no trust", |pane, cx| is_trusted(pane, cx) == Some(false))
        .await;
    app.until_gone(("forget", 0_usize)).await;
    // The app also has to end from here.
}

async fn begin_there(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.until_it("the server", is_there).await;
    assert!(!app.is_there("device"));
    app.picture("here");
    // What the user has written goes along.
    app.press("f6");
    app.until_editor().await;
    let mark = call("run", json!({ "id": "mark" }));
    app.write(&prompt("Begun from here", &[mark, say("Done")]));
    app.press("ctrl-shift-n");
    app.until_pane("page for the server", is_on("server")).await;
    app.until_there(("found", 3_usize)).await;
    app.picture("home");
    choose_website(app).await;
    app.press("enter");
    app.until_turns(1).await;
    assert_eq!(app.look(asked), ["Begun from here"]);
    assert!(app.is_there("device"));
    app.picture("begun");

    // The usual key always stands for this computer, and `+` for the project that it's next to.
    app.press("ctrl-n");
    app.until_pane("page for this computer", |pane, cx| {
        pane.is_new() && place(pane, cx).is_none()
    })
    .await;
    app.hover(("head", 0_usize));
    app.click(("new-in", 0_usize));
    app.until_pane("page for the project there", |pane, cx| {
        pane.is_new() && is_on("server")(pane, cx) && pane.folder(cx).is_some()
    })
    .await;
    app.until_editor().await;

    // Trust is known, so nothing is in the way of a prompt, even if the device isn't there.
    tell_the_rig("done");
    app.until_it("lost connection", |frame, cx| !is_there(frame, cx))
        .await;
    app.press("ctrl-shift-n");
    app.until_there(("found", 1_usize)).await;
    app.picture("away");
    app.press("enter");
    app.until_editor().await;
    let later = call("run", json!({ "id": "later" }));
    send(app, "Begin later", &[later, say("Late")]).await;
    app.until_pane("a prompt that waits", |pane, cx| {
        draft(pane, cx).is_empty() && !pane.is_blank(cx)
    })
    .await;
    app.wait(Duration::from_millis(600)).await;
    app.picture("waits");
    tell_the_rig("sent");
    app.wait(Duration::from_secs(60)).await;
}

/// The app has crashed, and the server still isn't there.
async fn see_it_begin(app: &mut Driver) {
    app.until_pane("the new session", |pane, cx| {
        pane.is_new() && is_called(pane, "Begin later", cx) && is_on("server")(pane, cx)
    })
    .await;
    app.until_it("lost connection", |frame, cx| !is_there(frame, cx))
        .await;
    app.picture("still-waits");

    // The app remembers that the user trusts this folder, so one more can wait.
    app.press("ctrl-shift-n");
    app.until_there(("found", 1_usize)).await;
    app.press("enter");
    app.until_editor().await;
    send(app, "Another one", &[say("Now")]).await;
    app.until_pane("a prompt that waits", |pane, cx| {
        draft(pane, cx).is_empty() && !pane.is_blank(cx)
    })
    .await;
    app.picture("both-wait");
    tell_the_rig("shown");
    app.until_turns(1).await;
    assert_eq!(app.look(asked), ["Another one"]);
    find(app, "server later", "Begin later").await;
    app.until_turns(1).await;
    assert_eq!(app.look(asked), ["Begin later"]);
    app.until_it("all sessions", |frame, cx| {
        let mut titles = ["Begun from here", "Begin later", "Another one"].into_iter();
        titles.all(|title| state_of(frame, title, cx).is_some())
    })
    .await;
    app.picture("arrived");

    // Only the server can find this folder. By the time it's back, the user is on another page.
    tell_the_rig("arrived");
    app.until_it("lost connection", |frame, cx| !is_there(frame, cx))
        .await;
    app.press("ctrl-shift-n");
    app.until_there(("found", 0_usize)).await;
    app.write("~/work/website/src");
    app.until_gone(("found", 0_usize)).await;
    app.press("enter");
    app.press("ctrl-shift-d");
    app.until_dialog(true).await;
    tell_the_rig("elsewhere");
    app.until_pane("folder", |pane, cx| pane.folder(cx).is_some())
        .await;
    app.press("escape");
    app.until_dialog(false).await;
    app.until_editor().await;

    // If they do without a folder by then, that one doesn't count any more.
    tell_the_rig("again");
    app.until_it("lost connection", |frame, cx| !is_there(frame, cx))
        .await;
    app.press("ctrl-shift-n");
    app.until_there(("found", 0_usize)).await;
    app.write("~/work/website/src");
    app.until_gone(("found", 0_usize)).await;
    app.press("enter");
    app.press("ctrl-t");
    app.until_pane("a new chat", |pane, cx| pane.is_new_chat(cx))
        .await;
    tell_the_rig("without");
    app.until_it("the server", is_there).await;
    app.wait(Duration::from_secs(1)).await;
    assert!(app.look(Pane::is_new_chat));
    app.until_editor().await;
    send(app, "Only a question", &[say("Fine")]).await;
    app.until_turns(1).await;
    assert!(app.look(is_on("server")));
}

/// The folder of the session is in another one now.
async fn choose_another_folder(app: &mut Driver) {
    app.until_it("the session of the server", |frame, cx| {
        state_of(frame, "Made there", cx).is_some()
    })
    .await;
    find(app, "server", "Made there").await;
    app.until_turns(1).await;
    // It's looking where the folder was.
    app.click(("folder", 0_usize));
    app.until_there(("found", 0_usize)).await;
    app.wait(Duration::from_millis(500)).await;
    app.picture("dialog");
    app.press("escape");
    app.until_gone(("found", 0_usize)).await;
    // Next to it, there are `clients`, `data` and `other`.
    app.click(("folder", 0_usize));
    app.until_there(("found", 3_usize)).await;
    for keys in ["down", "down", "down", "enter"] {
        app.press(keys);
    }
    app.until_gone(("found", 3_usize)).await;
    app.wait(Duration::from_millis(500)).await;
    app.picture("inside");
    app.write("moved");
    app.press("enter");
    app.until_pane("another folder", |pane, cx| {
        let folder = pane.folder(cx);
        let is_moved = folder.is_some_and(|folder| folder.name() == "moved");
        // That comes a moment after the name, and before it, nothing can be sent.
        is_moved && !pane.extra(cx).folder_missing
    })
    .await;
    app.until_editor().await;
    send(app, "Go on", &[say("Yes")]).await;
    app.until_turns(2).await;
    app.picture("moved");
}

async fn only_watch(app: &mut Driver) {
    app.until_it("the session of the server", |frame, cx| {
        state_of(frame, "Watch me", cx) == Some(State::New)
    })
    .await;
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    find(app, "server", "Watch me").await;
    app.until_turns(1).await;
    // Whoever has seen it knows it, but only here.
    app.until_it("a quiet list", |frame, cx| {
        state_of(frame, "Watch me", cx) == Some(State::Quiet)
    })
    .await;
    assert!(app.look(|pane, cx| !pane.can_write(cx)));
    assert!(!app.is_there("send"));
    // The code of an extension would have to run for a panel.
    app.press("f9");
    app.wait(Duration::from_millis(100)).await;
    app.picture("no-panels");
    app.press("f9");
    app.write("Nobody gets this");
    app.press("enter");
    for keys in ["ctrl-shift-a", "ctrl-shift-u", "f2"] {
        app.press(keys);
    }
    app.write("Another name");
    app.press("enter");
    app.press("f1");
    app.write("delete");
    app.press("enter");
    app.wait(Duration::from_millis(500)).await;
    app.picture("refused");
    app.press("tab");
    app.press("enter");
    app.wait(Duration::from_millis(500)).await;
    app.picture("watching");
    assert!(app.look(|pane, cx| is_called(pane, "Watch me", cx) && pane.can_close(cx)));
    tell_the_rig("watched");
    until_told(app, "heard").await;
    assert!(app.look(|pane, cx| pane.can_write(cx)));
}

/// Leaves the app some time to learn what there is on the other device.
async fn remember(app: &mut Driver) {
    app.until_it("the sessions of the server", |frame, cx| {
        server(frame, cx).is_some_and(|host| host.sessions.is_complete)
    })
    .await;
    app.wait(Duration::from_secs(5)).await;
}

async fn pair_by_hand(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    let shown = fs::read_to_string(marks().join("server.txt")).unwrap();
    let (address, code) = shown.split_once('\n').unwrap();
    let _runtime = install(app);
    // There's no other device yet, so this leads to where the user can pair one.
    app.press("ctrl-shift-n");
    app.until_there("pair").await;
    app.wait(Duration::from_millis(400)).await;
    app.picture("page");
    app.write(&format!("sepulkit pair {address}"));
    app.press("enter");
    app.write("K7QF");
    app.press("enter");
    app.picture("wrong");
    for _ in 0.."K7QF".len() {
        app.press("backspace");
    }
    app.write(code);
    app.press("enter");
    app.until_it("the session of the server", |frame, cx| {
        state_of(frame, "Made there", cx).is_some()
    })
    .await;
    app.picture("paired");

    // The other way round, somebody else enters the code that's on the screen here.
    app.click("let-in");
    app.until_there("Code").await;
    app.picture("code");
    let code = app.label("Code");
    fs::write(marks().join("laptop.txt"), code).unwrap();
    tell_the_rig("shown");
    let guests = |frame: &Frame, cx: &App| {
        let guests = frame.hosts().read(cx).here().guests.as_ref();
        guests
            .map(|guests| guests.devices.clone())
            .unwrap_or_default()
    };
    app.until_it("the phone", |frame, cx| {
        guests(frame, cx)
            .iter()
            .any(|device| device.name == "phone")
    })
    .await;
    app.until_gone("Code").await;
    app.picture("let-in");
    tell_the_rig("let-in");
    #[cfg(windows)]
    {
        // After a restart of the computer, the phone only gets in if Sepulkit runs.
        let [off, on] = [0_usize, 1].map(|button| ("start-with-windows", button));
        app.until_chosen(off).await;
        app.click(on);
        app.until_chosen(on).await;
        app.picture("starts-with-windows");
    }
    until_told(app, "works").await;
    // First comes the server, and then the phone. Both of these would end what it has started, so
    // they ask first.
    app.click(("rights", 2_usize));
    app.wait(Duration::from_millis(400)).await;
    app.picture("only-watch");
    app.press("escape");
    app.wait(Duration::from_millis(400)).await;
    assert!(app.is_there(("rights", 2_usize)));
    let rights = app.frame_now(|frame, cx| guests(frame, cx)[0].rights);
    assert_eq!(rights, Rights::Full);
    app.click(("lock-out", 2_usize));
    app.wait(Duration::from_millis(400)).await;
    app.picture("lock-out");
    app.click("ok");
    app.until_it("nobody who gets in", |frame, cx| {
        guests(frame, cx).is_empty()
    })
    .await;
    app.until_there(("ended", 0_usize)).await;
    app.wait(Duration::from_millis(400)).await;
    app.picture("locked");
    tell_the_rig("locked");
    app.click(("ended", 0_usize));
    app.until_gone("pair").await;
    app.until_pane("the session of the phone", |pane, cx| {
        is_called(pane, "From the phone", cx)
    })
    .await;
    app.until_chat("a session where nothing runs", |chat| {
        chat.active_turn.is_none() && chat.queued_messages.iter().flatten().next().is_none()
    })
    .await;
    app.press("ctrl-shift-d");
    app.until_there("pair").await;
    app.wait(Duration::from_millis(400)).await;

    app.click(("rename", 1_usize));
    app.write("nothing");
    app.press("escape");
    assert!(app.is_there("pair"), "only the new name is gone");
    app.click(("rename", 1_usize));
    app.write("attic");
    app.press("enter");
    app.until_it("another name", |frame, cx| {
        server(frame, cx).is_some_and(|host| host.place() == Some("attic"))
    })
    .await;
    app.picture("renamed");
    app.click(("forget", 1_usize));
    app.wait(Duration::from_millis(400)).await;
    app.picture("forget");
    app.click("ok");
    app.until_it("no other device", |frame, cx| server(frame, cx).is_none())
        .await;
    app.wait(Duration::from_millis(400)).await;
    app.press("escape");
    app.until_gone("pair").await;

    app.press("ctrl-,");
    app.until_there("devices").await;
    app.wait(Duration::from_millis(400)).await;
    app.click("devices");
    app.until_there("pair").await;
    app.press("escape");
    app.until_gone("pair").await;
}

async fn pair_again(app: &mut Driver) {
    app.until_it("the session of the server", |frame, cx| {
        state_of(frame, "Made there", cx).is_some()
    })
    .await;
    find(app, "server", "Made there").await;
    app.until_turns(1).await;
    tell_the_rig("open");
    app.until_it("lockout", |frame, cx| {
        let server = server(frame, cx).map(|host| &host.connection);
        matches!(server, Some(Connection::NoHost(why)) if why == NOT_WELCOME)
    })
    .await;
    send(app, "And then?", &[say("Welcome back")]).await;
    app.wait(Duration::from_millis(600)).await;
    app.picture("locked-out");
    tell_the_rig("waits");
    let code = loop {
        match fs::read_to_string(marks().join("server.txt")) {
            Ok(code) if !code.is_empty() => break code,
            _ => app.wait(Duration::from_millis(20)).await,
        }
    };
    app.press("ctrl-shift-d");
    app.until_there(("pair-again", 1_usize)).await;
    app.wait(Duration::from_millis(400)).await;
    app.picture("page");
    // The address is known already.
    app.click(("pair-again", 1_usize));
    app.write(&code);
    app.press("enter");
    app.until_it("the server", is_there).await;
    app.press("escape");
    app.until_gone("pair").await;
    // What was waiting goes out now.
    app.until_turns(2).await;
    assert_eq!(app.look(asked), ["Made there", "And then?"]);
}

/// The version of the server, unless it's still busy with changing it.
fn version_there(frame: &Frame, cx: &App) -> Option<String> {
    let host = server(frame, cx).filter(|host| !host.update.is_under_way())?;
    Some(host.about.as_ref()?.running.as_ref()?.name.clone())
}

async fn update_it(app: &mut Driver) {
    let button = ("update", 1_usize);
    let has_later = |frame: &Frame, cx: &App| {
        server(frame, cx).is_some_and(|host| host.update.next().is_some())
    };
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.until_it("the server", is_there).await;
    app.press("ctrl-shift-d");
    app.until_there(button).await;
    app.wait(Duration::from_millis(400)).await;
    app.picture("page");
    app.click(button);
    app.until_it("a later release", has_later).await;
    app.picture("later");
    app.click(button);
    app.wait(Duration::from_millis(400)).await;
    app.picture("getting");
    // It goes on without the page.
    app.press("escape");
    app.until_gone(button).await;
    tell_the_rig("asked");
    app.until_it("the new version", |frame, cx| {
        version_there(frame, cx).as_deref() == Some("0.2.0")
    })
    .await;
    app.wait(Duration::from_millis(400)).await;
    app.picture("changed");
    tell_the_rig("changed");
    until_told(app, "published").await;

    app.press("ctrl-shift-d");
    app.until_there(button).await;
    app.wait(Duration::from_millis(400)).await;
    app.click(button);
    app.until_it("another release", has_later).await;
    app.click(button);
    app.until_it("the old version", |frame, cx| {
        let problem = server(frame, cx).and_then(|host| host.update.problem.clone());
        problem.is_some_and(|problem| problem.contains("It's still the version 0.2.0."))
    })
    .await;
    app.wait(Duration::from_millis(400)).await;
    app.picture("failed");
    assert_eq!(app.frame_now(version_there).as_deref(), Some("0.2.0"));
}

async fn pair_and_forget(app: &mut Driver) {
    start(app).await;
    send(app, "Made here", &[say("Hi")]).await;
    app.until_turns(1).await;
    assert!(app.frame_now(|frame, cx| server(frame, cx).is_none()));
    tell_the_rig("alone");
    app.until_it("the session of the server", |frame, cx| {
        // It gets this name a moment after it was paired.
        let has_name = |host: &Host| host.place() == Some("server");
        state_of(frame, "Made there", cx).is_some() && server(frame, cx).is_some_and(has_name)
    })
    .await;
    find(app, "server", "Made there").await;
    app.until_turns(1).await;
    tell_the_rig("paired");
    app.until_pane("another name", |pane, cx| {
        place(pane, cx).as_deref() == Some("attic")
    })
    .await;
    tell_the_rig("renamed");
    app.until_it("lost connection", |frame, cx| !is_there(frame, cx))
        .await;
    app.write("Too late");
    app.press("enter");
    app.write("Not sent yet");
    app.wait(Duration::from_millis(400)).await;
    app.picture("renamed");
    tell_the_rig("waits");
    app.until_it("no other device", |frame, cx| server(frame, cx).is_none())
        .await;
    // Nothing goes there any more, also not if the two are paired again. But what the user has
    // written is still there.
    app.press("enter");
    app.wait(Duration::from_millis(500)).await;
    app.picture("forgotten");
    let text = app.look(draft);
    let lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(lines, ["Too late", "Not sent yet"]);
    assert!(app.frame_now(|frame, cx| state_of(frame, "Made there", cx).is_none()));
}
