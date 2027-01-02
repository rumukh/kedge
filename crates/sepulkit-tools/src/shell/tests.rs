//! These run real shells: both PowerShells on Windows, bash everywhere else.

use std::{
    env,
    fs::{self, TryLockError},
    path::PathBuf,
    process::{Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use futures_util::FutureExt;
use sepulkit_core::{id::ExecutionId, tool::ToolOutcome};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    AutomationEffect, Automations, Thing, ThingRef, WorkCall,
    edit::{Edit, Write as WriteFile},
    read::Read,
    testing::{Session, at, link_folder, text, write_program},
};

mod keys;
mod limits;
mod servers;

/// Shells take a lot of time to start if all tests do it at once. Hold the permit while a test
/// runs.
async fn turn() -> SemaphorePermit<'static> {
    TURNS.acquire().await.unwrap()
}

/// How long it may take until something has started, on a computer that's busy with other tests.
const LONGEST_START: Duration = Duration::from_secs(120);

/// So many tests can start shells at the same time.
const MOST: u32 = 3;
static TURNS: Semaphore = Semaphore::const_new(MOST as usize);

fn shells() -> Vec<Shell> {
    shells_with(&OwnPrograms::default())
}

fn shells_with(own_programs: &OwnPrograms) -> Vec<Shell> {
    all_shells(&variables(own_programs), own_programs, &Arc::default())
}

/// Those that start with these variables.
pub fn shells_for(variables: &Variables, keeping: &Arc<Keeping>) -> Vec<Shell> {
    all_shells(variables, &OwnPrograms::default(), keeping)
}

fn all_shells(
    variables: &Variables,
    own_programs: &OwnPrograms,
    keeping: &Arc<Keeping>,
) -> Vec<Shell> {
    #[cfg(windows)]
    let all = [
        Interpreter::new(variables),
        Interpreter::old(variables.clone()),
    ];
    #[cfg(unix)]
    let all = [Interpreter::find(variables.clone()).ok()];
    let shells = all.into_iter().flatten().map(|interpreter| {
        let own_programs = own_programs.clone();
        Shell::with(interpreter, own_programs, Arc::default(), keeping.clone())
    });
    let shells: Vec<Shell> = shells.collect();
    assert!(!shells.is_empty());
    shells
}

/// Picks the text for the shell of this system.
fn on<'a>(powershell: &'a str, bash: &'a str) -> &'a str {
    if cfg!(windows) { powershell } else { bash }
}

async fn run(session: &mut Session, shell: &Shell, command: &str) -> ToolOutcome {
    session.call(shell, json!({ "command": command })).await
}

#[tokio::test]
async fn output_errors_and_exit_code_come_back() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        for (command, expected, code) in [
            ("echo one", "one\nExit code: 0", 0),
            ("", "Exit code: 0", 0),
            (
                on("'a'; exit 3; 'b'", "echo a; exit 3; echo b"),
                "a\nExit code: 3",
                3,
            ),
            (on("cmd /c exit 5", "(exit 5)"), "Exit code: 5", 5),
            (
                on("cmd /c 'echo err>&2& exit 7'", "echo err >&2; (exit 7)"),
                "err\nExit code: 7",
                7,
            ),
            // What counts is the last command, as in every shell.
            (
                on("cmd /c exit 5; 'fine'", "(exit 5); echo fine"),
                "fine\nExit code: 0",
                0,
            ),
        ] {
            let outcome = run(&mut session, &shell, command).await;
            assert_eq!(text(&outcome), expected, "{command}");
            assert_eq!(outcome.details["exit_code"], json!(code), "{command}");
            assert_eq!(outcome.is_error, code != 0, "{command}");
        }
    }
}

/// A model that has gone into a subfolder may believe that `read` and the others start there, too.
#[tokio::test]
async fn while_the_shell_is_elsewhere_the_other_tools_name_the_whole_path() {
    let _turn = turn().await;
    let shell = &shells()[0];
    let mut session = Session::new();
    let folder = session.folder().to_owned();
    fs::create_dir(folder.join("sub")).unwrap();
    for file in ["a.txt", "sub/a.txt"] {
        fs::write(folder.join(file), format!("{file}\n")).unwrap();
    }
    let edit = Edit::new(Arc::default(), Arc::default(), Arc::default());
    let write = WriteFile::new(Arc::default(), Arc::default());
    let whole = |file: &str| folder.join(file).display().to_string();
    let (a, b) = (whole("a.txt"), whole("b.txt"));
    for (command, [read, missing, edited, written]) in [
        (
            "echo here",
            [
                "a.txt\n",
                "b.txt: it doesn't exist",
                "Edited a.txt at line 1:\nb",
                "Created b.txt with 1 line.",
            ]
            .map(str::to_owned),
        ),
        (
            "cd sub",
            [
                format!("a.txt\n[From {a}]"),
                format!("{b}: it doesn't exist"),
                format!("Edited {a} at line 1:\nb"),
                format!("Created {b} with 1 line."),
            ],
        ),
        (
            "cd ..",
            [
                "a.txt\n",
                "b.txt: it doesn't exist",
                "Edited a.txt at line 1:\nb",
                "Created b.txt with 1 line.",
            ]
            .map(str::to_owned),
        ),
    ] {
        run(&mut session, shell, command).await;
        let change =
            |from: &str, to: &str| json!({ "path": "a.txt", "old_text": from, "new_text": to });
        let calls: [(&dyn Tool, Value, String); 5] = [
            (
                &Read::new(Arc::default(), Arc::default()),
                json!({ "path": "a.txt" }),
                read,
            ),
            // Here, the call itself says it.
            (
                &Read::new(Arc::default(), Arc::default()),
                json!({ "path": a }),
                "a.txt\n".into(),
            ),
            (
                &Read::new(Arc::default(), Arc::default()),
                json!({ "path": "b.txt" }),
                missing,
            ),
            (&edit, change("a.txt", "b"), edited),
            (&write, json!({ "path": "b.txt", "content": "b" }), written),
        ];
        for (tool, arguments, expected) in calls {
            let outcome = session.call(tool, arguments).await;
            assert_eq!(text(&outcome), expected, "after {command}");
        }
        session.call(&edit, change("b", "a.txt")).await;
        fs::remove_file(folder.join("b.txt")).unwrap();
    }
}

/// An agent can mix up where its shell is, the scratch folder, and the one for temporary files. It often
/// guesses where that one is, and the user can have it on another drive.
#[tokio::test]
async fn a_missing_file_can_be_close_by() {
    let _turn = turn().await;
    let shell = &shells()[0];
    let mut session = Session::new();
    let root = session.folder().parent().unwrap().to_owned();
    // Nobody else has a file with this name.
    let own = &format!("{}.txt", root.file_name().unwrap().display());
    let at = |path: &str| -> PathBuf { root.join(path.replace("OWN", own)).components().collect() };
    for file in [
        "project/sub/src/a",
        "scratch/b",
        "scratch/both",
        "temp/both",
        "temp/OWN",
        "temp/shots/deep-OWN",
    ] {
        fs::create_dir_all(at(file).parent().unwrap()).unwrap();
        fs::write(at(file), "text").unwrap();
    }
    let command = on("cd sub; $env:TEMP = '", "cd sub; export TMPDIR='");
    let command = format!("{command}{}'", at("temp").display());
    run(&mut session, shell, &command).await;

    let usual = match cfg!(windows) {
        true => PathBuf::from(env::var_os("LOCALAPPDATA").unwrap()).join("Temp"),
        false => "/tmp".into(),
    };
    let steps: [(PathBuf, &[&str]); 8] = [
        ("src/a".into(), &["project/sub/src/a"]),
        ("../src/a".into(), &[]),
        ("b".into(), &["scratch/b"]),
        (at("b"), &["scratch/b"]),
        ("both".into(), &["scratch/both", "temp/both"]),
        (usual.join(own), &["temp/OWN"]),
        (
            usual.join("shots").join(format!("deep-{own}")),
            &["temp/shots/deep-OWN"],
        ),
        ("none".into(), &[]),
    ];
    for (path, expected) in steps {
        let outcome = session
            .call(
                &Read::new(Arc::default(), Arc::default()),
                json!({ "path": path }),
            )
            .await;
        let others = expected
            .iter()
            .map(|other| format!("`{}`", at(other).display()));
        let others = others.collect::<Vec<_>>().join(" and ");
        let expected = match others.is_empty() {
            true => "it doesn't exist".to_owned(),
            false => format!("it doesn't exist. But there's {others}."),
        };
        let said = text(&outcome);
        let (_, said) = said.split_once(": ").unwrap();
        assert_eq!(
            (said, outcome.is_error),
            (&*expected, true),
            "{}",
            path.display()
        );
    }
}

/// A new version of Sepulkit does this before it takes over. If it fails, that version is never used.
#[tokio::test]
async fn a_shell_that_works_passes_its_try() {
    let _turn = turn().await;
    for shell in shells() {
        assert_eq!(shell.try_out(), Ok(()));
    }
}

/// What an automation looks for.
#[tokio::test]
async fn the_host_gets_what_a_command_prints_or_why_it_does_not_work() {
    let _turn = turn().await;
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("notes.txt"), "one\ntwo\n").unwrap();
    let cancel = CancellationToken::new();
    for shell in shells() {
        let commands = Commands::new(&shell);
        let run = async |powershell: &str, bash: &str, seconds: u64| {
            let (command, limit) = (on(powershell, bash).into(), Duration::from_secs(seconds));
            let folder = folder.path().to_owned();
            commands.run(command, folder, limit, &cancel).await
        };
        let printed = run("Get-Content notes.txt", "cat notes.txt", 60).await;
        assert_eq!(printed.unwrap().trim_end(), "one\ntwo");
        let nothing = run("findstr three notes.txt", "grep three notes.txt", 60).await;
        assert_eq!(nothing.unwrap().trim_end(), "");
        let colours = run(
            "Write-Output \"$([char]27)[31mred$([char]27)[0m\"",
            r"printf '\033[31mred\033[0m\n'",
            60,
        );
        assert_eq!(colours.await.unwrap().trim_end(), "red");
        for (powershell, bash, seconds, problem) in [
            (
                "'half'; exit 3",
                "echo half; exit 3",
                60,
                "exit code 3. half",
            ),
            (
                "'x' * 100000",
                "head -c 100000 /dev/zero | tr '\\0' x",
                60,
                "more than 64 KB",
            ),
            (
                "Start-Sleep 60",
                "sleep 60",
                1,
                "come to an end after 1 seconds",
            ),
        ] {
            let error = run(powershell, bash, seconds).await.unwrap_err();
            assert!(error.contains(problem), "{error}");
        }
        let gone = folder.path().join("gone");
        let limit = Duration::from_secs(60);
        let error = commands.run("echo a".into(), gone, limit, &cancel).await;
        assert!(error.unwrap_err().contains("no folder"));
    }
}

/// What has to be asked is in the tables of the check. This is about real files, and about what
/// earlier calls have changed.
#[test]
fn irreversible_commands_need_approval() {
    // Not in the usual folder for temporary files, because deleting is fine there.
    let near = env::current_exe().unwrap();
    let outside = tempfile::tempdir_in(near.parent().unwrap()).unwrap();
    let outside = paths::real(outside.path()).unwrap();
    fs::write(outside.join("notes"), "a").unwrap();
    fs::create_dir(outside.join("theirs")).unwrap();
    fs::write(outside.join("theirs").join("a"), "").unwrap();
    for shell in shells() {
        let session = Session::new();
        link_folder(&outside, &session.folder().join("link"));
        let mut place = session.place(&shell);
        let ask = |command: &str, place: &Workplace| {
            let checked = shell.check(&json!({ "command": command }), place).unwrap();
            assert!(!checked.read_only);
            checked.needs_approval
        };
        let delete = |path: &Path| format!("rm -r \"{}\"", path.display());

        assert_eq!(
            ask("git push --force", &place).unwrap(),
            "`git push --force` can remove commits from the server."
        );
        let reason = ask(&delete(&outside.join("notes")), &place).unwrap();
        assert!(reason.ends_with("notes`, which is outside the project."));
        assert_eq!(ask(&delete(&outside.join("new")), &place), None);
        assert_eq!(ask("git push; rm -r target", &place), None);
        // The session has this folder only for itself, and it isn't there before the first call.
        let scratch = outside.join("scratch");
        let in_scratch = delete(&scratch.join("a"));
        fs::create_dir_all(&scratch).unwrap();
        fs::write(scratch.join("a"), "").unwrap();
        assert!(ask(&in_scratch, &place).is_some());
        let mut other = place.clone();
        other.scratch = scratch.clone();
        assert_eq!(ask(&in_scratch, &other), None);
        assert!(ask(&delete(&outside.join("notes")), &other).is_some());
        fs::remove_dir_all(&scratch).unwrap();
        assert_eq!(ask(&in_scratch, &other), None);
        // What's behind a link in its place is something else.
        link_folder(&outside.join("theirs"), &scratch);
        assert!(ask(&in_scratch, &other).is_some());
        assert_eq!(ask(&delete(&scratch), &other), None);
        #[cfg(windows)]
        fs::remove_dir(&scratch).unwrap();
        #[cfg(unix)]
        fs::remove_file(&scratch).unwrap();
        // The link itself is in the project, but not what it leads to.
        assert_eq!(ask("rm link", &place), None);
        assert!(ask("rm -r link/*", &place).is_some());
        assert!(ask("rm link/notes", &place).is_some());

        place.state = Some(json!({ "folder": outside, "variables": { "SEPULKIT_X": outside } }));
        assert!(ask("rm notes", &place).is_some());
        let command = on("rm $env:SEPULKIT_X\\notes", "rm $SEPULKIT_X/notes");
        assert!(ask(command, &place).is_some());
        assert_eq!(ask(&delete(&session.folder().join("x")), &place), None);

        place.trusted = false;
        assert_eq!(ask("echo a", &place).unwrap(), "This folder isn't trusted.");
    }
}

/// Whatever is after the fourth word looks first, in the folder where the command runs.
struct Fake;

impl Automations for Fake {
    fn look_at(&self, call: &AutomationCall) -> AutomationEffect {
        let look = call.arguments.get(3).cloned();
        AutomationEffect {
            why_ask: (call.arguments[1] == "add").then(|| "It goes on for ever.".into()),
            look: look.map(|look| (look, call.folder.into())),
        }
    }

    fn why_ask_for_work(&self, call: &WorkCall) -> Option<String> {
        let is_free = call.session.is_some() && call.arguments[1] == "free";
        is_free.then(|| "Nothing asks you there.".into())
    }
}

