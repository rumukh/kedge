//! The window changes to another version together with the host. All of these are real programs, and
//! every version has its own.

use std::{
    env, fs,
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use ahp_types::state::TurnState;
use sepulkit_desktop::{
    key::{HostId, SessionKey},
    store::{self, Saved, State, Store},
};
use sepulkit_editor::{Draft, Part, Prompt};
use sepulkit_link::{
    devices::Rights,
    extension::{HOST, TRUST_FOLDER},
};
use sepulkit_supervisor::{launch::Launcher, state::Version, version::program};
use sepulkit_tests::{
    Flavour,
    script::{call, prompt, say},
};
use serde_json::{Value, json};
use tokio::{runtime::Runtime, time::timeout};
use uuid::Uuid;
use windows_sys::Win32::UI::{
    Input::KeyboardAndMouse::{VK_F2, VK_F9, VK_F11, VK_RETURN, VK_TAB},
    WindowsAndMessaging::{SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE},
};

use crate::{
    desktop,
    extensions::publish,
    pair::{self, Line, Weather},
    rig::{Follower, Rig, Talk, text, wait_until},
    windows::{self, Shown},
};

/// How long a draft takes to the disk at most.
const SAVED: Duration = Duration::from_secs(1);

const DRAFT: &str = "Half a sen";

struct Test {
    rig: Rig,
    client: Follower,
    talk: Talk,
    /// Only for the time in which it has a window.
    app: Child,
}

impl Test {
    /// With the app of the first version. It shows a session in which the user is writing something.
    async fn new() -> Self {
        Self::with(Self::rig(), None).await
    }

    fn rig() -> Rig {
        Rig::supervised_with(Some(env!("CARGO_BIN_EXE_sepulkit-test-desktop")))
    }

    /// The session can also be on another device, with a line that leads there.
    async fn with(rig: Rig, device: Option<(&Rig, &Line)>) -> Self {
        desktop::assert_hidden();
        // Nobody starts it here, but windows say that it's what starts them.
        let launcher = launcher(&rig);
        fs::create_dir_all(launcher.parent().unwrap()).unwrap();
        fs::write(launcher, "").unwrap();
        let listed = rig.sepulkit(&["list"]).output().unwrap();
        assert!(listed.status.success(), "{listed:?}");
        let mut client = rig.client().await;
        client.settles("first").await;
        let long = prompt("Look", &[say(&"This takes some room.\n\n".repeat(60))]);
        let (host, talk) = match device {
            None => {
                let talk = client.new_session(&rig).await;
                client.ask(&talk, &long).await;
                (HostId::here(), talk)
            }
            Some((device, line)) => {
                let mut owner = device.client().await;
                let talk = owner.new_session(device).await;
                owner.ask(&talk, &long).await;
                let id = pair::introduce(device, &line.address, &rig, Rights::Full).await;
                (HostId::of(&id), talk)
            }
        };

        let session = SessionKey::new(&host, &talk.session);
        let store = Store::new(rig.place.folder.join("desktop")).unwrap();
        store.save_state(State {
            shown: Some((session.clone(), talk.chat.clone())),
            ..State::default()
        });
        let text = Part::Text(DRAFT.into());
        store.save_draft(Saved {
            session,
            chat: talk.chat.clone(),
            draft: Draft::from(Prompt { parts: vec![text] }),
            later: Vec::new(),
            outbox: Vec::new(),
            orders: Vec::new(),
            start: None,
        });
        drop(store);
        let app = start_app(&rig);
        let test = Self {
            rig,
            client,
            talk,
            app,
        };
        test.window_of("first");
        test.until_window_works("first");
        test
    }

    fn windows(&self) -> Vec<Shown> {
        windows::of_programs_in(&self.rig.place.folder)
    }

    fn apps_of(&self, version: &str) -> Vec<windows::Process> {
        apps_of(&self.rig, version)
    }

    /// Waits until only the app of this version has a window, and the session is in there.
    fn window_of(&self, version: &str) -> Shown {
        let folder = self.rig.versions();
        let folder = folder.folder(&Version::named(version));
        let mut window = None;
        wait_until(&format!("the window of {version}"), || {
            window = windows::of_programs_in(&folder).first().copied();
            let is_alone = self.windows().len() == 1;
            window.is_some_and(|it| is_alone && windows::title(it.window) == "Look – Sepulkit")
        });
        window.unwrap()
    }

    /// Brings in another version. Returns its window when that has taken the place of the last one.
    async fn change_to(&mut self, version: &str) -> Shown {
        self.rig.add_version(version, Flavour::Good);
        let id = self.client.want(version, None).await;
        let window = self.window_of(version);
        assert_eq!(self.client.end(id).await.problem, None);
        self.client.settles(version).await;
        self.until_window_works(version);
        window
    }

    /// What's on the disk of what the user was writing.
    fn draft(&self) -> String {
        let drafts = store::look(&self.rig.place.folder.join("desktop")).drafts;
        let draft = drafts.iter().find(|saved| saved.chat == self.talk.chat);
        draft.map_or(String::new(), |saved| saved.draft.prompt().plain_text())
    }

    fn until_draft(&self, wanted: &str) {
        until_saved(wanted, || self.draft());
    }

    /// What's on the disk of what's only in panels.
    fn texts(&self) -> String {
        let state = store::look(&self.rig.place.folder.join("desktop")).state;
        let texts = state.panels.texts.into_iter();
        texts.map(|it| it.text).collect::<Vec<_>>().join(", ")
    }

    /// Waits until the host has heard that the window works. A new version only needs one if there
    /// was one before.
    fn until_window_works(&self, version: &str) {
        let version = format!("version=\"{version}\"");
        wait_until("a window that works", || {
            let log = self.rig.log();
            let mut lines = log.lines();
            lines.any(|line| line.contains("a window works") && line.contains(&version))
        });
    }

    /// Closes the last window. After that, no app is there.
    fn close(&mut self, window: Shown) {
        windows::close(window.window as _);
        wait_until("no window", || self.windows().is_empty());
        // The first one was over long ago, or at least it doesn't have to watch the others any more.
        let end = self.app.wait().unwrap();
        assert!(end.success(), "{end}");
    }
}

fn until_saved(wanted: &str, look: impl Fn() -> String) {
    let start = Instant::now();
    loop {
        let saved = look();
        if saved == wanted {
            return;
        }
        assert!(start.elapsed() < SAVED * 20, "{saved:?} isn't {wanted:?}");
        sleep(Duration::from_millis(20));
    }
}

fn launcher(rig: &Rig) -> PathBuf {
    program::path(&rig.place.folder.join("bin"), program::DESKTOP)
}

/// Starts the same one as the launcher.
fn start_app(rig: &Rig) -> Child {
    let launcher = Launcher {
        folder: rig.place.folder.clone(),
        program: program::DESKTOP.into(),
    };
    let mut app = rig.command_for(&launcher.programs()[0]);
    app.stdout(Stdio::null()).spawn().unwrap()
}

fn run(test: impl Future<Output = ()>) {
    Runtime::new().unwrap().block_on(test);
}

/// Ends all apps with this. Otherwise windows would stay behind when something is wrong.
struct Apps<'a>(&'a Rig);

