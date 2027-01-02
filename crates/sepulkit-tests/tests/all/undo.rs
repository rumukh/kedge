//! Somebody takes back what an agent has done in a file, or puts it back again. Everything is real except the model: the
//! host, the tools, Git, the safety net and the command line.

use std::{fs, thread};

use ahp_types::state::{ResponsePart, ToolCallState, Turn};
use sepulkit_link::{
    changes::{Changes, Part, Summary, UNDO, Undid, Undo},
    extension::{self, NoteExtra},
};
use sepulkit_tests::script::{Step, call, prompt, say};
use serde_json::{Value, json};

use crate::{
    real::Real,
    rig::{Follower, Talk, calls, wait_until},
};

/// What's in the project before an agent begins.
const TEXT: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n";

/// What the agent makes of it. These two changes are so far apart that each of them can go alone.
const WRITTEN: &str = "1\ntwo\n3\n4\n5\n6\n7\n8\n9\n10\n11\ntwelve\n13\n14\n";

/// Otherwise, people would think that they have everything again.
const MORE: &str =
    " Something else there is still taken back, and `--redo` puts that back as well.";

/// A project with a commit, which the user trusts.
struct Project(Real);

impl Project {
    fn new() -> Self {
        let it = Self::without_git();
        it.0.rig.commit_project();
        it
    }

    fn without_git() -> Self {
        let real = Real::new().and_sepulkit();
        real.rig.file("text.txt", TEXT);
        real.fine(&["trust"]);
        Self(real)
    }

    fn read(&self, name: &str) -> Option<String> {
        let text = fs::read_to_string(self.0.rig.project().join(name)).ok();
        text.map(|text| text.replace("\r\n", "\n"))
    }

    /// Somebody changes a line of a file by hand.
    fn change(&self, name: &str, line: &str, new: &str) {
        let text = self.read(name).unwrap();
        let (line, new) = (format!("{line}\n"), format!("{new}\n"));
        assert!(text.contains(&line), "{text}");
        self.0.rig.file(name, &text.replace(&line, &new));
    }

    /// Returns the exit code and what people see.
    fn sepulkit(&self, arguments: &[&str]) -> (i32, String) {
        let (code, out, notes) = self.0.sepulkit(arguments);
        (code, format!("{out}{notes}").trim_end().into())
    }

    fn undo(&self, session: &str, file: &str) -> (i32, String) {
        self.sepulkit(&["changes", session, "--undo", file])
    }

    fn redo(&self, session: &str, file: &str) -> (i32, String) {
        self.sepulkit(&["changes", session, "--redo", file])
    }

    fn list(&self, session: &str) -> String {
        self.0.fine(&["changes", session])
    }
}

fn write(name: &str, text: &str) -> Step {
    call("write", json!({ "path": name, "content": text }))
}

fn shell(command: &str) -> Step {
    call("shell", json!({ "command": command }))
}

fn fine(text: &str) -> (i32, String) {
    (0, text.into())
}

/// What a client gets to know about a turn at its end.
fn line(turn: &Turn) -> Summary {
    let notes = turn.response_parts.iter().filter_map(|part| match part {
        ResponsePart::SystemNotification(note) => extension::from_meta(note.meta.as_ref()),
        _ => None,
    });
    let mut lines = notes.filter_map(|note| match note {
        NoteExtra::Changes(summary) => Some(summary),
        _ => None,
    });
    lines.next_back().expect("there's a line")
}