/// The host runs it again and again, and nobody checks it any more.
#[test]
fn a_command_that_looks_first_is_checked_like_all_others() {
    for shell in shells() {
        let session = Session::new();
        let mut place = session.place(&shell);
        let ask = |command: &str, place: &Workplace| {
            let checked = shell.check(&json!({ "command": command }), place).unwrap();
            checked.needs_approval.unwrap_or_default()
        };
        let add = "sepulkit automation add News";
        let unknown = "This is about automations, and Sepulkit can't check it.";
        assert_eq!(ask(add, &place), unknown);
        Commands::new(&shell).tell_check(Arc::new(Fake));
        for (command, expected) in [
            (add, "It goes on for ever."),
            ("sepulkit automation change News 'echo a'", ""),
            (
                "sepulkit automation change News 'git push --force'",
                "The command that looks first: `git push --force` can remove commits from the server.",
            ),
            ("sepulkit automation change News 'sepulkit list'", ""),
            (
                "sepulkit automation change News 'sepulkit.exe --on server new \"Go on\"'",
                "The command that looks first: It runs again and again and uses Sepulkit itself. So it \
                 could start agents each time, and nobody would count that.",
            ),
            (
                "sepulkit automation change News 'echo New? | sepulkit open other'",
                "The command that looks first: It runs again and again and uses Sepulkit itself. So it \
                 could start agents each time, and nobody would count that.",
            ),
            ("sepulkit automation change News 'sepulkit open other'", ""),
        ] {
            assert_eq!(ask(command, &place), expected, "{command}");
        }
        // What `sepulkit` gets may be something else than what's written there.
        let is_old = shell.name().contains("5.1");
        for (command, is_unclear) in [
            ("sepulkit automation change News 'echo \"a\"'", is_old),
            ("sepulkit automation change News ''", is_old),
            ("sepulkit automation change \"News\" 'echo a'", false),
            (
                on(
                    "$PSNativeCommandArgumentPassing = 'Legacy'; sepulkit automation change News ''",
                    "sepulkit automation change News ''",
                ),
                cfg!(windows),
            ),
            (
                on(
                    "$env:Sepulkit_Session = 'x'; sepulkit automation change News 'echo a'",
                    "SEPULKIT_SESSION=x sepulkit automation change News 'echo a'",
                ),
                true,
            ),
            (
                on(
                    "$env:SEPULKIT_TIME_ZONE = 'UTC'; sepulkit automation change News 'echo a'",
                    "SEPULKIT_TIME_ZONE=UTC sepulkit automation change News 'echo a'",
                ),
                true,
            ),
        ] {
            let asked = ask(command, &place);
            let says_so = asked.contains("o Sepulkit can't tell");
            assert_eq!(says_so, is_unclear, "{}, {command}: {asked}", shell.name());
        }
        // Windows is stuck, and the agent knows it. But this host has only just started.
        let mut stuck = place.clone();
        stuck.state = Some(json!({ "knows_other": true }));
        let asked = ask("sepulkit automation change News ''", &stuck);
        assert!(asked.contains("o Sepulkit can't tell"), "{asked}");
        // Whoever allows it there has to know that it isn't only for once.
        place.trusted = false;
        let expected = "This folder isn't trusted.\nIt goes on for ever.";
        assert_eq!(ask(add, &place), expected);
    }
}

/// Only the host knows what the user has allowed there.
#[test]
fn work_for_an_agent_that_asks_nobody_is_a_question() {
    for shell in shells() {
        let session = Session::new();
        let mut place = session.place(&shell);
        let ask = |command: &str, place: &Workplace| {
            let checked = shell.check(&json!({ "command": command }), place).unwrap();
            checked.needs_approval
        };
        let [free, other] = ["free", "other"].map(|it| format!("sepulkit prompt {it} 'Go on'"));
        let unknown = "This is about other agents, and Sepulkit can't check it.";
        assert_eq!(ask(&other, &place).unwrap(), unknown);
        Commands::new(&shell).tell_check(Arc::new(Fake));
        assert_eq!(ask(&free, &place).unwrap(), "Nothing asks you there.");
        assert_eq!(ask(&other, &place), None);
        // They have to agree in any case there, and to this, too.
        place.trusted = false;
        let untrusted = "This folder isn't trusted.";
        let expected = format!("{untrusted}\nNothing asks you there.");
        assert_eq!(ask(&free, &place).unwrap(), expected);
        assert_eq!(ask(&other, &place).unwrap(), untrusted);
    }
}

#[tokio::test]
async fn an_unknown_command_doesnt_stop_the_rest() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let outcome = run(&mut session, &shell, "nosuchcommand --x\necho after").await;
        let text = text(&outcome);
        assert!(text.contains("nosuchcommand"), "{text}");
        assert!(text.ends_with("after\nExit code: 0"), "{text}");

        let outcome = run(&mut session, &shell, "echo before\nnosuchcommand --x").await;
        assert_eq!(
            outcome.details["exit_code"],
            on("1", "127").parse::<i32>().unwrap()
        );

        // The line numbers are those of the command.
        let outcome = run(&mut session, &shell, "echo a\nif (\n").await;
        let text = crate::testing::text(&outcome);
        assert!(outcome.is_error && text.contains("line"), "{text}");
        assert!(
            text.contains(on("line:2", "line 2")) || text.contains("line 3"),
            "{text}"
        );
    }
}

/// The exit code is the one that anybody would expect, however a command ends.
#[cfg(windows)]
#[tokio::test]
async fn powershell_always_knows_how_it_ended() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        for (command, code) in [
            // For the old one, writing to a redirected `2>` is a failure.
            ("cmd /c 'echo a>&2' 2>&1", 0),
            ("cmd /c 'echo a>&2' 2>$null | Select-Object -Last 5", 0),
            ("cmd /c 'echo a>&2& exit 3' 2>&1", 3),
            ("cmd /c 'echo a>&2' 2>&1; Get-Item nowhere", 1),
            // Nothing after a `return` runs.
            ("if ($true) { Write-Error 'a'; return }; 'b'", 1),
            ("if ($true) { cmd /c exit 4\nreturn }", 4),
            (
                "Get-Item nowhere; return 'a', 'b' | Select-Object -Last 1",
                0,
            ),
            ("'a'; return Get-Item nowhere", 1),
            ("function f { Get-Item nowhere; return 1 }; f", 0),
            ("function f { return Get-Item nowhere }; f", 0),
            ("'a return b'; return # return", 0),
            ("return @'\na\n'@", 0),
        ] {
            let outcome = run(&mut session, &shell, command).await;
            let text = text(&outcome);
            assert_eq!(outcome.details["exit_code"], code, "{command}: {text}");
            // The old one shows more of what has called a command.
            let is_visible = text.contains("sepulkit.") && shell.name().contains('7');
            assert!(!is_visible, "{command}: {text}");
        }
        let outcome = run(&mut session, &shell, "return 'a', 'b'").await;
        assert_eq!(text(&outcome), "a\nb\nExit code: 0");
        // Not even this gets rid of what's ours.
        let command = "cd ..; Remove-Variable * -ErrorAction Ignore; cmd /c exit 5";
        let outcome = run(&mut session, &shell, command).await;
        let text = text(&outcome);
        assert!(text.starts_with("Folder: "), "{text}");
        assert!(text.ends_with("Exit code: 5"), "{text}");
    }
}

/// Some programs end with 1 although nothing is wrong. But so does PowerShell if there's no such
/// program.
#[tokio::test]
async fn nothing_found_isnt_a_failure() {
    const NOTHING: Option<&str> = Some("nothing found");
    const DIFFERENCES: Option<&str> = Some("differences found");

    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        fs::write(session.folder().join("a"), "one\n").unwrap();
        fs::write(session.folder().join("b"), "two\n").unwrap();
        write_program(&session.folder().join("programs"), "rg", "exit 1");
        run(&mut session, &shell, "git init -q; git add a b; echo x > a").await;
        for (command, meaning) in [
            (on("findstr zzz b", "grep zzz b"), NOTHING),
            ("git grep zzz", NOTHING),
            (on("& programs/rg.cmd zzz", "programs/rg zzz"), NOTHING),
            ("git diff --quiet", DIFFERENCES),
            ("git diff --exit-code", DIFFERENCES),
            (on("findstr zzz c", "grep zzz c"), None),
            (
                on("findstr zzz b; cmd /c exit 1", "grep zzz b; false"),
                None,
            ),
            (on("cmd /c exit 1", "false"), None),
        ] {
            let outcome = run(&mut session, &shell, command).await;
            let text = text(&outcome);
            assert_eq!(
                outcome.details["exit_code_means"],
                json!(meaning),
                "{command}: {text}"
            );
            assert_eq!(outcome.is_error, meaning.is_none(), "{command}: {text}");
            if let Some(meaning) = meaning {
                assert_eq!(outcome.details["exit_code"], 1, "{command}: {text}");
                assert!(
                    text.ends_with(&format!("Exit code: 1 ({meaning})")),
                    "{command}: {text}"
                );
            }
        }
        #[cfg(unix)]
        {
            let outcome = run(&mut session, &shell, "diff a b").await;
            assert_eq!(
                text(&outcome),
                "1c1\n< x\n---\n> two\nExit code: 1 (differences found)"
            );
        }
        #[cfg(windows)]
        {
            let command = "$env:PATH = \"$env:SystemRoot\\System32\"";
            run(&mut session, &shell, command).await;
            for pipe in ["Select-Object -First 3", "Out-String"] {
                let outcome = run(&mut session, &shell, &format!("findstr zzz b | {pipe}")).await;
                assert_eq!(outcome.details["exit_code_means"], json!(NOTHING), "{pipe}");
                assert!(!outcome.is_error, "{pipe}");
            }
            let outcome = run(&mut session, &shell, "diff.exe a b").await;
            let text = text(&outcome);
            assert_eq!(outcome.details["exit_code"], 1, "{text}");
            assert!(outcome.is_error && text.contains("diff.exe"), "{text}");
        }
    }
}

/// Whatever the user has comes first. And whatever commands do to `PATH`, the next one finds what Sepulkit
/// brings along. But a session must never remember where that is, because it lives longer than this
/// version of Sepulkit.
#[tokio::test]
async fn own_programs_come_last() {
    let _turn = turn().await;
    let folder = tempfile::tempdir().unwrap();
    let folder = paths::real(folder.path()).unwrap();
    let [own, users] = ["sepulkit-own", "users"].map(|name| folder.join(name));
    write_program(&own, "sepulkit-program", "echo own");
    write_program(&users, "sepulkit-program", "echo users");
    let add = |place: &Path| match cfg!(windows) {
        true => format!("$env:PATH = '{};' + $env:PATH", place.display()),
        false => format!("export PATH=\"{}:$PATH\"", place.display()),
    };
    for shell in shells_with(&OwnPrograms::new([&own])) {
        let mut session = Session::new();
        let outcome = run(&mut session, &shell, "sepulkit-program").await;
        assert_eq!(text(&outcome), "own\nExit code: 0");
        assert_eq!(outcome.state, None);
        for (command, expected) in [
            (
                on("$env:PATH += ';C:\\more'", "export PATH=\"$PATH:/more\"").into(),
                "own",
            ),
            (
                on(
                    "$env:PATH = \"$env:SystemRoot\\System32\"",
                    "export PATH=/usr/bin:/bin",
                )
                .into(),
                "own",
            ),
            (add(&folder), "own"),
            (add(&users), "users"),
        ] {
            let outcome = run(&mut session, &shell, &command).await;
            assert_eq!(text(&outcome), "Exit code: 0", "{command}");
            let state = outcome.state.unwrap().to_string();
            assert!(!state.contains("sepulkit-own"), "{command}: {state}");
            let outcome = run(&mut session, &shell, "sepulkit-program").await;
            assert_eq!(
                text(&outcome),
                format!("{expected}\nExit code: 0"),
                "{command}"
            );
            let outcome = run(&mut session, &shell, on("$env:PATH", "echo \"$PATH\"")).await;
            let path = text(&outcome);
            assert_eq!(path.matches("sepulkit-own").count(), 1, "{command}: {path}");
            assert!(path.contains("sepulkit-own\n"), "{command}: {path}");
        }
    }
}

/// The limit is for the command, and not for a shell that takes its time to start. And a command
/// that ended in time isn't too late because someone was slow to notice.
#[tokio::test]
async fn slowness_of_others_isnt_a_timeout() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        session.live_output = Arc::new(|_| thread::sleep(Duration::from_secs(4)));
        let arguments = json!({ "command": "echo a", "timeout": 3 });
        let outcome = session.call(&shell, arguments).await;
        assert_eq!(text(&outcome), "a\nExit code: 0");
    }
}

/// If whoever watches the output is slow, the shell is gone before anyone reads its report.
#[tokio::test]
async fn a_late_report_still_counts() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        session.live_output = Arc::new(|_| thread::sleep(Duration::from_secs(2)));
        let command = on("echo a; cd ..; nosuchcommand", "echo a; cd ..; (exit 1)");
        let outcome = run(&mut session, &shell, command).await;
        assert_eq!(outcome.details["exit_code"], 1, "{}", text(&outcome));
        assert!(text(&outcome).contains("\nFolder: "), "{}", text(&outcome));
    }
}

#[tokio::test]
async fn folder_and_variables_carry_over() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let sub = session.folder().join("sub dir");
        fs::create_dir(&sub).unwrap();
        session.instructions = Arc::new(at);

        let set = on(
            "cd 'sub dir'; $env:SEPULKIT_A = 'x=1; ü \"q\"'; $env:SEPULKIT_B = 'b'; $local = 5",
            "cd 'sub dir'; export SEPULKIT_A='x=1; ü \"q\"' SEPULKIT_B=b; local=5",
        );
        let outcome = run(&mut session, &shell, set).await;
        assert!(text(&outcome).starts_with("Folder: "), "{}", text(&outcome));
        let now = at(std::slice::from_ref(&sub));
        assert_eq!(outcome.instructions, now, "the agent works there now");
        let show = on(
            "(Get-Location).Path; $env:SEPULKIT_A; \"$env:SEPULKIT_B\"; \"[$local]\"",
            "pwd; echo \"$SEPULKIT_A\"; echo \"$SEPULKIT_B\"; echo \"[$local]\"",
        );
        let outcome = run(&mut session, &shell, show).await;
        let expected = format!("{}\nx=1; ü \"q\"\nb\n[]\nExit code: 0", sub.display());
        assert_eq!(text(&outcome), expected);
        assert_eq!(outcome.state, None, "nothing has changed");
        let outcome = run(&mut session, &shell, "echo x > new/a; echo ../b").await;
        let named = [sub.join("new/a"), sub.join("../b"), sub];
        assert_eq!(outcome.instructions, at(&named));

        // Also after an early exit, and variables can go away again.
        let leave = on(
            "cd ..; Remove-Item env:SEPULKIT_B; $env:SEPULKIT_A = 'new'; exit 1",
            "cd ..; unset SEPULKIT_B; export SEPULKIT_A=new; exit 1",
        );
        run(&mut session, &shell, leave).await;
        let outcome = run(&mut session, &shell, show).await;
        let expected = format!("{}\nnew\n\n[]\nExit code: 0", session.folder().display());
        assert_eq!(text(&outcome), expected);

        // The state is all that's left of a shell when the host is replaced.
        let state = session.state(&shell).unwrap();
        assert_eq!(state["variables"]["SEPULKIT_A"], "new");
        assert_eq!(state["variables"]["SEPULKIT_B"], json!(null));
        assert_eq!(
            state["variables"].as_object().unwrap().len(),
            if cfg!(windows) { 2 } else { 3 }
        );
    }
}

/// Unless the one that has started Sepulkit says something else.
#[tokio::test]
async fn programs_know_that_an_agent_reads_their_output() {
    let _turn = turn().await;
    let agent = std::env::var("AI_AGENT").unwrap_or("sepulkit".into());
    for shell in shells() {
        let command = on("$env:AI_AGENT", "echo \"$AI_AGENT\"");
        let outcome = run(&mut Session::new(), &shell, command).await;
        assert_eq!(text(&outcome), format!("{agent}\nExit code: 0"));
    }
}