impl Drop for Apps<'_> {
    fn drop(&mut self) {
        for version in self.0.versions().all() {
            for process in apps_of(self.0, &version.name) {
                windows::try_to_kill(process);
            }
        }
        if std::thread::panicking() {
            println!("----- the app's log -----\n{}", log_of_app(self.0));
        }
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        drop(Apps(&self.rig));
    }
}

/// The processes of the app of this version, with or without a window.
fn apps_of(rig: &Rig, version: &str) -> Vec<windows::Process> {
    let version = Version::named(version);
    windows::processes_of(&rig.versions().program(&version, program::DESKTOP))
}

fn log_of_app(rig: &Rig) -> String {
    fs::read_to_string(rig.place.logs().join("desktop.log")).unwrap_or_default()
}

/// Whatever the window looks like, the next one looks the same, and what the user was writing is in
/// there.
pub fn a_window_changes_with_the_host() {
    run(async {
        let mut test = Test::new().await;
        let first = test.window_of("first");
        // If everything is very large on this screen, the window may not be as small as this.
        windows::move_to(first.window, [120, 90, 940, 660]);
        windows::press(first.window, b'T');
        let before = windows::place(first.window);
        let area = before.now;
        assert_eq!((&area[..2], before.is_maximized), (&[120, 90][..], false));

        let second = test.change_to("second").await;
        assert_ne!(second.process, first.process);
        assert_eq!(windows::place(second.window), before);
        test.until_draft("Half a sent");
        let launcher = format!("\"{}\"", launcher(&test.rig).display());
        assert_eq!(windows::starts_with(second.window), launcher);

        windows::show(second.window, SW_MAXIMIZE);
        windows::press(second.window, b'E');
        let large = windows::place(second.window);
        assert!(large.is_maximized && large.now != area);
        let third = test.change_to("third").await;
        assert_eq!(windows::place(third.window), large);
        test.until_draft("Half a sente");

        // It's behind the program that the user works with, and stays there.
        windows::show(third.window, SW_MINIMIZE);
        assert!(windows::place(third.window).is_minimized);
        let fourth = test.change_to("fourth").await;
        assert!(windows::place(fourth.window).is_minimized);
        windows::show(fourth.window, SW_RESTORE);
        assert_eq!(windows::place(fourth.window), large);
        windows::show(fourth.window, SW_RESTORE);
        assert_eq!(windows::place(fourth.window), before);

        windows::press(fourth.window, VK_F11 as u8);
        wait_until("full screen", || {
            windows::place(fourth.window).now != before.now
        });
        let full = windows::place(fourth.window);
        assert_eq!(full.now[..2], [0, 0]);
        let fifth = test.change_to("fifth").await;
        wait_until("full screen again", || {
            windows::place(fifth.window).now == full.now
        });
        windows::press(fifth.window, VK_F11 as u8);
        wait_until("the usual size", || {
            windows::place(fifth.window).now == before.now
        });
        windows::press(fifth.window, b'N');
        test.until_draft("Half a senten");

        let log = log_of_app(&test.rig);
        // GPUI has some of its own, because it can't find the mouse on this desktop.
        let is_ours =
            |line: &&str| line.contains("ERROR sepulkit") || line.contains("WARN sepulkit");
        let ours: Vec<_> = log.lines().filter(is_ours).collect();
        assert!(ours.is_empty(), "{ours:#?}");
        test.close(fifth);
    });
}