#[test]
fn what_an_agent_has_done_goes_away_and_comes_back() {
    let it = Project::new();
    let steps = [
        write("text.txt", WRITTEN),
        write("new.txt", "new\n"),
        say("Done."),
    ];
    it.0.fine(&["new", "--id", "one", &prompt("Write", &steps)]);
    let all = "2 files changed +3 −2 · no check seen\n  new.txt +1  (new)\n  text.txt +2 −2\n";
    assert_eq!(it.list("one"), all);

    // Meanwhile, the user goes on in the same file.
    it.change("text.txt", "5", "five");
    let said = "Took back one change in `text.txt`. `--redo` puts it back.";
    assert_eq!(it.undo("one", "text.txt:2"), fine(said));
    let text = WRITTEN.replace("two", "2").replace('5', "five");
    assert_eq!(it.read("text.txt").unwrap(), text);
    let said = "Took back `new.txt`. It was new, so it's gone now. `--redo` puts it back.";
    assert_eq!(it.undo("one", "new.txt"), fine(said));
    assert_eq!(it.read("new.txt"), None);

    // The next host knows it, too.
    it.0.kill_host();
    let list = "2 files changed +3 −2 · `new.txt` was taken back, and a part of `text.txt` · no check seen\n  \
                new.txt +1  (new, taken back)\n  text.txt +2 −2  (a part was taken back)\n";
    assert_eq!(it.list("one"), list);
    let whole = it.0.fine(&["changes", "one", "--all"]);
    let left = "1 file changed +1 −1 · no check seen\n  \
                text.txt +1 −1  (edited, then by somebody after a turn)\n";
    assert_eq!(whole, left);

    let said =
        "Took back what the agent had changed in `text.txt` the last time. `--redo` puts it back.";
    assert_eq!(it.undo("one", "text.txt"), fine(said));
    assert_eq!(it.read("text.txt").unwrap(), TEXT.replace('5', "five"));
    assert_eq!(
        it.undo("one", "text.txt"),
        (1, "That's done already.".into())
    );

    // All of it comes back, and the user's line is still there.
    let said = format!("Put back one change in `text.txt`.{MORE}");
    assert_eq!(it.redo("one", "text.txt"), fine(&said));
    let said = "Put back one change in `text.txt`.";
    assert_eq!(it.redo("one", "text.txt"), fine(said));
    assert_eq!(it.redo("one", "new.txt"), fine("`new.txt` is back."));
    assert_eq!(it.read("text.txt").unwrap(), WRITTEN.replace('5', "five"));
    assert_eq!(it.read("new.txt").unwrap(), "new\n");
    assert_eq!(it.list("one"), all);
    let nothing = (1, "Nothing is taken back in `new.txt`.".into());
    assert_eq!(it.redo("one", "new.txt"), nothing);

    // Nobody takes back what the user has done since.
    it.change("text.txt", "twelve", "zwölf");
    let (code, why) = it.undo("one", "text.txt");
    let stopped = "Somebody has changed `text.txt` in line 12 since. So this can't be taken back without that.";
    assert_eq!((code, &*why), (1, stopped));
    let text = WRITTEN.replace('5', "five").replace("twelve", "zwölf");
    assert_eq!(it.read("text.txt").unwrap(), text);
    let list: Value = serde_json::from_str(&it.0.fine(&["changes", "one", "--json"])).unwrap();
    assert_eq!(list["files"][1]["canUndo"], true);

    // The safety net has each of these versions, whoever wants to have one back.
    let saved = it.0.fine(&["saved"]);
    assert_eq!(
        saved.matches("sepulkit changes --undo text.txt").count(),
        2,
        "{saved}"
    );
    assert_eq!(
        saved.matches("sepulkit changes --redo text.txt").count(),
        2,
        "{saved}"
    );
}