#[tokio::test]
async fn a_command_knows_its_session_and_its_user_and_nothing_can_change_that() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let id = session.place(&shell).session.to_string();
        let news = Some(PromptId::new());
        for (zone, work) in [
            ("", None),
            ("", news),
            ("Asia/Tokyo", news),
            ("Asia/Tokyo", None),
        ] {
            if !zone.is_empty() {
                session.set_time_zone(zone);
            }
            session.set_work(work);
            let command = on(
                "\"$env:SEPULKIT_SESSION, $env:SEPULKIT_TIME_ZONE, $env:SEPULKIT_WORK\"; \
                 $env:SEPULKIT_SESSION = $env:SEPULKIT_TIME_ZONE = $env:SEPULKIT_WORK = 'x'; \
                 $env:SEPULKIT_CALL.Length; $env:SEPULKIT_CALL = 'x'",
                "echo \"$SEPULKIT_SESSION, $SEPULKIT_TIME_ZONE, $SEPULKIT_WORK\"; \
                 export SEPULKIT_SESSION=x SEPULKIT_TIME_ZONE=x SEPULKIT_WORK=x; \
                 echo ${#SEPULKIT_CALL}; export SEPULKIT_CALL=x",
            );
            let outcome = run(&mut session, &shell, command).await;
            let work = work.map(|it| it.to_string()).unwrap_or_default();
            let expected = format!("{id}, {zone}, {work}\n36\nExit code: 0");
            assert_eq!(text(&outcome), expected);
        }
    }
}

/// Deletes the folder in which the shell is. Windows protects the one of a process, so that goes away first.
const DELETE_OWN: &str = if cfg!(windows) {
    "[Environment]::CurrentDirectory = '\\'; [IO.Directory]::Delete($pwd.Path, $true)"
} else {
    "rm -r \"$PWD\""
};

/// Deletes a folder like somebody else does it.
fn delete(folder: &Path) {
    // Windows says that a process has ended before it has let go of its folder.
    #[cfg(windows)]
    process::settle();
    fs::remove_dir_all(folder).unwrap();
}

/// The model has written all commands of a reply for the folder that's gone. So none of them may run in another
/// one, and its next reply knows better.
#[tokio::test]
async fn a_folder_that_is_gone_isnt_the_end() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let (home, gone) = (session.folder().to_owned(), session.folder().join("gone"));
        let marker = session.scratch().join("ran");
        let mark = json!({ "command": format!("echo x > '{}'", marker.display()) });
        let next = format!("From now on, commands start in {}", home.display());
        let refusal = format!("{NO_FOLDER}: {}\n{next}", gone.display());
        let show = on("$pwd.Path", "pwd");
        let here = format!("{}\nExit code: 0", home.display());

        // Somebody else deletes it, so only the next command finds that out.
        run(&mut session, &shell, "mkdir gone; cd gone").await;
        delete(&gone);
        let first = session.call(&shell, mark.clone()).await;
        let second = session.call_too(&shell, mark.clone()).await;
        // That's for sure, whatever the check says.
        let third = shell.run(mark.clone(), session.context(&shell)).await;
        for outcome in [first, second, third] {
            assert_eq!(text(&outcome), refusal);
            assert!(outcome.is_error && !marker.exists());
        }
        assert_eq!(text(&run(&mut session, &shell, show).await), here);
        let other = json!({ "command": show });
        assert_eq!(text(&session.call_too(&shell, other).await), here);

        // A command deletes it itself.
        for (more, code) in [("", 0), ("; exit 3", 3)] {
            let command = format!("mkdir gone; cd gone; {DELETE_OWN}{more}");
            let outcome = run(&mut session, &shell, &command).await;
            let (text_, name) = (text(&outcome), gone.display());
            let expected = format!("The folder is gone: {name}\n{next}\nExit code: {code}");
            assert!(text_.ends_with(&expected), "{text_}");
            assert_eq!(outcome.details["folder"], json!(home));
            let other = session.call_too(&shell, mark.clone()).await;
            assert_eq!(text(&other), refusal);
            assert!(!marker.exists());
        }
        assert_eq!(text(&run(&mut session, &shell, show).await), here);
    }
}

/// Otherwise an agent couldn't clean up where it has worked.
#[tokio::test]
async fn a_folder_can_be_deleted_as_soon_as_a_command_has_left_it() {
    let _turn = turn().await;
    for shell in shells() {
        if shell.name().starts_with("Windows PowerShell") {
            continue;
        }
        let mut session = Session::new();
        run(&mut session, &shell, "mkdir left; cd left").await;
        let clean_up = on(
            "cd ..; Remove-Item left; [Environment]::CurrentDirectory",
            "cd ..; rmdir left; pwd",
        );
        let outcome = run(&mut session, &shell, clean_up).await;
        let home = session.folder().display();
        let expected = format!("{home}\nFolder: {home}\nExit code: 0");
        assert_eq!(text(&outcome), expected);
        assert!(!session.folder().join("left").exists());
    }
}

#[tokio::test]
async fn without_the_folder_of_its_session_nothing_runs() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let (home, sub) = (session.folder().to_owned(), session.folder().join("sub"));
        let marker = session.scratch().join("ran");
        let mark = format!("echo x > '{}'", marker.display());
        let gone = |folder: &Path| format!("{NO_FOLDER}: {}", folder.display());
        let nowhere = format!(
            "No command can run until the session's folder is there again: {}",
            home.display()
        );

        run(&mut session, &shell, "mkdir sub; cd sub").await;
        delete(&home);
        for expected in [format!("{}\n{nowhere}", gone(&sub)), gone(&home)] {
            let outcome = run(&mut session, &shell, &mark).await;
            assert_eq!(text(&outcome), expected);
            assert!(outcome.is_error && !marker.exists());
        }

        // The shell was somewhere else before. That doesn't count any more when it has come back.
        fs::create_dir(&home).unwrap();
        let elsewhere = format!("cd '{}'", session.scratch().display());
        run(&mut session, &shell, &elsewhere).await;
        let back = format!("cd '{}'; {DELETE_OWN}", home.display());
        let outcome = run(&mut session, &shell, &back).await;
        let expected = format!("The folder is gone: {}\n{nowhere}", home.display());
        assert_eq!(text(&outcome), format!("{expected}\nExit code: 0"));
        let outcome = run(&mut session, &shell, &mark).await;
        assert_eq!(text(&outcome), gone(&home));
        assert!(!marker.exists());
    }
}

#[tokio::test]
async fn commands_arrive_as_they_were_written() {
    let _turn = turn().await;
    let powershell = [
        (r#"'a"b'' c'"#, r#"a"b' c"#),
        (r#""x `"y`" $(1 + 1) `$z""#, r#"x "y" 2 $z"#),
        (
            "@'\nline \"1\" $x\n  'two' \\\n'@",
            "line \"1\" $x\n  'two' \\",
        ),
        (
            r#"'{"a": "b\\c", "d": "%PATH%"}'"#,
            r#"{"a": "b\\c", "d": "%PATH%"}"#,
        ),
        (r#"'ends with \'"#, r"ends with \"),
        (
            r#"[string]::Join('|', @('é', '日本', '😀', "`t"))"#,
            "é|日本|😀|\t",
        ),
        ("'a' # it's a comment \"", "a"),
        ("function f { param($x) \"<$x>\" }; f 'q'", "<q>"),
    ];
    let bash = [
        (r#"echo 'a"b'"' c""#, r#"a"b' c"#),
        (r#"echo "x \"y\" $((1 + 1)) \$z""#, r#"x "y" 2 $z"#),
        (
            "cat <<'X'\nline \"1\" $x\n  'two' \\\nX",
            "line \"1\" $x\n  'two' \\",
        ),
        (r#"printf '%s\n' '{"a": "b\\c"}'"#, r#"{"a": "b\\c"}"#),
        (r"echo 'ends with \'", r"ends with \"),
        ("echo 'é|日本|😀|\t'", "é|日本|😀|\t"),
        ("echo a # it's a comment \"", "a"),
        ("f() { echo \"<$1>\"; }; f q", "<q>"),
    ];
    for shell in shells() {
        let mut session = Session::new();
        for (command, expected) in if cfg!(windows) { powershell } else { bash } {
            let outcome = run(&mut session, &shell, command).await;
            assert_eq!(
                text(&outcome),
                format!("{expected}\nExit code: 0"),
                "{command}"
            );
        }
        // More than fits into a command line on any system.
        let long = format!("echo '{}'", "x".repeat(300_000));
        let outcome = run(&mut session, &shell, &long).await;
        let file = outcome.details["full_output"].as_str().unwrap();
        assert_eq!(fs::read_to_string(file).unwrap().trim_end().len(), 300_000);
    }
}

#[tokio::test]
async fn unusual_folders_work() {
    let _turn = turn().await;
    for shell in shells() {
        for name in ["grüße 日本 😀", "it's [a] $folder & `more`"] {
            let mut session = Session::new();
            let folder = session.folder().join(name);
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("ñ.txt"), "content").unwrap();
            session.set_folder(&folder);
            let show = on("$pwd.Path; (Get-ChildItem).Name", "pwd; ls");
            let outcome = run(&mut session, &shell, show).await;
            let expected = format!("{}\nñ.txt\nExit code: 0", folder.display());
            assert_eq!(text(&outcome), expected);
        }
    }
}

#[tokio::test]
async fn long_output_is_shortened_and_saved() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let command = on(
            "1..20000 | ForEach-Object { \"line $_\" }",
            "for i in $(seq 20000); do echo \"line $i\"; done",
        );
        let outcome = run(&mut session, &shell, command).await;
        let text = text(&outcome);
        assert!(text.len() < 25_000, "{}", text.len());
        assert!(text.starts_with("line 1\nline 2\n"));
        assert!(text.ends_with("line 19999\nline 20000\nExit code: 0"));
        assert!(text.contains(" left out. Full output: "));
        let file = PathBuf::from(outcome.details["full_output"].as_str().unwrap());
        assert!(file.starts_with(session.scratch()));
        assert_eq!(fs::read_to_string(&file).unwrap().lines().count(), 20_000);

        // Short output leaves no file behind.
        fs::remove_file(&file).unwrap();
        run(&mut session, &shell, "echo short").await;
        assert_eq!(fs::read_dir(session.scratch()).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn binary_output_does_no_harm() {
    let _turn = turn().await;
    let bytes: Vec<u8> = (0..=255).cycle().take(100_000).collect();
    for shell in shells() {
        let mut session = Session::new();
        fs::write(session.folder().join("all.bin"), &bytes).unwrap();
        let command = on("cmd /c type all.bin", "cat all.bin");
        let outcome = run(&mut session, &shell, command).await;
        assert!(text(&outcome).ends_with("Exit code: 0"));
        let file = outcome.details["full_output"].as_str().unwrap();
        assert!(fs::read(file).unwrap() == bytes, "the file has every byte");
    }
}

#[tokio::test]
async fn nobody_waits_for_input() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let command = on(
            "$input | ForEach-Object { $_ }; cmd /c 'set /p x='; Read-Host 'name'",
            "cat; read -r name; read -r other </dev/tty",
        );
        let begun = Instant::now();
        let outcome = run(&mut session, &shell, command).await;
        assert!(begun.elapsed() < Duration::from_secs(120));
        assert!(outcome.is_error, "{}", text(&outcome));
    }
}

#[tokio::test]
async fn output_shows_up_while_a_command_runs() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let begun = Instant::now();
        session.live_output = {
            let seen = Arc::clone(&seen);
            Arc::new(move |text| {
                seen.lock()
                    .unwrap()
                    .push((begun.elapsed(), text.to_owned()))
            })
        };
        let command = on(
            "'first'; Start-Sleep 2; 'second'",
            "echo first; sleep 2; echo second",
        );
        run(&mut session, &shell, command).await;
        let took = begun.elapsed();
        let seen = seen.lock().unwrap();
        let (when, first) = &seen[0];
        assert!(first.starts_with("first"));
        assert!(
            took - *when > Duration::from_millis(1500),
            "{when:?} of {took:?}"
        );
        let all: String = seen.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(all, "first\nsecond\n");
    }
}

#[tokio::test]
async fn nothing_outlives_a_call() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let hearts = Hearts::new();
        let outcome = run(&mut session, &shell, &hearts.start_all()).await;
        hearts.assert_none_beats("the command ended by itself");
        assert_eq!(outcome.details["ended"], "exited");
        assert!(
            !text(&outcome).contains("didn't stop"),
            "{}",
            text(&outcome)
        );
    }
}

/// Otherwise, an agent believes that its build goes on in the background.
#[tokio::test]
async fn a_command_says_what_was_stopped_with_it() {
    let _turn = turn().await;
    let start = |program: &str, more: &str| {
        format!("Start-Process {program} -NoNewWindow -RedirectStandardOutput a {more}")
    };
    let ping = start("ping", "-ArgumentList '-n 100 127.0.0.1'");
    // It ends once the other one has begun as well.
    let cmd = start("cmd", "-ArgumentList '/c ping -n 100 127.0.0.1'")
        + "; while (!(Get-Content a)) { Start-Sleep -Milliseconds 10 }";
    let is_told_to_end = format!("$it = {ping} -PassThru; Stop-Process $it");
    let after_cut = format!("$null = ping -n 100 127.0.0.1 | Select-Object -First 1; {ping}");
    for shell in shells() {
        for (command, expected) in [
            (
                on(&ping, "sleep 100 > a &"),
                on("`PING`", "`sleep 100 > a`"),
            ),
            (
                on(&cmd, "nohup sleep 100 & disown"),
                on("`cmd`, `PING`", "`process "),
            ),
            (on(&is_told_to_end, "sleep 100 & kill $!"), ""),
            // Whoever is at the front of the pipe may go on, but nobody wants that.
            (
                on(
                    "ping -n 100 127.0.0.1 | Select-Object -First 1; 'done'",
                    "yes | head -1; echo done",
                ),
                "",
            ),
            (
                on(&after_cut, "yes | head -1 > b; sleep 100 > a &"),
                on("`PING`", "`sleep 100 > a`"),
            ),
            // A compiler starts its server like this, and nobody waits for that one.
            (
                on(
                    "cmd /c 'start /b ping -n 100 127.0.0.1 >a 2>&1'",
                    "(sleep 100 > a 2>&1 &)",
                ),
                "",
            ),
        ] {
            let mut session = Session::new();
            let outcome = run(&mut session, &shell, command).await;
            let text = text(&outcome);
            if expected.is_empty() {
                // If bash notices an end before its own, it says so itself.
                let says_nothing = text.ends_with("Exit code: 0") && !text.contains("Stopped");
                assert!(says_nothing, "{command}: {text}");
                continue;
            }
            let expected =
                format!("Exit code: 0\nStopped, because this command has ended: {expected}");
            assert!(text.starts_with(&expected), "{command}: {text}");
            assert!(text.ends_with("of its own, with `background`."), "{text}");
        }
    }
}

/// Windows says that a process has ended before it has closed its files. So the next command waits for
/// that, or it could fail to delete a folder or to build a program again.
#[cfg(windows)]
#[tokio::test]
async fn nothing_is_in_use_after_a_call() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let command = "Copy-Item $env:SystemRoot\\System32\\PING.EXE; $null = Start-Process \
                       .\\PING.EXE -ArgumentList '-n 100 127.0.0.1' -NoNewWindow -PassThru \
                       -RedirectStandardOutput a";
        run(&mut session, &shell, command).await;
        // This is what every command does first.
        process::settle();
        fs::remove_dir_all(session.folder()).unwrap();
    }
}