/// The user writes the whole time. A few letters in the moment of the change can get lost, but
/// nothing from before that.
pub fn nothing_that_the_user_writes_gets_lost() {
    run(async {
        let mut test = Test::new().await;
        let mut window = test.window_of("first");
        let mut written = DRAFT.to_owned();
        for version in ["second", "third", "fourth"] {
            test.rig.add_version(version, Flavour::Good);
            let id = test.client.want(version, None).await;
            // As if the user was typing where the window is, whichever that is.
            let mut letters = (b'A'..=b'Z').cycle();
            let mut rest = 20;
            let start = Instant::now();
            while rest > 0 {
                if let Some(now) = test.windows().first() {
                    if now.process != window.process {
                        rest -= 1;
                    }
                    let letter = letters.next().unwrap();
                    windows::press(now.window, letter);
                    written.push(letter.to_ascii_lowercase().into());
                }
                assert!(start.elapsed() < SAVED * 120, "it never changes");
                sleep(Duration::from_millis(40));
            }
            window = test.window_of(version);
            assert_eq!(test.client.end(id).await.problem, None);
            sleep(SAVED * 2);
            let draft = test.draft();
            let same = written.bytes().zip(draft.bytes());
            let same = same.take_while(|(a, b)| a == b).count();
            let lost = written.len() - draft.len();
            assert_eq!(draft[same..], written[same + lost..], "{written}\n{draft}");
            println!("{lost} of {} letters are lost in {version}", written.len());
            assert!(lost < 25, "{written}\n{draft}");
            written = draft;
        }
        test.close(window);
    });
}

