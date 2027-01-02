//! A key that the user has given to Sepulkit isn't in anything that a command leaves behind.

use super::*;
use crate::{Hidden, hidden::INSTEAD};

const KEY: &str = "sk-ant-api03-q7Zr_0mXw4TbN9cLhV2sYdKe8uJfGa1PoRi5-EnBtQxWzCk3MvHy6DlUgIjSAA";

fn hiding(shell: Shell) -> Shell {
    let hidden = Hidden::default();
    hidden.add(KEY);
    Shell {
        ongoing: Ongoing::new(hidden),
        ..shell
    }
}

/// A project whose key is the same one. Returns what the user sees while a command runs.
fn project() -> (Session, Arc<Mutex<String>>) {
    let mut session = Session::new();
    fs::write(
        session.folder().join(".env"),
        format!("KEY={KEY}\nPORT=1\n"),
    )
    .unwrap();
    let seen = Arc::<Mutex<String>>::default();
    session.live_output = {
        let seen = Arc::clone(&seen);
        Arc::new(move |text| seen.lock().unwrap().push_str(text))
    };
    (session, seen)
}

/// No part of it is in there from which somebody could do something with it.
fn assert_has_none(text: &str) {
    let parts = KEY.as_bytes().windows(16);
    let mut parts = parts.map(|part| str::from_utf8(part).unwrap());
    assert!(!parts.any(|part| text.contains(part)), "{text}");
}

fn assert_files_have_none(folder: &Path) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => assert_files_have_none(&path),
            false => assert_has_none(&String::from_utf8_lossy(&fs::read(path).unwrap())),
        }
    }
}

#[tokio::test]
async fn a_command_can_print_a_key_and_nobody_sees_it() {
    let _turn = turn().await;
    for shell in shells().into_iter().map(hiding) {
        let (mut session, seen) = project();
        for (command, expected) in [
            (
                on("Get-Content .env", "cat .env").to_owned(),
                format!("KEY={INSTEAD}\nPORT=1\nExit code: 0"),
            ),
            // It doesn't have to arrive all at once.
            (
                on(
                    "$key = (Get-Content .env)[0]; foreach ($part in $key.Substring(0, 9), \
                     $key.Substring(9, 30), $key.Substring(39)) { [Console]::Out.Write($part); \
                     [Console]::Out.Flush(); Start-Sleep -Milliseconds 300 }; ''",
                    "key=$(head -n 1 .env); for part in \"${key:0:9}\" \"${key:9:30}\" \"${key:39}\"; \
                     do printf %s \"$part\"; sleep 0.3; done; echo",
                )
                .to_owned(),
                format!("KEY={INSTEAD}\nExit code: 0"),
            ),
            (
                format!("echo {}", &KEY[10..40]),
                format!("{INSTEAD}\nExit code: 0"),
            ),
        ] {
            let outcome = run(&mut session, &shell, &command).await;
            assert_eq!(text(&outcome), expected, "{command}");
        }

        // What's too long is in a file.
        let many = on(
            "1..2000 | ForEach-Object { \"$_ $((Get-Content .env)[0])\" }",
            "key=$(head -n 1 .env); for i in $(seq 2000); do echo \"$i $key\"; done",
        );
        let outcome = run(&mut session, &shell, many).await;
        let file = outcome.details["full_output"].as_str().unwrap();
        let whole = fs::read_to_string(file).unwrap();
        assert_eq!(whole.matches(INSTEAD).count(), 2000);
        assert_has_none(&text(&outcome));
        assert_has_none(&outcome.details.to_string());

        assert_files_have_none(session.scratch());
        let seen = seen.lock().unwrap();
        assert!(seen.contains(INSTEAD), "{seen}");
        assert_has_none(&seen);
    }
}

/// What the next command gets is saved with the session.
#[tokio::test]
async fn a_key_does_not_carry_over_in_a_variable() {
    let _turn = turn().await;
    for shell in shells().into_iter().map(hiding) {
        let (mut session, _) = project();
        let command = on(
            "$env:COPY, $env:PORT = Get-Content .env",
            "export COPY=\"$(head -n 1 .env)\" PORT=\"$(tail -n 1 .env)\"",
        );
        let outcome = run(&mut session, &shell, command).await;
        assert_eq!(
            text(&outcome),
            "`COPY` has a key of the user, so the next command doesn't get it.\nExit code: 0"
        );
        let state = session.state(&shell).unwrap().to_string();
        assert!(state.contains("PORT=1"), "{state}");
        assert_has_none(&state);
        let command = on("\"[$env:COPY] [$env:PORT]\"", "echo \"[$COPY] [$PORT]\"");
        let outcome = run(&mut session, &shell, command).await;
        assert_eq!(text(&outcome), "[] [PORT=1]\nExit code: 0");
    }
}

#[tokio::test]
async fn a_key_stays_hidden_when_its_command_moves_on() {
    let _turn = turn().await;
    for shell in shells().into_iter().map(hiding) {
        let (session, _) = project();
        let command = on(
            "$key = (Get-Content .env)[0]; [Console]::Out.Write($key.Substring(0, 40)); \
             [Console]::Out.Flush(); while (!(Test-Path go)) { Start-Sleep -Milliseconds 50 }; \
             $key.Substring(40)",
            "key=$(head -n 1 .env); printf %s \"${key:0:40}\"; \
             until [ -e go ]; do sleep 0.05; done; echo \"${key:40}\"",
        );
        let arguments = json!({ "command": command, "background": "task" });
        let (call, outcome) = start(&shell, &session, arguments).await;
        // Nobody knows yet whether that's the key.
        assert!(
            text(&outcome).starts_with("KEY=\nIt goes on"),
            "{}",
            text(&outcome)
        );
        let next = Ongoing::new(shell.ongoing().hidden().clone());
        move_over(shell.ongoing(), &next, call).await;
        fs::write(session.folder().join("go"), "").unwrap();
        let end = next.end_of(call).await.unwrap();
        assert!(text(&end).contains(INSTEAD), "{}", text(&end));
        assert_has_none(&text(&end));
        assert_files_have_none(session.scratch());
    }
}

/// The host gives this to an agent, or tells the user why it didn't work.
#[tokio::test]
async fn a_look_has_no_key() {
    let _turn = turn().await;
    for shell in shells().into_iter().map(hiding) {
        let (session, _) = project();
        let commands = Commands::new(&shell);
        let look = async |command: &str| {
            let limit = Duration::from_secs(60);
            let folder = session.folder().to_owned();
            let cancel = CancellationToken::new();
            commands.run(command.into(), folder, limit, &cancel).await
        };
        let show = on("Get-Content .env", "cat .env");
        assert_eq!(look(show).await, Ok(format!("KEY={INSTEAD}\nPORT=1\n")));
        let problem = look(&format!("{show}; exit 3")).await.unwrap_err();
        assert!(problem.contains(INSTEAD), "{problem}");
        assert_has_none(&problem);
    }
}
