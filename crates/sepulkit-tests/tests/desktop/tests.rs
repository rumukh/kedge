//! What people do with the app.

use std::{
    env,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
#[cfg(windows)]
use std::{
    fs::File,
    os::windows::fs::OpenOptionsExt as _,
    panic,
    process::{Child, Command},
};

use ahp_types::state::{ChatState, PendingMessageKind, ToolCallState, TurnState};
#[cfg(windows)]
use ahp_types::{notifications::PartialSessionSummary, state::SessionStatus};
#[cfg(not(target_os = "macos"))]
use gpui_kit::size;
use gpui_kit::{App, MouseButton, Pixels, Point, Window, point, px, test::TestWindowExt as _};
use sepulkit_desktop::{
    change::Versioned,
    folder::Folder,
    sessions::{Background, State},
    settings::{Appearance, Settings, TextSize},
    store::{self, Saved, Store},
    view::{frame::Frame, next::Here, pane::Pane},
};
#[cfg(windows)]
use sepulkit_desktop::{key::HostId, link::Update};
use sepulkit_editor::Part;
use sepulkit_link::{
    choices::{Choice, What},
    extension,
    place::Place,
};
#[cfg(windows)]
use sepulkit_tests::STAYS;
use sepulkit_tests::script::{self, Step, call, prompt, say};
use serde_json::json;
use tokio::runtime::Runtime;
#[cfg(windows)]
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::SW_MINIMIZE};

use crate::{
    boards,
    copilot::Copilot,
    devices,
    driver::{Driver, Part as Process, Test, play as play_with},
    endurance, extensions, finding, mentions, outcome, pictures,
    rig::{Rig, calls},
};
#[cfg(windows)]
use crate::{
    desktop,
    driver::{log, show_failure},
    heavy,
    lists::add_launcher,
    published, screen, speed, versions, windows,
};
#[cfg(not(target_os = "macos"))]
use crate::{driver::SCALE, wander};

pub const ALL: &[Test] = &[
    #[cfg(windows)]
    ("the_program_starts_and_ends", || one_part("program")),
    #[cfg(windows)]
    ("a_closed_window_is_in_nobodys_way", || {
        one_part("program/stays");
    }),
    ("a_whole_task", || one_part("a_whole_task")),
    ("prompts_go_out_now_or_later", || one_part("now_or_later")),
    ("waiting_prompts_can_be_changed", || one_part("waiting")),
    ("the_user_allows_and_denies", || one_part("questions")),
    ("the_user_stops_the_agent", || one_part("stop")),
    ("the_user_sees_what_goes_on_in_the_background", || {
        one_part("background");
    }),
    ("a_window_that_leaves_sends_nothing", || one_part("leaving")),
    ("a_session_gets_another_model", || one_part("models")),
    ("files_are_dropped", || one_part("drops")),
    ("trust_can_be_taken_back", || one_part("trust")),
    // Only Windows keeps others away from a file.
    #[cfg(windows)]
    ("a_session_can_be_tried_again", || {
        let rig = Rig::with_host();
        Process::start(&rig, "locked/before").finish();
        rig.kill_host();
        let mut files = std::fs::read_dir(rig.place.folder.join("sessions")).unwrap();
        let file = files.next().unwrap().unwrap().path();
        let lock = File::options().read(true).share_mode(0).open(file);
        rig.start_host();
        let part = Process::start(&rig, "locked/after");
        rig.wait_for_file("seen");
        drop(lock.unwrap());
        rig.tell("unlocked");
        part.finish();
    }),
    ("a_host_can_come_late", || {
        let rig = Rig::with_host();
        Process::start(&rig, "late/before").finish();
        rig.kill_host();
        let part = Process::start(&rig, "late/after");
        rig.wait_for_file("alone");
        rig.start_host();
        part.finish();
    }),
    ("the_first_page_takes_the_keys_from_nobody", || {
        for place in ["page", "commands", "search"] {
            let rig = Rig::new();
            let part = Process::start(&rig, &format!("first/{place}"));
            rig.wait_for_file("elsewhere");
            rig.start_host();
            part.finish();
        }
    }),
    ("prompts_go_out_in_order_or_not_at_all", || {
        let rig = Rig::with_host();
        let part = Process::start(&rig, "away");
        rig.wait_for_file("trusted");
        rig.kill_host();
        rig.wait_for_file("sent");
        rig.start_host();
        part.finish();
    }),
    ("waiting_prompts_can_be_changed_without_a_host", || {
        let rig = Rig::with_host();
        let part = Process::start(&rig, "change");
        rig.wait_for_file("waits");
        rig.kill_host();
        rig.wait_for_file("changed");
        rig.start_host();
        part.finish();
    }),
    ("sessions_are_renamed_archived_and_deleted", || {
        one_part("sessions");
    }),
    ("files_and_skills_are_suggested", || one_part("suggestions")),
    // Elsewhere, nobody can go to another window without a person.
    #[cfg(windows)]
    ("whoever_looks_away_is_told", || one_part("alerts")),
    // Elsewhere, nobody can ask what the taskbar shows.
    #[cfg(windows)]
    ("a_minimized_window_has_the_right_name", || {
        one_part("minimized");
    }),
    ("what_comes_while_nobody_is_there_stays_new", || {
        one_part("nobody");
    }),
    ("settings_count_at_once_and_stay", || {
        let rig = Rig::with_host();
        Process::start(&rig, "settings/before").finish();
        Process::start(&rig, "settings/after").finish();
    }),
    #[cfg(windows)]
    ("a_switch_makes_sepulkit_start_with_windows", || {
        let rig = Rig::with_host();
        let command = add_launcher(&rig.place.folder);
        let part = Process::start(&rig, "settings/autostart");
        rig.wait_for_file("on");
        assert_eq!(rig.lists.command(), Some(command));
        // As the Task Manager does it.
        rig.lists.mark(3);
        rig.tell("switched-off");
        rig.wait_for_file("on-again");
        assert!(rig.lists.command().is_some() && !rig.lists.has_mark());
        rig.tell("seen");
        rig.wait_for_file("off");
        assert_eq!(rig.lists.command(), None);
        rig.lists.forbid();
        rig.tell("forbidden");
        part.finish();
    }),
    // For other systems, releases don't have the app.
    #[cfg(windows)]
    ("the_settings_lead_to_the_latest_release", || {
        devices::in_the_background(async || {
            let (rig, _, releases) = published::server().await;
            releases.publish(&rig, "0.2.0");
            let place = (published::PLACE, releases.address.as_ref());
            Process::start_with(&rig, "settings/update", &[place]).finish();
        });
    }),
    // Nobody can say on which screen a window of macOS is.
    #[cfg(not(target_os = "macos"))]
    ("nothing_is_cut_off_on_screens_with_another_scale", || {
        for scale in ["1.25", "1.5", "2"] {
            let scale = (SCALE, scale.as_ref());
            Process::start_with(&Rig::with_host(), "scales", &[scale]).finish();
        }
    }),
    ("sessions_of_copilot_can_go_on", || {
        let copilot = Copilot::new();
        let rig = Rig::with_copilot(copilot.home());
        write_session(&copilot, &rig);
        rig.start_host();
        Process::start(&rig, "copilot").finish();
    }),
    ("a_new_user_is_asked_where_nobody_works_yet", || {
        let copilot = Copilot::new();
        let rig = Rig::of_new_user(copilot.home());
        write_session(&copilot, &rig);
        rig.start_host();
        Process::start(&rig, "new_user").finish();
    }),
    ("everything_is_as_it_was_after_a_restart", || {
        let rig = Rig::with_host();
        Process::start(&rig, "restart/before").finish();
        Process::start(&rig, "restart/after").finish();
    }),
    ("a_crash_loses_nothing", || {
        let rig = Rig::with_host();
        let before = Process::start(&rig, "crash/before");
        rig.wait_for_file("typed");
        rig.wait_for_draft(|it| it.draft.prompt().plain_text() == "Half a sen");
        before.kill();
        Process::start(&rig, "crash/after").finish();
    }),
    (
        "a_panel_of_an_extension_comes_and_works",
        extensions::a_panel_comes_and_works,
    ),
    (
        "a_panel_can_have_all_kinds_of_parts",
        extensions::a_panel_can_have_all_kinds_of_parts,
    ),
    (
        "a_board_is_played_with_the_mouse_and_the_keyboard",
        boards::a_board_is_played_with_the_mouse_and_the_keyboard,
    ),
    (
        "what_extensions_draw_is_in_the_conversation",
        extensions::results_and_code_are_drawn,
    ),
    (
        "users_run_commands_of_extensions",
        extensions::users_run_commands,
    ),
    (
        "a_theme_of_an_extension_changes_the_window",
        extensions::a_theme_changes_the_window,
    ),
    (
        "users_manage_extensions_in_the_window",
        extensions::users_manage_extensions,
    ),
    (
        "an_app_that_crashes_shows_nothing_of_extensions",
        extensions::an_app_that_crashes_gets_safe,
    ),
    (
        "each_device_has_its_own_extensions",
        extensions::each_device_has_its_own,
    ),
    (
        "a_turn_ends_with_what_it_has_changed",
        outcome::a_turn_ends_with_what_it_has_changed,
    ),
    (
        "what_an_agent_has_changed_can_be_taken_back",
        outcome::what_an_agent_has_changed_can_be_taken_back,
    ),
    ("what_was_written_outlives_its_session", || {
        let rig = Rig::with_host();
        let part = Process::start(&rig, "gone/before");
        rig.wait_for_file("session.txt");
        let session = std::fs::read_to_string(rig.marks().join("session.txt")).unwrap();
        let end = rig.sepulkit(&["delete", &session]).status().unwrap();
        assert!(end.success());
        part.finish();
        // As if the app had ended just before this was written.
        std::fs::remove_dir_all(rig.place.folder.join("desktop/drafts")).unwrap();
        Process::start(&rig, "gone/after").finish();
    }),
    #[cfg(windows)]
    (
        "a_window_changes_with_the_host",
        versions::a_window_changes_with_the_host,
    ),
    #[cfg(windows)]
    (
        "nothing_that_the_user_writes_gets_lost",
        versions::nothing_that_the_user_writes_gets_lost,
    ),
    #[cfg(windows)]
    (
        "a_session_on_another_device_comes_along",
        versions::a_session_on_another_device_comes_along,
    ),
    #[cfg(windows)]
    (
        "a_text_in_a_panel_comes_along",
        versions::a_text_in_a_panel_comes_along,
    ),
    #[cfg(windows)]
    (
        "a_window_in_use_can_stay_after_all",
        versions::a_window_in_use_can_stay_after_all,
    ),
    #[cfg(windows)]
    (
        "windows_can_die_at_any_moment_of_a_change",
        versions::windows_can_die_at_any_moment_of_a_change,
    ),
    #[cfg(windows)]
    (
        "a_window_that_doesnt_work_leads_back",
        versions::a_window_that_doesnt_work_leads_back,
    ),
    (
        "a_restart_of_the_host_leaves_the_user_where_they_are",
        || {
            devices::in_the_background(async || {
                let rig = Rig::with_host();
                let mut client = rig.client().await;
                let talk = client.new_session(&rig).await;
                for number in 1..=15 {
                    let answer = say(&format!("Answer {number}."));
                    client.ask(&talk, &prompt("Go on", &[answer])).await;
                }
                let part = Process::start(&rig, "reading");
                rig.wait_for_file("reads");
                rig.kill_host();
                rig.start_host();
                let mut client = rig.client().await;
                client.open(&talk, Some(1)).await;
                let last = prompt("Go on", &[say("Answer 16.")]);
                client.ask(&talk, &last).await;
                part.finish();
            });
        },
    ),
    ("the_host_can_be_restarted", || {
        let rig = Rig::with_host();
        let part = Process::start(&rig, "host");
        rig.wait_for_file("works");
        rig.kill_host();
        // The next one could be there before the window has seen that this one is gone.
        rig.wait_for_file("written");
        rig.start_host();
        part.finish();
    }),
];