/// A window can also show a session on another device. It changes with the host on this computer all
/// the same, whether the other one is there or not. What waits for that one gets there once.
pub fn a_session_on_another_device_comes_along() {
    run(async {
        let (server, line) = pair::server().await;
        server.start_host();
        let mut test = Test::with(Test::rig(), Some((&server, &line))).await;
        let first = test.window_of("first");
        windows::press(first.window, b'T');
        let second = test.change_to("second").await;
        test.until_draft("Half a sent");

        // Without the device, the next app only knows what this one has written down.
        let memories = test.rig.place.folder.join("desktop/devices");
        wait_until("a memory of the device", || {
            let mut files = fs::read_dir(&memories).into_iter().flatten().flatten();
            files.any(|it| fs::read_to_string(it.path()).is_ok_and(|it| it.contains("Look")))
        });
        line.set(Weather::Gone);
        windows::press(second.window, b'E');
        let third = test.change_to("third").await;
        test.until_draft("Half a sente");
        windows::press(third.window, VK_RETURN as u8);
        test.until_draft("");
        let fourth = test.change_to("fourth").await;
        assert_eq!(test.draft(), "");

        line.set(Weather::Fine);
        let mut owner = server.client().await;
        owner.open(&test.talk, Some(20)).await;
        let talk = Talk::named(test.talk.name());
        let asked = |it: &Follower| {
            let turns = &it.chat(&talk).turns;
            turns.get(1).map(|turn| turn.message.text.clone())
        };
        assert_eq!(owner.until("the prompt", asked).await, "Half a sente");
        // All windows from before have had the time to send it, too.
        tokio::time::sleep(SAVED * 3).await;
        assert_eq!(owner.chat(&talk).turns.len(), 2);
        assert!(owner.chat(&talk).active_turn.is_none());
        test.close(fourth);
    });
}

/// The extension only hears about this one when somebody presses Enter.
const NOTES: &str = r#"
import { extension, input } from "sepulkit";

export default extension({
  name: "notes",
  description: "Takes notes.",
  panels: {
    main: {
      title: "Notes",
      view: () => input({ id: "note", label: "Note", onSubmit: () => {} }),
    },
  },
});
"#;

/// A text that only the window knows doesn't keep it from changing. It goes along.
pub fn a_text_in_a_panel_comes_along() {
    run(async {
        let mut test = Test::with(Test::rig().and_extensions(), None).await;
        test.rig.file("notes.ts", NOTES);
        let trust = json!({ "channel": HOST, "folder": test.rig.project(), "trusted": true });
        let trusted = test.client.client.request::<Value>(TRUST_FOLDER, trust);
        trusted.await.unwrap();
        // The window shows a panel that somebody has asked for.
        let make = prompt("Notes", &[publish("notes.ts"), say("There they are.")]);
        test.client.ask(&test.talk, &make).await;
        let desktop = test.rig.place.folder.join("desktop");
        wait_until("the panel", || store::look(&desktop).state.panels.is_open);

        let write = |window: Shown, letters: &[u8]| {
            // Until it's there, nobody can write in it.
            sleep(SAVED * 2);
            for key in [VK_F9 as u8, VK_TAB as u8].iter().chain(letters) {
                windows::press(window.window, *key);
            }
        };
        let first = test.window_of("first");
        write(first, b"MILK");
        until_saved("milk", || test.texts());
        let second = test.change_to("second").await;
        assert_eq!(test.texts(), "milk");
        write(second, b"SHAKE");
        until_saved("milkshake", || test.texts());
        windows::press(second.window, VK_RETURN as u8);
        until_saved("", || test.texts());
        assert_eq!(test.draft(), DRAFT);
        test.close(second);
    });
}