#[tokio::test]
async fn nothing_outlives_the_time_limit() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        // How long everything takes to start depends on what else the computer has to do. As long as it does that,
        // it's at work.
        for seconds in [5, 10, 20, 40, 80, 160] {
            let hearts = Hearts::new();
            let command =
                hearts.start_all() + on("; 'alive'; Start-Sleep 600", "\necho alive\nsleep 600");
            let arguments = json!({ "command": command, "timeout": seconds });
            let (call, outcome) = start(&shell, &session, arguments).await;
            let said = text(&outcome);
            if outcome.background.is_some() {
                shell.ongoing().stop(call);
                end_of(&shell, call).await;
            } else if said.contains("alive") {
                hearts.assert_none_beats("the time was up");
                assert_eq!(outcome.details["ended"], "timed_out");
                let expected = format!("after its limit of {seconds} s");
                assert!(outcome.is_error && said.contains(&expected), "{said}");
                break;
            }
            assert!(seconds < 160, "{said}");
        }
    }
}

#[tokio::test]
async fn nothing_outlives_an_interruption() {
    let _turn = turn().await;
    for shell in shells() {
        for is_dropped in [false, true] {
            let session = Session::new();
            let hearts = Hearts::new();
            let command = hearts.start_all() + on("; Start-Sleep 600", "\nsleep 600");
            let context = session.context(&shell);
            let cancel = context.cancel.clone();
            let mut call = shell.run(json!({ "command": command }), context);
            tokio::select! {
                outcome = &mut call => panic!("it should still run: {}", text(&outcome)),
                () = hearts.wait_until_all_beat() => {}
            }
            if is_dropped {
                drop(call);
                hearts.assert_all_stop("the call was dropped");
            } else {
                cancel.cancel();
                let outcome = call.await;
                hearts.assert_none_beats("the call was interrupted");
                assert_eq!(outcome.details["ended"], "stopped");
                assert!(text(&outcome).contains("was interrupted"));
            }
        }
    }
}

/// How a call goes that lets go of its command. Returns what it says, and the call.
async fn start(shell: &Shell, session: &Session, arguments: Value) -> (ExecutionId, ToolOutcome) {
    let context = session.context(shell);
    let call = context.execution;
    (call, shell.run(arguments, context).await)
}

/// Starts something that hangs, until its limit has stopped it. On a busy computer, it may still be starting by then.
/// That's work, so it goes on, and the next one gets more time. Returns what the call says, and its limit.
async fn until_stopped(
    shell: &Shell,
    session: &Session,
    command: impl Fn() -> String,
) -> (ToolOutcome, u32) {
    for limit in [4, 8, 16, 32, 64] {
        let arguments = json!({ "command": command(), "timeout": limit });
        let (call, outcome) = start(shell, session, arguments).await;
        if outcome.background.is_none() {
            assert_eq!(outcome.details["ended"], "timed_out", "{}", text(&outcome));
            return (outcome, limit);
        }
        shell.ongoing().stop(call);
        end_of(shell, call).await;
    }
    panic!("it never comes to rest");
}

/// The same for one in the background: what it says once its limit has stopped it. If it still goes on, the next one
/// gets more time, too.
async fn end_at(limit: u32, ongoing: &Ongoing, call: ExecutionId) -> Option<String> {
    let longest = Duration::from_secs(u64::from(limit) + 10);
    let Ok(end) = tokio::time::timeout(longest, ongoing.end_of(call)).await else {
        ongoing.stop(call);
        ongoing.end_of(call).await;
        return None;
    };
    let end = text(&end.expect("nobody knows it"));
    let expected = format!("This was stopped after its limit of {limit} s: ");
    assert!(end.starts_with(&expected), "{end}");
    Some(end)
}

async fn end_of(shell: &Shell, call: ExecutionId) -> ToolOutcome {
    let end = shell.ongoing().end_of(call);
    let end = tokio::time::timeout(Duration::from_secs(120), end).await;
    end.expect("it goes on for too long")
        .expect("nobody knows it")
}

#[tokio::test]
async fn a_task_goes_on_after_its_call_and_says_how_it_ended() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let command = on(
            "'first'; Start-Sleep 4; 'second'; cmd /c exit 3",
            "echo first; sleep 4; echo second; exit 3",
        );
        let arguments = json!({ "command": command, "background": "task", "timeout": 600 });
        let (call, outcome) = start(&shell, &session, arguments).await;
        assert_eq!(outcome.background, Some(Background::Task));
        assert!(!outcome.is_error && outcome.state.is_none());
        assert!(!shell.ongoing().look(call).unwrap().is_over_time);
        let file = shell.ongoing().look(call).unwrap().file;
        let id = call.to_string();
        let expected = format!(
            "first\nIt goes on in the background. Its folder and variables don't carry over. You're told \
             when it has ended, even if your turn is over by then. If there's nothing else to do, wait \
             for it: sepulkit running --wait {id}\nTo stop it: sepulkit running --stop {id}\n\
             Its output: {}",
            file.display(),
            id = &id[id.len() - 6..],
        );
        assert_eq!(text(&outcome), expected);
        // PowerShell writes the end of a line on its own, so the call may have returned just before that.
        let so_far = || shell.ongoing().look(call).unwrap().output;
        while so_far() == "first" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(so_far(), "first\n");
        assert_eq!(fs::read_to_string(&file).unwrap().trim(), "first");
        let silence = shell.ongoing().silence_of(call).unwrap();
        let [Part::Text(silence)] = &silence[..] else {
            panic!("{silence:?}");
        };
        let start = format!("s: `{command}`\nfirst\nIt's still running");
        assert!(silence.starts_with("This has printed nothing for "));
        assert!(silence.contains(&start), "{silence}");
        assert!(silence.contains(&format!("--stop {}\n", &id[id.len() - 6..])));
        assert!(silence.ends_with(&*file.to_string_lossy()), "{silence}");
        assert_eq!(outcome.details["command"], command);
        assert_eq!(shell.ongoing().of(session.place(&shell).session), [call]);

        let end = end_of(&shell, call).await;
        let (said, details) = (text(&end), &end.details);
        let start = said.split_once(": ").unwrap().0;
        assert!(
            start.starts_with("This has ended after ") && start.ends_with(" s with exit code 3")
        );
        let expected = format!(": `{command}`\nsecond\nIts output: {}", file.display());
        // See above.
        let rest = said.replacen("\n\nsecond", "\nsecond", 1);
        assert_eq!(rest.strip_prefix(start), Some(&*expected));
        assert!(end.is_error && end.state.is_none());
        assert_eq!(
            (&details["ended"], &details["exit_code"]),
            (&json!("exited"), &json!(3))
        );
        assert_eq!(fs::read_to_string(&file).unwrap().lines().count(), 2);
        assert_eq!(shell.ongoing().of(session.place(&shell).session), [call]);
        assert_eq!(end_of(&shell, call).await, end, "it isn't saved yet");
        shell.ongoing().forget(call);
        assert_eq!(shell.ongoing().of(session.place(&shell).session), []);
        assert!(shell.ongoing().end_of(call).await.is_none());
    }
}

/// A server that can't start is an ordinary error, and what it has changed carries over.
#[tokio::test]
async fn what_ends_soon_doesnt_go_to_the_background() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        fs::create_dir(session.folder().join("sub")).unwrap();
        // On a busy computer, "soon" can be later.
        shell.ongoing().look_after(Duration::from_secs(60));
        let command = "cd sub; echo no; exit 2";
        for kind in ["task", "server"] {
            let arguments = json!({ "command": command, "background": kind });
            let outcome = session.call(&shell, arguments).await;
            assert!(outcome.is_error && outcome.background.is_none());
            assert!(
                text(&outcome).ends_with("Exit code: 2"),
                "{}",
                text(&outcome)
            );
        }
        let (scratch, sub) = (session.scratch(), session.folder().join("sub"));
        assert_eq!(session.place(&shell).shell_folder, Some(sub));
        assert_eq!(fs::read_dir(scratch).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn a_server_stays_until_somebody_stops_it() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let serve = |hearts: &Hearts| {
            json!({
                "command": hearts.start_all() + on("; Start-Sleep 600", "\nsleep 600"),
                "background": "server",
                // If that counted, it would be over at once.
                "timeout": 1,
            })
        };
        let hearts = Hearts::new();
        let (call, outcome) = start(&shell, &session, serve(&hearts)).await;
        let said = text(&outcome);
        assert_eq!(outcome.background, Some(Background::Server), "{said}");
        assert!(said.contains("It stays until somebody stops it.\nTo stop it: "));
        hearts.wait_until_all_beat().await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(hearts.beating(), hearts.names);
        shell.ongoing().stop(call);
        let end = end_of(&shell, call).await;
        hearts.assert_none_beats("somebody has stopped it");
        let said = text(&end);
        assert!(said.starts_with("This was stopped after "), "{said}");
        assert_eq!(end.details["ended"], "stopped");

        // Or until nobody is left who could do that.
        let hearts = Hearts::new();
        start(&shell, &session, serve(&hearts)).await;
        hearts.wait_until_all_beat().await;
        drop(shell);
        hearts.assert_all_stop("the tools are gone");
    }
}

/// A browser needs that, for example: it takes a while until it's there, and then it has a profile.
#[tokio::test]
async fn a_server_can_say_when_it_is_ready_and_has_a_folder_of_its_own() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let all = tempfile::tempdir().unwrap();
        let left = all.path().join("0123456789ab");
        fs::create_dir(&left).unwrap();
        shell.ongoing().give_folders(all.path().into())();
        assert!(!left.exists());
        // It says so much earlier.
        shell.ongoing().look_after(Duration::from_secs(120));
        let serve = on(
            "$own = $env:SEPULKIT_SERVER; mkdir $own/a/b | Out-Null; New-Item $own/starting | Out-Null; 'one'; \
             Start-Sleep 2; 'two'; rm $own/starting; Start-Sleep 600",
            "own=$SEPULKIT_SERVER; mkdir -p $own/a/b; touch $own/starting; echo one; sleep 2; echo two; \
             rm $own/starting; sleep 600",
        );
        let arguments = json!({ "command": serve, "background": "server" });
        let begun = Instant::now();
        let (call, outcome) = start(&shell, &session, arguments.clone()).await;
        assert!(begun.elapsed() < Duration::from_secs(120));
        let said = text(&outcome);
        assert!(outcome.background.is_some(), "{said}");
        assert!(said.starts_with("one\ntwo\nIt goes on"), "{said}");
        let folders = || fs::read_dir(all.path()).unwrap().count();
        assert_eq!(folders(), 1);
        shell.ongoing().give_folders(all.path().into())();
        assert_eq!(folders(), 1, "somebody still uses it");
        shell.ongoing().stop(call);
        end_of(&shell, call).await;
        assert_eq!(folders(), 0);

        // The next host does the same.
        let (call, _) = start(&shell, &session, arguments).await;
        assert_eq!(folders(), 1);
        let next = Ongoing::default();
        move_over(shell.ongoing(), &next, call).await;
        shell.ongoing().forget(call);
        assert_eq!(folders(), 1);
        next.stop(call);
        next.end_of(call).await.unwrap();
        assert_eq!(folders(), 0);

        // Nobody else hears of it, so a browser can say that it needs the background.
        for more in [json!({}), json!({ "background": "task" })] {
            let mut arguments = json!({ "command": on("\"[$env:SEPULKIT_SERVER]\"", "echo \"[$SEPULKIT_SERVER]\"") });
            arguments
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            let (_, outcome) = start(&shell, &session, arguments).await;
            assert!(text(&outcome).starts_with("[]\n"), "{}", text(&outcome));
        }
    }
}

/// Otherwise, the agent would need another request for each of them.
#[tokio::test]
async fn a_command_can_show_images() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let all = tempfile::tempdir().unwrap();
        shell.ongoing().give_folders(all.path().into())();
        let picture = session.folder().join("a picture.png");
        image::RgbImage::new(3, 2).save(&picture).unwrap();
        let show = |times: usize| {
            let paths = [picture.display().to_string(), "missing.png".to_owned()];
            let paths = paths.iter().cycle().take(times);
            let paths = paths.map(|path| format!("'{path}'")).collect::<Vec<_>>();
            on(
                "mkdir (Split-Path $env:SEPULKIT_IMAGES) | Out-Null; \
                 # | Out-File $env:SEPULKIT_IMAGES -Encoding utf8; 'shown'",
                "mkdir -p \"$(dirname \"$SEPULKIT_IMAGES\")\"; printf '%s\\n' # > \"$SEPULKIT_IMAGES\"; echo shown",
            )
            .replace('#', &paths.join(if cfg!(windows) { ", " } else { " " }))
        };
        let outcome = run(&mut session, &shell, &show(2)).await;
        let [Part::Text(said), Part::Image { blob, media_type }] = &outcome.parts[..] else {
            panic!("{outcome:?}");
        };
        assert_eq!(
            (&**said, &**media_type),
            ("shown\nExit code: 0", "image/png")
        );
        assert_eq!(
            session.blobs.read(blob).unwrap(),
            fs::read(&picture).unwrap()
        );
        // All of them stay in the conversation, so there can't be any number.
        let outcome = run(&mut session, &shell, &show(8)).await;
        let Some((Part::Text(more), images)) = outcome.parts[1..].split_last() else {
            panic!("{outcome:?}");
        };
        assert!(
            more.starts_with("Only the first 4 images are here."),
            "{more}"
        );
        assert_eq!(images.len(), 2);
        assert_eq!(fs::read_dir(all.path()).unwrap().count(), 0);
        let outcome = run(&mut session, &shell, "echo none").await;
        assert_eq!(outcome.parts.len(), 1);
    }
}

/// Somebody has something new to say, so nobody can wait for the command any longer.
#[tokio::test]
async fn a_call_can_be_told_to_let_go() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let lets_go = async |command: &str, limit: Option<u32>| {
            let mut arguments = json!({ "command": command });
            if let Some(limit) = limit {
                arguments["timeout"] = json!(limit);
            }
            let context = session.context(&shell);
            let call = context.execution;
            context.detach.cancel();
            let outcome = shell.run(arguments, context).await;
            assert_eq!(outcome.background, Some(Background::Task));
            call
        };
        let command = on("echo a; Start-Sleep 3; echo b", "echo a; sleep 3; echo b");
        let call = lets_go(command, None).await;
        let end = text(&end_of(&shell, call).await);
        assert!(
            end.contains("exit code 0: `echo a; ") && end.contains("\nb\n"),
            "{end}"
        );
        // Whoever has set a limit wants it to count all the same.
        let command = on("echo a; Start-Sleep 600", "echo a; sleep 600");
        let mut limits = [8, 16, 32, 64].into_iter();
        loop {
            let limit = limits.next().expect("it never comes to rest");
            let call = lets_go(command, Some(limit)).await;
            if end_at(limit, shell.ongoing(), call).await.is_some() {
                break;
            }
        }
        // One that has run for a while is hardly ever about to end. So whoever has something to say doesn't wait for
        // that, unless the computer is busy.
        let mut tries = 0;
        loop {
            let context = session.context(&shell);
            let (call, detach) = (context.execution, context.detach.clone());
            let told = async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                detach.cancel();
                Instant::now()
            };
            let arguments = json!({ "command": on("Start-Sleep 600", "sleep 600") });
            let (outcome, told) = tokio::join!(shell.run(arguments, context), told);
            let waited = told.elapsed();
            assert_eq!(outcome.background, Some(Background::Task));
            shell.ongoing().stop(call);
            end_of(&shell, call).await;
            tries += 1;
            if waited < Duration::from_millis(500) {
                break;
            }
            assert!(tries < 20, "it has waited for {waited:?}");
        }
        // But one that has only just begun often ends by itself in the last second that it gets. On a busy computer,
        // some don't.
        let mut tries = 0;
        let outcome = loop {
            let context = session.context(&shell);
            context.detach.cancel();
            let outcome = shell.run(json!({ "command": "echo a" }), context).await;
            tries += 1;
            if outcome.background.is_none() || tries == 20 {
                break outcome;
            }
        };
        assert_eq!(
            (&*text(&outcome), outcome.background),
            ("a\nExit code: 0", None)
        );
    }
}