/// These take long or cost money.
pub const ON_REQUEST: &[Test] = &[
    #[cfg(windows)]
    ("measure", speed::measure),
    #[cfg(windows)]
    ("measure_beside_a_heavy_panel", heavy::measure),
    #[cfg(windows)]
    ("measure_beside_boards", heavy::measure_beside_boards),
    #[cfg(windows)]
    ("measure_among_drawings", heavy::measure_among_drawings),
    #[cfg(windows)]
    ("measure_among_images", heavy::measure_among_images),
    #[cfg(windows)]
    ("on_screen", screen::on_screen),
    // On macOS, the window would be on the screen, and nobody can say who sees it.
    #[cfg(not(target_os = "macos"))]
    ("wander", wander::wander),
    ("endurance", endurance::endurance),
    // For whoever wants to see their own sessions of Copilot in Sepulkit. `SEPULKIT_TEST_COPILOT` is
    // Copilot's folder. The pictures in `SEPULKIT_PICTURES` are as private as the sessions.
    ("look_at_copilot", || {
        let home = env::var_os("SEPULKIT_TEST_COPILOT").expect("SEPULKIT_TEST_COPILOT is missing");
        let rig = Rig::with_copilot(Path::new(&home));
        // Only what's opened is copied.
        rig.set(&json!({ "import_in_background": false }));
        rig.start_host();
        Process::start(&rig, "look").finish();
    }),
    ("live_extension", extensions::a_real_model_extends_the_app),
    #[cfg(windows)]
    ("record_demo", crate::demo::record),
    ("live_task", || {
        let rig = Rig::new();
        let host = real_host();
        // Nothing of the user's own sessions should be in the pictures.
        let copilot = rig.place.folder.parent().unwrap().join("copilot");
        let variables = [
            ("SEPULKIT_HOST", host.as_os_str()),
            ("COPILOT_HOME", copilot.as_os_str()),
        ];
        Process::start_with(&rig, "live/before", &variables).finish();
        Process::start_with(&rig, "live/after", &variables).finish();
        let end = rig.sepulkit(&["stop-host"]).status().unwrap();
        assert!(end.success());
    }),
    #[cfg(windows)]
    (
        "live_change",
        versions::a_real_agent_changes_sepulkit_and_goes_on,
    ),
];

/// The host that people get, and not the one for tests.
pub fn real_host() -> PathBuf {
    let program = env::current_exe().unwrap();
    let mut folders = program.ancestors();
    let folder = folders.find(|it| it.ends_with("debug") || it.ends_with("release"));
    let host = format!("sepulkit-host{}", env::consts::EXE_SUFFIX);
    let host = folder.unwrap().join(host);
    assert!(host.exists(), "build sepulkit-host first");
    host
}

fn one_part(name: &str) {
    let rig = Rig::with_host();
    Process::start(&rig, name).finish();
}

impl Rig {
    /// A part of the test leaves this file when it has come so far.
    pub fn wait_for_file(&self, name: &str) {
        let file = self.marks().join(name);
        crate::rig::wait_until(name, || file.exists());
    }

    /// Leaves one for the part.
    pub fn tell(&self, name: &str) {
        std::fs::write(self.marks().join(name), "").unwrap();
    }

    /// Waits until the app has saved such a draft, and that it's the one on the screen. From then on, it can crash.
    /// Mostly that takes less than a second, but on a busy disk, nobody knows.
    pub fn wait_for_draft(&self, is_it: impl Fn(&Saved) -> bool) {
        let folder = self.place.folder.join("desktop");
        crate::rig::wait_until("a draft on the disk", || {
            let loaded = store::look(&folder);
            let Some((session, chat)) = &loaded.state.shown else {
                return false;
            };
            let mut drafts = loaded.drafts.iter();
            drafts.any(|it| it.belongs_to(session, chat) && is_it(it))
        });
    }
}

/// Plays the part with this name.
pub fn play(part: &str) {
    match part {
        #[cfg(windows)]
        "program" => program(),
        #[cfg(windows)]
        "demo" => crate::demo::play(),
        #[cfg(windows)]
        "program/stays" => program_that_stays(),
        "a_whole_task" => play_with(a_whole_task),
        "now_or_later" => play_with(now_or_later),
        "waiting" => play_with(waiting),
        "questions" => play_with(questions),
        "stop" => play_with(stop),
        "background" => play_with(background),
        "leaving" => play_with(leaving),
        "models" => play_with(models),
        "drops" => play_with(drops),
        "trust" => play_with(trust),
        #[cfg(windows)]
        "locked/before" => play_with(before_it_is_locked),
        #[cfg(windows)]
        "locked/after" => play_with(while_it_is_locked),
        "late/before" => play_with(one_session),
        "late/after" => play_with(without_a_host),
        "first/page" => play_with(on_a_page_before_the_host),
        "first/commands" => play_with(in_the_commands_before_the_host),
        "first/search" => play_with(in_the_search_before_the_host),
        "away" => play_with(send_without_a_host),
        "change" => play_with(change_without_a_host),
        "sessions" => play_with(sessions),
        "suggestions" => play_with(suggestions),
        #[cfg(windows)]
        "alerts" => play_with(alerts),
        #[cfg(windows)]
        "minimized" => play_with(rename_while_minimized),
        "nobody" => play_with(nobody_is_there),
        "settings/before" => play_with(change_settings),
        "settings/after" => play_with(see_settings),
        #[cfg(windows)]
        "settings/autostart" => play_with(start_with_windows),
        #[cfg(windows)]
        "settings/update" => play_with(update_from_settings),
        #[cfg(not(target_os = "macos"))]
        "scales" => play_with(scales),
        "copilot" => play_with(imported),
        "new_user" => play_with(new_user),
        "restart/before" => play_with(before_a_restart),
        "restart/after" => play_with(after_a_restart),
        "crash/before" => play_with(before_a_crash),
        "crash/after" => play_with(after_a_crash),
        "gone/before" => play_with(outlive_a_session),
        "gone/after" => play_with(start_over),
        "reading" => play_with(read_while_the_host_restarts),
        "host" => play_with(while_the_host_restarts),
        finding::PART => finding::play(),
        finding::LONG_PART => finding::play_long(),
        finding::PANEL_PART => finding::play_beside_a_panel(),
        mentions::PART => mentions::play(),
        mentions::COPILOT_PART => mentions::play_with_copilot(),
        mentions::SERVER_PART => mentions::play_with_server(),
        #[cfg(windows)]
        "measure" => speed::play_measure(),
        #[cfg(windows)]
        "heavy" => heavy::play(),
        #[cfg(windows)]
        "heavy/drawings" => heavy::play_among_drawings(),
        #[cfg(windows)]
        "heavy/images" => heavy::play_among_images(),
        #[cfg(windows)]
        "on_screen" => screen::play(),
        #[cfg(not(target_os = "macos"))]
        "wander" => play_with(wander::walk),
        "endurance" => play_with(endurance::person::live),
        "look" => play_with(look_at_copilot),
        "live/before" => play_with(live_before),
        "live/after" => play_with(live_after),
        part if part.starts_with("boards/") => boards::play(part),
        part if part.starts_with("outcome/") => outcome::play(part),
        part => extensions::play(part),
    }
}

pub fn data() -> PathBuf {
    env::var_os("SEPULKIT_FOLDER").unwrap().into()
}

/// Where the rig wants the agent to work.
pub fn project() -> String {
    let project = data().parent().unwrap().join("project");
    project.to_str().unwrap().to_owned()
}

/// The same as [`Rig::marks`].
pub fn marks() -> PathBuf {
    data().parent().unwrap().to_owned()
}

pub fn tell_the_rig(name: &str) {
    std::fs::write(marks().join(name), "").unwrap();
}

/// Waits until the rig has left this file.
pub async fn until_told(app: &mut Driver, name: &str) {
    while !marks().join(name).exists() {
        app.wait(Duration::from_millis(5)).await;
    }
}

/// This command won't end before [`release`].
pub fn hold(id: &str) {
    std::fs::write(data().join(format!("{id}.hold")), "").unwrap();
}

pub fn release(id: &str) {
    std::fs::remove_file(data().join(format!("{id}.hold"))).unwrap();
}

/// The first session, in a trusted folder.
pub async fn start(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    choose_folder(app).await;
    app.click("trust");
    app.until_editor().await;
}

pub async fn choose_folder(app: &mut Driver) {
    app.write(&project());
    app.press("enter");
    app.until_pane("folder", |pane, cx| pane.folder(cx).is_some())
        .await;
}

pub async fn send(app: &mut Driver, title: &str, steps: &[Step]) {
    app.write(&prompt(title, steps));
    app.press("enter");
}

/// The first lines of the prompts that wait, and when the agent gets them.
pub fn waiting_prompts(pane: &Pane, cx: &App) -> Vec<(String, PendingMessageKind)> {
    let chat = pane.state(cx);
    let waiting = chat.and_then(|chat| chat.queued_messages.as_ref());
    let waiting = waiting.into_iter().flatten().map(|waiting| {
        let line = waiting.message.text.lines().next().unwrap_or_default();
        (
            line.to_owned(),
            waiting.kind.unwrap_or(PendingMessageKind::Queued),
        )
    });
    waiting.collect()
}

/// The first lines of the prompts that the agent has got.
pub fn asked(pane: &Pane, cx: &App) -> Vec<String> {
    let turns = pane.state(cx).into_iter().flat_map(|chat| &chat.turns);
    let lines = turns.map(|turn| turn.message.text.lines().next().unwrap_or_default());
    lines.map(str::to_owned).collect()
}

pub fn is_called(pane: &Pane, title: &str, cx: &App) -> bool {
    pane.title(cx).is_some_and(|it| *it == *title)
}

fn is_connected(frame: &Frame, cx: &App) -> bool {
    frame.hosts().read(cx).here().is_connected()
}

/// Whether the host says that the folder of these tests is trusted.
fn is_trusted(frame: &Frame, cx: &App) -> bool {
    let project = project();
    frame.hosts().read(cx).here().trusts(&Folder::new(project))
}

fn is_changing(pane: &Pane, cx: &App) -> bool {
    pane.editor.read(cx).changing().is_some()
}

pub fn draft(pane: &Pane, cx: &App) -> String {
    pane.editor.read(cx).draft().prompt().plain_text()
}

/// What the list says about the session with this title.
pub fn state_of(frame: &Frame, title: &str, cx: &App) -> Option<State> {
    let mut entries = frame.hosts().read(cx).entries();
    let entry = entries.find(|entry| entry.title == title && !entry.is_archived)?;
    Some(entry.state)
}