/// The same line brings a change back that has taken it away. But what went together only comes back together.
#[test]
fn a_single_change_comes_back() {
    let it = Project::new();
    let lines = |written: &[usize]| -> String {
        let line = |line| match written.contains(&line) {
            true => format!("new {line}\n"),
            false => format!("{line}\n"),
        };
        (1..=40).map(line).collect()
    };
    it.0.rig.file("text.txt", &lines(&[]));
    // In the middle of a turn, its list doesn't have such a change any more.
    let steps = [
        write("text.txt", &lines(&[2, 20, 38])),
        shell("sepulkit changes --undo text.txt:20"),
        shell("sepulkit changes --redo text.txt:20"),
        say("Done."),
    ];
    it.0.fine(&["new", "--id", "one", &prompt("Write", &steps)]);
    let expected = [
        "Took back one change in `text.txt`. `--redo` puts it back.\nExit code: 0",
        "Put back one change in `text.txt`.\nExit code: 0",
    ];
    assert_eq!(it.0.results()[1..3], expected);
    assert_eq!(it.read("text.txt").unwrap(), lines(&[2, 20, 38]));

    for file in ["text.txt:2", "text.txt"] {
        assert_eq!(it.undo("one", file).0, 0);
    }
    let together = "This change was taken back together with others, so it only comes back with them: \
                    `--redo text.txt`.";
    assert_eq!(it.redo("one", "text.txt:38"), (1, together.into()));
    let said = format!("Put back one change in `text.txt`.{MORE}");
    assert_eq!(it.redo("one", "text.txt:2"), fine(&said));
    assert_eq!(it.read("text.txt").unwrap(), lines(&[2]));
    let nothing = "Nothing is taken back at line 2 of `text.txt`.";
    assert_eq!(it.redo("one", "text.txt:2"), (1, nothing.into()));
    let said = "Put back what was taken back in `text.txt` the last time.";
    assert_eq!(it.redo("one", "text.txt"), fine(said));
    assert_eq!(it.read("text.txt").unwrap(), lines(&[2, 20, 38]));

    // It also works with what an earlier turn has done. What the agent has only tried itself isn't worth a word.
    assert_eq!(it.undo("one", "text.txt:38").0, 0);
    let steps = [write("other.txt", "other\n"), say("Done.")];
    it.0.fine(&["prompt", "one", &prompt("Go on", &steps)]);
    let said = "Put back one change in `text.txt`.";
    assert_eq!(it.redo("one", "text.txt:38"), fine(said));
    assert_eq!(it.read("text.txt").unwrap(), lines(&[2, 20, 38]));
}

/// Then there's no commit that has the file as it was before, so the turn itself has to remember that.
#[test]
fn it_works_without_git() {
    let it = Project::without_git();
    let steps = [
        write("text.txt", WRITTEN),
        write("new.txt", "new\n"),
        say("Done."),
    ];
    it.0.fine(&["new", "--id", "one", &prompt("Write", &steps)]);
    it.list("one");
    it.change("text.txt", "5", "five");
    it.0.kill_host();
    for file in ["text.txt:2", "new.txt", "text.txt"] {
        let (code, said) = it.undo("one", file);
        assert_eq!(code, 0, "{said}");
    }
    assert_eq!(it.read("text.txt").unwrap(), TEXT.replace('5', "five"));
    assert_eq!(it.read("new.txt"), None);
    for file in ["text.txt", "new.txt", "text.txt"] {
        let (code, said) = it.redo("one", file);
        assert_eq!(code, 0, "{said}");
    }
    let text = WRITTEN.replace('5', "five");
    assert_eq!(it.read("text.txt").unwrap(), text);
}

/// The agent hears of it with the next prompt. If the user has put it back before that, there's nothing to say.
#[test]
fn the_agent_hears_what_was_taken_back() {
    let it = Project::new();
    let steps = [
        write("text.txt", WRITTEN),
        write("new.txt", "new\n"),
        say("Done."),
    ];
    it.0.fine(&["new", "--id", "one", &prompt("Write", &steps)]);
    for file in ["new.txt", "text.txt:12"] {
        assert_eq!(it.undo("one", file).0, 0);
    }
    assert_eq!(it.redo("one", "new.txt").0, 0);
    let next = prompt("Go on", &[say("I see.")]);
    it.0.fine(&["prompt", "one", &next]);
    let note = "The user has taken back a part of what you've changed in `text.txt`. Don't make the same change again \
                unless they want that. This is what's different now:\n\n\
                @@ -9,6 +9,6 @@\n 9\n 10\n 11\n-twelve\n+12\n 13\n 14";
    assert_eq!(it.0.notes(), [note]);

    assert_eq!(it.redo("one", "text.txt").0, 0);
    it.0.fine(&["prompt", "one", &next]);
    let again = "The user has put back a change of yours in `text.txt` that they had taken back before. This is \
                 what's different now:\n\n@@ -9,6 +9,6 @@\n 9\n 10\n 11\n-12\n+twelve\n 13\n 14";
    assert_eq!(it.0.notes(), [note, again]);
}

