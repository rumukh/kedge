//! What `sepulkit` can do with extensions.

use std::{io::Write, process::Stdio};

use sepulkit_link::AGENT_MARK;
use sepulkit_tests::script::{prompt, say};
use serde_json::{Value, json as value};

use crate::{
    cli::{Done, end, fine, json, new_session, sepulkit, start, talk},
    extensions::{TOOLBOX, change, publish},
    rig::Rig,
};

#[test]
fn users_manage_extensions_from_the_command_line() {
    let rig = Rig::with_extensions();
    let none = fine(&rig, &["extension"]);
    assert!(none.starts_with("There are no extensions yet. Ask an agent"));

    rig.file("toolbox.ts", TOOLBOX);
    let added = fine(&rig, &["extension", "add", "toolbox.ts"]);
    assert_eq!(added, "Version 1 of toolbox is live.\n");
    let list = fine(&rig, &["extension"]);
    let columns: Vec<&str> = list.split_whitespace().take(3).collect();
    assert_eq!(columns, ["toolbox", "1", "on"]);
    let about = fine(&rig, &["extension", "show", "toolbox"]);
    for expected in [
        "toolbox, version 1 (on), from you, now",
        "/toolbox.wipe: Wipe it",
        "toolbox.main: Main",
        "read the files in the folders of your sessions, and nothing else",
    ] {
        assert!(about.contains(expected), "{expected}\n---\n{about}");
    }

    // It's the user's own, so there's nothing to ask.
    let changed = change(TOOLBOX, "Hello, ", "Welcome, ");
    rig.file("toolbox.ts", &changed);
    let more = "Friendlier";
    let added = fine(&rig, &["extension", "add", "toolbox.ts", "--change", more]);
    assert_eq!(added, "Version 2 of toolbox is live.\n");
    let versions = fine(&rig, &["extension", "versions", "toolbox"]);
    let first = versions.lines().next().unwrap();
    assert!(
        first.starts_with("*   2") && first.ends_with("you: Friendlier"),
        "{versions}"
    );
    let diff = fine(&rig, &["extension", "diff", "toolbox"]);
    assert!(diff.starts_with("--- toolbox, version 1\n+++ toolbox, version 2\n"));
    assert!(
        diff.contains("\n+      run: (text) => `Welcome, "),
        "{diff}"
    );
    assert_eq!(fine(&rig, &["extension", "source", "toolbox"]), changed);
    assert_eq!(
        fine(&rig, &["extension", "source", "toolbox", "1"]),
        TOOLBOX
    );

    let session = new_session(&rig);
    let run = |arguments: &[&str]| sepulkit(&rig, &[&["extension", "run"], arguments].concat());
    let greeting = run(&["toolbox.greet", &session, "Ada", "L."]);
    assert_eq!(greeting.out, "Welcome, Ada L.!\n");
    let back = json(&rig, &["extension", "back", "toolbox"]);
    assert_eq!(
        (&back["version"], &back["newest"]),
        (&value!(1), &value!(2))
    );
    assert_eq!(
        run(&["toolbox.greet", &session, "Ada"]).out,
        "Hello, Ada!\n"
    );
    let asked = run(&["toolbox.wipe", &session]);
    assert_eq!((asked.code, &*asked.out), (3, ""));
    assert!(
        asked
            .err
            .starts_with("toolbox asks: \"This deletes everything.\"\n"),
        "{asked:?}"
    );
    assert_eq!(run(&["toolbox.wipe", &session, "--yes"]).out, "Gone.\n");
    let unknown = run(&["toolbox.dance", &session]);
    let names = "There is: toolbox.greet, toolbox.wipe, toolbox.send.";
    assert!(unknown.err.contains(names), "{unknown:?}");

    let panel = |action: &[&str]| {
        let panel = ["extension", "panel", "toolbox.main", &session];
        sepulkit(&rig, &[&panel, action].concat())
    };
    let shown = panel(&[]).out;
    assert!(shown.starts_with("--- Main (toolbox) ---\n0 clicks in project\n"));
    assert!(
        shown.contains("[More](#more)\n[Reset](#reset)\nRow 0\n"),
        "{shown}"
    );
    assert!(panel(&["--click", "more"]).out.contains("1 clicks"));
    let asked = panel(&["--click", "reset"]);
    assert_eq!(asked.code, 3);
    assert!(
        asked.err.starts_with("toolbox asks: \"Really?\"\n"),
        "{asked:?}"
    );
    assert!(
        panel(&["--click", "reset", "--yes"])
            .out
            .contains("0 clicks")
    );
    let missing = sepulkit(&rig, &["extension", "panel", "toolbox.other", &session]);
    assert!(
        missing.err.contains("There's no panel toolbox.other."),
        "{missing:?}"
    );

    let off = fine(&rig, &["extension", "off", "toolbox"]);
    assert_eq!(off, "toolbox is off. What it has saved stays.\n");
    assert!(run(&["toolbox.greet", &session]).err.contains("is off"));
    let on = fine(&rig, &["extension", "on", "toolbox"]);
    assert_eq!(on, "toolbox is on, with version 1.\n");
    fine(&rig, &["extension", "remove", "toolbox"]);
    assert_eq!(json(&rig, &["extension"])["extensions"], value!([]));
    let gone = sepulkit(&rig, &["extension", "show", "toolbox"]);
    let expected = "sepulkit: There's no extension toolbox. There are none yet.\n";
    assert_eq!((gone.code, &*gone.err), (1, expected));

    rig.file(
        "toolbox.ts",
        &change(TOOLBOX, "description: ", "descripton: "),
    );
    let broken = sepulkit(&rig, &["extension", "add", "toolbox.ts"]);
    assert_eq!(broken.code, 1);
    assert!(
        broken.err.contains("It isn't live.\n\ntoolbox.ts:"),
        "{broken:?}"
    );
    // The commands of an agent can't do any of this. It has its own way, and there it's asked.
    let mut agent = rig.sepulkit(&["extension", "remove", "toolbox"]);
    rig.file("toolbox.ts", TOOLBOX);
    fine(&rig, &["extension", "add", "toolbox.ts"]);
    let refused = end(start(agent.env(AGENT_MARK, "1")));
    assert!(
        refused.err.contains("An agent can't do this."),
        "{refused:?}"
    );
}

