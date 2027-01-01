//! What becomes of commands at their limits. Here, everything is sixty times as fast: what's a minute for users is a
//! second.

use super::*;

/// Computes for so many seconds without a word. Who it is, it writes into a file, and says it at the end.
#[cfg(any(windows, target_os = "linux"))]
fn quiet_build(seconds: u32) -> String {
    let command = on(
        "Add-Content starts.txt $PID; $end = [DateTime]::UtcNow.AddSeconds(#); \
         while ([DateTime]::UtcNow -lt $end) { }; \"$PID has built it\"",
        "echo $$ >> starts.txt; end=$((SECONDS + #)); while [ $SECONDS -lt $end ]; do :; done; echo \"$$ has \
         built it\"",
    );
    command.replace('#', &seconds.to_string())
}

/// It goes on as the same process, it never starts again, and its agent hears of its end once.
#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn a_quiet_build_goes_on_at_its_limit() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let arguments = json!({ "command": quiet_build(9), "timeout": 4 });
        let (call, outcome) = start(&shell, &session, arguments).await;
        let said = text(&outcome);
        assert_eq!(outcome.background, Some(Background::Task), "{said}");
        assert_eq!(outcome.details["ended"], "goes_on");
        assert!(!outcome.is_error);
        let id = call.to_string();
        let (first, rest) = said.split_once(", it has used ").unwrap();
        assert!(
            first.starts_with(
                "It's still at work after its limit of 4 s: it has printed nothing so far, and in the last "
            ),
            "{said}"
        );
        let (_, rest) = rest.split_once(" s of processor time").unwrap();
        let (rest, _) = rest.split_once("\nIts output: ").unwrap();
        let expected = format!(
            ". So it goes on in the background. Its folder and variables don't carry over. You're told when it \
             has ended, even if your turn is over by then. If there's nothing else to do, wait for it: \
             sepulkit running --wait {id}\nTo stop it, for example because it never ends by itself: \
             sepulkit running --stop {id}",
            id = &id[id.len() - 6..],
        );
        assert_eq!(rest, expected);

        let end = end_of(&shell, call).await;
        let said = text(&end);
        assert!(said.starts_with("This has ended after "), "{said}");
        assert!(said.contains(" with exit code 0: "), "{said}");
        let starts = fs::read_to_string(session.folder().join("starts.txt")).unwrap();
        let process = starts.trim();
        assert!(
            said.contains(&format!("\n{process} has built it\n")),
            "{starts}{said}"
        );
        shell.ongoing().forget(call);
        assert!(shell.ongoing().end_of(call).await.is_none());
    }
}

#[tokio::test]
async fn whatever_hangs_is_stopped_at_its_limit() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let command = on("'it begins'; Start-Sleep 600", "echo it begins; sleep 600");
        let arguments = json!({ "command": command, "timeout": 6 });
        let outcome = session.call(&shell, arguments).await;
        let said = text(&outcome);
        assert_eq!(outcome.details["ended"], "timed_out", "{said}");
        assert!(outcome.is_error && outcome.background.is_none());
        let why = match cfg!(any(windows, target_os = "linux")) {
            true => {
                " s: no output, no data read or written, and hardly any processor time. Everything"
            }
            false => " s. Everything",
        };
        let said =
            said.strip_prefix("it begins\nThe command was stopped after its limit of 6 s. It had ");
        let (since, rest) = said.unwrap().split_once(why).unwrap();
        // It only had to start, and that doesn't take long.
        let since = since.rsplit(' ').next().unwrap().parse::<u32>().unwrap();
        assert!((2..=7).contains(&since), "{since}");
        assert_eq!(
            rest,
            " it had started was stopped, too. If it was only waiting for something elsewhere, that may still \
             go on."
        );
    }
}