/// It knows that it has done it, so nobody has to tell it. And it can't say by itself that it's fine to lose what somebody
/// else may have done.
#[test]
fn an_agent_takes_back_its_own_work() {
    let it = Project::new();
    let steps = [
        write("text.txt", WRITTEN),
        shell("sepulkit changes --undo text.txt:2"),
        shell("sepulkit changes --undo text.txt"),
        shell("sepulkit changes --undo text.txt"),
        shell("sepulkit changes --redo text.txt"),
        shell("sepulkit changes"),
        shell("echo one > made.txt"),
        shell("sepulkit changes --undo made.txt"),
        say("Done."),
    ];
    it.0.fine(&["new", "--id", "one", &prompt("Write", &steps)]);
    let results = it.0.results();
    let expected = [
        "Took back one change in `text.txt`. `--redo` puts it back.\nExit code: 0",
        "Took back what the agent had changed in `text.txt` the last time. `--redo` puts it back.\nExit code: 0",
        "That's done already.\nExit code: 1",
        &format!("Put back one change in `text.txt`.{MORE}\nExit code: 0"),
    ];
    assert_eq!(results[1..5], expected);
    let list = "1 file changed +1 −1 · no check seen\n  text.txt +1 −1\n";
    assert!(results[5].starts_with(list), "{}", results[5]);
    let asks = "`made.txt` has changed while `echo one > made.txt` ran, or just before that. So some of this can be \
                from somebody else, and that would be taken back, too. Only the user can say whether that's fine. \
                With `--sure`, this asks them.\nExit code: 3";
    assert_eq!(results[7], asks);
    assert_eq!(it.read("text.txt").unwrap(), WRITTEN.replace("two", "2"));

    // In the next turn, it can still do that with what it has done in this one. Another agent can't.
    let steps = [
        shell("sepulkit changes --undo text.txt"),
        shell("sepulkit changes"),
        say("Done."),
    ];
    it.0.fine(&["prompt", "one", &prompt("Take it back", &steps)]);
    assert_eq!(it.0.notes(), [] as [&str; 0]);
    assert_eq!(it.read("text.txt").unwrap(), TEXT);
    let results = it.0.results();
    let list = "1 file changed +1 −1 · no check seen\n  text.txt +1 −1\n";
    assert!(results[9].starts_with(list), "{}", results[9]);
    let steps = [shell("sepulkit changes one --redo text.txt"), say("No.")];
    it.0.fine(&["new", "--id", "other", &prompt("Look", &steps)]);
    let refused = "That's the work of another agent. Only that one can take it back, or the user.";
    assert!(it.0.results()[0].contains(refused), "{:?}", it.0.results());

    // Everything can be put back, also what the agent itself had taken back in its turn.
    assert_eq!(it.redo("one", "text.txt").0, 0);
    assert_eq!(it.redo("one", "text.txt").0, 0);
    assert_eq!(it.read("text.txt").unwrap(), WRITTEN);
    // The user can say yes themselves, or to the agent.
    let (code, asks) = it.undo("one", "made.txt");
    assert!(
        code == 3 && asks.ends_with("`--sure` takes it back all the same."),
        "{asks}"
    );
    let sure = ["changes", "one", "--undo", "made.txt", "--sure"];
    assert_eq!(it.sepulkit(&sure).0, 0);
    assert_eq!(it.read("made.txt"), None);
    assert_eq!(it.redo("one", "made.txt").0, 0);
    let steps = [
        shell("sepulkit changes --undo made.txt --sure"),
        say("Done."),
    ];
    let (code, asks) = it.sepulkit(&["prompt", "one", &prompt("And the other one", &steps)]);
    let why = "can also take back what somebody else has written";
    assert!(code == 3 && asks.contains(why), "{asks}");
    assert!(it.read("made.txt").is_some());
    let question: Value = serde_json::from_str(&it.0.fine(&["question", "one", "--json"])).unwrap();
    let call = question["call"].as_str().unwrap();
    it.0.fine(&["approve", "one", "--call", call]);
    it.0.fine(&["wait", "one"]);
    assert_eq!(it.read("made.txt"), None);
}