/// The app in a process of its own. The other tests start it in theirs.
#[cfg(windows)]
struct Program(Child);

#[cfg(windows)]
impl Program {
    /// What a double click does.
    fn start() -> Self {
        Self::start_and_stay(Duration::ZERO)
    }

    /// The same, but its process is still there for so long after its end.
    fn start_and_stay(time: Duration) -> Self {
        let mut app = Command::new(env!("CARGO_BIN_EXE_sepulkit-test-desktop"));
        app.env(STAYS, time.as_millis().to_string());
        Self(app.spawn().unwrap())
    }

    fn is_there(&mut self) -> bool {
        self.0.try_wait().unwrap().is_none()
    }

    /// Waits for its window.
    fn window(&mut self) -> HWND {
        let mut window = None;
        crate::rig::wait_until("a window", || {
            assert_eq!(self.0.try_wait().unwrap(), None, "it has ended");
            window = windows::of(self.0.id());
            window.is_some()
        });
        window.unwrap()
    }

    /// Returns as soon as its window is gone.
    fn close(&mut self) {
        windows::close(self.window());
        while windows::of(self.0.id()).is_some() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Waits until it has ended as it should.
    fn finish(mut self) {
        let end = crate::rig::end_of(&mut self.0);
        assert!(end.success(), "{end}");
    }
}

#[cfg(windows)]
impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

#[cfg(windows)]
fn assert_all_is_well() {
    // GPUI has some of its own, because it can't find the mouse on this desktop.
    let is_ours = |line: &str| line.contains("ERROR sepulkit") || line.contains("WARN sepulkit");
    assert!(!log().lines().any(is_ours), "there are problems in the log");
}

#[cfg(windows)]
fn program() {
    desktop::assert_hidden();
    panic::set_hook(Box::new(show_failure));
    // Whoever only asks this doesn't get a window.
    let mut question = Command::new(env!("CARGO_BIN_EXE_sepulkit-test-desktop"));
    let answer = question.arg("--version").output().unwrap();
    let words = String::from_utf8_lossy(&answer.stdout);
    assert!(answer.status.success() && words.starts_with("sepulkit-desktop "));

    let mut app = Program::start();
    app.window();
    // A second one only shows the window of the first.
    Program::start().finish();
    assert!(app.is_there(), "the first one has ended");
    // But not if that one is just closing.
    for _ in 0..3 {
        app.close();
        let mut next = Program::start();
        next.window();
        std::mem::replace(&mut app, next).finish();
    }
    app.close();
    app.finish();
    let state = std::fs::read_to_string(data().join("desktop/window.json")).unwrap();
    assert!(state.contains("width"), "{state}");
    assert!(log().contains("the app was started again"));
    assert_all_is_well();
}

/// While others use all processors, Windows can take long until the process of a closed window is
/// gone.
#[cfg(windows)]
fn program_that_stays() {
    desktop::assert_hidden();
    panic::set_hook(Box::new(show_failure));
    // Returns the rest of the line.
    let until_host_says = |words: &str| {
        let mut rest = None;
        crate::rig::wait_until(words, || {
            let log = std::fs::read_to_string(data().join("logs/host.log"));
            let log = log.unwrap_or_default();
            let mut lines = log.lines().filter_map(|line| line.split_once(words));
            rest = lines.next().map(|(_, rest)| rest.to_owned());
            rest.is_some()
        });
        rest.unwrap()
    };
    let mut first = Program::start_and_stay(Duration::from_secs(600));
    let window = until_host_says("a window works connection=");
    let (connection, _) = window.split_once(' ').unwrap();
    first.close();
    let mut second = Program::start();
    second.window();
    // The first one also doesn't answer the door any more.
    Program::start().finish();
    // Otherwise, a new version would wait for that window.
    let gone = until_host_says("a client has gone connection=");
    assert_eq!(gone, connection);
    assert!(first.is_there() && second.is_there());
    second.close();
    second.finish();
    assert_all_is_well();
}

async fn a_whole_task(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.picture("1-start");
    app.write(&project());
    app.press("enter");
    app.until_pane("folder", |pane, cx| pane.folder(cx).is_some())
        .await;
    app.picture("2-trust");
    app.click("trust");
    app.until_editor().await;
    let script = [
        Step {
            think: "Let me see.".into(),
            ..call("run", json!({ "id": "look", "lines": 3 }))
        },
        say("Everything is **fine**."),
    ];
    app.write(&prompt("Have a look", &script));
    app.picture("3-prompt");
    app.press("enter");
    app.until_turns(1).await;
    app.until_pane("title", |pane, cx| is_called(pane, "Have a look", cx))
        .await;
    // The user is looking at it, so it isn't news.
    app.until_it("a quiet list", |frame, cx| {
        state_of(frame, "Have a look", cx) == Some(State::Quiet)
    })
    .await;
    app.picture("4-done");
}

/// Before the agent has started its command, a prompt for now would come first.
async fn until_running(app: &mut Driver) {
    app.until_chat("a running command", |chat| {
        let turn = chat.active_turn.as_ref();
        let runs = |call: &ToolCallState| matches!(call, ToolCallState::Running(_));
        turn.is_some_and(|turn| calls(&turn.response_parts).any(runs))
    })
    .await;
}

async fn now_or_later(app: &mut Driver) {
    start(app).await;
    hold("first");
    let first = call("run", json!({ "id": "first" }));
    send(app, "Start", &[first, say("Never said")]).await;
    until_running(app).await;

    app.write(&prompt("Later", &[say("Third")]));
    app.press("alt-enter");
    app.until_pane("prompt for later", |pane, cx| {
        waiting_prompts(pane, cx) == [("Later".into(), PendingMessageKind::Queued)]
    })
    .await;
    app.write(&prompt("Now", &[say("Second")]));
    app.picture("two-ways");
    app.click("send");
    app.until_pane("prompt for now", |pane, cx| {
        let waiting = waiting_prompts(pane, cx);
        waiting.contains(&("Now".into(), PendingMessageKind::Steering)) && waiting.len() == 2
    })
    .await;
    // This call can't go on in the background.
    let waits_for = |place: usize| ("waits-for", place);
    app.until_label(waits_for(0), "waits for the end of a call")
        .await;
    assert_eq!(app.label(waits_for(1)), "after this turn");
    app.picture("waiting");
    release("first");
    app.until_turns(3).await;
    assert_eq!(app.look(asked), ["Start", "Now", "Later"]);

    // The model takes nothing before it's done.
    hold("reply");
    let reply = Step {
        think: "Every run builds the index again. What else could be slow?".into(),
        held: Some("reply".into()),
        ..say("It's the index")
    };
    send(app, "Why is it slow?", &[reply]).await;
    app.until_pane("what Enter does", |pane, _| {
        pane.placeholder()
            .starts_with("Enter tells the agent before its next step")
    })
    .await;
    app.picture("thinks");
    send(app, "Look at the disk, too", &[say("It's fine.")]).await;
    app.until_label(waits_for(0), "waits for the model").await;
    app.hover(waits_for(0));
    app.wait(Duration::from_millis(1_200)).await;
    app.picture("waits-for-the-model");
    #[cfg(not(target_os = "macos"))]
    {
        app.write("And then");
        app.window(|window, _| window.resize(size(px(560.0), px(400.0))));
        app.wait(Duration::from_millis(500)).await;
        app.picture("smallest");
        for button in ["model", "stop", "later", "send"] {
            app.assert_not_cut(button);
        }
    }
    release("reply");
    app.until_turns(5).await;
}

async fn waiting(app: &mut Driver) {
    start(app).await;
    hold("first");
    let first = call("run", json!({ "id": "first" }));
    send(app, "Start", &[first, say("Done")]).await;
    until_running(app).await;
    for title in ["One", "Two", "Three"] {
        app.write(title);
        app.press("alt-enter");
        app.until_pane("empty prompt", |pane, cx| draft(pane, cx).is_empty())
            .await;
    }
    let is = |expected: &'static [&'static str]| {
        move |pane: &Pane, cx: &App| {
            let waiting = waiting_prompts(pane, cx).into_iter();
            waiting
                .map(|(line, _)| line)
                .eq(expected.iter().map(|it| it.to_string()))
        }
    };
    app.until_pane("three waiting prompts", is(&["One", "Two", "Three"]))
        .await;

    // Changes that the user hasn't sent yet aren't lost.
    app.press("alt-up");
    app.press("enter");
    app.until_pane("prompt in the editor", is_changing).await;
    app.write("?");
    app.press("escape");
    app.until_pane("empty prompt", |pane, cx| {
        !is_changing(pane, cx) && pane.is_blank(cx)
    })
    .await;
    assert!(app.look(|pane, cx| !pane.can_close(cx)));
    app.press("alt-up");
    app.press("enter");
    app.press("backspace");
    app.press("enter");
    app.until_pane("nothing to save", Pane::can_close).await;

    // The last one goes up, and the one below it is changed. The draft stays.
    app.write("A draft");
    app.press("alt-up");
    app.press_exactly("alt-up");
    app.until_pane("new order", is(&["One", "Three", "Two"]))
        .await;
    app.press("down");
    app.press("enter");
    app.until_pane("prompt in the editor", is_changing).await;
    app.picture("changing");
    app.write(" and a half");
    app.press("enter");
    app.until_pane("changed prompt", is(&["One", "Three", "Two and a half"]))
        .await;
    app.until_pane("draft", |pane, cx| draft(pane, cx) == "A draft")
        .await;

    // Whoever only changes the text doesn't change when the agent gets it.
    let (now, later) = (PendingMessageKind::Steering, PendingMessageKind::Queued);
    let has = |text: &'static str, kind: PendingMessageKind| {
        move |pane: &Pane, cx: &App| waiting_prompts(pane, cx).contains(&(text.to_owned(), kind))
    };
    // Until the host has answered, the buttons of a changed prompt don't work.
    app.until_pane("nothing on its way", |pane, cx| {
        pane.saved(cx).is_some_and(|saved| saved.outbox.is_empty())
    })
    .await;
    app.click(("when", 2_usize));
    app.until_pane("one for now", has("Two and a half", now))
        .await;
    for (key, text, kind) in [
        ("enter", "Two and a half!", now),
        ("alt-enter", "Two and a half!!", later),
    ] {
        // It's the first one now.
        app.press("alt-up");
        app.press("up");
        app.press("up");
        app.press("enter");
        app.until_pane("prompt in the editor", is_changing).await;
        app.write("!");
        app.press(key);
        app.until_pane("changed prompt", has(text, kind)).await;
    }
    app.until_pane("same order", is(&["One", "Three", "Two and a half!!"]))
        .await;

    // If the host can't save it, it isn't lost, and it isn't sent twice.
    let id = app.look(|pane, _| pane.key.id().to_owned());
    let file = data().join("sessions").join(format!("{id}.db"));
    let file = rusqlite::Connection::open(file).unwrap();
    file.execute_batch("BEGIN EXCLUSIVE").unwrap();
    app.press("alt-up");
    app.press("enter");
    app.until_pane("prompt in the editor", is_changing).await;
    app.write("!");
    app.press("enter");
    app.until_pane("a word about the disk", |pane, _| pane.trouble().is_some())
        .await;
    app.picture("not-saved");
    // By then, it has come once more.
    app.wait(Duration::from_secs(1)).await;
    drop(file);
    app.until_pane("same order", is(&["One", "Three", "Two and a half!!!"]))
        .await;
    assert_eq!(app.look(draft), "A draft");

    app.press("alt-up");
    app.press("up");
    app.press("delete");
    app.until_pane("one prompt less", is(&["One", "Two and a half!!!"]))
        .await;
    // Without the list, there's still a sign if another session needs the user.
    app.press("ctrl-shift-l");
    app.picture("no-list");
    release("first");
    app.until_turns(3).await;
}