/// What two hosts do when one of them gives a command to the other.
async fn move_over(from: &Ongoing, to: &Ongoing, call: ExecutionId) {
    assert!(from.can_move(call));
    let held = from.hold(call).await.expect("it goes on");
    let (package, things) = held.pack().unwrap();
    let offered = to.take(&package, copies(&things)).unwrap();
    assert!(held.goes());
    offered.accept();
    held.has_moved();
    assert!(
        !from.can_move(call) && !from.stop(call),
        "it isn't here any more"
    );
}

/// The other process gets copies of these, too.
fn copies(things: &[ThingRef]) -> Vec<Thing> {
    let copies = things.iter().map(|it| it.try_clone_to_owned().unwrap());
    copies.collect()
}

/// It says everything exactly once, whoever listens to it, and the last one hears how it ends.
#[tokio::test]
async fn a_command_moves_on_without_noticing() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let command = on(
            "1..400 | ForEach-Object { \"number $_ é\"; Start-Sleep -Milliseconds 10 }; cmd /c exit 3",
            "for i in $(seq 400); do echo \"number $i é\"; sleep 0.01; done; exit 3",
        );
        let arguments = json!({ "command": command, "background": "task" });
        let (call, outcome) = start(&shell, &session, arguments).await;
        assert_eq!(outcome.background, Some(Background::Task));
        let file = shell.ongoing().look(call).unwrap().file;
        let hosts: Vec<Ongoing> = (0..4).map(|_| Ongoing::default()).collect();
        move_over(shell.ongoing(), &hosts[0], call).await;
        let id = session.place(&shell).session;
        assert_eq!(
            (shell.ongoing().of(id), hosts[0].of(id)),
            (vec![call], vec![call])
        );
        // The first host ends, and its shells do, too.
        drop(shell);
        for pair in hosts.windows(2) {
            tokio::time::sleep(Duration::from_millis(300)).await;
            move_over(&pair[0], &pair[1], call).await;
        }
        // Nobody hears of its end where it isn't any more.
        let gone = hosts[0].end_of(call);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), gone)
                .await
                .is_err()
        );
        let end = tokio::time::timeout(Duration::from_secs(120), hosts[3].end_of(call));
        let end = end.await.expect("it goes on for too long").unwrap();
        let said = text(&end);
        assert!(said.contains(" with exit code 3: `"), "{said}");
        assert!(said.contains("\nnumber 400 é\nIts output: "), "{said}");
        assert!(
            end.details["seconds"].as_f64().unwrap() >= 4.0,
            "{:?}",
            end.details
        );
        let whole = fs::read_to_string(&file).unwrap();
        let expected: Vec<String> = (1..=400).map(|n| format!("number {n} é")).collect();
        assert_eq!(whole.lines().collect::<Vec<_>>(), expected);
    }
}

/// Whatever it has started comes along, and ends with it there.
#[tokio::test]
async fn everything_that_a_command_has_started_moves_with_it() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        for host_dies in [false, true] {
            let hearts = Hearts::new();
            let command = hearts.start_all() + on("; Start-Sleep 600", "\nsleep 600");
            let arguments = json!({ "command": command, "background": "server" });
            let (call, outcome) = start(&shell, &session, arguments).await;
            assert!(outcome.background.is_some(), "{}", text(&outcome));
            hearts.wait_until_all_beat().await;
            let next = Ongoing::default();
            move_over(shell.ongoing(), &next, call).await;
            tokio::time::sleep(Duration::from_secs(3)).await;
            assert_eq!(hearts.beating(), hearts.names);
            // The last one has nothing to say any more.
            shell.ongoing().forget(call);
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert_eq!(hearts.beating(), hearts.names);
            if host_dies {
                drop(next);
                hearts.assert_all_stop("nobody looks after it any more");
            } else {
                next.stop(call);
                let end = next.end_of(call).await.unwrap();
                hearts.assert_none_beats("somebody has stopped it");
                assert!(
                    text(&end).starts_with("This was stopped after "),
                    "{}",
                    text(&end)
                );
            }
        }
    }
}

/// The agent has set it, so it doesn't start over with each host.
#[tokio::test]
async fn a_limit_moves_with_its_command() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let command = on("echo a; Start-Sleep 600", "echo a; sleep 600");
        let mut limits = [12, 24, 48].into_iter();
        let (limit, took) = loop {
            let limit = limits.next().expect("it never comes to rest");
            let arguments = json!({ "command": command, "background": "task", "timeout": limit });
            // That returns when it has been running for a second.
            let (call, _) = start(&shell, &session, arguments).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
            let next = Ongoing::default();
            move_over(shell.ongoing(), &next, call).await;
            let moved = Instant::now();
            if end_at(limit, &next, call).await.is_some() {
                break (limit, moved.elapsed());
            }
        };
        assert!(took < Duration::from_secs(u64::from(limit) - 1), "{took:?}");
    }
}

/// Nobody can say what it has printed until it ends, so a pause mustn't wait for that. And nothing of it
/// may be missing or come twice.
#[tokio::test]
async fn a_flood_of_output_can_move() {
    const LINES: usize = 300_000;
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let command = on(
            "$b = [Text.StringBuilder]::new(); foreach ($n in 1..300000) { \
             [void]$b.Append(\"number $n`n\"); if ($n % 2000 -eq 0) { \
             [Console]::Out.Write($b.ToString()); [void]$b.Clear() } }",
            "seq -f 'number %.0f' 300000",
        );
        let command = format!("{command}; {}", on("Start-Sleep 600", "sleep 600"));
        let arguments = json!({ "command": command, "background": "server" });
        shell.ongoing().look_after(Duration::ZERO);
        let (call, _) = start(&shell, &session, arguments).await;
        let file = shell.ongoing().look(call).unwrap().file;
        let mut here = shell.ongoing().clone();
        for _ in 0..5 {
            let next = Ongoing::default();
            move_over(&here, &next, call).await;
            here = next;
        }
        let is_done = || {
            fs::read_to_string(&file)
                .unwrap()
                .ends_with("number 300000\n")
        };
        let begun = Instant::now();
        while !is_done() {
            assert!(
                begun.elapsed() < Duration::from_secs(120),
                "it takes too long"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        here.stop(call);
        here.end_of(call).await.unwrap();
        let whole = fs::read_to_string(&file).unwrap();
        let mut lines = whole.lines().enumerate();
        assert_eq!(whole.lines().count(), LINES);
        assert!(lines.all(|(index, line)| line == format!("number {}", index + 1)));
    }
}

/// Somebody can stop it at the very moment when it's about to move.
#[tokio::test]
async fn a_stop_counts_until_the_other_host_has_it() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let hearts = Hearts::new();
        let command = hearts.start_all() + on("; Start-Sleep 600", "\nsleep 600");
        let arguments = json!({ "command": command, "background": "server" });
        let (call, _) = start(&shell, &session, arguments).await;
        hearts.wait_until_all_beat().await;
        let (here, next) = (shell.ongoing(), Ongoing::default());
        for is_stopped in [false, true] {
            let held = here.hold(call).await.expect("it goes on");
            let (package, things) = held.pack().unwrap();
            let offered = next.take(&package, copies(&things)).unwrap();
            if is_stopped {
                assert!(here.stop(call), "it's still here");
                assert!(!held.goes());
            } else {
                assert!(held.goes() && !here.stop(call));
            }
            // It stays. Without a stop, that's because the other host is gone.
            drop(offered);
            drop(held);
            assert_eq!(here.can_move(call), !is_stopped);
            if !is_stopped {
                tokio::time::sleep(Duration::from_secs(1)).await;
                assert_eq!(hearts.beating(), hearts.names);
            }
        }
        let end = text(&end_of(&shell, call).await);
        assert!(end.starts_with("This was stopped after "), "{end}");
        hearts.assert_none_beats("somebody has stopped it");
        assert!(next.sessions().is_empty());
    }
}

/// What a call says about its checks: each with its exit code and, if it's another one, its folder.
fn checks_in(outcome: &ToolOutcome, folder: &Path) -> Vec<String> {
    let Some(checks) = outcome.details.get("checks") else {
        return Vec::new();
    };
    let runs: Vec<Run> = serde_json::from_value(checks.clone()).unwrap();
    let show = |run: Run| {
        assert!(run.is_test && run.begun <= run.ended, "{run:?}");
        let code = match run.code {
            Some(code) => code.to_string(),
            None if run.was_stopped => "stopped".into(),
            None => "?".into(),
        };
        let place = run
            .folder
            .as_ref()
            .map(|it| Path::new(it).strip_prefix(folder));
        let place = match place {
            Some(Ok(place)) if place.as_os_str().is_empty() => String::new(),
            Some(Ok(place)) => format!(" in {}", place.display()),
            place => format!(" in {place:?}"),
        };
        let tests = run.tests.map(|tests| format!(", {tests} tests"));
        format!("{}: {code}{place}{}", run.name, tests.unwrap_or_default())
    };
    runs.into_iter().map(show).collect()
}

/// Programs that end with the exit code that they get. One starts another one, and then it ends with its own. And
/// one hangs.
fn write_checks(folder: &Path) {
    let test = on(
        "echo 3 passed in 0.10s& exit /b %1",
        "echo '3 passed in 0.10s'; exit $1",
    );
    let slow = on(
        "echo begun& ping -n 5 127.0.0.1 >nul& echo 1 passed in 4.00s& exit /b %1",
        "echo begun; sleep 4; echo '1 passed in 4.00s'; exit $1",
    );
    let hangs = on(
        "echo begun& ping -n 600 127.0.0.1 >nul",
        "echo begun; sleep 600",
    );
    let runner = on("cmd /c pytest.cmd %2& exit /b %3", "./pytest $2; exit $3");
    for (folder, name, line) in [
        (folder.to_owned(), "pytest", test),
        (folder.join("web"), "pytest", test),
        (folder.to_owned(), "ava", slow),
        (folder.to_owned(), "mocha", hangs),
        (folder.to_owned(), "npm", runner),
    ] {
        write_program(&folder, name, line);
    }
}

/// On Windows, it doesn't matter what the shell makes of them. Elsewhere, only it can say how they have ended.
#[tokio::test]
async fn a_call_says_how_its_checks_have_ended() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let folder = session.folder().to_owned();
        write_checks(&folder);
        let unknown = |text: &'static str| match cfg!(windows) {
            true => text,
            false => "?",
        };
        for (powershell, bash, expected) in [
            (
                "./pytest 0",
                "./pytest 0",
                vec!["pytest 0: 0, 3 tests".into()],
            ),
            (
                "./pytest 7",
                "./pytest 7",
                vec!["pytest 7: 7, 3 tests".into()],
            ),
            (
                "./pytest 1; echo done",
                "./pytest 1; echo done",
                vec![format!("pytest 1: {}, 3 tests", unknown("1"))],
            ),
            (
                "./pytest 2 2>&1 | Select-Object -Last 40",
                "./pytest 2 2>&1 | tail -40",
                vec!["pytest 2: 2, 3 tests".into()],
            ),
            // There may have been more before that line.
            (
                "./pytest 2 2>&1 | Select-Object -Last 1",
                "./pytest 2 2>&1 | tail -1",
                vec!["pytest 2: 2".into()],
            ),
            (
                "cd web; ./pytest 3",
                "cd web && ./pytest 3",
                vec!["pytest 3: 3 in web, 3 tests".into()],
            ),
            (
                "if (./pytest 0) { ./pytest 4 | Out-Null }",
                "if ./pytest 0; then ./pytest 4; fi",
                ["pytest 0", "pytest 4"]
                    .map(|name| format!("{name}: {}", unknown(&name[7..])))
                    .into(),
            ),
            // What counts is the program that it starts, and not what it makes of that.
            (
                "./npm test 5 0",
                "./npm test 5 0",
                vec![on("pytest 5: 5, 3 tests", "npm test 5 0: 0, 3 tests").into()],
            ),
            (
                "./npm test 0 6",
                "./npm test 0 6",
                match cfg!(windows) {
                    true => vec!["npm test 0 6: 6".into(), "pytest 0: 0".into()],
                    false => vec!["npm test 0 6: 6, 3 tests".into()],
                },
            ),
            ("echo 'pytest 1'", "echo 'pytest 1'", vec![]),
        ] {
            let command = on(powershell, bash);
            let outcome = start(&shell, &session, json!({ "command": command }))
                .await
                .1;
            assert_eq!(checks_in(&outcome, &folder), expected, "{command}");
        }
    }
}

/// Shells go on after a failure, so the exit code of a command says nothing about what has failed in there before.
/// bash only knows that for the last pipe.
#[tokio::test]
async fn a_command_that_has_worked_names_what_has_failed_in_there() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let folder = session.folder().to_owned();
        write_checks(&folder);
        let inner = on("cmd /c pytest.cmd %2& exit /b %3", "./pytest $2; exit $3");
        let nested = on(
            "cmd /c python.cmd x.py 3& exit /b 0",
            "./python x.py 3; exit 0",
        );
        for (name, line) in [
            ("python", on("exit /b %2", "exit $2")),
            ("node", inner),
            ("build", nested),
            ("rg", on("exit /b 1", "exit 1")),
            ("kill-port", on("exit /b 0", "exit 0")),
        ] {
            write_program(&folder, name, line);
        }
        for (powershell, bash, expected) in [
            (
                "./pytest 1; echo done",
                "./pytest 1 2>&1 | tail -40",
                "0. But `pytest 1` in there ended with 1.",
            ),
            (
                "./python x.py 3; echo done",
                "echo a; ./python x.py 3 | tail -40",
                "0. But `python x.py 3` in there ended with 3.",
            ),
            (
                "./python x.py 3; ./pytest 1; ./pytest 0",
                "./python x.py 3 | cat | ./pytest 0 | cat",
                on(
                    "0. But `pytest 1` in there ended with 1, and `python x.py 3` with 3.",
                    "0",
                ),
            ),
            // What it has started itself says it all.
            (
                "./node run.js 5 6; echo done",
                "./node run.js 5 6 | cat",
                on(
                    "0. But `pytest 5` in there ended with 5.",
                    "0. But `node run.js 5 6` in there ended with 6.",
                ),
            ),
            (
                "./node run.js 0 6; echo done",
                "./node run.js 0 6 | cat",
                "0. But `node run.js 0 6` in there ended with 6.",
            ),
            (
                "./python x.py 0; ./pytest 0",
                "./python x.py 0 | ./pytest 0 | cat",
                "0",
            ),
            // If somebody stops reading, a program can fail because of that.
            (
                "./pytest 4 | Select-Object -First 40; echo done",
                "./pytest 4 | tail -40",
                "0. But `pytest 4` in there ended with 4.",
            ),
            (
                "./pytest 4 | Select-Object -First 1; ./python x.py 3; echo done",
                "./pytest 4 | head -1",
                "0",
            ),
            // That can be an answer.
            ("./rg a; echo done", "./rg a | cat", "0"),
            (
                "./python -m pip 1; echo done",
                "./python -m pip 1 | cat",
                "0",
            ),
            // That's up to whoever has started it, or somebody has ended it.
            ("./build; echo done", "./build | cat", "0"),
            (
                "./python x.py 1; ./kill-port 80",
                "./kill-port 80; ./python x.py 1 | cat",
                "0",
            ),
            (
                "./python x.py -1; echo done",
                "./python x.py 143 | cat",
                "0",
            ),
            // Everybody sees that something is wrong there.
            (
                "./pytest 1; ./python x.py 3",
                "./pytest 1; ./python x.py 3",
                "3",
            ),
        ] {
            let command = on(powershell, bash);
            let outcome = run(&mut session, &shell, command).await;
            let text = text(&outcome);
            let end = text.rsplit_once("Exit code: ").unwrap().1;
            assert_eq!(end, expected, "{command}");
            assert_eq!(outcome.is_error, expected == "3", "{command}");
        }

        // The same for one that goes on after its call, and moves to another host.
        let command = on(
            "Start-Sleep 4; ./python x.py 3; echo done",
            "sleep 4; ./python x.py 3 | cat",
        );
        shell.ongoing().look_after(Duration::ZERO);
        let arguments = json!({ "command": command, "background": "task" });
        let (call, _) = start(&shell, &session, arguments).await;
        let next = Ongoing::default();
        move_over(shell.ongoing(), &next, call).await;
        let end = tokio::time::timeout(Duration::from_secs(120), next.end_of(call)).await;
        let end = text(&end.expect("it goes on for too long").unwrap());
        let expected =
            format!(" s with exit code 0, but `python x.py 3` in there ended with 3: `{command}`");
        assert_eq!(
            end.lines()
                .next()
                .unwrap()
                .split_once(" s ")
                .map(|(_, end)| format!(" s {end}")),
            Some(expected)
        );
    }
}