/// An agent that hides it from the question gets nowhere.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_call_that_the_user_has_seen_is_sure() {
    let it = Project::new();
    let go = it.0.rig.project().with_file_name("go");
    let wait = match cfg!(windows) {
        true => "while (!(Test-Path ../go)) { Start-Sleep -Milliseconds 50 }",
        false => "until [ -e ../go ]; do sleep 0.05; done",
    };
    // Nobody can say what a command has changed if nobody has looked before it.
    let steps = [
        shell("sepulkit changes"),
        shell("echo one > made.txt"),
        say("Done."),
    ];
    it.0.fine(&["new", "--id", "one", &prompt("Write", &steps)]);
    let text = prompt("Wait", &[shell(wait), say("Done.")]);
    let id = it.0.fine(&["prompt", "one", "--no-wait", &text]);
    let mut client = it.0.rig.client().await;
    let talk = Talk::named("one");
    client.open(&talk, None).await;
    let running = |it: &Follower| {
        let turn = it.mirror.chats.get(&talk.chat)?.active_turn.as_ref()?;
        match calls(&turn.response_parts).next()? {
            ToolCallState::Running(call) => Some(call.tool_call_id.clone()),
            _ => None,
        }
    };
    let call = client.until("a command that runs", running).await;
    let wish = Undo {
        channel: talk.session.clone(),
        file: "made.txt".into(),
        is_sure: true,
        call: Some(call),
        ..Undo::default()
    };
    let answer = client.client.request::<Undid>(UNDO, &wish).await.unwrap();
    assert!(matches!(answer, Undid::Asks { .. }), "{answer:?}");
    assert!(it.read("made.txt").is_some());
    fs::write(go, "").unwrap();
    it.0.fine(&["wait", "one", id.trim()]);
}

/// Some files are only changed by an agent if the user agrees, such as the instructions for all agents. Here, nobody would
/// ask them.
#[test]
fn an_agent_takes_nothing_back_where_it_has_to_ask() {
    let it = Project::new();
    let folder = it.0.rig.project().with_file_name("copilot");
    let file = folder.join("copilot-instructions.md");
    let name = file.to_str().unwrap();
    let steps = [
        write(name, "one\n"),
        shell(&format!("sepulkit changes --undo '{name}'")),
        say("Done."),
    ];
    let text = prompt("Write", &steps);
    it.0.fine(&["new", "--id", "one", "--yes", &text]);
    let why = "This changes Sepulkit's own settings or instructions. So change it with `edit`, which asks the user.\n\
               Exit code: 1";
    assert_eq!(it.0.results()[1], why);
    assert!(file.exists());
    let (code, said) = it.undo("one", name);
    assert!(code == 0 && !file.exists(), "{said}");
}