async fn questions(app: &mut Driver) {
    start(app).await;
    let ask = |id: &str| call("run", json!({ "id": id, "ask": true }));
    send(app, "May I?", &[ask("yes"), ask("no"), say("Fine")]).await;
    for (index, is_allowed) in [(0, true), (1, false)] {
        app.until_chat("a question", |chat| {
            let turn = chat.active_turn.as_ref();
            let parts = turn
                .map(|turn| &turn.response_parts[..])
                .unwrap_or_default();
            let is_asked =
                |call: &ToolCallState| matches!(call, ToolCallState::PendingConfirmation(_));
            calls(parts).nth(index).is_some_and(is_asked)
        })
        .await;
        app.until_it("a list that says so", |frame, cx| {
            state_of(frame, "May I?", cx) == Some(State::Asks)
        })
        .await;
        app.picture(if is_allowed {
            "question"
        } else {
            "second-question"
        });
        app.answer(is_allowed).await;
    }
    app.until_turns(1).await;
    app.until_chat("the right answers", |chat| {
        let mut calls = calls(&chat.turns[0].response_parts);
        let first = calls
            .next()
            .is_some_and(|it| matches!(it, ToolCallState::Completed(_)));
        first
            && calls
                .next()
                .is_some_and(|it| matches!(it, ToolCallState::Cancelled(_)))
    })
    .await;
}

async fn stop(app: &mut Driver) {
    start(app).await;
    hold("long");
    send(
        app,
        "Work",
        &[call("run", json!({ "id": "long" })), say("Done")],
    )
    .await;
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    app.write("Not yet");
    app.press("alt-enter");
    app.until_pane("waiting prompt", |pane, cx| {
        waiting_prompts(pane, cx).len() == 1
    })
    .await;
    let is_stopped = |chat: &ChatState| {
        let last = chat.turns.last();
        last.is_some_and(|turn| turn.state == TurnState::Cancelled)
    };
    // The first Escape only says what the second one does.
    app.press("escape");
    app.wait(Duration::from_millis(300)).await;
    app.picture("escape");
    assert!(app.look(|pane, cx| pane.state(cx).unwrap().active_turn.is_some()));
    app.press("escape");
    app.until_chat("the end of the turn", is_stopped).await;
    // It waits until the user says so.
    app.until_pane("waiting prompt", |pane, cx| {
        waiting_prompts(pane, cx).len() == 1
    })
    .await;
    app.picture("stopped");
    app.click(("start", 0_usize));
    app.until_chat("the other turn", |chat| {
        chat.active_turn.is_none() && chat.turns.len() == 2
    })
    .await;

    send(app, "Again", &[call("run", json!({ "id": "long" }))]).await;
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    app.click("stop");
    app.until_chat("the end of the turn", is_stopped).await;
}

/// What's above the prompt about it: the line about all of them, and for each command what it's for
/// or how it has ended.
fn strip(pane: &Pane, cx: &App) -> Vec<String> {
    let Some(strip) = pane.strip(cx) else {
        return Vec::new();
    };
    let head = strip.head.map(|head| head.text);
    let about = strip.commands.into_iter().map(|command| command.about);
    head.into_iter().chain(about).collect()
}

async fn until_strip(app: &mut Driver, expected: &[&str]) {
    app.until_pane(&format!("{expected:?}"), |pane, cx| {
        strip(pane, cx) == expected
    })
    .await;
}

/// Commands that go on when their calls have returned. Stopping the agent doesn't stop them.
async fn background(app: &mut Driver) {
    start(app).await;
    for id in ["server", "build", "long"] {
        hold(id);
    }
    let both = script::calls([
        (
            "run",
            json!({ "id": "server", "lines": 2, "background": "server" }),
        ),
        ("run", json!({ "id": "build", "background": "task" })),
    ]);
    send(app, "Start both", &[both, say("They run.")]).await;
    app.until_turns(1).await;
    until_strip(
        app,
        &["2 in the background", "server", "the agent waits for it"],
    )
    .await;
    // It's going to work again, so nobody should say that it's done.
    app.until_it("an agent that waits", |frame, cx| {
        let mut entries = frame.hosts().read(cx).entries();
        entries.any(|it| it.state == State::Works && it.background == Background::Runs)
    })
    .await;
    app.picture("folded");
    app.click("fold-background");
    app.click(("output", 0_usize));
    app.until_pane("output", |pane, _| {
        pane.output() == Some("line 0 of server\nline 1 of server")
    })
    .await;
    app.picture("output");

    let endless = call("run", json!({ "id": "long" }));
    send(app, "Work", &[endless, say("Never.")]).await;
    until_running(app).await;
    app.press("escape");
    app.press("escape");
    let stopped = "The agent has stopped, but this goes on:";
    until_strip(app, &[stopped, "server", ""]).await;
    app.picture("stopped");
    app.click(("stop-this", 0_usize));
    until_strip(app, &[stopped, ""]).await;
    release("build");
    until_strip(app, &["has ended with exit code 0"]).await;
    app.until_it("an end that nobody has heard of", |frame, cx| {
        let mut entries = frame.hosts().read(cx).entries();
        entries.any(|it| it.background == Background::HasEnded)
    })
    .await;
    app.picture("ended");
    // The agent doesn't know it yet, so the output is still there.
    app.click(("output", 0_usize));
    app.until_pane("output", |pane, _| {
        pane.output()
            .is_some_and(|it| it.starts_with("build is done"))
    })
    .await;
    app.click(("hide-end", 0_usize));
    until_strip(app, &[]).await;

    send(
        app,
        "Again",
        &[call("run", json!({ "id": "one", "background": "server" }))],
    )
    .await;
    app.until_turns(3).await;
    // Usually, it has ended before its call returns, and then there's nothing to say about it. On a busy computer, it
    // may be too slow for that.
    let goes_on = |call: &ToolCallState| match call {
        ToolCallState::Completed(call) => {
            let details = call.structured_content.as_ref();
            details.and_then(|it| it.get("ended")) == Some(&json!("goes_on"))
        }
        _ => false,
    };
    let is_late = app.look(|pane, cx| {
        let turn = &pane.state(cx).unwrap().turns[2];
        calls(&turn.response_parts).any(goes_on)
    });
    match is_late {
        true => until_strip(app, &["has ended with exit code 0"]).await,
        false => assert!(app.look(strip).is_empty(), "it has ended before its call"),
    }
    app.press("f1");
    app.write("background");
    app.picture("commands");
    app.press("escape");
}

/// The window of the next version has everything that's in this one. If both sent it, the agent
/// would get it twice. If the next one fails, this one goes on.
async fn leaving(app: &mut Driver) {
    start(app).await;
    send(app, "First", &[say("Yes")]).await;
    app.until_turns(1).await;

    app.write(&prompt("Second", &[say("Yes")]));
    let written = app.look(draft);
    let frame = app.frame.clone();
    let late = app.window(|_, cx| frame.update(cx, |frame, cx| frame.hand_over(cx)));
    assert_eq!(late.drafts[0].draft.prompt().plain_text(), written);
    app.press("enter");
    app.wait(Duration::from_secs(1)).await;
    assert_eq!(app.look(asked), ["First"]);
    app.window(|_, cx| frame.update(cx, |frame, cx| frame.set_leaving(false, cx)));
    app.until_turns(2).await;
    assert_eq!(app.look(asked), ["First", "Second"]);
}

async fn models(app: &mut Driver) {
    start(app).await;
    let name = |pane: &Pane, cx: &App| pane.model(cx).map(|model| model.id);
    let before = app
        .until("a model", |frame, cx| name(frame.pane()?.read(cx), cx))
        .await;
    // For a session that doesn't exist yet.
    app.press("ctrl-m");
    app.press("down");
    app.picture("menu");
    app.press("enter");
    app.until_pane("another model", |pane, cx| {
        name(pane, cx) != Some(before.clone())
    })
    .await;
    send(app, "Hello", &[say("Hi")]).await;
    app.until_turns(1).await;
    app.until_pane("the chosen model", |pane, cx| {
        let used = pane
            .state(cx)
            .and_then(|chat| chat.turns[0].message.model.clone());
        used.is_some_and(|used| Some(used.id) == name(pane, cx))
    })
    .await;
    // And back, in the session.
    app.press("ctrl-m");
    app.press("up");
    app.press("enter");
    app.until_pane("the first model again", |pane, cx| {
        name(pane, cx) == Some(before.clone())
    })
    .await;

    // With this one, a long conversation costs more. So that's up to the user.
    let context = |pane: &Pane, cx: &App| {
        let choice = pane.model(cx)?;
        extension::context_of(&choice).map(str::to_owned)
    };
    let limit = |pane: &Pane, cx: &App| pane.extra(cx).context.map(|context| context.limit);
    let normal = app
        .until("the normal size", |frame, cx| {
            let pane = frame.pane()?.read(cx);
            let is_normal = context(pane, cx)? == extension::DEFAULT_CONTEXT;
            limit(pane, cx).filter(|_| is_normal)
        })
        .await;
    app.press("ctrl-m");
    app.press("alt-c");
    app.picture("long-context");
    app.press("enter");
    app.until_pane("a long context", |pane, cx| {
        context(pane, cx).as_deref() == Some(extension::LONG_CONTEXT)
            && limit(pane, cx) > Some(normal)
    })
    .await;
    app.picture("long");
    app.press("ctrl-m");
    app.click(("context", 0_usize));
    app.until_pane("the normal size again", |pane, cx| {
        limit(pane, cx) == Some(normal)
    })
    .await;

    // A new session can start with it.
    app.press("ctrl-n");
    app.until_pane("page for a new session", |pane, _| pane.is_new())
        .await;
    app.press("enter");
    app.until_editor().await;
    app.press("ctrl-m");
    app.press("alt-c");
    app.press("enter");
    let long = Step {
        tokens: 60_000,
        ..say("Hi")
    };
    send(app, "Long", &[long]).await;
    app.until_turns(1).await;
    app.until_pane("a long context from the start", |pane, cx| {
        !pane.is_new() && limit(pane, cx) > Some(normal)
    })
    .await;

    // Another level isn't free with this model.
    let price = "price-of-level";
    let place =
        |app: &mut Driver| app.window(|window, _| window.find(("choice", 0_usize)).bounds());
    app.press("ctrl-m");
    app.until_there(price).await;
    app.picture("price");
    assert!(app.label(price).contains(" about 0.06 credits, "));
    let before = place(app);
    app.press("down");
    assert!(app.label(price).starts_with("This model "));
    assert_eq!(place(app), before);
    app.press("up");
    app.press("tab");
    app.press("enter");
    app.until_pane("another level", |pane, cx| {
        pane.extra(cx).cost_of_new_level.is_none()
    })
    .await;
    app.press("ctrl-m");
    assert!(!app.is_there(price));
}

