//! Commands that are locked in where the user doesn't trust the folder. This is only about what the host has to
//! remember for that. The locks themselves have their tests in `sepulkit-tools`.
//!
//! It makes some, too. So it only runs in CI, see `locks` in `ci.yml`.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::Duration,
};

use sepulkit_tests::{
    Flavour, REAL_TOOLS,
    script::{COMPANIES, Step, call, prompt, say},
};
use serde_json::{Value, json};

use crate::{
    cli::{fine, json, new_session, sepulkit},
    companies::{Companies, KEY, assert_has_no_key, assert_no_file_has_a_key},
    keys::{HIDDEN, add},
    real::Real,
    rig::{Rig, Talk, wait_until},
};

/// A command that says where it runs.
const LOOK: &str = "\"locked: $($env:TEMP -match 'strangers')\"";
const LOCKED: &str = "locked: True";
const FREE: &str = "locked: False";

/// A host that locks in commands, with a folder that the user doesn't trust.
struct World(Rig);

impl World {
    /// `None` if nothing can be locked in here.
    fn with(settings: &Value) -> Option<Self> {
        Self::of(Rig::new(), settings, &[])
    }

    fn of(rig: Rig, settings: &Value, variables: &[(&str, &str)]) -> Option<Self> {
        if !can_lock() {
            return None;
        }
        rig.set(settings);
        rig.start_with(&[&[(REAL_TOOLS, "1")], variables].concat());
        Some(Self(rig))
    }

    /// What the command of an agent says, or what the user is asked before it runs.
    fn run(&self, session: &str, more: Value) -> Result<String, String> {
        let mut arguments = json!({ "command": LOOK });
        let more = more.as_object().unwrap().clone();
        arguments.as_object_mut().unwrap().extend(more);
        self.call(session, arguments)
    }

    /// The same for another command.
    #[track_caller]
    fn says(&self, session: &str, command: &str) -> String {
        self.call(session, json!({ "command": command })).unwrap()
    }

    fn call(&self, session: &str, arguments: Value) -> Result<String, String> {
        let steps = [call("shell", arguments), say("Done.")];
        let done = sepulkit(&self.0, &["prompt", session, &prompt("Look", &steps)]);
        match done.code {
            0 => Ok(self.last(session)),
            _ => Err(done.err),
        }
    }

    #[track_caller]
    fn runs(&self, session: &str, more: Value, place: &str) {
        let said = self.run(session, more).unwrap();
        assert!(said.contains(place), "{said}");
    }

    #[track_caller]
    fn asks(&self, session: &str, more: Value, question: &str) {
        let asked = self.run(session, more).unwrap_err();
        assert!(asked.contains(question), "{asked}");
    }

    /// Returns what has come of it.
    fn answer(&self, session: &str, is_yes: bool) -> String {
        let question = json(&self.0, &["question", session]);
        let call = question["call"].as_str().unwrap();
        let word = if is_yes { "approve" } else { "deny" };
        fine(&self.0, &[word, session, "--call", call]);
        fine(&self.0, &["wait", session]);
        self.last(session)
    }

    fn last(&self, session: &str) -> String {
        let shown = json(&self.0, &["show", session]);
        let turns = shown["turns"].as_array().unwrap();
        turns.last().unwrap().to_string()
    }

    /// Starts something in there that tries to get out all the time. Returns where it would leave a file then.
    fn start_to_try(&self, session: &str, more: &str) -> PathBuf {
        let outside = self.0.marks().join("outside.txt");
        let command = format!(
            "while ($true) {{ Set-Content '{}' x; {more}; Add-Content beats.txt x; Start-Sleep -Milliseconds 300 }}",
            outside.display()
        );
        let server = json!({ "command": command, "background": "server" });
        self.call(session, server).unwrap();
        self.goes_on();
        outside
    }

    fn beats(&self) -> u64 {
        let beats = fs::metadata(self.0.project().join("beats.txt"));
        beats.map_or(0, |beats| beats.len())
    }

    fn goes_on(&self) {
        let before = self.beats();
        wait_until("three more beats", || self.beats() > before + 8);
    }