/// It's possible at any time with what an earlier turn has done. Only the one that's still running belongs to the agent.
#[test]
fn an_agent_can_be_at_work_meanwhile() {
    let it = Project::new();
    let steps = [write("text.txt", WRITTEN), say("Done.")];
    it.0.fine(&["new", "--id", "one", &prompt("Write", &steps)]);
    let go = it.0.rig.project().with_file_name("go");
    let steps = [
        write("other.txt", "other\n"),
        Step {
            held: Some(go.display().to_string()),
            ..shell("git status --short")
        },
        say("Done."),
    ];
    let id =
        it.0.fine(&["prompt", "one", "--no-wait", &prompt("Go on", &steps)]);
    wait_until("the other file", || it.read("other.txt").is_some());
    let (code, why) = it.undo("one", "other.txt");
    let is_it = why.contains("`other.txt` in a turn that's still running");
    assert!(code == 1 && is_it, "{why}");

    // Several at once do no harm.
    let all = thread::scope(|scope| {
        let all = [0; 3].map(|_| scope.spawn(|| it.undo("one", "text.txt")));
        all.map(|one| one.join().unwrap())
    });
    let mut codes = all.clone().map(|(code, _)| code);
    codes.sort_unstable();
    assert_eq!(codes, [0, 1, 1], "{all:?}");
    assert_eq!(it.read("text.txt").unwrap(), TEXT);
    fs::write(go, "").unwrap();
    it.0.fine(&["wait", "one", id.trim()]);
    let [note] = &it.0.notes()[..] else {
        panic!("{:?}", it.0.notes());
    };
    assert!(
        note.starts_with("The user has taken back what you've changed in `text.txt`."),
        "{note}"
    );
    let list = it.list("one");
    let other = "text.txt +2 −2  (by somebody who has taken something back)";
    assert!(
        list.starts_with("1 file changed +1 −0") && list.contains(other),
        "{list}"
    );
    let whole = it.0.fine(&["changes", "one", "--all"]);
    assert_eq!(
        whole,
        "1 file changed +1 −0 · no check seen\n  other.txt +1  (new)\n"
    );
}

/// As the window and the phone do it: with a part of the list that they show, and they get the address of the new one.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_takes_back_a_part_of_what_it_shows() {
    let it = Project::new();
    let steps = [write("text.txt", WRITTEN), say("Done.")];
    it.0.fine(&["new", "--id", "one", &prompt("Write", &steps)]);
    it.list("one");
    let mut client = it.0.rig.client().await;
    let talk = Talk::named("one");
    client.open(&talk, None).await;
    let turn = client.chat(&talk).turns[0].clone();
    let client = &client.client;
    let read = async |address: &str| -> Changes {
        let params = json!({ "channel": "ahp-root://", "uri": address });
        let read = client.request::<Value>("resourceRead", params).await;
        serde_json::from_str(read.unwrap()["data"].as_str().unwrap()).unwrap()
    };
    let before = read(&line(&turn).list).await;
    let heads = |list: &Changes| -> Vec<String> {
        let diff = list.files[0].differences[0].diff.as_deref().unwrap();
        let heads = diff.lines().filter(|line| line.starts_with("@@"));
        heads.map(Into::into).collect()
    };
    let [_, second] = &heads(&before)[..] else {
        panic!("{before:?}");
    };
    let wish = Undo {
        channel: talk.session.clone(),
        turn: Some(turn.id.clone()),
        file: before.files[0].name.clone(),
        part: Some(Part {
            difference: 0,
            head: second.clone(),
        }),
        ..Undo::default()
    };
    let done = client.request::<Undid>(UNDO, &wish).await;
    let Undid::Done { list, .. } = done.unwrap() else {
        panic!("it has to work");
    };
    assert_eq!(
        it.read("text.txt").unwrap(),
        WRITTEN.replace("twelve", "12")
    );
    let after = read(&list.unwrap()).await;
    let [undone] = &after.files[0].undone[..] else {
        panic!("{after:?}");
    };
    assert_eq!(undone.parts, [wish.part.clone().unwrap()]);
    let wish = Undo {
        part: None,
        puts_back: true,
        undone: Some(undone.id.clone()),
        ..wish
    };
    let done = client.request::<Undid>(UNDO, &wish).await;
    assert!(matches!(done.unwrap(), Undid::Done { .. }));
    assert_eq!(it.read("text.txt").unwrap(), WRITTEN);
}