async fn sessions(app: &mut Driver) {
    start(app).await;
    send(app, "One", &[say("1")]).await;
    app.until_turns(1).await;
    app.press("f2");
    app.write("Another name");
    app.press("enter");
    app.until_it("another name", |frame, cx| {
        state_of(frame, "Another name", cx).is_some()
    })
    .await;

    // The folder of the first session is the first choice for the next one.
    app.press("ctrl-n");
    app.until_pane("page for a new session", |pane, _| pane.is_new())
        .await;
    app.press("enter");
    app.until_editor().await;
    send(app, "Two", &[say("2")]).await;
    app.until_turns(1).await;
    app.press("ctrl-tab");
    app.until_pane("the first session", |pane, cx| {
        is_called(pane, "Another name", cx)
    })
    .await;
    app.press("ctrl-k");
    app.write("two");
    app.press("enter");
    app.until_pane("the second session", |pane, cx| is_called(pane, "Two", cx))
        .await;

    // The other one doesn't have to be open for this. Below the name of the project, it's the
    // second one, because the search is over.
    app.choose_in_menu(("session", 2_usize), 3).await;
    app.until_it("an archived session", |frame, cx| {
        state_of(frame, "Another name", cx).is_none()
    })
    .await;
    app.until_pane("the second session", |pane, cx| is_called(pane, "Two", cx))
        .await;

    app.press("ctrl-shift-a");
    app.until_it("an archived session", |frame, cx| {
        state_of(frame, "Two", cx).is_none()
    })
    .await;
    app.press("ctrl-shift-a");
    app.until_it("the session again", |frame, cx| {
        state_of(frame, "Two", cx).is_some()
    })
    .await;
    app.press("ctrl-shift-u");
    app.until_it("something new", |frame, cx| {
        state_of(frame, "Two", cx) == Some(State::New)
    })
    .await;
    ask_to_delete(app).await;
    // Whoever presses Enter twice hasn't read the question.
    app.press("enter");
    app.wait(Duration::from_millis(500)).await;
    app.until_pane("the session is still there", |pane, cx| {
        is_called(pane, "Two", cx)
    })
    .await;
    delete(app).await;
    app.until_it("one session less", |frame, cx| {
        state_of(frame, "Two", cx).is_none() && frame.pane().is_none()
    })
    .await;
}

/// Returns when the question is there.
pub async fn ask_to_delete(app: &mut Driver) {
    app.press("f1");
    app.write("delete");
    app.press("enter");
    app.wait(Duration::from_millis(500)).await;
    app.picture("delete");
}

pub async fn delete(app: &mut Driver) {
    ask_to_delete(app).await;
    app.press("tab");
    app.press("enter");
}

/// A picture that takes a moment to read. No other format is as easy to write.
fn bitmap(width: u32, height: u32) -> Vec<u8> {
    let (head, size) = (54, width * height * 4);
    let mut file = b"BM".to_vec();
    let mut add = |numbers: &[u32]| file.extend(numbers.iter().flat_map(|it| it.to_le_bytes()));
    let planes_and_bits = 1 | 32 << 16;
    add(&[
        head + size,
        0,
        head,
        40,
        width,
        height,
        planes_and_bits,
        0,
        size,
        0,
        0,
        0,
        0,
    ]);
    file.extend((0..size).map(|index| (index / 977) as u8));
    file
}

/// Places where people drop files. In CI, the window is small, so this has to be below everything
/// that may be above the session.
pub fn beside_the_text(window: &Window) -> Point<Pixels> {
    let size = window.viewport_size();
    point(size.width * 0.6, size.height * 0.35)
}

pub fn into_the_text(window: &Window) -> Point<Pixels> {
    let button = window.find("send").bounds();
    point(window.viewport_size().width * 0.6, button.top() - px(20.0))
}

async fn drops(app: &mut Driver) {
    let project = PathBuf::from(project());
    let files = ["one.rs", "two.rs", "three.rs", "four.rs"].map(|name| project.join(name));
    for file in &files {
        std::fs::write(file, "").unwrap();
    }
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.drop_files(std::slice::from_ref(&project), beside_the_text);
    app.until_pane("folder", |pane, cx| pane.folder(cx).is_some())
        .await;
    app.click("trust");
    app.until_editor().await;

    // For GPUI, it matters whether the last thing was a key or the mouse.
    app.press("x");
    app.drop_files(&files[..1], beside_the_text);
    app.press("x");
    app.drop_files(&files[1..2], into_the_text);
    app.window(|window, cx| window.hover("send", cx));
    app.drop_files(&files[2..3], beside_the_text);
    app.window(|window, cx| window.hover("send", cx));
    app.drop_files(&files[3..], into_the_text);
    // This is nothing but a click.
    app.click("model");
    app.press("escape");
    app.picture("dropped");
    let mut dropped = app.look(|pane, cx| {
        let draft = pane.editor.read(cx).draft();
        let files = draft.prompt().parts.iter().filter_map(|part| match part {
            Part::File(file) => Some(file.label.clone()),
            _ => None,
        });
        files.collect::<Vec<_>>()
    });
    dropped.sort();
    assert_eq!(dropped, ["four.rs", "one.rs", "three.rs", "two.rs"]);

    // The prompt waits until an image is read. It isn't lost if the user goes on somewhere else.
    let picture = project.join("picture.bmp");
    std::fs::write(&picture, bitmap(1_280, 860)).unwrap();
    let is_busy = |app: &Driver| app.frame_now(|frame, cx| frame.is_busy(cx));
    assert!(!is_busy(app));
    app.drop_files(&[picture], beside_the_text);
    // The window of another version wouldn't have it.
    assert!(is_busy(app));
    app.press("enter");
    app.press("ctrl-n");
    app.press("ctrl-tab");
    app.until_turns(1).await;
    app.until_chat("the image", |chat| {
        let attached = chat.turns[0].message.attachments.as_ref();
        attached.is_some_and(|attached| attached.len() == 1)
    })
    .await;
    assert!(!is_busy(app));
    app.until_images(1).await;
    app.picture("image");

    for key in ["f6", "home", "tab", "enter"] {
        app.press(key);
    }
    let seen = app.until_large_image().await;
    let label = "picture.bmp, 1280 × 860 · ";
    assert!(seen.label.starts_with(label), "{}", seen.label);
    app.picture("large-image");
    // It lies in the folder of the app then, for another program. In tests, nobody starts that.
    app.press("ctrl-o");
    let store = app.window(|_, cx| cx.global::<Store>().folder().join("opened"));
    let copies = || {
        let folders = std::fs::read_dir(&store).into_iter().flatten().flatten();
        let files = folders.flat_map(|it| std::fs::read_dir(it.path()).into_iter().flatten());
        let names = files.flatten().map(|it| it.file_name().into_string());
        names.flatten().collect::<Vec<_>>()
    };
    app.until_it("a copy", |_, _| copies() == ["picture.png"])
        .await;
    app.press("escape");
    assert!(app.frame_now(|frame, _| frame.open_viewer().is_none()));

    // The agent shows what it has made.
    let page = project.join("page.png");
    std::fs::write(&page, pictures::window(2, 1_200, 800)).unwrap();
    app.press("f6");
    app.until_editor().await;
    let answer = "It looks like this now:\n\n![The new page](page.png)\n\nDo you like it?";
    app.write(&prompt("Show me the page", &[say(answer)]));
    app.press("enter");
    app.until_turns(2).await;
    app.until_images(1).await;
    app.picture("answer");
}

async fn trust(app: &mut Driver) {
    start(app).await;
    app.until_it("trust", is_trusted).await;
    // Somebody takes it back, for example with `sepulkit`.
    let hosts = app.hosts();
    let link = app.window(|_, cx| hosts.read(cx).here().link.clone());
    link.trust(&Folder::new(project()), false).await.unwrap();
    app.until_it("no trust", |frame, cx| !is_trusted(frame, cx))
        .await;
    app.until_there("trust").await;
    send(app, "Hello", &[say("Hi")]).await;
    app.wait(Duration::from_millis(300)).await;
    app.picture("asks-again");
    assert!(app.look(|pane, cx| pane.is_new() && draft(pane, cx).starts_with("Hello")));
    app.press("alt-n");
    app.press("enter");
    app.until_turns(1).await;
    app.until_pane("no trust", |pane, cx| pane.extra(cx).trusted == Some(false))
        .await;
}

async fn one_session(app: &mut Driver) {
    start(app).await;
    send(app, "Remember me", &[say("Yes")]).await;
    app.until_turns(1).await;
}

#[cfg(windows)]
async fn before_it_is_locked(app: &mut Driver) {
    one_session(app).await;
    app.write("Half a sen");
}

#[cfg(windows)]
async fn while_it_is_locked(app: &mut Driver) {
    app.until_there("again").await;
    app.picture("locked");
    // Nothing goes out, but it's still there.
    assert_eq!(app.look(draft), "Half a sen");
    app.press("enter");
    assert_eq!(app.look(draft), "Half a sen");
    app.click("again");
    app.wait(Duration::from_millis(100)).await;
    app.until_there("again").await;
    tell_the_rig("seen");
    until_told(app, "unlocked").await;
    app.click("again");
    app.until_turns(1).await;
    app.until_editor().await;
    app.write("tence");
    app.press("enter");
    app.until_turns(2).await;
    assert_eq!(app.look(asked), ["Remember me", "Half a sentence"]);
}

/// The app is there before the host.
async fn without_a_host(app: &mut Driver) {
    app.until_pane("same session", |pane, _| !pane.is_new())
        .await;
    app.wait(Duration::from_millis(500)).await;
    assert!(app.look(|pane, cx| pane.title(cx).is_none() && !is_called(pane, "", cx)));
    // Nobody can give it another name before it's clear what it's called now.
    app.press("f2");
    app.until_editor().await;
    ask_to_delete(app).await;
    app.press("escape");
    app.wait(Duration::from_millis(500)).await;

    app.press("ctrl-n");
    app.until_pane("page for a new session", |pane, _| pane.is_new())
        .await;
    choose_folder(app).await;
    app.until_editor().await;
    // The user has already said that it's trusted, but only the host knows that.
    assert!(!app.is_there("trust"));
    send(app, "Hello", &[say("Hi")]).await;
    app.wait(Duration::from_millis(300)).await;
    app.picture("waits");
    assert!(app.look(|pane, cx| draft(pane, cx).starts_with("Hello")));
    tell_the_rig("alone");
    app.until_it("trust", is_trusted).await;
    assert!(!app.is_there("trust"));
    app.press("enter");
    app.until_turns(1).await;
}

/// Whoever has no session yet gets the page for the first one when the host is there. This user is
/// already somewhere else.
async fn until_the_first_page(app: &mut Driver) {
    tell_the_rig("elsewhere");
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
}

async fn on_a_page_before_the_host(app: &mut Driver) {
    app.press("ctrl-shift-d");
    app.until_dialog(true).await;
    until_the_first_page(app).await;
    app.press("escape");
    app.until_dialog(false).await;
    choose_folder(app).await;
}

async fn in_the_commands_before_the_host(app: &mut Driver) {
    app.press("f1");
    until_the_first_page(app).await;
    app.write("settings");
    app.press("enter");
    app.until_dialog(true).await;
    app.press("escape");
    app.until_dialog(false).await;
    choose_folder(app).await;
}

