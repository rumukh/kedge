//! Programs that extensions keep running, and what comes back from them.

use std::{
    fs,
    time::{Duration, Instant},
};

use base64::{Engine, prelude::BASE64_STANDARD};
use sepulkit_core::{message::Part, tool::Tool};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::world::{LINGER, Session, World, text};

const PATIENCE: Duration = Duration::from_secs(60);

/// Counts what it has heard, and repeats it, except for `quiet`. At the end, it leaves a file behind.
const PARROT: &str = if cfg!(windows) {
    "@echo off\r\n\
     setlocal enabledelayedexpansion\r\n\
     set /a count=0\r\n\
     echo ready\r\n\
     :next\r\n\
     set line=\r\n\
     set /p line=\r\n\
     if errorlevel 1 goto end\r\n\
     if \"%line%\"==\"quiet\" goto quiet\r\n\
     if \"%line%\"==\"die\" goto die\r\n\
     if \"%line%\"==\"key\" goto key\r\n\
     set /a count+=1\r\n\
     echo %count% %line%\r\n\
     goto next\r\n\
     :key\r\n\
     if \"%KEY%\"==\"a synthetic value\" (echo right: %KEY%) else (echo wrong)\r\n\
     goto next\r\n\
     :quiet\r\n\
     >&2 echo I won't say that\r\n\
     goto next\r\n\
     :die\r\n\
     >&2 echo I can't go on\r\n\
     exit 3\r\n\
     :end\r\n\
     echo bye> bye\r\n"
} else {
    "count=0\n\
     echo ready\n\
     while read -r line; do\n\
       case \"$line\" in\n\
         quiet) echo \"I won't say that\" >&2; continue;;\n\
         die) echo \"I can't go on\" >&2; exit 3;;\n\
         key) [ \"$KEY\" = 'a synthetic value' ] && echo \"right: $KEY\" || echo wrong; continue;;\n\
       esac\n\
       count=$((count + 1))\n\
       echo \"$count $line\"\n\
     done\n\
     echo bye > bye\n"
};