/// It says something, or it writes a file, and hardly computes at all.
#[tokio::test]
async fn there_are_other_signs_of_work() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let talks = (
            on(
                "while ($true) { 'still here'; Start-Sleep -Milliseconds 200 }",
                "while :; do echo still here; sleep 0.2; done",
            ),
            ": its last output came ",
        );
        let downloads = (
            on(
                "$part = [byte[]]::new(400000); $file = [IO.File]::Create(\"$PWD/model\"); while ($true) { \
                 $file.Write($part, 0, $part.Length); $file.Flush(); Start-Sleep -Milliseconds 200 }",
                "while :; do head -c 400000 /dev/zero >> model; sleep 0.2; done",
            ),
            " of processor time and has read and written ",
        );
        let all = [
            Some(talks),
            (!cfg!(target_os = "macos")).then_some(downloads),
        ];
        for (command, sign) in all.into_iter().flatten() {
            let arguments = json!({ "command": command, "timeout": 5 });
            let (call, outcome) = start(&shell, &session, arguments).await;
            let said = text(&outcome);
            assert_eq!(outcome.background, Some(Background::Task), "{said}");
            assert!(said.contains(sign), "{said}");
            shell.ongoing().stop(call);
            assert_eq!(end_of(&shell, call).await.details["ended"], "stopped");
        }
    }
}

/// Whoever gives something a few seconds only wants to see how it begins.
#[tokio::test]
async fn a_short_limit_is_kept_in_any_case() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let command = on("while ($true) { 'a' }", "while :; do echo a; done");
        let arguments = json!({ "command": command, "timeout": 0.9 });
        let outcome = session.call(&shell, arguments).await;
        let said = text(&outcome);
        assert_eq!(outcome.details["ended"], "timed_out", "{said}");
        assert!(
            said.ends_with(
                "The command was stopped after its limit of 0.9 s. Everything it had started was stopped, too."
            ),
            "{said}"
        );
        // Now it should be over by then.
        let arguments = json!({ "command": command, "timeout": 1 });
        let (call, outcome) = start(&shell, &session, arguments).await;
        assert_eq!(
            outcome.background,
            Some(Background::Task),
            "{}",
            text(&outcome)
        );
        shell.ongoing().stop(call);
        end_of(&shell, call).await;
    }
}

/// Only its wait was stopped. Agents have taken that for the end of the other command, and have forgotten it.
#[tokio::test]
async fn whoever_waits_in_vain_hears_how_it_goes_on() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let talks = on(
            "while ($true) { 'still here'; Start-Sleep -Milliseconds 200 }",
            "while :; do echo still here; sleep 0.2; done",
        );
        let arguments = json!({ "command": talks, "background": "task" });
        let (call, _) = start(&shell, &session, arguments).await;
        let id = call.to_string();
        let name = &id[id.len() - 6..];
        // It waits as long as the real program would.
        let wait = |rest: &str| {
            let sleep = on("Start-Sleep 600", "sleep 600");
            format!("{sleep} # sepulkit running --wait{rest}")
        };
        let ways = [
            (format!(" {name}"), 0.5),
            (format!("=\"{}\"; echo over", id.to_uppercase()), 6.0),
        ];
        for (rest, limit) in ways {
            let arguments = json!({ "command": wait(&rest), "timeout": limit });
            let outcome = session.call(&shell, arguments).await;
            let said = text(&outcome);
            assert_eq!(outcome.details["ended"], "timed_out", "{said}");
            let begin = format!(
                "The command was stopped after its limit of {limit} s. But what it has waited for still goes on: \
                 its last output came "
            );
            let end = format!(
                ".\nTo stop that, for example because it never ends by itself: sepulkit running --stop {name}"
            );
            assert!(said.starts_with(&begin) && said.ends_with(&end), "{said}");
        }
        shell.ongoing().stop(call);
        end_of(&shell, call).await;
        let arguments = json!({ "command": wait(&format!(" {name}")), "timeout": 0.5 });
        let said = text(&session.call(&shell, arguments).await);
        assert!(
            said.ends_with("Everything it had started was stopped, too."),
            "{said}"
        );
    }
}