async fn in_the_search_before_the_host(app: &mut Driver) {
    app.press("ctrl-k");
    until_the_first_page(app).await;
    app.write("x");
    app.until_it("search", |frame, cx| {
        frame.list().read(cx).wish.search == "x"
    })
    .await;
    app.press("escape");
    choose_folder(app).await;
    app.click("trust");
    app.until_editor().await;
    // A click on nothing doesn't lead the keys away either.
    app.click_at(point(px(30.0), px(500.0)), MouseButton::Left, 1);
    app.until_editor().await;
}

async fn send_without_a_host(app: &mut Driver) {
    start(app).await;
    app.until_it("trust", is_trusted).await;
    tell_the_rig("trusted");
    app.until_it("lost connection", |frame, cx| !is_connected(frame, cx))
        .await;

    // One that the user takes back.
    send(app, "Never mind", &[say("Never said")]).await;
    app.until_pane("prompt on its way", |pane, cx| {
        draft(pane, cx).is_empty() && !pane.is_blank(cx)
    })
    .await;
    app.wait(Duration::from_millis(600)).await;
    app.picture("on-its-way");
    assert!(app.is_there(("unsent", 0_usize)));
    // It already goes into this folder, to this model.
    app.click("change");
    app.press("ctrl-m");
    app.until_editor().await;
    assert!(app.look(|pane, cx| pane.folder(cx).is_some()));
    delete(app).await;
    app.until_it("no session", |frame, _| frame.pane().is_none())
        .await;

    // The next ones arrive in their order.
    app.press("ctrl-n");
    app.until_pane("page for a new session", |pane, _| pane.is_new())
        .await;
    choose_folder(app).await;
    app.until_editor().await;
    for title in ["One", "Two", "Three"] {
        send(app, title, &[say(title)]).await;
    }
    app.until_pane("empty prompt", |pane, cx| draft(pane, cx).is_empty())
        .await;
    tell_the_rig("sent");
    app.until_turns(3).await;
    assert_eq!(app.look(asked), ["One", "Two", "Three"]);
    app.wait(Duration::from_millis(500)).await;
    let count = app.frame_now(|frame, cx| frame.hosts().read(cx).entries().count());
    assert_eq!(count, 1);
}

async fn change_without_a_host(app: &mut Driver) {
    start(app).await;
    hold("first");
    hold("second");
    let [first, second] = ["first", "second"].map(|id| call("run", json!({ "id": id })));
    send(app, "Start", &[first, second, say("Done")]).await;
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    send_later(app, "Later").await;
    app.until_pane("waiting prompt", wait_there(&["Later"]))
        .await;
    tell_the_rig("waits");
    app.until_it("lost connection", |frame, cx| !is_connected(frame, cx))
        .await;

    // The host still has the old text. The user goes on with the new one.
    for _ in 0..2 {
        app.press("alt-up");
        change_first_line(app, "!").await;
    }
    // The host has never heard of these. The order stays as it was.
    for title in ["One", "Never mind", "Two"] {
        send_later(app, title).await;
    }
    app.wait(Duration::from_millis(600)).await;
    app.picture("on-their-way");
    app.press("alt-up");
    app.press("up");
    app.press("delete");
    app.press("up");
    change_first_line(app, "?").await;
    app.picture("changed");
    tell_the_rig("changed");
    app.until_pane("all of them", wait_there(&["Later!!", "One?", "Two"]))
        .await;
    // The first one was lost with the host.
    let _ = std::fs::remove_file(data().join("first.hold"));
    release("second");
    app.until_turns(4).await;
    assert_eq!(app.look(asked), ["Start", "Later!!", "One?", "Two"]);
}

/// Sends a prompt that the agent gets after its turn.
pub async fn send_later(app: &mut Driver, title: &str) {
    app.write(&prompt(title, &[say(title)]));
    app.press("alt-enter");
    app.until_pane("empty prompt", |pane, cx| draft(pane, cx).is_empty())
        .await;
}

/// Whether these wait at the host, in this order.
fn wait_there(lines: &'static [&'static str]) -> impl Fn(&Pane, &App) -> bool {
    move |pane, cx| {
        let waiting = waiting_prompts(pane, cx);
        let is_later = |(_, kind): &(String, _)| *kind == PendingMessageKind::Queued;
        waiting.iter().all(is_later) && waiting.iter().map(|(line, _)| line).eq(lines)
    }
}

/// Opens the selected prompt in the list of those that wait, adds something to its first line, and
/// saves it.
pub async fn change_first_line(app: &mut Driver, more: &str) {
    app.press("enter");
    app.until_pane("prompt in the editor", is_changing).await;
    app.press_exactly(match cfg!(target_os = "macos") {
        true => "cmd-up",
        false => "ctrl-home",
    });
    app.press("end");
    app.write(more);
    app.press("enter");
    app.until_pane("empty prompt", |pane, cx| {
        !is_changing(pane, cx) && draft(pane, cx).is_empty()
    })
    .await;
}

async fn suggestions(app: &mut Driver) {
    let project = PathBuf::from(project());
    let skill = project.join(".agents/skills/tidy");
    std::fs::create_dir_all(&skill).unwrap();
    let about = "---\nname: tidy\ndescription: Puts everything in its place\n---\nTidy up.\n";
    std::fs::write(skill.join("SKILL.md"), about).unwrap();
    std::fs::create_dir(project.join("src")).unwrap();
    std::fs::write(project.join("src/look.rs"), "").unwrap();
    start(app).await;
    app.write("See @look");
    let has = |label: &'static str| {
        move |pane: &Pane, cx: &App| {
            let suggested = pane.editor.read(cx).suggested();
            suggested.first().is_some_and(|it| it.label == label)
        }
    };
    app.until_pane("the file", has("look.rs")).await;
    app.picture("file");
    app.press("enter");
    app.until_pane("the file in the prompt", |pane, cx| {
        let draft = pane.editor.read(cx).draft();
        let mut parts = draft.prompt().parts.iter();
        parts.any(|part| matches!(part, Part::File(file) if file.path.ends_with("look.rs")))
    })
    .await;
    app.write(&prompt("", &[say("I see.")]));
    app.press("enter");
    app.until_turns(1).await;

    app.write("/ti");
    app.until_pane("the skill", has("/tidy")).await;
    app.picture("skill");
    app.press("enter");
    app.until_pane("the skill in the prompt", |pane, cx| {
        draft(pane, cx) == "/tidy "
    })
    .await;
    // The next session in this folder knows it from the start.
    app.press("ctrl-n");
    app.press("enter");
    app.until_editor().await;
    app.write("/ti");
    app.until_pane("the skill", has("/tidy")).await;
    app.press("enter");
    // Another session can be named, too.
    app.write("See");
    app.press("enter");
}

/// Nobody draws the window then, but the taskbar shows what it's called.
#[cfg(windows)]
async fn rename_while_minimized(app: &mut Driver) {
    one_session(app).await;
    let window = windows::of(std::process::id()).unwrap() as isize;
    windows::show(window, SW_MINIMIZE);
    let hosts = app.hosts();
    let link = app.window(|_, cx| hosts.read(cx).here().link.clone());
    let session = app.look(|pane, _| pane.key.session.clone());
    link.rename(&session, "Another name").await.unwrap();
    app.until_it("new name in the taskbar", |_, _| {
        windows::title(window) == "Another name – Sepulkit"
    })
    .await;
}

#[cfg(windows)]
async fn alerts(app: &mut Driver) {
    start(app).await;
    hold("long");
    hold("more");
    let long = call("run", json!({ "id": "long" }));
    let ask = call("run", json!({ "id": "more", "ask": true }));
    send(app, "Work", &[long, ask, say("All **done**.")]).await;
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    app.leave().await;
    release("long");
    let texts = |frame: &Frame| -> Vec<String> {
        let alerts = frame.alerts().iter();
        alerts
            .map(|alert| format!("{}: {}", alert.title, alert.text))
            .collect()
    };
    app.until_it("a notification", |frame, _| {
        texts(frame) == ["Work: The agent needs your answer."]
    })
    .await;
    // Nobody can answer what they haven't seen.
    app.come_back().await;
    app.until_it("no notification", |frame, _| frame.alerts().is_empty())
        .await;
    app.answer(true).await;
    app.leave().await;
    release("more");
    app.until_it("another one", |frame, _| {
        texts(frame) == ["Work: All done."]
    })
    .await;
    // Whoever is back doesn't need it any more.
    app.come_back().await;
    app.until_it("a quiet list", |frame, cx| {
        frame.alerts().is_empty() && state_of(frame, "Work", cx) == Some(State::Quiet)
    })
    .await;

    // An agent can also fail as soon as it works, and its start doesn't take the news back.
    app.leave().await;
    let count = 50;
    let hosts = app.hosts();
    app.window(|_, cx| {
        hosts.update(cx, |hosts, cx| {
            let updates = (0..count).flat_map(short_session);
            updates.for_each(|update| hosts.take(&HostId::here(), update, cx));
        });
    });
    app.until_it("a notification for each of them", |frame, _| {
        frame.alerts().len() == count
    })
    .await;
    app.wait(Duration::from_millis(500)).await;
    assert_eq!(app.frame_now(|frame, _| frame.alerts().len()), count);
}

/// What the host says about a session whose agent fails right after its start.
#[cfg(windows)]
fn short_session(number: usize) -> [Update; 3] {
    let session = format!("ahp-session:/short-{number}");
    let summary = json!({
        "resource": session,
        "title": "Short",
        "status": SessionStatus::Idle.bits(),
        "provider": "sepulkit",
        "createdAt": "2026-06-10T12:00:00Z",
        "modifiedAt": "2026-06-10T12:00:00Z",
    });
    let change = |status: SessionStatus| Update::SessionChanged {
        session: session.clone(),
        changes: Box::new(PartialSessionSummary {
            status: Some(status.bits()),
            ..PartialSessionSummary::default()
        }),
    };
    [
        Update::SessionAdded(serde_json::from_value(summary).unwrap()),
        change(SessionStatus::InProgress),
        change(SessionStatus::Error),
    ]
}

/// As if this app was installed, so that the page with the settings has everything.
pub fn install(app: &mut Driver) -> Runtime {
    let runtime = Runtime::new().unwrap();
    let place = Place::from_env().unwrap();
    let here = Here {
        versioned: Versioned::new(place.clone(), &place.folder.join("versions/0.1.0")),
        runtime: runtime.handle().clone(),
    };
    app.window(|_, cx| cx.set_global(here));
    runtime
}

/// The window stays in front, but nobody has touched anything for a while.
async fn nobody_is_there(app: &mut Driver) {
    start(app).await;
    let frame = app.frame.clone();
    let is = |state| move |frame: &Frame, cx: &App| state_of(frame, "Work", cx) == Some(state);
    for back in ["mouse", "key"] {
        hold(back);
        let work = call("run", json!({ "id": back }));
        send(app, "Work", &[work, say("Done")]).await;
        app.until_chat("work", |chat| chat.active_turn.is_some())
            .await;
        app.window(|_, cx| frame.update(cx, |frame, _| frame.go_away()));
        release(back);
        app.until_it("something new", is(State::New)).await;
        app.wait(Duration::from_millis(500)).await;
        assert!(app.frame_now(is(State::New)), "nobody has seen it");
        match back {
            "mouse" => app.move_to(point(px(600.0), px(300.0))),
            _ => app.press("shift-left"),
        }
        app.until_it("a quiet list", is(State::Quiet)).await;
    }
}

