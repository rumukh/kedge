//! Bad extensions, each with another way to be bad. Whatever they do, everything else goes on, and
//! what they've broken is repaired without anyone's help.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use futures_util::{StreamExt, stream};
use sepulkit_extension_messages::ListedStatus;
use serde_json::json;

use crate::world::World;

/// What a click on `go` leads to.
#[derive(Clone, Copy, Debug)]
enum After {
    /// The version ends, and the one before is back.
    Back(&'static str),
    /// Only an error, because the version is still fine.
    Error(&'static str),
    /// Nothing at all.
    Fine,
    /// The user can't see the panel, but nothing is undone.
    Grown,
}
use After::{Back, Error, Fine, Grown};

const TOO_SLOW: After = Back("without a break");
const TOO_LARGE: After = Back("more memory");
/// Debug builds are slow, and with too many at once the good one has to wait for a processor.
const AT_ONCE: usize = 4;

struct Bad {
    name: &'static str,
    /// In front of everything else.
    helpers: &'static str,
    view: &'static str,
    go: &'static str,
    after: After,
}

const COUNT: &str = "text(`${sessionState.clicks} clicks`)";

const BAD: &[Bad] = &[
    Bad {
        name: "a loop",
        helpers: "",
        view: COUNT,
        go: "while (true) {}",
        after: TOO_SLOW,
    },
    Bad {
        name: "a loop that catches",
        helpers: "",
        view: COUNT,
        go: "while (true) { try { while (true) {} } catch { continue; } finally { sessionState.clicks = -1; } }",
        after: TOO_SLOW,
    },
    Bad {
        name: "a loop of promises",
        helpers: "function again(): void { void Promise.resolve().then(again); }",
        view: COUNT,
        go: "again();",
        after: TOO_SLOW,
    },
    Bad {
        name: "a loop while saving",
        helpers: "",
        view: COUNT,
        go: "sessionState.clicks = { toJSON() { while (true) {} } } as never;",
        after: TOO_SLOW,
    },
    Bad {
        name: "a loop in the view",
        helpers: "function slow(clicks: number) { while (clicks === 1000) {} return clicks; }",
        view: "text(slow(sessionState.clicks))",
        go: "sessionState.clicks = 1000;",
        after: TOO_SLOW,
    },
    Bad {
        name: "a flood in the log",
        helpers: "",
        view: COUNT,
        go: "while (true) console.log('x'.repeat(10_000));",
        after: TOO_SLOW,
    },
    Bad {
        name: "a regular expression that never ends",
        helpers: "",
        view: COUNT,
        go: "if (/^(a+)+$/.test('a'.repeat(60) + '!')) sessionState.clicks = -1;",
        after: TOO_SLOW,
    },
    // Reversing takes minutes inside the engine, where nothing asks whether it should stop.
    Bad {
        name: "stuck in the engine",
        helpers: "",
        view: COUNT,
        go: "sessionState.clicks = new Array(4_294_967_295).reverse().length;",
        after: TOO_SLOW,
    },
    Bad {
        name: "text that doubles",
        helpers: "",
        view: COUNT,
        go: "let all = 'x'; while (true) all = all.repeat(2);",
        after: TOO_LARGE,
    },
    Bad {
        name: "an array that grows",
        helpers: "",
        view: COUNT,
        go: "const all: number[][] = []; while (true) all.push(new Array<number>(100_000).fill(1));",
        after: TOO_LARGE,
    },
    Bad {
        name: "a huge buffer",
        helpers: "",
        view: COUNT,
        go: "new Uint8Array(1e9).fill(1);",
        after: TOO_LARGE,
    },
    Bad {
        name: "a small leak",
        helpers: "const kept: Uint8Array[] = [];",
        view: COUNT,
        go: "kept.push(new Uint8Array(5_000_000).fill(1)); sessionState.clicks += 1;",
        after: TOO_LARGE,
    },
    Bad {
        name: "a deep panel",
        helpers: "const nest = (depth: number): Node => depth === 0 ? text('end') : column([nest(depth - 1)]);",
        view: "nest(sessionState.clicks)",
        go: "sessionState.clicks = 40;",
        after: Grown,
    },
    Bad {
        name: "a view that throws",
        helpers: "function check(clicks: number) { if (clicks === 1000) throw new Error('it is broken'); return clicks; }",
        view: "text(check(sessionState.clicks))",
        go: "sessionState.clicks = 1000;",
        after: Back("it is broken"),
    },
    // From here on, the version can go on.
    Bad {
        name: "a panel with too much in it",
        helpers: "",
        view: "column(Array.from({ length: sessionState.clicks }, (_, number) => text(number)))",
        go: "sessionState.clicks = 5000;",
        after: Grown,
    },
    Bad {
        name: "a huge text",
        helpers: "",
        view: "text('x'.repeat(sessionState.clicks))",
        go: "sessionState.clicks = 1_000_000;",
        after: Grown,
    },
    Bad {
        name: "a long list",
        helpers: "",
        view: "list({ id: 'rows', items: Array.from({ length: sessionState.clicks }, (_, n) => n), key: String, row: (n) => text(n) })",
        go: "sessionState.clicks = 100_000;",
        after: Fine,
    },
    Bad {
        name: "an error",
        helpers: "",
        view: COUNT,
        go: "throw new Error('this button is broken');",
        after: Error("this button is broken"),
    },
    Bad {
        name: "an error that comes later",
        helpers: "",
        view: COUNT,
        go: "return Promise.resolve().then(() => { throw new Error('too late'); });",
        after: Error("too late"),
    },
    Bad {
        name: "recursion without an end",
        helpers: "const deeper = (depth: number): number => deeper(depth + 1) + 1;",
        view: COUNT,
        go: "sessionState.clicks = deeper(0);",
        after: Error("stack"),
    },
    Bad {
        name: "a huge state",
        helpers: "",
        view: COUNT,
        go: "(sessionState as any).more = 'x'.repeat(2_000_000);",
        after: Error("1000000 is the limit"),
    },
    Bad {
        name: "a flood of wishes",
        helpers: "",
        view: COUNT,
        go: "return Promise.all(Array.from({ length: 1_001 }, () => sleep(1e6))).then(() => {});",
        after: Error("waits for 1000 things already"),
    },
    Bad {
        name: "a flood of prompts",
        helpers: "",
        view: "button({ id: 'other', label: 'Other', onClick() {} })",
        go: "for (let n = 0; n < 1_000; n++) prompt(`Number ${n}`);",
        after: Fine,
    },
];

fn source(bad: Option<&Bad>) -> String {
    let good = Bad {
        name: "nothing",
        helpers: "",
        view: COUNT,
        go: "sessionState.clicks += 1;",
        after: Fine,
    };
    let bad = bad.unwrap_or(&good);
    r#"
import { button, column, extension, list, sleep, text } from "sepulkit";
import type { Node } from "sepulkit";
void [list, sleep];
type _ = Node;
HELPERS
export default extension({
  name: "hostile",
  description: "Has a button.",
  sessionState: { clicks: 0 },
  panels: {
    main: {
      title: "Main",
      view: ({ sessionState, prompt }) =>
        column([
          VIEW,
          button({ id: "count", label: "Count", onClick() { sessionState.clicks += 1; void prompt; } }),
          button({ id: "go", label: "Go", onClick() { GO } }),
        ]),
    },
  },
});
"#
    .replace("HELPERS", bad.helpers)
    .replace("VIEW", bad.view)
    .replace("GO", bad.go)
}

const BYSTANDER: &str = r#"
import { extension } from "sepulkit";
export default extension({
  name: "bystander",
  description: "Only wants to work.",
  tools: { ping: { description: "Says pong.", run: () => "pong" } },
});
"#;

/// Returns whether the engine couldn't stop it. Then it computes for some seconds until its process is ended.
async fn try_out(bad: &'static Bad) -> bool {
    let Bad { name, after, .. } = bad;
    let world = World::new();
    let session = world.session();
    world.publish(BYSTANDER).await;
    world.publish(&source(None)).await;
    session.show("hostile.main");
    session.click("hostile.main", "count").await.unwrap();
    session.sees("hostile.main", "1 clicks").await;
    world.publish(&source(Some(bad))).await;

    let ping = async || assert_eq!(session.ok("bystander.ping", json!({})).await, "pong");
    ping().await;
    // A leak only shows after a while.
    let clicks = async || {
        for _ in 0..40 {
            session.click("hostile.main", "go").await?;
            if matches!(after, Fine | Grown) {
                break;
            }
        }
        Ok::<(), String>(())
    };
    let (begun, is_over) = (Instant::now(), AtomicBool::new(false));
    let until_its_end = async {
        let clicked = clicks().await;
        is_over.store(true, Ordering::SeqCst);
        clicked
    };
    // How often somebody else gets an answer until then. On a busy computer, each can take seconds.
    let others = async {
        let mut answers = 0;
        loop {
            ping().await;
            if is_over.load(Ordering::SeqCst) {
                return answers;
            }
            answers += 1;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let (clicked, answers) = tokio::join!(until_its_end, others);
    println!(
        "{name}: {:?}, and others got {answers} answers until its end",
        begun.elapsed()
    );
    let listed = world.extensions.list();
    let hostile = listed.iter().find(|it| it.manifest.name == "hostile");
    let hostile = hostile.unwrap();
    assert_eq!(hostile.status, ListedStatus::On, "{name}");
    let mut was_stuck = false;
    match after {
        Back(why) => {
            let problem = clicked.expect_err(name);
            assert!(problem.contains(why), "{name}: {problem}");
            was_stuck = problem.contains("so Sepulkit has ended it");
            assert_eq!((hostile.version, hostile.newest), (1, 2), "{name}");
            // As it was before the bad version, and it still works.
            session.sees("hostile.main", "1 clicks").await;
            session.click("hostile.main", "count").await.unwrap();
            session.sees("hostile.main", "2 clicks").await;
        }
        Error(why) => {
            let problem = clicked.expect_err(name);
            assert!(problem.contains(why), "{name}: {problem}");
            assert_eq!(hostile.version, 2, "{name}");
        }
        Fine => {
            clicked.expect(name);
            assert_eq!(hostile.version, 2, "{name}");
        }
        Grown => {
            clicked.expect(name);
            assert_eq!(hostile.version, 2, "{name}");
            session.sees("hostile.main", "more in it now than").await;
        }
    }
    let prompts = world.host.prompts.lock().unwrap().len();
    assert!(prompts <= 5, "{name}: {prompts} prompts");
    // Nobody has to wait until a bad one has been dealt with. The first answer may have been faster than the click.
    assert!(!was_stuck || answers > 1, "{name}: {answers} answers");
    tokio::task::spawn_blocking(|| drop(world)).await.unwrap();
    was_stuck
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_click_harms_nobody_else() {
    let all = stream::iter(BAD).map(|bad| tokio::spawn(try_out(bad)));
    let mut all = all.buffer_unordered(AT_ONCE);
    let mut stuck = 0;
    while let Some(was_stuck) = all.next().await {
        stuck += usize::from(was_stuck.unwrap());
    }
    assert_ne!(stuck, 0, "one of them has to take long");
}

/// These don't even get that far.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_file_never_goes_live() {
    let world = World::new();
    let good = "export default extension({ name: \"bad\", description: \"Bad.\", \
                renderers: { bad: (code) => text(code) }, tests: TESTS });";
    let with = |before: &str, tests: &str| {
        let good = good.replace("TESTS", tests);
        format!("import {{ extension, text }} from \"sepulkit\";\n{before}\n{good}")
    };
    for (source, expected) in [
        (with("while (true) {}", "{}"), "without a break"),
        (
            with(
                "const all: string[] = []; while (true) all.push('x'.repeat(1000) + all.length);",
                "{}",
            ),
            "more memory",
        ),
        (
            with(
                "export const all = new Array(4_294_967_295).reverse();",
                "{}",
            ),
            "without a break",
        ),
        (with("throw new Error('not today');", "{}"), "not today"),
        (
            with("await new Promise(() => {});", "{}"),
            "waits for something while it's loaded",
        ),
        (
            with("await fetch('https://example.com');", "{}"),
            "This only works in handlers",
        ),
        (
            with(
                "const load = new Function('name', 'return import(name)'); await load('sepulkit:live');",
                "{}",
            ),
            "can't make code while they run",
        ),
        (
            with("", "{ loops() { while (true) {} } }"),
            "without a break",
        ),
        (
            with("", "{ fails() { throw new Error('41') } }"),
            "The test \"fails\" failed: 41",
        ),
        (
            with("", "{ waits: () => new Promise<void>(() => {}) }"),
            "never comes to its end",
        ),
        ("export default 42;".to_owned(), "extension("),
        ("export const nothing = 1;".to_owned(), "default"),
        ("let".to_owned(), "bad.ts:1:"),
        ("\u{0}\u{1}\u{2}".to_owned(), "bad.ts:1:"),
        (format!("// {}", "x".repeat(600_000)), "more than 500 kB"),
    ] {
        let begun = Instant::now();
        let unfit = world.extensions.prepare(&source, "bad.ts").await;
        let problems = unfit.expect_err(expected).problems.join("\n");
        assert!(problems.contains(expected), "{expected}\n---\n{problems}");
        println!("{expected}: {:?}", begun.elapsed());
    }
    assert!(world.extensions.list().is_empty());
}