/// SplitMix64. The same seed always gives the same numbers.
#[cfg(unix)]
struct Dice(u64);

#[cfg(unix)]
impl Dice {
    fn below(&mut self, end: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut number = self.0;
        number = (number ^ (number >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        number = (number ^ (number >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((number ^ (number >> 31)) % end as u64) as usize
    }

    fn one_of<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len())]
    }
}

/// Random commands, in which a program writes down that it has run. An exit code that a call names has to be
/// the one that this program has really ended with. `SEPULKIT_RUNS` can be another number of them.
#[cfg(unix)]
#[tokio::test]
async fn nobody_claims_an_exit_code_that_a_check_didnt_have() {
    let _turn = turn().await;
    let shell = &shells()[0];
    let session = Session::new();
    let folder = session.folder().to_owned();
    fs::create_dir(folder.join("web")).unwrap();
    let log = folder.join("log");
    let line = format!(
        "echo \"$1 $2\" >> '{}'; echo one; echo two; exit $1",
        log.display()
    );
    write_program(&folder, "pytest", &line);
    let program = folder.join("pytest");
    let (mut dice, mut count, mut certain, mut ran) = (Dice(7), 0, 0, 0);
    let mut check = |dice: &mut Dice| {
        count += 1;
        let code = dice.one_of(&["0", "0", "1", "3"]);
        let before = dice.one_of(&["", "", "", "", "", "A=1 ", "! ", "time "]);
        let after = dice.one_of(&["", "", "", " 2>&1", " 2>/dev/null", " > out.txt"]);
        format!("{before}{} {code} {count}{after}", program.display())
    };
    let other = |dice: &mut Dice| match dice.below(8) {
        0..3 => dice.one_of(&["true", "false", "echo a", "echo 'a; b && c'", "A=1"]),
        3..6 => dice.one_of(&["cd web", "cd web", "cd missing 2>/dev/null", "cd ."]),
        _ => dice.one_of(&[
            "exit 2",
            "exit",
            "set +e",
            "set -e",
            "set -o pipefail",
            "echo \\\n  a",
        ]),
    };
    let runs = env::var("SEPULKIT_RUNS").map_or(400, |runs| runs.parse().unwrap());
    for run in 1..=runs {
        let mut command = String::new();
        for at in 0..1 + dice.below(4) {
            if at > 0 {
                command +=
                    dice.one_of(&["\n", "\n", " && ", " && ", " || ", "; ", " &&\n", ";\n\n"]);
            }
            let mut pipe = match dice.below(3) {
                0 => other(&mut dice).to_owned(),
                _ => check(&mut dice),
            };
            for _ in 0..[0, 0, 0, 1, 1, 2][dice.below(6)] {
                pipe += dice.one_of(&[" | ", " | ", " |& ", " |\n"]);
                pipe += &match dice.below(8) {
                    0 => check(&mut dice),
                    1 => other(&mut dice).to_owned(),
                    2 => dice.one_of(&["head -1", "grep -q one", "true"]).to_owned(),
                    _ => dice.one_of(&["cat", "tail -1", "grep one"]).to_owned(),
                };
            }
            let (start, end) = match dice.below(20) {
                0 => ("(", ")"),
                1 => ("{ ", "; }"),
                2 => ("if ", "; then true; fi"),
                3 => ("x=$(", ")"),
                4 => ("", " # a | b"),
                _ => ("", ""),
            };
            command += &format!("{start}{pipe}{end}");
            if end.contains('#') {
                command += "\ntrue";
            }
        }
        let _ = fs::remove_file(&log);
        let arguments = json!({ "command": command });
        let outcome = self::start(shell, &session, arguments).await.1;
        let written = fs::read_to_string(&log).unwrap_or_default();
        let checks = outcome.details.get("checks").cloned().unwrap_or(json!([]));
        ran += written.lines().count();
        for check in serde_json::from_value::<Vec<Run>>(checks).unwrap() {
            let Some(code) = check.code else { continue };
            certain += 1;
            let about = check.name.strip_prefix("pytest ").unwrap();
            let is_true =
                written.lines().any(|line| line == about) && about.starts_with(&format!("{code} "));
            assert!(
                is_true,
                "run {run} says {code}: {check:?}\n{command}\n{written}"
            );
        }
    }
    // These are much meaner than real ones.
    assert!(certain * 15 > ran, "{certain} of {ran}");
}

/// It hasn't failed then, and nobody knows what would have come of it.
#[tokio::test]
async fn a_check_that_is_stopped_has_no_exit_code() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let folder = session.folder().to_owned();
        write_checks(&folder);
        let (outcome, _) = until_stopped(&shell, &session, || "./mocha".into()).await;
        assert_eq!(checks_in(&outcome, &folder), ["mocha: stopped"]);
        for (command, expected) in [
            (
                on("./ava 0 | Select-Object -First 1", "./ava 0 | head -1"),
                &[on("ava 0: stopped", "ava 0: ?")][..],
            ),
            // It may be through before anybody can end it. But if it writes more, it can fail because of that.
            (
                on(
                    "./pytest 5 | Select-Object -First 1",
                    "./pytest 5 | head -1",
                ),
                &["pytest 5: ?", "pytest 5: stopped"],
            ),
        ] {
            let outcome = start(&shell, &session, json!({ "command": command }))
                .await
                .1;
            let found = checks_in(&outcome, &folder);
            let is_it = found.len() == 1 && expected.contains(&&*found[0]);
            assert!(is_it, "{command}: {found:?}");
        }
    }
}

/// One has ended by then, one still runs, and the last one only starts where the command is now.
#[tokio::test]
async fn checks_are_known_after_a_move() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let folder = session.folder().to_owned();
        write_checks(&folder);
        let command = "./pytest 1; ./ava 2; ./pytest 3";
        let arguments = json!({ "command": command, "background": "task" });
        shell.ongoing().look_after(Duration::ZERO);
        let (call, outcome) = start(&shell, &session, arguments).await;
        assert_eq!(checks_in(&outcome, &folder), [""; 0], "it isn't over yet");
        let is_at = |ongoing: &Ongoing, text: &str| {
            let look = ongoing.look(call).unwrap();
            look.output.contains(text)
        };
        while !is_at(shell.ongoing(), "begun") {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let hosts: Vec<Ongoing> = (0..3).map(|_| Ongoing::default()).collect();
        move_over(shell.ongoing(), &hosts[0], call).await;
        for pair in hosts.windows(2) {
            tokio::time::sleep(Duration::from_millis(300)).await;
            move_over(&pair[0], &pair[1], call).await;
        }
        let end = tokio::time::timeout(Duration::from_secs(120), hosts[2].end_of(call));
        let end = end.await.expect("it goes on for too long").unwrap();
        let expected = match cfg!(windows) {
            true => ["pytest 1: 1", "ava 2: 2", "pytest 3: 3"],
            false => ["pytest 1: ?", "ava 2: ?", "pytest 3: 3"],
        };
        assert_eq!(checks_in(&end, &folder), expected);
    }
}

/// The last host may be gone before it has said who has the command. Then it ends, because nobody else
/// looks after it.
#[tokio::test]
async fn what_nobody_has_ends() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let hearts = Hearts::new();
        let command = hearts.start_all() + on("; Start-Sleep 600", "\nsleep 600");
        let arguments = json!({ "command": command, "background": "server" });
        let (call, _) = start(&shell, &session, arguments).await;
        hearts.wait_until_all_beat().await;
        let held = shell.ongoing().hold(call).await.expect("it goes on");
        let (package, things) = held.pack().unwrap();
        let offered = Ongoing::default().take(&package, copies(&things)).unwrap();
        assert!(held.goes());
        held.has_moved();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(hearts.beating(), hearts.names);
        drop(offered);
        hearts.assert_all_stop("nobody looks after it any more");
    }
}

/// Showing an output can take a while, and then both are there at once.
#[tokio::test]
async fn a_pause_after_the_limit_comes_too_late() {
    let _turn = turn().await;
    for shell in shells() {
        let folder = tempfile::tempdir().unwrap();
        let command = super::Command {
            text: on(
                "[Console]::Out.Write('a'); Start-Sleep 20",
                "echo a; sleep 20",
            ),
            folder: folder.path(),
            variables: &BTreeMap::new(),
            #[cfg(windows)]
            knows_other: None,
        };
        let stop = Stop::new().unwrap();
        let watch = Watch {
            limit: &Limit::new(Some(Duration::from_millis(500))),
            goes_on: None,
            stop: &stop,
            output: &mut |bytes| {
                if bytes.is_some() {
                    stop.pause();
                    thread::sleep(Duration::from_secs(1));
                }
            },
            effort: &|_, _| {},
            interests: None,
            talk: None,
            stays: None,
        };
        let Ok(Went::Ended(ran)) = shell.interpreter.run(&command, watch, &|| {}) else {
            panic!("it doesn't end");
        };
        assert_eq!(ran.end, End::TimedOut);
    }
}

/// There's a limit for how long somebody waits until they hold a command. It can be over at the very
/// moment in which they get it.
#[tokio::test]
async fn giving_up_too_early_does_no_harm() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let command = on("Start-Sleep 3; 'done'", "sleep 3; echo done");
        let arguments = json!({ "command": command, "background": "task" });
        let (call, _) = start(&shell, &session, arguments).await;
        for pause in [0, 500] {
            let mut hold = Box::pin(shell.ongoing().hold(call));
            // Usually, its thread doesn't know that yet.
            let _ = (&mut hold).now_or_never();
            // After the longer pause, it has let go of it, but nobody has looked.
            thread::sleep(Duration::from_millis(pause));
        }
        let end = text(&end_of(&shell, call).await);
        assert!(
            end.contains("exit code 0: ") && end.contains("\ndone\n"),
            "{end}"
        );
    }
}

/// On a busy computer, it can take seconds until PowerShell runs. If nobody waited for that, the command would end with its
/// host.
#[cfg(windows)]
#[tokio::test]
async fn a_command_moves_although_its_shell_is_still_starting() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        shell.interpreter.delay(Duration::from_millis(3500));
        let context = session.context(&shell);
        let call = context.execution;
        // So the call returns after a second.
        context.detach.cancel();
        let arguments = json!({ "command": "Start-Sleep 600" });
        let outcome = shell.run(arguments, context).await;
        assert_eq!(outcome.background, Some(Background::Task));
        let next = Ongoing::default();
        move_over(shell.ongoing(), &next, call).await;
        next.stop(call);
        assert_eq!(next.end_of(call).await.unwrap().details["ended"], "stopped");
    }
}

/// The next host may not want it, or be gone.
#[tokio::test]
async fn a_command_that_cant_move_goes_on_where_it_is() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let command = on("Start-Sleep 3; 'done'", "sleep 3; echo done");
        let arguments = json!({ "command": command, "background": "task" });
        let (call, _) = start(&shell, &session, arguments).await;
        for _ in 0..2 {
            let held = shell.ongoing().hold(call).await.expect("it goes on");
            let (package, _) = held.pack().unwrap();
            // Something is missing.
            assert!(Ongoing::default().take(&package, Vec::new()).is_err());
            assert!(Ongoing::default().take(b"{}", Vec::new()).is_err());
        }
        let end = text(&end_of(&shell, call).await);
        assert!(
            end.contains("exit code 0: ") && end.contains("\ndone\n"),
            "{end}"
        );
        assert!(!shell.ongoing().can_move(call));
        // Everybody would have to wait for the next version in the meantime.
        let start = Instant::now();
        assert!(shell.ongoing().hold(call).await.is_none(), "it has ended");
        assert!(start.elapsed() < Duration::from_secs(1), "it has waited");

        // As long as a call waits for it, it's told to let go first.
        let context = session.context(&shell);
        let (call, detach) = (context.execution, context.detach.clone());
        let arguments = json!({ "command": on("Start-Sleep 600", "sleep 600") });
        let host = async {
            while !shell.ongoing().can_move(call) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(
                shell.ongoing().hold(call).await.is_none(),
                "its call waits for it"
            );
            detach.cancel();
        };
        let (outcome, ()) = tokio::join!(shell.run(arguments, context), host);
        assert_eq!(outcome.background, Some(Background::Task));
        let next = Ongoing::default();
        move_over(shell.ongoing(), &next, call).await;
        next.stop(call);
        assert_eq!(next.end_of(call).await.unwrap().details["ended"], "stopped");
    }
}

#[tokio::test]
async fn a_session_cant_have_any_number_of_them() {
    let _turn = turn().await;
    let shell = shells().swap_remove(0);
    let (session, other) = (Session::new(), Session::new());
    let command = on("Start-Sleep 600", "sleep 600");
    let arguments = json!({ "command": command, "background": "server" });
    let calls = (0..10).map(|_| start(&shell, &session, arguments.clone()));
    let calls = futures_util::future::join_all(calls).await;
    assert!(
        calls
            .iter()
            .all(|(_, outcome)| outcome.background.is_some())
    );
    let (_, refused) = start(&shell, &session, arguments.clone()).await;
    assert!(refused.is_error);
    let said = text(&refused);
    assert!(said.contains("10 are the most"), "{said}");
    assert_eq!(
        said.matches(&format!("  `{command}`")).count(),
        10,
        "{said}"
    );
    // One that waits for its end could only go on there.
    let talks = on(
        "while ($true) { 'a'; Start-Sleep -Milliseconds 200 }",
        "while :; do echo a; sleep 0.2; done",
    );
    let (_, stopped) = start(&shell, &session, json!({ "command": talks, "timeout": 3 })).await;
    let said = text(&stopped);
    let why = "after its limit of 3 s. It was still at work, but 10 are the most that can run in the background.";
    assert!(stopped.is_error && said.contains(why), "{said}");
    // It's about one session, and about as many as there are right now.
    let (call, outcome) = start(&shell, &other, arguments.clone()).await;
    assert!(outcome.background.is_some());
    shell.ongoing().stop(call);
    shell.ongoing().stop(calls[3].0);
    end_of(&shell, calls[3].0).await;
    let (_, outcome) = start(&shell, &session, arguments).await;
    assert!(outcome.background.is_some());
}