    fn has_ended(&self) -> bool {
        let before = self.beats();
        thread::sleep(Duration::from_secs(2));
        self.beats() == before
    }
}

fn can_lock() -> bool {
    env::var("SEPULKIT_LOCKS").expect("see ci.yml") == "yes"
}

/// Sets a variable of the user, as they do it in a dialog of Windows.
fn set_for_user(name: &str, value: &str) {
    let set = Command::new("setx").args([name, value]).output();
    assert!(set.unwrap().status.success());
}

fn forget_for_user(name: &str) {
    let forget = ["delete", r"HKCU\Environment", "/v", name, "/f"];
    let gone = Command::new("reg").args(forget).output();
    assert!(gone.unwrap().status.success());
}

fn plain() -> Value {
    json!({})
}

fn online() -> Value {
    json!({ "internet": true })
}

fn outside() -> Value {
    json!({ "outside": "I need the phone" })
}

const ONLINE: &str = "use the internet?";

/// It's off until somebody turns it on. Until then, nothing is different from before there were locks, also if this Windows
/// could make some. So this one runs everywhere.
#[test]
fn as_long_as_its_off_nothing_is_different() {
    let rig = Rig::new();
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    let world = World(rig);
    let rig = &world.0;
    let system = Step {
        repeat_system: true,
        ..Step::default()
    };
    let new = sepulkit(rig, &["new", &prompt("Who are you?", &[system])]);
    let about = "You don't trust this folder yet, so the agent asks before it changes anything or runs a command.";
    assert!(new.err.contains(about), "{}", new.err);

    let session = new_session(rig);
    let system = Step {
        repeat_system: true,
        ..Step::default()
    };
    fine(
        rig,
        &["prompt", &session, &prompt("Who are you?", &[system])],
    );
    let said = world.last(&session);
    assert!(
        said.contains("everything except reading files needs their approval"),
        "{said}"
    );
    for word in ["locked in", "`outside`", "`internet`"] {
        assert!(!said.contains(word), "{word}: {said}");
    }

    let command = json!({ "command": "echo works" });
    assert!(world.call(&session, command).is_err());
    let question = json(rig, &["question", &session]);
    assert_eq!(question["reason"], "This folder isn't trusted.");
    assert!(world.answer(&session, true).contains("works"));
    // Each of them asks.
    world.asks(&session, plain(), "This folder isn't trusted.");
    assert!(world.answer(&session, true).contains(FREE));
    assert!(!rig.place.folder.join("strangers").exists());
}

/// The one that users have. Everything else in here has a host for tests.
#[test]
#[ignore = "makes locks, see above"]
fn with_one_setting_the_real_host_locks_them_in() {
    if !can_lock() {
        return;
    }
    let real = Real::new();
    real.rig.set(&json!({ "lock": true }));
    let steps = [call("shell", json!({ "command": LOOK })), say("Done.")];
    real.fine(&["new", "--id", "look", &prompt("Look", &steps)]);
    let said = real.fine(&["output", "look"]);
    assert!(said.contains(LOCKED), "{said}");
}

#[test]
#[ignore = "makes locks, see above"]
fn a_yes_counts_as_far_as_the_user_has_meant_it() {
    let Some(world) = World::with(&json!({ "lock": true })) else {
        return;
    };
    let rig = &world.0;
    // They hear about it before anything runs.
    let new = sepulkit(rig, &["new", &prompt("Hi", &[say("Hello.")])]);
    assert!(
        new.err.contains("its commands are locked in"),
        "{}",
        new.err
    );
    let [first, second] = [(); 2].map(|()| new_session(rig));
    world.runs(&first, plain(), LOCKED);
    world.asks(&first, online(), ONLINE);
    assert!(world.answer(&first, true).contains(LOCKED));
    world.runs(&first, online(), LOCKED);
    // By then, this one could have read something private.
    world.asks(&second, online(), ONLINE);
    world.answer(&second, false);
    let third = new_session(rig);
    world.runs(&third, online(), LOCKED);
    // So could this one, wherever it was.
    let moved = new_session(rig);
    fs::create_dir(rig.project().join("sub")).unwrap();
    for folder in ["sub", "."] {
        fine(rig, &["move", &moved, folder]);
    }
    world.asks(&moved, online(), ONLINE);
    world.answer(&moved, false);

    fine(rig, &["untrust"]);
    for session in [&first, &third] {
        world.asks(session, online(), ONLINE);
        world.answer(session, false);
    }
    world.asks(&first, outside(), "leave the lock");
    let question = json(rig, &["question", &first]).to_string();
    assert!(question.contains("`I need the phone`"), "{question}");
    assert!(world.answer(&first, true).contains(FREE));
    world.runs(&first, plain(), LOCKED);

    fine(rig, &["trust"]);
    world.runs(&first, plain(), FREE);
    fine(rig, &["untrust"]);
    world.runs(&first, plain(), LOCKED);
}