async fn change_settings(app: &mut Driver) {
    start(app).await;
    app.write("A prompt that says how large everything is.");
    let _runtime = install(app);
    // A list is only open as long as it has the keys. Otherwise, it would take them away from the page
    // at the first click.
    let first = ("choice", 0_usize);
    for list in ["ctrl-m", "f1"] {
        app.press(list);
        app.until_there(first).await;
        // It stays open if the user only goes to another window. But something else can take the keys meanwhile, such as
        // a click on a notification.
        #[cfg(windows)]
        if list == "f1" {
            app.leave().await;
            assert!(app.is_there(first));
        }
        app.press("ctrl-,");
        app.until_dialog(true).await;
        app.until_gone(first).await;
        #[cfg(windows)]
        if list == "f1" {
            app.come_back().await;
        }
        let middle = app.window(|window, _| window.viewport_size().width) * 0.5;
        app.click_at(point(middle, px(45.0)), MouseButton::Left, 1);
        app.press("escape");
        app.until_dialog(false).await;
        app.until_editor().await;
    }
    app.press("ctrl-,");
    app.wait(Duration::from_millis(500)).await;
    if cfg!(windows) {
        // It says why that doesn't work, and nothing else happens.
        app.click("update");
        app.wait(Duration::from_millis(500)).await;
        app.picture("no-update");
        app.click("update");
    } else {
        // For other systems, releases don't have the app.
        app.until_gone("update").await;
    }
    app.click(("appearance", 2_usize));
    app.click(("text", 3_usize));
    app.click(("enter", 1_usize));
    // The page names these keys, so they have to work there.
    app.press("ctrl-=");
    app.wait(Duration::from_millis(500)).await;
    app.picture("page");
    app.press("escape");
    app.until_editor().await;
    app.press("enter");
    app.until_pane("a new line", |pane, cx| draft(pane, cx).ends_with(".\n"))
        .await;
    app.picture("large");
}

/// Somebody also uses the Task Manager.
#[cfg(windows)]
async fn start_with_windows(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    let _runtime = install(app);
    let [off, on] = [0_usize, 1].map(|button| ("start-with-windows", button));
    app.press("ctrl-,");
    app.until_chosen(off).await;
    app.picture("off");
    app.click(on);
    app.until_chosen(on).await;
    app.picture("on");
    app.leave().await;
    tell_the_rig("on");
    until_told(app, "switched-off").await;
    app.come_back().await;
    app.until_chosen(off).await;
    app.picture("off-in-windows");
    app.click(on);
    app.until_chosen(on).await;
    tell_the_rig("on-again");
    until_told(app, "seen").await;
    app.click(off);
    app.until_chosen(off).await;
    // There's nothing any more that Windows could start.
    std::fs::remove_file(data().join(r"bin\sepulkit-supervisor.exe")).unwrap();
    app.click(on);
    app.until_chosen(off).await;
    app.picture("problem");
    app.leave().await;
    tell_the_rig("off");
    until_told(app, "forbidden").await;
    app.come_back().await;
    app.wait(Duration::from_millis(400)).await;
    app.click(on);
    app.until_chosen(off).await;
    app.picture("forbidden");
}
/// The host changes. Another test looks at what the window does then.
#[cfg(windows)]
async fn update_from_settings(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    let _runtime = install(app);
    app.press("ctrl-,");
    app.until_there("update").await;
    app.wait(Duration::from_millis(500)).await;
    app.click("update");
    app.until_it("a later release", |frame, cx| {
        frame.hosts().read(cx).here().update.next().is_some()
    })
    .await;
    app.picture("later");
    app.click("update");
    app.until_it("the new version", |frame, cx| {
        let host = frame.hosts().read(cx).here();
        let running = host.about.as_ref().and_then(|about| about.running.as_ref());
        running.is_some_and(|it| it.name == "0.2.0") && !host.update.is_under_way()
    })
    .await;
    app.until_label("go-back", "Go back to 0.1.0").await;
    app.wait(Duration::from_millis(500)).await;
    app.picture("changed");
}

async fn see_settings(app: &mut Driver) {
    app.until_editor().await;
    let settings = app.window(|_, cx| cx.global::<Settings>().clone());
    let expected = Settings {
        appearance: Appearance::Dark,
        text: TextSize::Huge,
        enter_is_new_line: true,
        ..Settings::default()
    };
    assert_eq!(settings, expected);
    app.picture("after");
}

#[cfg(not(target_os = "macos"))]
async fn scales(app: &mut Driver) {
    one_session(app).await;
    see_everything(app, "normal").await;
    let room = match &*env::var(SCALE).unwrap() {
        // A whole laptop, and as small as the window can be.
        "1.5" => size(px(960.0), px(540.0)),
        "2" => size(px(560.0), px(400.0)),
        _ => return,
    };
    app.press("ctrl-tab");
    app.window(|window, _| window.resize(room));
    app.wait(Duration::from_millis(500)).await;
    see_everything(app, "small").await;
}

/// Goes through everything that comes above the window or fills it.
#[cfg(not(target_os = "macos"))]
async fn see_everything(app: &mut Driver, size: &str) {
    let scale = format!("{}-{size}", env::var(SCALE).unwrap());
    app.picture(&format!("{scale}-session"));
    app.assert_not_cut("send");
    let dialogs = [
        ("settings", "ctrl-,", &["surface", "close", "devices"][..]),
        ("devices", "ctrl-shift-d", &["surface", "close", "pair"]),
        (
            "automations",
            "ctrl-shift-r",
            &["surface", "close", "new-automation"],
        ),
    ];
    for (name, keys, inside) in dialogs {
        app.press(keys);
        app.until_there("surface").await;
        app.wait(Duration::from_millis(500)).await;
        app.picture(&format!("{scale}-{name}"));
        for id in inside {
            app.assert_not_cut(*id);
        }
        app.click("close");
        app.until_gone("surface").await;
    }
    app.press("ctrl-m");
    app.wait(Duration::from_millis(300)).await;
    app.picture(&format!("{scale}-models"));
    app.assert_not_cut(("level", 0_usize));
    app.press("escape");
    app.press("f1");
    app.write("delete");
    app.wait(Duration::from_millis(300)).await;
    app.picture(&format!("{scale}-commands"));
    app.press("enter");
    app.until_there("ok").await;
    app.wait(Duration::from_millis(500)).await;
    app.picture(&format!("{scale}-delete"));
    for id in ["surface", "cancel", "ok"] {
        app.assert_not_cut(id);
    }
    app.click("cancel");
    app.until_gone("surface").await;
    app.press("ctrl-n");
    app.until_there(("found", 0_usize)).await;
    app.picture(&format!("{scale}-new"));
    app.assert_not_cut("browse");
    // It's in the same line as the field.
    app.assert_visible("browse");
    app.press("enter");
    app.until_editor().await;
    app.assert_visible("change");
    app.click("change");
    app.until_there(("found", 0_usize)).await;
    // Nobody trusts this one yet.
    app.write(data().to_str().unwrap());
    app.press("enter");
    app.until_there("ask").await;
    app.picture(&format!("{scale}-trust"));
    app.assert_visible("trust");
    app.assert_visible("ask");
    app.click("ask");
    app.until_editor().await;
}

/// As the Copilot CLI would have recorded it in the folder of the project, with a model that
/// doesn't exist any more.
fn write_session(copilot: &Copilot, rig: &Rig) {
    let mut log = copilot.session(1);
    let folder = rig.project();
    let about = format!(
        "id: {}\ncwd: {}\nclient_name: github/cli\nname: From Copilot\n",
        log.id,
        folder.display()
    );
    std::fs::write(log.folder.join("workspace.yaml"), about).unwrap();
    let image = log.image(&pictures::landscape(1, 900, 600));
    let ask = json!({ "content": "Ask somebody", "attachments": [image] });
    log.add("user.message", ask);
    log.call("0", "view", json!({ "path": "shot.png" }));
    let image = log.image(&pictures::window(1, 1_200, 800));
    let seen = json!({ "content": "It's an image.", "binaryResultsForLlm": [image] });
    let done = json!({ "toolCallId": "0", "success": true, "result": seen });
    log.add("tool.execution_complete", done);
    log.call("1", "task", json!({ "prompt": "Look." }));
    let started = json!({ "toolCallId": "1", "agentDescription": "The one who looks" });
    log.add_for("a", "subagent.started", started);
    let asked = json!({ "content": "Look.", "source": "agent-main" });
    log.add_for("a", "user.message", asked);
    log.add_for("a", "assistant.message", json!({ "content": "I see." }));
    log.add_for("a", "subagent.completed", json!({ "toolCallId": "1" }));
    log.result("1", "I see.");
    log.reply("They see.");
}

async fn imported(app: &mut Driver) {
    app.until_it("the session of Copilot", |frame, cx| {
        state_of(frame, "From Copilot", cx).is_some()
    })
    .await;
    app.press("ctrl-k");
    app.write("copilot");
    app.press("enter");
    app.until_pane("all of it", |pane, cx| {
        let import = pane.extra(cx).import;
        import.is_some_and(|import| !import.is_coming) && pane.state(cx).is_some()
    })
    .await;
    app.until_turns(1).await;
    app.until_images(2).await;
    app.picture("notes");

    // What a sub-agent did can be read, and that's all.
    app.press("f7");
    app.press("down");
    app.press("enter");
    app.until_pane("the sub-agent", |pane, cx| !pane.can_write(cx))
        .await;
    app.until_turns(1).await;
    app.picture("sub-agent");
    app.press("escape");
    app.until_pane("the conversation", |pane, cx| {
        pane.chat == pane.key.chat() && pane.can_write(cx)
    })
    .await;

    // Its model is gone, so nothing is sent before the user has chosen another one.
    app.until_editor().await;
    app.write(&prompt("Go on", &[say("Yes.")]));
    app.press("enter");
    app.wait(Duration::from_millis(300)).await;
    app.picture("no-model");
    app.click(("model", 1_usize));
    app.press("enter");
    app.until_pane("a model", |pane, cx| !pane.extra(cx).model_missing)
        .await;
    // Where nothing asks anyway, trust is only about what the agent follows.
    app.until_label(("ask-me", 0_usize), "Ask me every time")
        .await;
    app.press("alt-a");
    app.until_label(("ask-me", 0_usize), "Don't trust it").await;
    app.picture("no-questions");
    app.click(("trust-it", 0_usize));
    app.until_pane("trust", |pane, cx| pane.extra(cx).trusted == Some(true))
        .await;
    app.until_editor().await;
    app.press("enter");
    app.until_turns(2).await;
    app.picture("goes-on");
}