/// Something that computes for days without a word isn't forgotten.
#[tokio::test]
async fn somebody_can_see_how_much_a_command_computes() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        // The computing is done by something that it has started.
        let compute = on("while ($true) { }", "while :; do :; done");
        let command = on("$it = '#'; & pwsh -NoProfile -c $it", "echo; bash -c '#'");
        let command = match shell.name().contains("5.1") {
            true => compute.to_owned(),
            false => command.replace('#', compute),
        };
        let arguments = json!({ "command": command, "background": "task" });
        let (call, outcome) = start(&shell, &session, arguments).await;
        assert!(outcome.background.is_some(), "{}", text(&outcome));
        let used = || shell.ongoing().look(call).unwrap().used.unwrap_or_default();
        let begun = Instant::now();
        while used() < Duration::from_secs(3) {
            assert!(
                begun.elapsed() < Duration::from_secs(60),
                "only {:?}",
                used()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let look = shell.ongoing().look(call).unwrap();
        assert_eq!(look.command, command);
        assert!(look.silence > Duration::from_secs(1), "{look:?}");
    }
}

/// Most builds are many short programs. The shell waits for them, and knows what they've used.
#[cfg(unix)]
#[tokio::test]
async fn what_has_ended_by_now_has_computed_too() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let compute = "bash -c 'i=0; while [ $i -lt 200000 ]; do i=$((i + 1)); done'";
        let command =
            format!("export LC_ALL=C; for n in 1 2 3; do {compute}; done; times; sleep 600");
        let arguments = json!({ "command": command, "background": "task" });
        let (call, outcome) = start(&shell, &session, arguments).await;
        assert!(outcome.background.is_some(), "{}", text(&outcome));
        let look = || shell.ongoing().look(call).unwrap();
        // Two lines with two times each, such as `0m1.204s`. The second line is about the others.
        let said = || {
            let times = look().output.replace('m', " ").replace('s', "");
            let numbers = times.split_whitespace().map(|it| it.parse::<f64>());
            numbers.collect::<Result<Vec<_>, _>>().unwrap()
        };
        let begun = Instant::now();
        while said().len() < 8 {
            assert!(begun.elapsed() < Duration::from_secs(60), "{:?}", look());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let said: f64 = said().chunks(2).map(|it| it[0] * 60.0 + it[1]).sum();
        // Somebody measures it again soon.
        let begun = Instant::now();
        let used = || look().used.unwrap_or_default().as_secs_f64();
        while used() < said - 0.2 {
            assert!(
                begun.elapsed() < Duration::from_secs(60),
                "{} instead of {said}",
                used()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(used() < said + 1.0, "{} instead of {said}", used());
    }
}

#[test]
fn an_agent_can_say_it_in_several_ways() {
    let kind = |background: Value| {
        let call = json!({ "command": "a", "background": background });
        arguments::<Arguments>(&call).map(|call| call.background)
    };
    let (task, server) = (Ok(Some(Background::Task)), Ok(Some(Background::Server)));
    assert_eq!(kind(json!("task")), task);
    assert_eq!(kind(json!(true)), task);
    assert_eq!(kind(json!("server")), server);
    for nothing in [json!(false), Value::Null, json!("")] {
        assert_eq!(kind(nothing), Ok(None));
    }
    let problem = kind(json!("later")).unwrap_err();
    assert!(
        problem.contains("has to be \"task\" or \"server\""),
        "{problem}"
    );
}

#[test]
fn times_are_easy_to_read() {
    let said = |seconds: f64| in_words(Duration::from_secs_f64(seconds));
    assert_eq!(
        [said(0.2), said(18.4), said(119.0)],
        ["1 s", "18 s", "119 s"]
    );
    assert_eq!([said(121.0), said(2_400.0)], ["3 min", "40 min"]);
    assert_eq!([said(7_200.0), said(30_000.0)], ["2 h 0 min", "8 h 20 min"]);
}

#[tokio::test]
async fn nothing_outlives_a_killed_host() {
    let _turn = turn().await;
    for number in 0..shells().len() {
        let hearts = Hearts::new();
        let mut host = Command::new(env::current_exe().unwrap());
        // Whether the call has returned by then makes no difference.
        if number.is_multiple_of(2) {
            host.env("SEPULKIT_BACKGROUND", "server");
        }
        let mut host = host
            .args(ROLE)
            .env("SEPULKIT_ROLE", format!("host {number}"))
            // It won't be able to clean up.
            .env("TMP", hearts.folder.path())
            .env("TMPDIR", hearts.folder.path())
            .env(
                "SEPULKIT_COMMAND",
                hearts.start_all() + on("; Start-Sleep 600", "\nsleep 600"),
            )
            .stdout(fs::File::create(hearts.file("host.log")).unwrap())
            .spawn()
            .unwrap();
        if !hearts.block_until_all_beat() {
            host.kill().unwrap();
            let log = fs::read_to_string(hearts.file("host.log")).unwrap();
            panic!("{:?} didn't start:\n{log}", hearts.missing());
        }
        // Those outside of the job have to be found first.
        thread::sleep(Duration::from_secs(3));
        let begun = Instant::now();
        let log = || fs::read_to_string(hearts.file("host.log")).unwrap();
        while !log().contains(IS_QUIET) && begun.elapsed() < Duration::from_secs(120) {
            thread::sleep(Duration::from_millis(20));
        }
        host.kill().unwrap();
        host.wait().unwrap();
        hearts.assert_all_stop(number);
    }
}

/// A host may be killed at any time, also in the few milliseconds in which it creates a shell that nobody else
/// would wake up. All of those are found, and nobody else is hit.
///
/// Whoever is killed while creating a program from the Store can do harm to others of this user. It has never
/// happened with one that sleeps, but on a computer where somebody works, nobody should try that.
#[cfg(windows)]
#[tokio::test]
async fn no_shell_sleeps_for_ever_if_its_host_is_killed() {
    use sepulkit_contain::sleepers;
    use std::os::windows::io::AsHandle;
    let _turn = turn().await;
    let nobody_works_here = env::var_os("CI").is_some();
    for (number, shell) in shells().iter().enumerate() {
        if shell.interpreter.is_from_store() && !nobody_works_here {
            continue;
        }
        let bystander = shell.interpreter.start_one().unwrap();
        let mut count = 0;
        for round in 0..20 {
            let mut host = Command::new(env::current_exe().unwrap());
            host.args(ROLE)
                .env("SEPULKIT_ROLE", format!("creates {number}"))
                .stdout(Stdio::null());
            let mut host = host.spawn().unwrap();
            thread::sleep(Duration::from_millis(200 + round * 37 % 100));
            host.kill().unwrap();
            host.wait().unwrap();
            for sleeper in sleepers::left_by(host.as_handle()).unwrap() {
                sleeper.end().unwrap();
                count += 1;
            }
            let mut orphans = sleepers::orphans().unwrap();
            orphans.retain(|it| it.parent == host.id());
            assert_eq!(orphans, []);
        }
        println!("{count} of 20 hosts have left one behind");
        assert!(bystander.is_alive());
    }
}

/// What a host of a test says when it doesn't start anything any more.
const IS_QUIET: &str = "nothing starts any more";

/// How this test program is asked to be something else.
const ROLE: [&str; 4] = [
    "shell::tests::a_role_for_another_test",
    "--exact",
    "--ignored",
    "--nocapture",
];

#[test]
#[ignore = "only does something when another test starts it"]
fn a_role_for_another_test() {
    let role = env::var("SEPULKIT_ROLE").unwrap_or_default();
    match role.split_once(' ') {
        Some(("beat", file)) => {
            let _heart = beat(file);
            // In case that a test fails.
            thread::sleep(Duration::from_secs(180));
        }
        // Starts another one and leaves it behind.
        Some(("leave", file)) => {
            let mut command = Command::new(env::current_exe().unwrap());
            command
                .args(ROLE)
                .env("SEPULKIT_ROLE", format!("beat {file}"));
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            leave_behind(&mut command);
        }
        Some(("launch", what)) => servers::launch(what),
        Some(("build", what)) => servers::build(what),
        Some(("serve", folder)) => servers::serve(Path::new(folder)),
        Some(("host", number)) => {
            let shell = shells().swap_remove(number.parse().unwrap());
            let mut session = Session::new();
            session.live_output = Arc::new(|text| print!("{text}"));
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let mut arguments = json!({ "command": env::var("SEPULKIT_COMMAND").unwrap() });
            if let Ok(background) = env::var("SEPULKIT_BACKGROUND") {
                arguments["background"] = json!(background);
            }
            thread::scope(|scope| {
                scope.spawn(|| {
                    #[cfg(windows)]
                    while !shell.interpreter.has_all_spares() {
                        thread::sleep(Duration::from_millis(20));
                    }
                    println!("{IS_QUIET}");
                });
                // Not every call returns.
                let outcome = runtime.block_on(shell.run(arguments, session.context(&shell)));
                let may_end = env::var("SEPULKIT_MAY_END").is_ok();
                assert!(
                    may_end || outcome.background.is_some(),
                    "{}",
                    text(&outcome)
                );
                thread::sleep(Duration::from_secs(600));
            });
        }
        #[cfg(windows)]
        Some(("creates", number)) => {
            let shell = shells().swap_remove(number.parse().unwrap());
            loop {
                drop(shell.interpreter.start_one());
            }
        }
        _ => {}
    }
}

/// Until this is dropped. It only gets its name when it's locked, so whoever sees it knows that this process
/// lives.
fn beat(file: &str) -> fs::File {
    let early = format!("{file}.early");
    let heart = fs::File::create(&early).unwrap();
    heart.lock().unwrap();
    fs::rename(early, file).unwrap();
    heart
}

/// Starts it. On Windows, it's as independent as a process can be.
fn leave_behind(command: &mut Command) {
    command.stdin(Stdio::null());
    command.stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS and CREATE_NEW_PROCESS_GROUP.
        command.creation_flags(0x8 | 0x200);
    }
    #[expect(clippy::zombie_processes, reason = "it's meant to outlive this one")]
    command.spawn().unwrap();
}

/// Processes that keep files of their own locked for as long as they live. The system unlocks them at the
/// end of a process, whatever the reason, and however busy the computer is.
struct Hearts {
    folder: TempDir,
    names: Vec<&'static str>,
}

#[cfg(windows)]
impl Drop for Hearts {
    fn drop(&mut self) {
        // Otherwise their folder can't be deleted.
        process::settle();
    }
}

impl Hearts {
    fn new() -> Self {
        let mut names = vec!["child", "detached"];
        // On macOS, a process that leaves the group of the command gets away.
        if cfg!(any(windows, target_os = "linux")) {
            names.push("left behind");
        }
        if cfg!(target_os = "linux") {
            names.push("new session");
        }
        // If PowerShell is from the Store, the system puts these outside of our job.
        #[cfg(windows)]
        if Interpreter::new(&variables(&OwnPrograms::default())).is_some() {
            names.extend(["child of another shell", "left behind by another shell"]);
        }
        Self {
            folder: tempfile::tempdir().unwrap(),
            names,
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// A command that starts all of them and waits until they beat.
    fn start_all(&self) -> String {
        let program = env::current_exe().unwrap();
        let program = program.display();
        let arguments = ROLE.join(" ");
        let role = |role: &str, name: &str| format!("{role} {}", self.file(name).display());
        let mut lines = Vec::new();
        if cfg!(windows) {
            let quoted = ROLE.map(|argument| format!("'{argument}'")).join(",");
            lines.push(format!(
                "$env:SEPULKIT_ROLE = '{}'; $null = Start-Process '{program}' -ArgumentList {quoted} \
                 -NoNewWindow -PassThru -RedirectStandardOutput '{}'",
                role("beat", "child"),
                self.file("child.log").display()
            ));
            lines.push(format!(
                "$env:SEPULKIT_ROLE = '{}'; & '{program}' {arguments}",
                role("leave", "left behind")
            ));
            // This one goes through the shell of Windows instead of being an ordinary child.
            lines.push(format!(
                "$env:SEPULKIT_ROLE = '{}'; Start-Process '{program}' -ArgumentList {quoted} \
                 -WindowStyle Hidden",
                role("beat", "detached")
            ));
            if self.names.contains(&"child of another shell") {
                // The second one also loses its parent, so there's no trace of where it's from.
                let script = self.file("other.ps1");
                let text = format!(
                    "$env:SEPULKIT_ROLE = '{}'; Start-Process '{program}' -ArgumentList {quoted} \
                     -WindowStyle Hidden\n\
                     $env:SEPULKIT_ROLE = '{}'; & '{program}' {arguments}\n",
                    role("beat", "child of another shell"),
                    role("leave", "left behind by another shell")
                );
                fs::write(&script, text).unwrap();
                lines.push(format!(
                    "Start-Process pwsh -WindowStyle Hidden \
                     -ArgumentList '-NoProfile', '-File', '\"{}\"'",
                    script.display()
                ));
            }
            for name in &self.names {
                lines.push(format!(
                    "while (-not (Test-Path '{}')) {{ Start-Sleep -Milliseconds 20 }}",
                    self.file(name).display()
                ));
            }
        } else {
            let mut start = |name: &str, kind: &str, before: &str, after: &str| {
                lines.push(format!(
                    "SEPULKIT_ROLE='{}' {before} '{program}' {arguments} >/dev/null 2>&1 {after}",
                    role(kind, name)
                ));
            };
            start("child", "beat", "", "&");
            start("detached", "beat", "nohup", "& disown");
            if self.names.contains(&"left behind") {
                start("left behind", "leave", "", "");
            }
            if self.names.contains(&"new session") {
                start("new session", "beat", "setsid -f", "");
            }
            for name in &self.names {
                lines.push(format!(
                    "while [ ! -e '{}' ]; do sleep 0.02; done",
                    self.file(name).display()
                ));
            }
        }
        lines.join("\n")
    }

    fn all_beat(&self) -> bool {
        self.missing().is_empty()
    }

    fn missing(&self) -> Vec<&'static str> {
        let mut names = self.names.clone();
        names.retain(|name| !self.beats(name));
        names
    }

    async fn wait_until_all_beat(&self) {
        let begun = Instant::now();
        while !self.all_beat() {
            let missing = self.missing();
            assert!(
                begun.elapsed() < LONGEST_START,
                "these don't start: {missing:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn block_until_all_beat(&self) -> bool {
        let begun = Instant::now();
        while !self.all_beat() {
            if begun.elapsed() > LONGEST_START {
                return false;
            }
            thread::sleep(Duration::from_millis(20));
        }
        true
    }

    fn beats(&self, name: &str) -> bool {
        let file = fs::File::open(self.file(name));
        file.is_ok_and(|file| matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)))
    }

    /// Those that still beat.
    fn beating(&self) -> Vec<&'static str> {
        let mut names = self.names.clone();
        names.retain(|name| self.beats(name));
        names
    }

    fn assert_none_beats(&self, when: impl std::fmt::Debug) {
        // After its end, a process may need a moment to close its files.
        #[cfg(windows)]
        process::settle();
        let beating = self.beating();
        assert!(beating.is_empty(), "{beating:?} still beat: {when:?}");
    }

    /// For when nobody is left who could tell us that it's over. On a busy PC that takes a while.
    fn assert_all_stop(&self, when: impl std::fmt::Debug) {
        let begun = Instant::now();
        while !self.beating().is_empty() && begun.elapsed() < Duration::from_secs(20) {
            thread::sleep(Duration::from_millis(20));
        }
        self.assert_none_beats(when);
    }
}