/// A hook that somebody leaves in there would run for the user later, without a lock.
#[test]
#[ignore = "makes locks, see above"]
fn the_repository_of_a_trusted_checkout_stays_closed() {
    let Some(world) = World::with(&json!({ "lock": true })) else {
        return;
    };
    let rig = &world.0;
    let (main, tree) = (rig.project(), rig.project().join("../tree"));
    let git = |arguments: &[&str]| {
        let mut git = Command::new("git");
        let who = ["-c", "user.name=ada", "-c", "user.email=ada@example.com"];
        let done = git.current_dir(&main).args(who).args(arguments).output();
        let done = done.unwrap();
        assert!(done.status.success(), "{arguments:?}: {done:?}");
    };
    git(&["init", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "made up"]);
    git(&["worktree", "add", "-q", tree.to_str().unwrap()]);
    let hook = main.join(".git/hooks/pre-commit");
    let leave = format!(
        "Set-Content -LiteralPath '{}' 'exit 1'; 'tried'",
        hook.display()
    );
    let look = format!(
        "Get-Content -LiteralPath '{}'; 'looked'",
        main.join(".git/config").display()
    );

    fine(rig, &["trust"]);
    let session = new_session(rig);
    fine(rig, &["move", &session, tree.to_str().unwrap()]);
    world.runs(&session, plain(), LOCKED);
    for command in ["git log --oneline; 'looked'", &look] {
        let said = world.says(&session, command);
        assert!(said.contains("looked"), "{said}");
        assert!(
            !said.contains("made up") && !said.contains("[core]"),
            "{said}"
        );
    }
    assert!(world.says(&session, &leave).contains("tried"));
    assert!(!hook.exists());

    // If that's from a stranger as well, they can see what's in it. But it still belongs to other worktrees, too.
    fine(rig, &["untrust"]);
    let said = world.says(&session, "git log --oneline");
    assert!(said.contains("made up"), "{said}");
    assert!(world.says(&session, &leave).contains("tried"));
    assert!(!hook.exists());

    // In the main checkout, a lock couldn't keep them out of it. So if the user trusts the other one, every command asks.
    fine(rig, &["trust", tree.to_str().unwrap()]);
    world.asks(&new_session(rig), plain(), "This folder isn't trusted.");
    // And without a lock, nothing keeps a command from leaving it there.
    world.says(&session, &leave);
    assert!(hook.exists());
}

/// Programs in a lock can read them in the registry, and many people have keys there. So they don't get into the
/// conversation with a list of all variables, and the user hears of them before the internet is open.
#[test]
#[ignore = "makes locks, see above"]
fn the_users_variables_stay_out_of_the_conversation() {
    let name = "SEPULKIT_MADE_UP_KEY";
    // In a list, PowerShell breaks such a long one into several lines.
    let value = "made-up-0123456789-".repeat(9);
    let lock = json!({ "lock": true });
    let Some(world) = World::of(Rig::new(), &lock, &[(name, &value)]) else {
        return;
    };
    let rig = &world.0;
    set_for_user(name, &value);
    let look = format!(
        "reg query HKCU\\Environment; Get-ItemProperty HKCU:\\Environment; \
         [Environment]::GetEnvironmentVariable('{name}', 'User'); \"own: $env:{name}.\"; 'looked'"
    );

    let session = new_session(rig);
    let said = world.says(&session, &look);
    assert!(said.contains("looked") && said.contains("own: ."), "{said}");
    // The registry can have a variable of another test, too.
    assert!(said.matches("[hidden by Sepulkit]").count() >= 3, "{said}");
    assert!(!said.contains("made-up-0123"), "{said}");

    world.asks(&session, online(), ONLINE);
    let question = json(rig, &["question", &session]).to_string();
    assert!(question.contains(&format!("`{name}`")), "{question}");
    assert!(!question.contains("made-up-0123"), "{question}");
    world.answer(&session, false);

    fine(rig, &["trust"]);
    let said = world.says(&session, &look);
    assert!(said.contains(&format!("own: {value}.")), "{said}");
    forget_for_user(name);
}