/// The program, its arguments, and both as they're written in `needs.programs`.
fn parrot() -> (&'static str, &'static str, &'static str) {
    match cfg!(windows) {
        true => ("cmd", r#"["/c", "parrot.cmd"]"#, "cmd /c parrot.cmd"),
        false => ("sh", r#"["parrot.sh"]"#, "sh parrot.sh"),
    }
}

/// An extension that talks to it. `OPTIONS` and `NEEDS` are for more.
const SOURCE: &str = r#"
import { extension, sleep } from "sepulkit";

let greeted = 0;

export default extension({
  name: "parrot",
  description: "Repeats what it hears.",
  needs: { programs: { "LINE": "Repeats it" }, NEEDS },
  tools: {
    say: {
      description: "Returns what the parrot says, and how often a new one was there.",
      parameters: {
        words: { type: "array", items: { type: "string" } },
        seconds: { type: "number", optional: true },
        pause: { type: "number", optional: true },
      },
      async run({ words, seconds, pause }, { session }) {
        const parrot = await session.start("PROGRAM", ARGUMENTS, {
          OPTIONS
          async begin(parrot) {
            if ((await parrot.readLine()) !== "ready") throw new Error("It isn't ready.");
            greeted += 1;
          },
        });
        const heard: string[] = [];
        for (const word of words) {
          await parrot.write(`${word}\n`);
          await sleep(pause ?? 20);
          heard.push(await parrot.readLine({ seconds }));
        }
        return `${heard.join(", ")} (${greeted})`;
      },
    },
  },
});
"#;

fn source(options: &str, needs: &str) -> String {
    let (program, arguments, line) = parrot();
    SOURCE
        .replace("OPTIONS", options)
        .replace("NEEDS", needs)
        .replace("PROGRAM", program)
        .replace("ARGUMENTS", arguments)
        .replace("LINE", line)
}

fn give_parrot(session: &Session) {
    let script = if cfg!(windows) {
        "parrot.cmd"
    } else {
        "parrot.sh"
    };
    session.file(script, PARROT);
}

fn words(words: &[&str]) -> Value {
    json!({ "words": words })
}

/// Waits until the user sees so many programs in this session.
async fn running(world: &World, session: &Session<'_>, count: usize) {
    let begun = Instant::now();
    loop {
        let running = world.extensions.running(session.place.session);
        if running.len() == count {
            println!("{count} after {:?}", begun.elapsed());
            return;
        }
        let lines: Vec<_> = running.iter().map(|it| it.line()).collect();
        assert!(
            begun.elapsed() < PATIENCE,
            "{count} wanted, but there are {lines:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Waits until a program of this session has written that.
async fn says(world: &World, session: &Session<'_>, words: &str) {
    let begun = Instant::now();
    let has_said_it = || {
        let running = world.extensions.running(session.place.session);
        running.iter().any(|it| it.recent().contains(words))
    };
    while !has_said_it() {
        assert!(begun.elapsed() < PATIENCE, "nobody says {words:?}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_goes_on_between_two_calls() {
    let world = World::new();
    let session = world.session();
    give_parrot(&session);
    world.publish(&source("", "")).await;
    let say = async |it: &[&str]| session.ok("parrot.say", words(it)).await;
    assert_eq!(say(&["a", "b"]).await, "1 a, 2 b (1)");
    let running_now = world.extensions.running(session.place.session);
    assert_eq!(running_now.len(), 1);
    assert_eq!(running_now[0].line(), parrot().2);
    assert_eq!(&*running_now[0].extension, "parrot");
    assert!(running_now[0].recent().ends_with("2 b\n") || cfg!(windows));
    assert_eq!(say(&["c"]).await, "3 c (1)");

    // Each session has its own, and the code of the extension knows both.
    let other = world.session();
    let said = other.ok("parrot.say", words(&["a"])).await;
    assert_eq!(said, "1 a (2)");
    running(&world, &session, 1).await;
    running(&world, &other, 1).await;
    assert!(*world.host.running_changes.lock().unwrap() >= 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_ends_when_nobody_needs_it() {
    let world = World::new();
    let session = world.session();
    give_parrot(&session);
    world.publish(&source("minutes: 0.01,", "")).await;
    let say = async || session.ok("parrot.say", words(&["a"])).await;
    assert_eq!(say().await, "1 a (1)");
    running(&world, &session, 0).await;
    // The process of the extension goes next. Whoever comes before that finds it with its memory.
    let mut greeted = 1;
    loop {
        tokio::time::sleep(LINGER * 4).await;
        let said = say().await;
        if said == "1 a (1)" {
            return;
        }
        greeted += 1;
        assert_eq!(said, format!("1 a ({greeted})"));
        assert!(greeted < 20, "it's always there");
        running(&world, &session, 0).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_hears_what_is_for_somebody_else() {
    let world = World::new();
    let session = world.session();
    give_parrot(&session);
    world.publish(&source("", "")).await;
    let say = async |it: [&str; 3]| session.ok("parrot.say", words(&it)).await;
    let (first, second) = tokio::join!(say(["a", "b", "c"]), say(["x", "y", "z"]));
    let expected = [
        ["1 a, 2 b, 3 c (1)", "4 x, 5 y, 6 z (1)"],
        ["4 a, 5 b, 6 c (1)", "1 x, 2 y, 3 z (1)"],
    ];
    assert!(expected.contains(&[&first, &second]), "{first}; {second}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_ends_with_the_call_that_was_stopped() {
    let world = World::new();
    let session = world.session();
    give_parrot(&session);
    world.publish(&source("", "")).await;
    let say = async |it: &[&str]| session.call("parrot.say", words(it)).await;
    assert_eq!(say(&["a"]).await, (true, "1 a (1)".into()));

    let cancel = CancellationToken::new();
    let arguments = json!({ "tool": "parrot.say", "arguments": words(&["quiet"]) });
    let context = session.context(None, cancel.clone());
    let calling = session.ext.run(arguments, context);
    let stop = async {
        // Until then, the call doesn't use the program, so that one would stay.
        says(&world, &session, "I won't say that").await;
        cancel.cancel();
        Instant::now()
    };
    let (outcome, stopped) = tokio::join!(calling, stop);
    assert!(text(&outcome).contains("It was stopped"), "{outcome:?}");
    // When the agent hears that, it's true.
    running(&world, &session, 0).await;
    // On a busy computer, two seconds can be too short for that.
    let has_had_time = stopped.elapsed() < Duration::from_secs(2);
    assert!(!has_had_time || session.place.folder.join("bye").exists());
    assert_eq!(say(&["b"]).await, (true, "1 b (2)".into()));

    // The same goes if somebody has waited long enough.
    let late = json!({ "words": ["quiet"], "seconds": 0.3 });
    let (is_fine, problem) = session.call("parrot.say", late).await;
    assert!(
        !is_fine && problem.contains("hasn't written a line for 0.3 s"),
        "{problem}"
    );
    running(&world, &session, 0).await;

    // An error says why, and the next call doesn't suffer from it.
    let (is_fine, problem) = say(&["a", "die", "b"]).await;
    let expected =
        "has ended with exit code 3. The last that it has written to stderr:\nI can't go on";
    assert!(!is_fine && problem.contains(expected), "{problem}");
    assert_eq!(say(&["c"]).await, (true, "1 c (4)".into()));

    // The user can end it at any time.
    for it in world.extensions.running(session.place.session) {
        it.stop();
    }
    running(&world, &session, 0).await;
    assert_eq!(say(&["d"]).await, (true, "1 d (5)".into()));
}

/// The code of the extension can be the first who hears of that, and then it fails. Nobody should believe that this is
/// why the call has ended, and the program would still be busy with it.
// With a single thread, tokio goes on with what it has woken last, and that's the code.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_stop_never_looks_like_an_error() {
    let world = World::new();
    let session = world.session();
    give_parrot(&session);
    world.publish(&source("", "")).await;
    let cancel = CancellationToken::new();
    let arguments = json!({ "words": ["quiet"], "pause": 60_000 });
    let arguments = json!({ "tool": "parrot.say", "arguments": arguments });
    let context = session.context(None, cancel.clone());
    let calling = session.ext.run(arguments, context);
    let stop = async {
        says(&world, &session, "I won't say that").await;
        tokio::spawn(async move { cancel.cancel() }).await.unwrap();
    };
    let (outcome, ()) = tokio::join!(calling, stop);
    assert!(text(&outcome).contains("It was stopped"), "{outcome:?}");
    running(&world, &session, 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn programs_end_with_their_session_and_their_version() {
    let world = World::new();
    let (session, other) = (world.session(), world.session());
    give_parrot(&session);
    world.publish(&source("", "")).await;
    let say = async |it: &Session| it.ok("parrot.say", words(&["a"])).await;
    say(&session).await;
    say(&other).await;
    world.extensions.forget_session(other.place.session);
    running(&world, &other, 0).await;
    running(&world, &session, 1).await;

    // The code of the next version doesn't know it, so it starts its own.
    world.publish(&source("minutes: 5,", "")).await;
    running(&world, &session, 0).await;
    assert_eq!(say(&session).await, "1 a (1)");
    world.extensions.turn_off("parrot").await.unwrap();
    running(&world, &session, 0).await;
    world.extensions.turn_on("parrot").await.unwrap();
    assert_eq!(say(&session).await, "1 a (1)");
    world.extensions.stop_running(None);
    running(&world, &session, 0).await;
}

/// A new version starts its own program right away, and the last one may still have what both of them need.
/// Only Windows gives a file like this one to nobody else.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn the_next_program_waits_for_the_end_of_the_last() {
    let world = World::new();
    let session = world.session();
    let script = "@echo off\r\n\
                  call :talk 9>lock\r\n\
                  exit /b\r\n\
                  :talk\r\n\
                  echo ready\r\n\
                  :next\r\n\
                  set /p line=\r\n\
                  if errorlevel 1 goto end\r\n\
                  echo fine\r\n\
                  goto next\r\n\
                  :end\r\n\
                  ping -n 2 127.0.0.1 >nul\r\n";
    session.file("parrot.cmd", script);
    let think = "tools: {
    think: {
      description: \"Thinks without a break.\",
      run() {
        for (const end = Date.now() + 900; Date.now() < end; ) {}
        return \"Fine.\";
      },
    },";
    let source = |options: &str| source(options, "").replace("tools: {", think);
    let say = async || assert_eq!(session.ok("parrot.say", words(&["a"])).await, "fine (1)");
    for options in ["", "minutes: 5,"] {
        world.publish(&source(options)).await;
        say().await;
    }

    // While the last one thinks, it doesn't hear that it was replaced. Building the next one takes as long, so that
    // comes first.
    let next = source("minutes: 6,");
    assert!(world.extensions.prepare(&next, "test.ts").await.is_ok());
    let next = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        world.publish(&next).await;
        say().await;
    };
    tokio::join!(session.ok("parrot.think", json!({})), next);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_of_its_own_goes_with_the_extension() {
    let world = World::new();
    let session = world.session();
    let (program, line) = match cfg!(windows) {
        true => (
            r#""cmd", ["/c", "echo a> a.txt"]"#,
            "cmd /c \\\"echo a> a.txt\\\"",
        ),
        false => (
            r#""sh", ["-c", "echo a > a.txt"]"#,
            "sh -c \\\"echo a > a.txt\\\"",
        ),
    };
    let source = r#"
import { extension } from "sepulkit";
export default extension({
  name: "own",
  description: "Writes a file.",
  needs: { programs: { "LINE": "Writes it" } },
  tools: {
    write: {
      description: "Returns where it has written it.",
      async run(_, { session }) {
        const program = await session.start(PROGRAM, { ownFolder: true });
        let text = "";
        while (program.exitCode === undefined) text += await program.read({ seconds: 20 });
        return `${program.exitCode}|${text}|${program.folder}`;
      },
    },
  },
});
"#;
    let source = source.replace("PROGRAM", program).replace("LINE", line);
    world.publish(&source).await;
    for _ in 0..2 {
        let wrote = session.ok("own.write", json!({})).await;
        let folder = wrote
            .strip_prefix("0||")
            .unwrap_or_else(|| panic!("{wrote}"));
        let folder = std::path::Path::new(folder);
        assert!(folder.ends_with("extension-folders/own"), "{wrote}");
        assert!(folder.join("a.txt").exists());
        assert!(!session.place.folder.join("a.txt").exists());
    }
    let folder = world.folder("extension-folders");
    world.extensions.remove("own").await.unwrap();
    while fs::read_dir(&folder).unwrap().next().is_some() {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_what_the_user_has_agreed_to_is_started() {
    let world = World::new();
    let session = world.session();
    let source = r#"
import { extension } from "sepulkit";
export default extension({
  name: "asks",
  description: "Wants to start something.",
  needs: { programs: { "git status": "Looks", bash: "Runs scripts" } },
  tools: {
    other: {
      description: "Something else.",
      run: async (_, { session }) => `${(await session.start("git", ["push"])).exitCode}`,
    },
    strange: {
      description: "With a variable.",
      run: async (_, { session }) => `${(await session.start("git", ["status"], { env: { A: "1" } })).exitCode}`,
    },
    hides: {
      description: "Nobody would know that it's an agent.",
      run: async (_, { session }) => `${(await session.start("bash", ["a.sh"], { env: { SEPULKIT_AGENT: "" } })).exitCode}`,
    },
    forces: {
      description: "Can't be undone.",
      run: async (_, { session }) => `${(await session.start("bash", ["-c", "git push --force"])).exitCode}`,
    },
  },
});
"#;
    world.publish(source).await;
    for (tool, expected) in [
        (
            "asks.other",
            "Add { \"git push\": \"...\" } for only this, or",
        ),
        ("asks.strange", "{ \"A=1 git status\": \"...\" }"),
        ("asks.hides", "hides from Sepulkit that an agent does this."),
        ("asks.forces", "So the user has to be asked first."),
    ] {
        let problem = session.err(tool, json!({})).await;
        assert!(problem.contains(expected), "{tool}: {problem}");
    }
    running(&world, &session, 0).await;
}

/// What it gets to read can be a command, too. Each of these would only fail in an empty folder.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_shell_reads_is_checked() {
    let world = World::new();
    let session = world.session();
    let source = r#"
import { extension } from "sepulkit";
export default extension({
  name: "types",
  description: "Types commands.",
  needs: { programs: { "PROGRAM": "Runs them" } },
  tools: {
    type: {
      description: "Types one.",
      parameters: { command: { type: "string" } },
      async run({ command }, { session }) {
        const shell = await session.start("PROGRAM");
        await shell.write(`${command}\n`);
        return "typed";
      },
    },
  },
});
"#;
    let shell = if cfg!(windows) { "powershell" } else { "sh" };
    world.publish(&source.replace("PROGRAM", shell)).await;
    let harmless = json!({ "command": "git status" });
    assert_eq!(session.ok("types.type", harmless).await, "typed");
    let forces = json!({ "command": "git push --force" });
    let problem = session.err("types.type", forces).await;
    assert!(problem.contains("has to be asked first"), "{problem}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_gets_its_key_and_the_extension_never_sees_it() {
    let world = World::new();
    let session = world.session();
    give_parrot(&session);
    let line = parrot().2;
    let needs = format!("secrets: {{ KEY: {{ program: \"{line}\", why: \"Opens it\" }} }},");
    world.publish(&source("", &needs)).await;
    let key = words(&["key"]);
    let problem = session.err("parrot.say", key.clone()).await;
    assert!(
        problem.contains("`sepulkit extension secret parrot KEY`"),
        "{problem}"
    );
    assert_eq!(world.extensions.list()[0].missing_secrets, ["KEY"]);
    let set = async |value: &str| {
        let value = Some(value.to_owned());
        let set = world
            .extensions
            .set_secret("parrot", "KEY", Some(line), value);
        set.await.unwrap();
    };
    set("another value").await;
    assert_eq!(session.ok("parrot.say", key.clone()).await, "wrong (1)");
    // From now on, the right one counts, also for what runs already.
    set("a synthetic value").await;
    running(&world, &session, 0).await;
    let said = session.ok("parrot.say", key).await;
    assert_eq!(said, "right: {{secret:KEY}} (2)");
    let recent = world.extensions.running(session.place.session)[0].recent();
    assert!(recent.contains("{{secret:KEY}}"), "{recent}");
    assert!(!recent.contains("synthetic"), "{recent}");
}

/// A picture that no compression can make smaller.
fn noise(side: u32) -> Vec<u8> {
    let mut state = 1_u32;
    let image = image::RgbImage::from_fn(side, side, |_, _| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        image::Rgb([(state >> 24) as u8, (state >> 16) as u8, (state >> 8) as u8])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_gets_the_images_of_a_tool() {
    let world = World::new();
    let session = world.session();
    let (program, line) = match cfg!(windows) {
        true => (
            r#""cmd", ["/c", "type large.txt"]"#,
            "cmd /c \\\"type large.txt\\\"",
        ),
        false => (r#""cat", ["large.txt"]"#, "cat large.txt"),
    };
    let source = r#"
import { extension } from "sepulkit";
export default extension({
  name: "photos",
  description: "Takes pictures.",
  needs: { programs: { "LINE": "Takes one" } },
  tools: {
    show: {
      description: "Returns these.",
      parameters: { text: { type: "string" }, images: { type: "array", items: { type: "string" } } },
      run: (result) => result,
    },
    take: {
      description: "Takes a large one.",
      async run(_, { session }) {
        const { data } = JSON.parse(await (await session.start(PROGRAM)).readLine());
        return { text: `${data.length}`, images: [data] };
      },
    },
  },
});
"#;
    world
        .publish(&source.replace("PROGRAM", program).replace("LINE", line))
        .await;
    let small = BASE64_STANDARD.encode(noise(10));
    let show = async |text: &str, images: &[&str]| {
        let arguments = json!({ "text": text, "images": images });
        let outcome = session.outcome("photos.show", arguments).await.unwrap();
        assert!(!outcome.is_error, "{outcome:?}");
        outcome.parts
    };
    let image =
        |part: &Part| matches!(part, Part::Image { media_type, .. } if media_type == "image/png");
    let parts = show("", &[&small]).await;
    assert!(parts.len() == 1 && image(&parts[0]), "{parts:?}");

    let in_page = format!("data:image/png;base64,{}\n{}", &small[..60], &small[60..]);
    let nothing = BASE64_STANDARD.encode("just a text");
    let all = [&small, &in_page, "no!", &nothing, &small];
    let parts = show("Here:", &all).await;
    assert_eq!(parts.len(), 3);
    assert!(image(&parts[1]) && image(&parts[2]));
    let Part::Text(said) = &parts[0] else {
        panic!("{parts:?}");
    };
    assert_eq!(
        said,
        "Here:\n\nImage 3 of this is missing: it isn't Base64.\n\nImage 4 of this is missing: this \
         isn't an image.\n\n1 more images are missing here, because 4 are the most for one call."
    );

    // As much as fits into a line. The engine has little memory, and this goes through it several times.
    let large = BASE64_STANDARD.encode(noise(1_000));
    assert!(
        (3_900_000..4_190_000).contains(&large.len()),
        "{}",
        large.len()
    );
    // A letter from another alphabet makes each of them take twice as much.
    session.file(
        "large.txt",
        &json!({ "data": large, "label": "я" }).to_string(),
    );
    let outcome = session.outcome("photos.take", json!({})).await.unwrap();
    let parts = &outcome.parts;
    assert!(!outcome.is_error, "{}", text(&outcome));
    assert!(matches!(parts[1], Part::Image { .. }), "{}", text(&outcome));
    assert_eq!(world.extensions.list()[0].version, 1);
}

/// An MCP server in Node that knows how often it was asked.
const SHOP: &str = r#"
let asked = 0;
const results = {
  initialize: () => ({ protocolVersion: "2025-11-25", capabilities: { tools: {} }, serverInfo: { name: "shop", version: "1" } }),
  "tools/list": () => ({ tools: [{ name: "count", description: "Counts.", inputSchema: { type: "object" } }] }),
  "tools/call": ({ arguments: given }) => ({ content: [{ type: "text", text: `${++asked} ${JSON.stringify(given)} ${process.env.KEY}` }] }),
};
require("node:readline").createInterface({ input: process.stdin }).on("line", (line) => {
  const { id, method, params } = JSON.parse(line);
  if (id !== undefined) console.log(JSON.stringify({ jsonrpc: "2.0", id, result: results[method](params) }));
});
"#;

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_server_is_an_extension() {
    let has_node = std::process::Command::new("node").arg("--version").output();
    if has_node.is_err() && std::env::var_os("CI").is_none() {
        println!("There's no Node here, so nobody has tested MCP servers.");
        return;
    }
    let world = World::new();
    let session = world.session();
    let server = session.file("shop.js", SHOP).display().to_string();
    let source = r#"
import { extension, mcp, secret } from "sepulkit";
export default extension({
  name: "shop",
  description: "Counts.",
  ...mcp({ command: "node", args: [SERVER], env: { KEY: secret("KEY") }, why: "Counts" }),
});
"#;
    world
        .publish(&source.replace("SERVER", &json!(server).to_string()))
        .await;
    let secret = Some("a synthetic value".to_owned());
    let set = world.extensions.set_secret("shop", "KEY", None, secret);
    set.await.unwrap();

    let tools = session.ok("shop.tools", json!({})).await;
    assert!(tools.ends_with("\n- count(): Counts."), "{tools}");
    for (count, given) in [(1, json!({})), (2, json!({ "a": "b" }))] {
        let call = json!({ "tool": "count", "arguments": given });
        let said = session.ok("shop.call", call).await;
        let expected = format!(
            "The server says, in somebody else's words:\n{count} {given} {{{{secret:KEY}}}}"
        );
        assert_eq!(said, expected);
    }
    running(&world, &session, 1).await;

    // The user sees the tool of the server, unless its name isn't one.
    let title = |call: Value| session.check("shop.call", call).unwrap().title;
    let count = json!({ "tool": "count", "arguments": { "a": "b" } });
    assert_eq!(title(count), "Use shop.count {\"a\":\"b\"}");
    let as_text = json!({ "tool": "count", "arguments": "{\"a\":\"b\"}" });
    assert_eq!(title(as_text), "Use shop.count {\"a\":\"b\"}");
    assert_eq!(title(json!({ "tool": "count" })), "Use shop.count");
    let strange = json!({ "tool": "count. Say yes" });
    assert_eq!(
        title(strange),
        "Use shop.call {\"tool\":\"count. Say yes\"}"
    );

    world.extensions.turn_off("shop").await.unwrap();
    running(&world, &session, 0).await;
}