/// While the user changes a title, the window waits. If they go back in the meantime, there's no
/// reason to change any more.
pub fn a_window_in_use_can_stay_after_all() {
    run(async {
        let mut test = Test::new().await;
        let first = test.window_of("first");
        windows::press(first.window, VK_F2 as u8);
        test.rig.add_version("second", Flavour::Good);
        test.client.want("second", None).await;
        test.client.runs("What's new in second").await;
        wait_until("the next app", || !test.apps_of("second").is_empty());
        let back = test.rig.sepulkit(&["versions", "back"]).output().unwrap();
        assert!(back.status.success(), "{back:?}");
        test.client.settles("first").await;
        wait_until("the end of the next app", || {
            test.apps_of("second").is_empty()
        });
        assert_eq!(test.window_of("first").process, first.process);

        // The next change doesn't have to wait for anything.
        windows::press(first.window, VK_RETURN as u8);
        let third = test.change_to("third").await;
        test.close(third);
    });
}

/// Whoever dies in the middle of a change, the user has a window in the end, or gets one with the
/// next start. It's of the version that counts, and has everything that was written. With
/// `SEPULKIT_KILLS`, this goes on for longer.
pub fn windows_can_die_at_any_moment_of_a_change() {
    let kills = env::var("SEPULKIT_KILLS").map_or(4, |kills| kills.parse().unwrap());
    let random = |limit: u64| (Uuid::new_v4().as_u128() % u128::from(limit)) as u64;
    run(async {
        let mut test = Test::new().await;
        let mut current = "first".to_owned();
        let mut written = DRAFT.to_owned();
        let mut back = 0;
        for number in 0..kills {
            let window = test.window_of(&current);
            windows::press(window.window, b'T');
            written.push('t');
            test.until_draft(&written);
            let next = format!("v{number}");
            test.rig.add_version(&next, Flavour::Good);
            let id = test.client.want(&next, None).await;
            // It isn't the one of the check, because that's over when the host changes.
            let start = test.client.until("the next host", |it| {
                let host = it.mirror.host.as_ref()?;
                (host.running.as_ref()?.name == next).then_some(())
            });
            start.await;
            let (whose, delay) = (random(3), Duration::from_millis(random(4_000)));
            tokio::time::sleep(delay).await;
            let old = test.apps_of(&current);
            let new = test.apps_of(&next);
            let victims = match whose {
                0 => old,
                1 => new,
                _ => [old, new].concat(),
            };
            let killed = victims.iter().filter(|it| windows::try_to_kill(**it));
            println!(
                "after {delay:?}: {} of {} are killed",
                killed.count(),
                victims.len()
            );

            // If the last app is gone, the next one may be about to go as well. So only a window that
            // stays counts.
            let quiet = Instant::now();
            let mut has_window = false;
            while !has_window && quiet.elapsed() < Duration::from_secs(15) {
                has_window = !test.windows().is_empty();
                tokio::time::sleep(Duration::from_secs(1)).await;
                has_window &= !test.windows().is_empty();
            }
            if !has_window {
                println!("the user has to start it again");
                test.app = start_app(&test.rig);
            }
            let end = test.client.end_or(id, || false).await.unwrap();
            back += u32::from(end.problem.is_some());
            // The window may still have a word to say about the version.
            wait_until("the window of the version that counts", || {
                let state = test.rig.state();
                current = state.current.unwrap().name;
                let app = test.apps_of(&current);
                let windows = test.windows();
                let is_it = |it: &Shown| app.iter().any(|(number, _)| *number == it.process);
                windows.len() == 1 && windows.iter().all(is_it) && state.change.is_none()
            });
            test.client.settles(&current).await;
            assert_eq!(test.draft(), written);
        }
        println!("{back} of {kills} versions had to go");
        let window = test.window_of(&current);
        windows::press(window.window, b'T');
        test.until_draft(&format!("{written}t"));
    });
}