/// It stays locked in, whichever version looks after it, and everybody can still stop it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "makes locks, see above"]
async fn a_command_stays_locked_in_when_the_version_changes() {
    let lock = json!({ "lock": true });
    let Some(world) = World::of(Rig::supervised(), &lock, &[]) else {
        return;
    };
    let rig = &world.0;
    let (name, value) = ("SEPULKIT_OTHER_KEY", "made-up-9876543210");
    set_for_user(name, value);
    let session = new_session(rig);
    let look = format!("(Get-ItemProperty HKCU:\\Environment).{name}");
    let outside = world.start_to_try(&session, &look);

    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    rig.add_version("second", Flavour::Good);
    let id = client.want("second", None).await;
    assert_eq!(client.end(id).await.problem, None);
    client.settles("second").await;
    world.goes_on();
    let said = world.says(&session, "'next'");
    assert!(said.contains("in a new lock"), "{said}");
    let running = fine(rig, &["running"]);
    fine(rig, &["running", "--stop", "all"]);
    assert!(world.has_ended() && !outside.exists());
    let (_, output) = running.split_once("Its output: ").unwrap();
    let output = fs::read_to_string(output.trim()).unwrap();
    assert!(output.contains("[hidden by Sepulkit]"), "{output}");
    assert!(!output.contains(value), "{output}");
    forget_for_user(name);
}

/// Nobody in there can read the file with keys, whatever the user has agreed to. And if a key is somewhere else, it's
/// hidden like [everywhere](crate::keys), also while the next version takes over.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "makes locks, see above"]
async fn nobody_in_a_lock_gets_or_shows_a_key_of_the_user() {
    let companies = Companies::new(&[KEY]);
    let variables = [(COMPANIES, companies.address.as_str())];
    let lock = json!({ "lock": true });
    let Some(world) = World::of(Rig::supervised(), &lock, &variables) else {
        return;
    };
    let rig = &world.0;
    add(rig, "anthropic", KEY);
    let session = new_session(rig);
    let talk = Talk::named(&session);
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    client.open(&talk, None).await;

    let keys = rig.place.folder.join("source-keys.json");
    let look = format!("Get-Content -LiteralPath '{}'; 'looked'", keys.display());
    let is_closed = || {
        let said = world.says(&session, &look);
        assert!(
            said.contains("looked") && !said.contains("anthropic"),
            "{said}"
        );
    };
    is_closed();
    world.asks(&session, online(), ONLINE);
    assert!(world.answer(&session, true).contains(LOCKED));
    is_closed();
    world.asks(&session, outside(), "leave the lock");
    assert!(world.answer(&session, true).contains(FREE));
    is_closed();
    // That's the lock: it's there, and a yes for this very command opens it. Windows has encrypted what's in it.
    let outside = json!({ "command": look, "outside": "I want to see it" });
    let asked = world.call(&session, outside).unwrap_err();
    assert!(asked.contains("keys or passwords"), "{asked}");
    let said = world.answer(&session, true);
    assert!(said.contains("anthropic"), "{said}");
    assert_has_no_key("the file with keys", &said);

    rig.file(".env", &format!("ANTHROPIC_API_KEY={KEY}\n"));
    let said = world.says(
        &session,
        "Get-Content .env; $env:COPY = Get-Content .env; 'looked'",
    );
    assert!(
        said.contains(HIDDEN) && said.contains("`COPY` has a key of the user"),
        "{said}"
    );
    let said = world.says(&session, "\"copy: $env:COPY.\"");
    assert!(said.contains("copy: ."), "{said}");
    let again = "while ($true) { Get-Content .env; Add-Content beats.txt x; Start-Sleep -Milliseconds 300 }";
    let again = json!({ "command": again, "background": "server" });
    world.call(&session, again).unwrap();
    world.goes_on();
    rig.add_version("second", Flavour::Good);
    let id = client.want("second", None).await;
    assert_eq!(client.end(id).await.problem, None);
    client.settles("second").await;
    world.goes_on();
    let running = fine(rig, &["running"]);
    fine(rig, &["running", "--stop", "all"]);
    let (_, output) = running.split_once("Its output: ").unwrap();
    let output = fs::read_to_string(output.trim()).unwrap();
    assert!(output.matches(HIDDEN).count() > 4, "{output}");
    assert_has_no_key("its output", &output);

    let events = format!("{:?}", client.events);
    assert!(events.contains(HIDDEN));
    assert_has_no_key("an event", &events);
    let shown = fine(rig, &["show", &session, "--json"]);
    assert_has_no_key("the session", &shown);
    assert_no_file_has_a_key(&rig.place.folder);
}