/// Nobody is disturbed when that's over, but the agent can hear of it later, also in the next host.
#[tokio::test]
async fn a_task_goes_on_after_its_limit() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let command = on(
            "while ($true) { 'still here'; Start-Sleep -Milliseconds 200 }",
            "while :; do echo still here; sleep 0.2; done",
        );
        let arguments = json!({ "command": command, "background": "task", "timeout": 3 });
        let (call, outcome) = start(&shell, &session, arguments).await;
        let said = text(&outcome);
        assert!(said.contains("\nIt goes on in the background. "), "{said}");
        tokio::time::sleep(Duration::from_secs(5)).await;
        let check = |ongoing: &Ongoing| {
            assert!(ongoing.look(call).unwrap().is_over_time);
            assert_eq!(ongoing.on_their_own(), [call]);
            let parts = ongoing.overtime_of(call).unwrap();
            let [Part::Text(said)] = &parts[..] else {
                panic!("{parts:?}");
            };
            let (first, rest) = said.split_once('\n').unwrap();
            assert!(first.starts_with("This has been running for "), "{said}");
            let limit = format!(" s, and its limit was 3 s: `{command}`");
            assert!(first.ends_with(&limit), "{said}");
            let id = call.to_string();
            for part in [
                "still here\nIt still goes on: its last output came ",
                &format!("stop it: sepulkit running --stop {}\n", &id[id.len() - 6..]),
                "You're told when it has ended.\nIts output: ",
            ] {
                assert!(rest.contains(part), "{said}");
            }
        };
        check(shell.ongoing());
        let next = Ongoing::default();
        move_over(shell.ongoing(), &next, call).await;
        check(&next);
        next.stop(call);
        next.end_of(call).await.unwrap();
    }
}

/// Nobody knows what it did in the meantime, so the next host looks for a while before it stops something.
#[tokio::test]
async fn the_next_host_decides_about_a_limit() {
    let _turn = turn().await;
    for shell in shells() {
        for hangs in [false, true] {
            let session = Session::new();
            let command = match hangs {
                true => on("'it begins'; Start-Sleep 600", "echo it begins; sleep 600"),
                false => on(
                    "while ($true) { 'still here'; Start-Sleep -Milliseconds 200 }",
                    "while :; do echo still here; sleep 0.2; done",
                ),
            };
            let context = session.context(&shell);
            let call = context.execution;
            context.detach.cancel();
            let arguments = json!({ "command": command, "timeout": 8 });
            let begun = Instant::now();
            let outcome = shell.run(arguments, context).await;
            assert_eq!(outcome.background, Some(Background::Task));
            while shell.ongoing().look(call).unwrap().output.is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            // If it didn't take long to start, its time is over about one second after the move.
            tokio::time::sleep(Duration::from_secs(7).saturating_sub(begun.elapsed())).await;
            let next = Ongoing::default();
            move_over(shell.ongoing(), &next, call).await;
            let moved = Instant::now();
            if !hangs {
                tokio::time::sleep(Duration::from_secs(4)).await;
                assert_eq!(next.on_their_own(), [call]);
                assert!(next.look(call).unwrap().is_over_time);
                next.stop(call);
            }
            let end = text(&next.end_of(call).await.unwrap());
            let how = match hangs {
                true => "its limit of 8 s",
                false => "",
            };
            let expected = format!("This was stopped after {how}");
            assert!(end.starts_with(&expected), "{end}");
            let why = [
                "\nIt had ",
                " s: ",
                " waiting for something elsewhere, that may still go on.\nIts output: ",
            ];
            assert!(!hangs || why.iter().all(|it| end.contains(it)), "{end}");
            // That's a quarter of its limit. On macOS, only its silence counts, and that's known.
            let least = Duration::from_millis(1_900);
            let watched = moved.elapsed();
            assert!(cfg!(target_os = "macos") || watched >= least, "{watched:?}");
        }
    }
}