/// The list belongs to the project, and an agent has made it.
#[test]
fn a_panel_can_be_used_without_a_window() {
    let rig = Rig::with_extensions();
    let todo = include_str!("../../../sepulkit-extensions/api/examples/todo.ts");
    rig.file("todo.ts", todo);
    let script = [publish("todo.ts"), say("There it is.")];
    fine(
        &rig,
        &["new", "--yes", &prompt("Make a todo list", &script)],
    );

    let panel = |arguments: &[&str]| {
        let panel = ["extension", "panel", "todo.todos", "last"];
        sepulkit(&rig, &[&panel, arguments].concat())
    };
    // The extension first hears of this text when it's complete.
    let added = panel(&["--submit", "draft=Buy tea"]);
    assert!(
        added.out.contains("[ ] Buy tea (#todos/1/done)"),
        "{added:?}"
    );
    let nothing = panel(&["--click", "nonsense"]);
    assert_eq!(nothing.code, 1);
    assert_eq!(
        nothing.err,
        "sepulkit: There's no \"nonsense\" in this panel. There is: draft, add, todos, todos/1/done.\n"
    );
    let ticked = panel(&["--check", "todos/1/done"]);
    assert!(ticked.out.contains("0 open"), "{ticked:?}");

    // In the next session, it's still there.
    new_session(&rig);
    let next = panel(&[]);
    assert!(next.out.contains("[x] Buy tea"), "{next:?}");

    // What somebody else has written isn't replaced by accident.
    let refused = sepulkit(&rig, &["extension", "add", "todo.ts"]);
    assert_eq!(refused.code, 3, "{refused:?}");
    let theirs = "Version 1 is from the agent of \"";
    assert!(refused.err.contains(theirs), "{refused:?}");
    let added = fine(&rig, &["extension", "add", "todo.ts", "--yes"]);
    assert_eq!(added, "Version 2 of todo is live.\n");
}

/// A game can be played there, too.
#[test]
fn a_board_can_be_used_without_a_window() {
    let rig = Rig::with_extensions();
    let dots = include_str!("../../../sepulkit-extensions/api/examples/dots.ts");
    rig.file("dots.ts", dots);
    let script = [publish("dots.ts"), say("There it is.")];
    fine(&rig, &["new", "--yes", &prompt("Let me paint", &script)]);
    let panel = |arguments: &[&str]| {
        let panel = ["extension", "panel", "dots.picture", "last"];
        fine(&rig, &[&panel, arguments].concat())
    };
    let clicked = panel(&["--click", "dots/1/2"]);
    assert!(clicked.contains("\n· · █ ·"), "{clicked}");
    assert!(
        clicked.contains("The cursor is at (#dots/1/2)."),
        "{clicked}"
    );
    panel(&["--key", "ArrowRight"]);
    let painted = panel(&["--key", "3"]);
    assert!(painted.contains("\n· · █ █ ·"), "{painted}");
    let removed = panel(&["--key", "Backspace"]);
    assert!(removed.contains("\n· · █ ·"), "{removed}");
    let refused = sepulkit(
        &rig,
        &[
            "extension",
            "panel",
            "dots.picture",
            "last",
            "--click",
            "dots/12/0",
        ],
    );
    assert!(
        refused.err.contains("from dots/0/0 to dots/11/11"),
        "{refused:?}"
    );
}

