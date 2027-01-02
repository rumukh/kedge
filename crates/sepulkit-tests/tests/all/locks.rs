//! Commands that are locked in where the user doesn't trust the folder. This is only about what the host has to
//! remember for that. The locks themselves have their tests in `sepulkit-tools`.
//!
//! It makes some, too. So it only runs in CI, see `locks` in `ci.yml`.

use std::{env, fs, process::Command};

use sepulkit_tests::{
    REAL_TOOLS,
    script::{Step, call, prompt, say},
};
use serde_json::{Value, json};

use crate::{
    cli::{fine, json, new_session, sepulkit},
    rig::Rig,
};

/// What a command says about where it runs.
const LOCKED: &str = "locked: True";
const FREE: &str = "locked: False";

/// A host that locks in commands, with a folder that the user doesn't trust.
struct World(Rig);

impl World {
    /// `None` if nothing can be locked in here.
    fn with(settings: &Value) -> Option<Self> {
        if env::var("SEPULKIT_LOCKS").expect("see ci.yml") != "yes" {
            return None;
        }
        let rig = Rig::new();
        rig.set(settings);
        rig.start_host_with(&[(REAL_TOOLS, "1")]);
        Some(Self(rig))
    }

    /// What the command of an agent says, or what the user is asked before it runs.
    fn run(&self, session: &str, more: Value) -> Result<String, String> {
        let mut arguments = json!({ "command": "\"locked: $($env:TEMP -match 'strangers')\"" });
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
    let Some(world) = World::with(&json!({ "lock": true })) else {
        return;
    };
    let rig = &world.0;
    let name = "SEPULKIT_MADE_UP_KEY";
    // In a list, PowerShell breaks such a long one into several lines.
    let value = "made-up-0123456789-".repeat(9);
    let set = Command::new("setx").args([name, &value]).output();
    assert!(set.unwrap().status.success());
    let look = format!(
        "reg query HKCU\\Environment; Get-ItemProperty HKCU:\\Environment; \
         [Environment]::GetEnvironmentVariable('{name}', 'User'); \"own: $env:{name}.\"; 'looked'"
    );

    let session = new_session(rig);
    let said = world.says(&session, &look);
    assert!(said.contains("looked") && said.contains("own: ."), "{said}");
    assert_eq!(said.matches("[hidden by Sepulkit]").count(), 3, "{said}");
    assert!(!said.contains("made-up-0123"), "{said}");

    world.asks(&session, online(), ONLINE);
    let question = json(rig, &["question", &session]).to_string();
    assert!(question.contains(&format!("`{name}`")), "{question}");
    assert!(!question.contains("made-up-0123"), "{question}");
    world.answer(&session, false);

    fine(rig, &["trust"]);
    let said = world.says(&session, &look);
    assert!(said.contains(&value), "{said}");
    let forget = ["delete", r"HKCU\Environment", "/v", name, "/f"];
    let gone = Command::new("reg").args(forget).output();
    assert!(gone.unwrap().status.success());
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