#[cfg(windows)]
#[tokio::test]
async fn powershell_keeps_its_ways() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        // A table that's still being laid out at the end.
        let outcome = run(
            &mut session,
            &shell,
            "[pscustomobject]@{ First = 1; Second = 'x' * 130 }; Write-Warning careful",
        )
        .await;
        let text_ = text(&outcome);
        assert!(
            text_.contains("First") && text_.contains(&"x".repeat(130)),
            "{text_}"
        );
        assert!(text_.contains("WARNING: careful"), "{text_}");

        // Nothing of ours is in the way of a command that looks at such things.
        let outcome = run(
            &mut session,
            &shell,
            "$Error.Count; $LASTEXITCODE; @(Get-Job).Count; @(Get-EventSubscriber).Count; \
             Get-Job | Wait-Job; Set-StrictMode -Version Latest; return",
        )
        .await;
        assert_eq!(text(&outcome), "0\n0\n0\n0\nExit code: 0");

        // Modules load, even if we were started from the other PowerShell.
        let outcome = run(
            &mut session,
            &shell,
            "'x' > a.txt; (Get-FileHash a.txt).Hash.Length; (Get-ExecutionPolicy).GetType().Name",
        )
        .await;
        assert_eq!(text(&outcome), "64\nExecutionPolicy\nExit code: 0");
    }
}

#[cfg(windows)]
#[tokio::test]
async fn odd_variables_do_no_harm() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        // Half an emoji can't be written as UTF-8. The names that follow must not move up.
        for command in [
            "$env:SEPULKIT_HALF = [string][char]0xD83D; $env:SEPULKIT_NEXT = 'next'",
            "Remove-Item Env:SEPULKIT_SHELL",
            "$env:Sepulkit_Case = '1'",
            "Remove-Item Env:Sepulkit_Case",
            "$env:SEPULKIT_CASE = '2'",
        ] {
            let outcome = run(&mut session, &shell, command).await;
            assert_eq!(text(&outcome), "Exit code: 0", "{command}");
        }
        let show = "\"$env:SEPULKIT_NEXT $env:SEPULKIT_CASE $([bool]$env:SEPULKIT_SHELL) $([bool]$env:Path)\"";
        let outcome = run(&mut session, &shell, show).await;
        assert_eq!(text(&outcome), "next 2 True True\nExit code: 0");
        // The backtick wants to go on in the next line.
        let outcome = run(&mut session, &shell, "echo 'a' `").await;
        assert_eq!(text(&outcome), "a\nExit code: 0");
    }
}

/// C++ builds share a server for their debug information, unless it has another name. It ends with the command that
/// has started it, and then all others would fail that are just using it.
#[cfg(windows)]
#[tokio::test]
async fn each_command_has_its_own_server_for_debug_information() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let show = "$env:_MSPDBSRV_ENDPOINT_";
        let first = text(&run(&mut session, &shell, show).await).to_owned();
        let second = text(&run(&mut session, &shell, show).await).to_owned();
        assert!(
            first.lines().count() == 2 && first != second,
            "{first}\n{second}"
        );
    }
}

/// Something else has got Windows stuck, and later the user frees it. Each agent hears both, and the command with
/// which it finds out doesn't run.
#[cfg(windows)]
#[tokio::test]
async fn commands_run_in_the_other_powershell_while_windows_is_stuck() {
    let _turn = turn().await;
    let variables = variables(&OwnPrograms::default());
    let with = |interpreter| {
        Shell::with(
            interpreter,
            OwnPrograms::default(),
            Arc::default(),
            Arc::default(),
        )
    };
    let start_host = || Interpreter::new(&variables).map(with);
    let Some(shell) = start_host() else {
        return;
    };
    let command = "'ran' > ran.txt; (Get-Process -Id $PID).ProcessName";
    let mut before = Session::new();
    assert_eq!(
        text(&run(&mut before, &shell, command).await),
        "pwsh\nExit code: 0"
    );
    // One that's just being created would still work.
    let begun = Instant::now();
    while !shell.interpreter.has_all_spares() {
        assert!(begun.elapsed() < LONGEST_START, "the spares don't start");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    shell.interpreter.act_stuck(true);
    shell.interpreter.kill_spares();
    let mut sessions = [before, Session::new()];
    let way_out = [
        "Stop-Process -Force -Id (Get-CimInstance Win32_Service -Filter \"Name='Appinfo'\").ProcessId",
        "Start-Sleep 2",
        "Start-Service Appinfo",
    ]
    .join("\n");
    for session in &mut sessions {
        let file = session.folder().join("ran.txt");
        let _ = fs::remove_file(&file);
        let outcome = run(session, &shell, command).await;
        let said = text(&outcome);
        assert!(
            outcome.is_error && said.contains("as administrator"),
            "{said}"
        );
        // The user copies the lines, and sees the last one first.
        assert!(said.contains(&format!("\n\n{way_out}\n\n")), "{said}");
        let last = said.lines().last().unwrap();
        assert!(last.starts_with("This command hasn't run, because Windows is stuck."));
        assert!(!file.exists());
        for _ in 0..2 {
            let outcome = run(session, &shell, command).await;
            assert_eq!(text(&outcome), "powershell\nExit code: 0");
        }
        assert!(file.exists());
    }
    // It asks because it has forgotten that.
    let which = "$PSVersionTable.PSVersion.Major";
    let said = text(&run(&mut sessions[0], &shell, which).await);
    assert!(
        said.starts_with("5\nCommands run in Windows PowerShell 5.1"),
        "{said}"
    );
    assert!(
        said.ends_with(&format!("\n\n{way_out}\n\nExit code: 0")),
        "{said}"
    );
    assert!(shell.interpreter.changes_arguments("echo"));
    assert_eq!(shell.try_out(), Ok(()));

    // A new host doesn't know yet that Windows is still stuck, and says nothing wrong about that.
    let next = start_host().unwrap();
    next.interpreter.act_stuck(true);
    let outcome = run(&mut sessions[0], &next, command).await;
    assert_eq!(text(&outcome), "powershell\nExit code: 0");

    // Somebody has removed PowerShell 7 meanwhile, so there's nothing new for this one.
    let only = || with(Interpreter::old(variables.clone()).unwrap());
    let outcome = run(&mut sessions[1], &only(), command).await;
    assert_eq!(text(&outcome), "powershell\nExit code: 0");
    // If this one can't be started either, there's no other.
    let broken = only();
    broken.interpreter.act_stuck(true);
    let said = text(&run(&mut sessions[1], &broken, command).await);
    assert!(
        said.starts_with("The shell failed: Windows is stuck"),
        "{said}"
    );

    shell.interpreter.act_stuck(false);
    let outcome = run(&mut sessions[0], &shell, command).await;
    assert_eq!(text(&outcome), "powershell\nExit code: 0");
    let begun = Instant::now();
    while shell.interpreter.changes_arguments("echo") {
        assert!(begun.elapsed() < LONGEST_START, "nobody notices it");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The other one hears it from a new host, because the user has restarted the computer.
    let restarted = start_host().unwrap();
    for (session, shell) in sessions.iter_mut().zip([&shell, &restarted]) {
        let file = session.folder().join("ran.txt");
        fs::remove_file(&file).unwrap();
        let outcome = run(session, shell, command).await;
        let said = text(&outcome);
        assert!(
            outcome.is_error && said.starts_with("PowerShell 7 works again"),
            "{said}"
        );
        assert!(said.contains("hasn't run") && !file.exists(), "{said}");
        let outcome = run(session, shell, command).await;
        assert_eq!(text(&outcome), "pwsh\nExit code: 0");
        assert!(file.exists());
    }
    assert_eq!(
        text(&run(&mut sessions[0], &shell, which).await),
        "7\nExit code: 0"
    );
    // Whoever hasn't run anything in the meantime doesn't have to know.
    let outcome = run(&mut Session::new(), &shell, command).await;
    assert_eq!(text(&outcome), "pwsh\nExit code: 0");
}

/// Two agents begin their commands at the very moment when the last PowerShell has ended. If that's the one
/// from the Store, Windows got stuck there, and no agent could do anything any more.
#[cfg(windows)]
#[tokio::test]
async fn two_can_begin_when_the_last_one_has_just_ended() {
    // Where somebody works, a mistake here would be bad for them, too.
    if env::var_os("CI").is_none() {
        return;
    }
    let _alone = TURNS.acquire_many(MOST).await.unwrap();
    for shell in shells() {
        if !shell.interpreter.is_from_store() {
            continue;
        }
        for _ in 0..30 {
            let last = shell.interpreter.start_one().unwrap();
            thread::sleep(Duration::from_millis(500));
            drop(last);
            thread::scope(|scope| {
                let start = || shell.interpreter.start_one();
                for one in [scope.spawn(start), scope.spawn(start)] {
                    one.join().unwrap().unwrap();
                }
            });
        }
    }
}

#[cfg(windows)]
#[tokio::test]
async fn a_spare_that_died_is_replaced() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        shell.warm_up();
        thread::sleep(Duration::from_secs(3));
        shell.interpreter.kill_spares();
        for _ in 0..3 {
            let outcome = run(&mut session, &shell, "'once'").await;
            assert_eq!(text(&outcome), "once\nExit code: 0");
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn bash_keeps_its_ways() {
    let _turn = turn().await;
    let shell = &shells()[0];
    let mut session = Session::new();
    for (command, expected, code) in [
        ("set -e; false; echo no", "", 1),
        // The old bash on macOS forgets the exit code here, because there's a trap.
        (
            "set -eu; cd /; echo $NOPE",
            "NOPE",
            i32::from(!cfg!(target_os = "macos")),
        ),
        ("trap 'echo bye' EXIT; echo hi", "hi\nbye\n", 0),
        ("IFS=,; set -f; export SEPULKIT_X=1,2", "", 0),
        ("exec true", "", 0),
        ("kill -9 $$", "", 137),
    ] {
        let outcome = run(&mut session, shell, command).await;
        assert!(
            text(&outcome).contains(expected),
            "{command}: {}",
            text(&outcome)
        );
        assert_eq!(outcome.details["exit_code"], code, "{command}");
    }
    let state = session.state(shell).unwrap();
    assert_eq!(state["folder"], "/");
    assert_eq!(state["variables"]["SEPULKIT_X"], "1,2");
}

#[cfg(unix)]
#[tokio::test]
async fn settings_of_bash_dont_get_in_the_way() {
    let _turn = turn().await;
    let shell = &shells()[0];
    let mut session = Session::new();
    run(&mut session, shell, "export SEPULKIT_TOKEN=secret").await;

    // Nothing of ours is traced, and above all not the variables. How many plus signs there are
    // depends on how deep a command is.
    for (command, expected) in [
        ("set -exv; echo a", " echo a\na\nExit code: 0"),
        ("set -x; exit 3", " exit 3\nExit code: 3"),
    ] {
        let outcome = run(&mut session, shell, command).await;
        assert_eq!(text(&outcome).trim_start_matches('+'), expected);
    }
    let outcome = run(&mut session, shell, "trap 'echo x' DEBUG; true").await;
    assert_eq!(text(&outcome), "x\nExit code: 0");

    // What a function has for itself ends with it, also if everything ends there.
    let command = "SEPULKIT_TOKEN=x; f() { local SEPULKIT_TOKEN=y PATH=/nowhere; exit 3; }; f";
    let outcome = run(&mut session, shell, command).await;
    assert_eq!(text(&outcome), "Exit code: 3");
    let outcome = run(&mut session, shell, "ls; echo $SEPULKIT_TOKEN").await;
    assert_eq!(text(&outcome), "secret\nExit code: 0");
    // Without a folder, the next command starts where this one did.
    run(&mut session, shell, "cd /; unset PWD").await;
    let outcome = run(&mut session, shell, "pwd").await;
    assert!(text(&outcome).starts_with(&session.folder().display().to_string()));

    // Each of these used to confuse the report.
    for command in [
        "set -a; SEPULKIT_ALL=1",
        "export name=mine IFS=, SHELLOPTS",
        "export -f true 2>/dev/null; f() { :; }; export -f f",
        "readonly SEPULKIT_FIXED=1; export SEPULKIT_FIXED",
    ] {
        run(&mut session, shell, command).await;
    }
    let outcome = run(
        &mut session,
        shell,
        "echo \"$SEPULKIT_TOKEN $SEPULKIT_ALL $name $SEPULKIT_FIXED\"; mkdir -p deep; cd deep",
    )
    .await;
    assert!(
        text(&outcome).starts_with("secret 1 mine 1\n"),
        "{}",
        text(&outcome)
    );
    let outcome = run(
        &mut session,
        shell,
        "basename \"$PWD\"; cd - > /dev/null; pwd",
    )
    .await;
    let expected = format!("deep\n{}\n", session.folder().display());
    assert!(text(&outcome).starts_with(&expected), "{}", text(&outcome));
}

#[cfg(unix)]
#[tokio::test]
async fn nothing_can_lock_a_session_out() {
    let _turn = turn().await;
    let shell = &shells()[0];
    let mut session = Session::new();
    // Too long for a new program, and that's all of them from now on. But bash itself still works.
    let command = "export SEPULKIT_BIG=$(printf '%200000s' x)";
    run(&mut session, shell, command).await;
    let outcome = run(
        &mut session,
        shell,
        "echo ${#SEPULKIT_BIG}; unset SEPULKIT_BIG",
    )
    .await;
    assert_eq!(text(&outcome), "200000\nExit code: 0");
    let outcome = run(&mut session, shell, "echo \"[$SEPULKIT_BIG]\"; ls").await;
    assert_eq!(text(&outcome), "[]\nExit code: 0");

    // Root may enter it anyway.
    let command = "mkdir closed; cd closed; chmod 000 .";
    run(&mut session, shell, command).await;
    let outcome = run(&mut session, shell, "pwd").await;
    if outcome.is_error {
        let text_ = text(&outcome);
        assert!(text_.starts_with("The command didn't run"), "{text_}");
        let outcome = run(&mut session, shell, "chmod 700 closed; pwd").await;
        assert!(text(&outcome).contains(session.folder().to_str().unwrap()));
    }

    // Not every system allows such a name.
    let command = "mkdir -p $'caf\\xe9' && cd $'caf\\xe9' && echo there";
    let outcome = run(&mut session, shell, command).await;
    if !outcome.is_error {
        assert!(text(&outcome).contains("isn't UTF-8"), "{}", text(&outcome));
        let other = session.call_too(shell, json!({ "command": "pwd" })).await;
        assert!(text(&other).starts_with(NO_FOLDER), "{}", text(&other));
        let outcome = run(&mut session, shell, "pwd").await;
        assert!(text(&outcome).contains(session.folder().to_str().unwrap()));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn processes_get_time_to_clean_up() {
    let _turn = turn().await;
    let shell = &shells()[0];
    let mut session = Session::new();
    // One cleans up, the other one refuses to end.
    let command = "bash -c 'trap \"sleep 0.1; echo clean > clean; exit\" TERM; echo > a; sleep 60 & wait' &\n\
         bash -c 'trap \"\" TERM; echo > b; while true; do sleep 0.05; done' &\n\
         while [ ! -e a ] || [ ! -e b ]; do sleep 0.02; done";
    let begun = Instant::now();
    let outcome = run(&mut session, shell, command).await;
    assert_eq!(outcome.details["exit_code"], json!(0));
    assert!(
        begun.elapsed() < Duration::from_secs(3),
        "{:?}",
        begun.elapsed()
    );
    assert!(session.folder().join("clean").exists());
}