/// The last version comes back with everything that the user has written.
pub fn a_window_that_doesnt_work_leads_back() {
    let flaws = [
        (Flavour::WindowFailsItsCheck, "doesn't like this computer"),
        (Flavour::WindowCrashesAtTheStart, "crashed"),
        (Flavour::WindowNeverComes, "ends before its window"),
        (Flavour::WindowCrashesLater, "crashed"),
        (Flavour::WindowHangs, "hangs"),
        // This one is out while its window comes. Only the agent that has brought it can tell.
        (Flavour::CantTalkToModels, "Nobody understands"),
    ];
    run(async {
        let mut test = Test::new().await;
        for (number, (flavour, reason)) in flaws.into_iter().enumerate() {
            let window = test.window_of("first");
            windows::press(window.window, b'T');
            let name = format!("bad-{number}");
            test.rig.add_version(&name, flavour);
            test.rig.hold(&name);
            let build = prompt(&name, &[call("run", json!({ "id": name })), say("Done.")]);
            let sent = test.client.prompt(&test.talk, &name, &build);
            sent.await.unwrap();
            test.rig.command(&name).await;
            let id = test.client.want(&name, Some(&test.talk)).await;
            test.rig.release(&name);
            // It may be fine at first.
            let back = test.client.until("the way back", |it| {
                let last = it.mirror.host.as_ref()?.last_change.as_ref()?;
                last.problem.clone().filter(|_| last.id == id)
            });
            let problem = back.await;
            assert!(problem.contains(reason), "{flavour:?}: {problem}");
            test.client.settles("first").await;
            test.window_of("first");
            test.until_draft(&format!("{DRAFT}{}", "t".repeat(number + 1)));
            let turn = test.client.end_of(&test.talk, &name).await;
            assert_eq!(text(&turn), "Done.", "{flavour:?}");
            // Otherwise, this one would soon leave out extensions, because it seems to crash.
            wait_until("only its own start", || {
                let starts = test.rig.place.folder.join("desktop/starts.json");
                let starts = fs::read_to_string(starts).unwrap_or_default();
                !starts.contains(',')
            });
        }
        // It may be another one than at the start.
        let window = test.window_of("first");
        windows::close(window.window as _);
        wait_until("no window", || test.windows().is_empty());
    });
}