async fn new_user(app: &mut Driver) {
    async fn until_choice(app: &mut Driver, what: What, choice: Choice) {
        let is_chosen = |frame: &Frame, cx: &App| {
            let about = frame.hosts().read(cx).here().about.as_ref();
            let choices = about.and_then(|about| about.choices.as_ref());
            choices.is_some_and(|choices| choices.of(what) == choice)
        };
        app.until_it("choice", is_chosen).await;
    }
    let (import, keep) = (("import-all", 0_usize), ("keep-cache", 1_usize));
    // Whoever has used Copilot sees its sessions first.
    app.until_there(import).await;
    app.until_there(keep).await;
    app.until_enabled(keep).await;
    app.picture("1-asked");
    // After the first click, the other question may be in the same place. If the user hasn't
    // expected that, the second click doesn't answer it.
    app.window(|window, cx| {
        window.click(keep, cx);
        window.click(import, cx);
    });
    until_choice(app, What::KeepCache, Choice::On).await;
    assert!(app.is_there(import));

    // The page for their first session has the rest, and doesn't wait for it.
    app.press("ctrl-n");
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.until_there(import).await;
    app.picture("2-first-session");
    choose_folder(app).await;
    app.until_there("trust").await;
    assert!(!app.is_there(import), "one question at a time is enough");
    app.click("trust");
    app.until_editor().await;
    app.until_there(import).await;
    send(app, "Work", &[say("Done.")]).await;
    app.until_turns(1).await;
    until_choice(app, What::ImportAll, Choice::Open).await;

    // Whoever goes on without an answer isn't asked before every session, but it's in the settings.
    app.press("ctrl-n");
    app.until_there(("found", 0_usize)).await;
    assert!(!app.is_there(import));
    // On a laptop, not all of them are on the screen.
    #[cfg(not(target_os = "macos"))]
    app.window(|window, _| window.resize(size(px(960.0), px(540.0))));
    app.press("ctrl-,");
    app.until_there(("import-all-0", 1_usize)).await;
    app.wait(Duration::from_millis(500)).await;
    app.picture("3-settings");
    app.click(("import-all-0", 1_usize));
    until_choice(app, What::ImportAll, Choice::On).await;
    app.click(("keep-cache-0", 0_usize));
    until_choice(app, What::KeepCache, Choice::Off).await;
}

/// What the agent has said at the end.
fn answer(app: &Driver) -> String {
    app.look(|pane, cx| {
        let turns = &pane.state(cx).unwrap().turns;
        json!(turns.last().unwrap().response_parts).to_string()
    })
}

async fn live_before(app: &mut Driver) {
    // The first time, Copilot's runtime has to be downloaded.
    app.patience = Duration::from_secs(400);
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.wait(Duration::from_secs(3)).await;
    app.picture("1-first-start");
    app.write(&project());
    app.press("enter");
    app.until_pane("folder", |pane, cx| pane.folder(cx).is_some())
        .await;
    app.click("trust");
    app.until_editor().await;
    app.until_it("models", |frame, cx| {
        !frame.hosts().read(cx).here().models.is_empty()
    })
    .await;
    app.press("ctrl-m");
    app.write(&env::var("SEPULKIT_LIVE_MODEL").unwrap());
    app.picture("2-models");
    app.press("enter");
    app.until_editor().await;
    app.write(
        "Write a Python program that saves the first ten prime numbers in `primes.txt`, one in \
         each line. Run it, and tell me their sum in **one** short sentence.",
    );
    app.picture("3-prompt");
    app.press("enter");
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    for second in 1..=5 {
        app.wait(Duration::from_secs(1)).await;
        app.picture(&format!("4-work-{second}"));
    }
    app.until_turns(1).await;
    app.picture("5-done");
    let primes = std::fs::read_to_string(PathBuf::from(project()).join("primes.txt")).unwrap();
    assert_eq!(primes.lines().count(), 10, "{primes}");
    assert!(answer(app).contains("129"));

    // From now on, the agent has to ask.
    app.click("trust");
    app.press("down");
    app.press("enter");
    app.until_pane("no trust", |pane, cx| pane.extra(cx).trusted == Some(false))
        .await;
    app.write("Add the next prime number to the file.");
    app.press("enter");
    app.until_pane("a question", |pane, cx| pane.is_asking(cx))
        .await;
    app.answer(true).await;
    app.picture("6-question");
    while app.look(|pane, cx| pane.state(cx).unwrap().active_turn.is_some()) {
        app.wait(Duration::from_secs(2)).await;
        app.press("alt-y");
    }
    app.until_turns(2).await;
    app.picture("7-second-turn");
    app.write("Not sent yet");
}

async fn live_after(app: &mut Driver) {
    app.until_turns(2).await;
    app.until_pane("draft", |pane, cx| draft(pane, cx) == "Not sent yet")
        .await;
    app.picture("8-after-a-restart");
}

async fn before_a_restart(app: &mut Driver) {
    one_session(app).await;
    app.write("Half a sen");
    app.press("ctrl-shift-l");
    // A prompt for a session that doesn't exist yet.
    app.press("ctrl-n");
    app.press("enter");
    app.until_editor().await;
    app.write("A new idea");
    app.press("ctrl-tab");
    app.until_pane("the first session", |pane, cx| {
        is_called(pane, "Remember me", cx)
    })
    .await;
}

async fn after_a_restart(app: &mut Driver) {
    app.until_pane("same session", |pane, cx| {
        is_called(pane, "Remember me", cx)
    })
    .await;
    app.until_turns(1).await;
    app.until_pane("draft", |pane, cx| draft(pane, cx) == "Half a sen")
        .await;
    app.until_editor().await;
    app.picture("same");
    app.press("ctrl-tab");
    app.until_pane("the new idea", |pane, cx| {
        pane.is_new() && draft(pane, cx) == "A new idea" && pane.folder(cx).is_some()
    })
    .await;
}

async fn outlive_a_session(app: &mut Driver) {
    start(app).await;
    send(app, "Delete me", &[say("Fine")]).await;
    app.until_turns(1).await;
    app.write(&prompt("Take me along", &[say("Thanks")]));
    let id = app.look(|pane, _| pane.key.id().to_owned());
    std::fs::write(marks().join("session.new"), id).unwrap();
    std::fs::rename(marks().join("session.new"), marks().join("session.txt")).unwrap();
    app.until_there("start-over").await;
    app.picture("gone");
    app.press("enter");
    app.picture("cant-go");
    app.click("start-over");
    app.until_pane("page for a new session", |pane, _| pane.is_new())
        .await;
    choose_folder(app).await;
    app.until_editor().await;
    app.picture("over");
    app.press("enter");
    app.until_turns(1).await;
    assert_eq!(app.look(asked), ["Take me along"]);

    app.press("ctrl-n");
    app.press("enter");
    app.until_editor().await;
    app.write("Never saved");
    app.wait(Duration::from_secs(1)).await;
}

/// The app only knows that there was a page for a new session.
async fn start_over(app: &mut Driver) {
    app.until_pane("page for a new session", |pane, cx| {
        pane.is_new() && draft(pane, cx).is_empty() && pane.folder(cx).is_none()
    })
    .await;
    app.until_editor().await;
    app.write("Once more");
    app.until_pane("what the user writes", |pane, cx| {
        draft(pane, cx) == "Once more"
    })
    .await;
    app.picture("new");
}

async fn before_a_crash(app: &mut Driver) {
    one_session(app).await;
    // Nobody can write into a file as if it were a folder.
    let drafts = data().join("desktop").join("drafts");
    let aside = drafts.with_extension("aside");
    while std::fs::rename(&drafts, &aside).is_err() {
        app.wait(Duration::from_millis(5)).await;
    }
    std::fs::write(&drafts, "").unwrap();
    app.type_in("Half ");
    app.until_it("word about the disk", |frame, _| {
        frame.not_saved().is_some()
    })
    .await;
    app.picture("not-saved");
    // It only closes if the user knows what that means.
    app.press("ctrl-q");
    app.wait(Duration::from_millis(500)).await;
    app.picture("close");
    app.press("enter");
    app.wait(Duration::from_millis(500)).await;
    app.until_editor().await;
    std::fs::remove_file(&drafts).unwrap();
    // If the app was faster, it has a new one with everything in it.
    let back = std::fs::rename(&aside, &drafts);
    assert!(back.is_ok() || drafts.is_dir(), "{back:?}");
    app.until_it("disk that works", |frame, _| frame.not_saved().is_none())
        .await;
    app.type_in("a sen");
    tell_the_rig("typed");
    app.wait(Duration::from_secs(60)).await;
}

async fn after_a_crash(app: &mut Driver) {
    app.until_turns(1).await;
    app.until_pane("draft", |pane, cx| draft(pane, cx) == "Half a sen")
        .await;
}

/// Goes through the newest sessions. Says nothing about them but how long they took.
async fn look_at_copilot(app: &mut Driver) {
    app.until_it("sessions", |frame, cx| {
        frame.hosts().read(cx).entries().next().is_some()
    })
    .await;
    app.wait(Duration::from_secs(5)).await;
    app.picture("list");
    let count = env::var("SEPULKIT_COUNT").map_or(12, |count| count.parse().unwrap());
    for number in 0..count {
        let start = Instant::now();
        app.press("ctrl-pagedown");
        app.until_pane("a chat", |pane, cx| pane.state(cx).is_some())
            .await;
        println!(
            "{number:>2}: its end was there after {:.0?}",
            start.elapsed()
        );
        app.wait(Duration::from_millis(500)).await;
        app.picture(&format!("{number}-a"));
        app.until_pane("all of it", |pane, cx| {
            pane.state(cx).is_some_and(|chat| chat.activity.is_none())
        })
        .await;
        println!("    and all of it after {:.1?}", start.elapsed());
        app.wait(Duration::from_millis(500)).await;
        app.picture(&format!("{number}-b"));
    }
}

/// After its restart, the host only sends the newest turns.
async fn read_while_the_host_restarts(app: &mut Driver) {
    app.until_it("the session", |frame, cx| {
        state_of(frame, "Go on", cx).is_some()
    })
    .await;
    app.press("ctrl-k");
    app.write("go on");
    app.press("enter");
    app.until_turns(10).await;
    app.press("f6");
    app.press("home");
    app.until_turns(15).await;
    app.press("home");
    app.press("down");
    let place = app.look(|pane, cx| pane.place(cx)).flatten();
    assert!(place.is_some());
    tell_the_rig("reads");
    app.until_pane("what's new", |pane, cx| {
        assert_eq!(pane.place(cx).flatten(), place);
        let rows = extensions::transcript(pane, cx);
        let has = |text: &str| rows.iter().any(|row| row == text);
        assert!(has("Answer 1."), "it's still there");
        has("Answer 16.")
    })
    .await;
    app.picture("reading");
}

async fn while_the_host_restarts(app: &mut Driver) {
    start(app).await;
    let slow = call("run", json!({ "id": "slow", "ms": 3_000 }));
    send(app, "Go on", &[slow, say("Done")]).await;
    app.until_chat("work", |chat| chat.active_turn.is_some())
        .await;
    tell_the_rig("works");
    app.until_it("lost connection", |frame, cx| {
        !frame.hosts().read(cx).here().is_connected()
    })
    .await;
    // Nobody has to wait for the host to write something.
    app.write(&prompt("While it's away", &[say("Back")]));
    app.press("enter");
    tell_the_rig("written");
    app.until_it("connection", |frame, cx| {
        frame.hosts().read(cx).here().is_connected()
    })
    .await;
    app.until_chat("both turns", |chat| {
        chat.active_turn.is_none()
            && chat.queued_messages.is_none()
            && chat
                .turns
                .last()
                .is_some_and(|turn| turn.message.text.starts_with("While"))
            && chat
                .turns
                .last()
                .is_some_and(|turn| turn.state == TurnState::Complete)
    })
    .await;
    app.picture("after");
}