#[test]
fn a_question_about_privileges_can_be_read_in_a_terminal() {
    let rig = Rig::with_extensions();
    let source = r#"
import { extension, secret } from "sepulkit";
export default extension({
  name: "weather",
  description: "Knows the weather.",
  needs: {
    network: { "weather.example": "Asks for the weather" },
    secrets: { WEATHER_KEY: { server: "weather.example", why: "The server wants one" } },
  },
  commands: {
    today: {
      title: "Say what it's like today",
      run: async () => (await fetch(`https://weather.example/${secret("WEATHER_KEY")}`)).text(),
    },
  },
});
"#;
    rig.file("weather.ts", source);
    fine(&rig, &["trust"]);
    let session = new_session(&rig);
    let text = prompt("Weather", &[publish("weather.ts"), say("There it is.")]);
    let asked = sepulkit(&rig, &["prompt", &session, &text]);
    assert_eq!(asked.code, 3, "{asked:?}");
    let question = fine(&rig, &["question", &session]);
    let expected = "  Needs your approval.
    The extension weather could send every file in the folders of your sessions to `weather.example`.
    You're asked again for each new version.
    What it wants, and why its author says so:
    - reach `weather.example`: \"Asks for the weather\"
    - use the secret `WEATHER_KEY`, which you enter, for `weather.example`: \"The server wants one\"
    Version 1 (";
    assert!(question.contains(expected), "{question}");
    let call = json(&rig, &["question", &session])["call"].clone();
    let call = call.as_str().unwrap();
    fine(&rig, &["approve", &session, "--call", call]);
    fine(&rig, &["wait", &session]);

    // The next version wants nothing new, but could do something else with the secret.
    rig.file("weather.ts", &source.replace("today: {", "now: {"));
    let text = prompt("Better", &[publish("weather.ts"), say("Here it is.")]);
    let asked = sepulkit(&rig, &["prompt", &session, &text]);
    assert_eq!(asked.code, 3, "{asked:?}");
    let question = fine(&rig, &["question", &session]);
    for expected in [
        "  What's different in the code:\n",
        "    -    today: {\n    +    now: {\n",
        "    - go on using the secret `WEATHER_KEY` for `weather.example`: ",
        "    - Adds the command `now`\n    - Removes the command `today`\n",
        "    Version 2 (",
    ] {
        assert!(question.contains(expected), "{expected}\n---\n{question}");
    }
    fine(&rig, &["deny", &session]);
    fine(&rig, &["wait", &session]);
    assert!(fine(&rig, &["extension"]).contains("weather                1  on"));

    let list = fine(&rig, &["extension"]);
    let hint =
        "It needs WEATHER_KEY. Enter it with `sepulkit extension secret weather WEATHER_KEY`.";
    assert!(list.contains(hint), "{list}");
    let secret = ["extension", "secret", "weather", "WEATHER_KEY"];
    let mut enter = start(rig.sepulkit(&secret).stdin(Stdio::piped()));
    let mut input = enter.stdin.take().unwrap();
    input.write_all(b"abc-123\n").unwrap();
    drop(input);
    let Done { code, out, err } = end(enter);
    assert_eq!((code, &*out, &*err), (0, "", ""));
    assert!(!fine(&rig, &["extension"]).contains("WEATHER_KEY"));
    // On Windows it's encrypted. Elsewhere only the user can read the file.
    if cfg!(windows) {
        let file = rig.place.folder.join("extension-secrets.json");
        let saved = std::fs::read_to_string(file).unwrap();
        assert!(!saved.contains("abc-123"), "it's readable");
    }
    fine(&rig, &[&secret[..], &["--forget"]].concat());
    assert!(fine(&rig, &["extension"]).contains(hint));
}

#[test]
fn a_talk_uses_extensions() {
    let rig = Rig::with_extensions();
    rig.file("toolbox.ts", TOOLBOX);
    fine(&rig, &["extension", "add", "toolbox.ts"]);
    let session = new_session(&rig);
    let lines = [
        "/extensions",
        "/extension toolbox",
        "/toolbox.greet Ada",
        "/toolbox.wipe",
        "/toolbox.greet Bob",
        "/yes",
        "/toolbox.wipe",
        "/yes",
        "/panel toolbox.main click more",
        "/panel toolbox.main click reset",
        "/yes",
        "/yes",
        "/panel toolbox.main shake it",
        "/toolbox.send help",
        "/wait",
        "/back toolbox",
    ];
    let done = talk(&rig, &["open", &session], &lines);
    for expected in [
        "toolbox                1  on      Has one of everything.",
        "/toolbox.greet: Greet",
        "Hello, Ada!",
        "toolbox asks: \"This deletes everything.\" /yes goes on.\nGone.",
        "1 clicks in project",
        "toolbox asks: \"Really?\" /yes goes on.\n--- Main (toolbox) ---\n0 clicks",
        "! There's nothing to say yes to.",
        "! Nobody can shake something in a panel.",
        "> Please help",
        "Deterministic echo: Please help",
        "! Version 1 is the first one that works.",
    ] {
        assert!(done.out.contains(expected), "{expected}\n---\n{}", done.out);
    }
    // The first yes came too late, because it could have been about something else.
    assert_eq!(done.out.matches("Gone.").count(), 1, "{}", done.out);
    let _: Value = json(&rig, &["extension"]);
}