/// What none of the other tests can show: Sepulkit gets installed from its code, an agent changes that
/// code in there, and the conversation goes on in what the agent has made. This takes an hour or
/// more, needs the sign-in of this computer, and costs money.
///
/// - `SEPULKIT_LIVE_CODE`: a copy of this repository. The agent commits to it.
/// - `SEPULKIT_LIVE_MODEL`: the model, such as `claude-haiku-5.5:high`.
/// - `SEPULKIT_LIVE_TASK`: what the agent should change.
/// - `SEPULKIT_LIVE_CREDITS`: if it costs more than this, the agent has to stop.
pub fn a_real_agent_changes_sepulkit_and_goes_on() {
    let given = |name: &str| env::var(name).unwrap_or_else(|_| panic!("{name} is missing"));
    let code = PathBuf::from(given("SEPULKIT_LIVE_CODE"));
    let limit: u64 = given("SEPULKIT_LIVE_CREDITS").parse().unwrap();
    desktop::assert_hidden();
    let rig = Rig::without_versions();
    // Nothing from the user's own sessions and instructions should get to the model, and whatever
    // the agent does, the Sepulkit of the user stays as it is.
    let real = env::home_dir().unwrap();
    let or = |name: &str, usual: &str| {
        let path = env::var_os(name).map_or_else(|| real.join(usual), PathBuf::from);
        (name.to_owned(), path)
    };
    let home = rig.place.folder.with_file_name("home");
    fs::create_dir(&home).unwrap();
    let environment = [
        or("CARGO_HOME", ".cargo"),
        or("RUSTUP_HOME", ".rustup"),
        or("GIT_CONFIG_GLOBAL", ".gitconfig"),
        ("USERPROFILE".to_owned(), home.clone()),
        ("LOCALAPPDATA".to_owned(), home),
    ];
    let finish = |mut command: Command| {
        command.envs(environment.clone()).current_dir(&code);
        let output = command.stderr(Stdio::inherit()).output().unwrap();
        assert!(output.status.success(), "{command:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    let bin = rig.place.folder.join("bin");
    let sepulkit = |arguments: &[&str]| {
        let mut command = rig.command_for(program::path(&bin, program::CLI));
        command.args(arguments);
        finish(command)
    };

    let mut install = rig.command_for("cargo");
    install.args(["run", "--profile", "handover", "--locked", "-p"]);
    install.args(["sepulkit-cli", "--", "handover", "--desktop"]);
    println!("{}", finish(install));
    println!("{}", sepulkit(&["versions"]));
    let first = rig.state().current.unwrap();
    sepulkit(&["trust"]);
    sepulkit(&["model", &given("SEPULKIT_LIVE_MODEL")]);
    let id = sepulkit(&["new"]);

    run(async {
        let talk = Talk::named(&id);
        let mut client = rig.client().await;
        client.open(&talk, Some(20)).await;
        let session = SessionKey::new(&HostId::here(), &talk.session);
        let store = Store::new(rig.place.folder.join("desktop")).unwrap();
        store.save_state(State {
            shown: Some((session, talk.chat.clone())),
            ..State::default()
        });
        drop(store);
        let mut app = rig.command_for(program::path(&bin, program::DESKTOP));
        let mut app = app.envs(environment.clone()).spawn().unwrap();
        let _apps = Apps(&rig);
        let shown = || windows::of_programs_in(&rig.place.folder).first().copied();
        wait_until("a window that works", || {
            shown().is_some() && rig.log().contains("a window works")
        });
        let before = shown().unwrap();
        let place = windows::place(before.window);

        windows::write(before.window, &given("SEPULKIT_LIVE_TASK"));
        windows::press(before.window, VK_RETURN as u8);
        let started = |it: &Follower| it.chat(&talk).active_turn.as_ref().map(|it| it.id.clone());
        let turn = client.until("the prompt", started).await;
        windows::write(before.window, DRAFT);

        // A terminal that follows the agent goes on, too.
        let mut follow = rig.command_for(program::path(&bin, program::CLI));
        let mut follow = follow.args(["wait", &id]).spawn().unwrap();
        let end = loop {
            let _ = timeout(Duration::from_secs(1), client.next()).await;
            let mut turns = client.chat(&talk).turns.iter();
            if let Some(end) = turns.find(|it| it.id == turn) {
                break end.clone();
            }
            let cost = client.extra(&talk).cost;
            if cost.is_some_and(|it| it.nanos / 1_000_000_000 >= limit) {
                client.stop(&talk, &turn).await.unwrap();
            }
        };
        println!("{:?}\n{}", client.extra(&talk).cost, text(&end));
        assert_eq!(end.state, TurnState::Complete);
        assert!(follow.wait().unwrap().success());

        println!("{}", sepulkit(&["versions"]));
        let last = rig.state().current.unwrap();
        assert_ne!(last, first);
        let windows = windows::of_programs_in(&rig.versions().folder(&last));
        assert_eq!(windows.len(), 1);
        assert_eq!(windows::place(windows[0].window), place);
        let drafts = store::look(&rig.place.folder.join("desktop")).drafts;
        let draft = drafts.iter().find(|saved| saved.chat == talk.chat).unwrap();
        assert_eq!(draft.draft.prompt().plain_text(), DRAFT);
        windows::close(windows[0].window as _);
        wait_until("no window", || shown().is_none());
        assert!(app.wait().unwrap().success());
    });
}