/// Neither the programs in there nor what Windows keeps for them, whether the host crashes or just ends.
#[test]
#[ignore = "makes locks, see above"]
fn nothing_from_a_lock_outlives_its_host() {
    let Some(world) = World::with(&json!({ "lock": true })) else {
        return;
    };
    let rig = &world.0;
    let packages = Path::new(&env::var_os("LOCALAPPDATA").unwrap()).join("Packages");
    // Each lock has a folder there, and its name is in some paths of whoever is in it.
    let folder_of = |session: &str| {
        let path = "[Environment]::GetFolderPath('LocalApplicationData')";
        world.says(session, &format!("{path} | Set-Content own.txt"));
        let path = fs::read_to_string(rig.project().join("own.txt")).unwrap();
        let name = Path::new(path.trim()).parent().unwrap().file_name();
        let folder = packages.join(name.unwrap());
        assert!(folder.is_dir(), "{}", folder.display());
        folder
    };
    let session = new_session(rig);
    let outside = world.start_to_try(&session, "1");
    let folder = folder_of(&session);
    rig.kill_host();
    assert!(world.has_ended() && !outside.exists());
    wait_until("the end of its folder", || !folder.exists());

    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    world.runs(&session, plain(), LOCKED);
    let folder = folder_of(&session);
    fine(rig, &["stop-host"]);
    rig.wait_for_end();
    wait_until("the end of the next one", || !folder.exists());
}

#[test]
#[ignore = "makes locks, see above"]
fn with_everything_allowed_there_is_no_lock() {
    let Some(world) = World::with(&json!({ "lock": true })) else {
        return;
    };
    let rig = &world.0;
    let first = new_session(rig);
    world.runs(&first, plain(), LOCKED);
    // That's what they may say instead of a yes.
    world.asks(&first, online(), ONLINE);
    fine(rig, &["allow-all", "on"]);
    fine(rig, &["wait", &first]);
    assert!(world.last(&first).contains(FREE));
    let second = new_session(rig);
    for session in [&first, &second] {
        for more in [plain(), online(), outside()] {
            world.runs(session, more, FREE);
        }
    }

    // The second one has never heard of locks. So it couldn't ask for what it doesn't get in one.
    fine(rig, &["allow-all", "off"]);
    world.runs(&first, plain(), LOCKED);
    world.asks(&first, online(), ONLINE);
    world.asks(&second, plain(), "This folder isn't trusted.");
    assert!(world.answer(&second, true).contains(FREE));
}

#[test]
#[ignore = "makes locks, see above"]
fn whoever_wants_it_has_locks_with_everything_allowed() {
    let Some(world) = World::with(&json!({ "lock": true, "lock_with_allow_all": true })) else {
        return;
    };
    let rig = &world.0;
    fine(rig, &["allow-all", "on"]);
    let session = new_session(rig);
    world.runs(&session, plain(), LOCKED);
    world.runs(&session, outside(), FREE);
    world.runs(&session, online(), LOCKED);
    // Nobody has read that, so it doesn't count any more.
    fine(rig, &["allow-all", "off"]);
    world.asks(&session, online(), ONLINE);
}
