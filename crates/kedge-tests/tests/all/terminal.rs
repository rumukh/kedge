//! `kedge` in a real terminal, with someone typing.

use std::{
    io::{Read, Write},
    num::NonZero,
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use kedge_tests::script::{Step, call, prompt, say};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::json;
use vt100::Parser;

use crate::{
    cli,
    copilot::Copilot,
    imports::{ONLY_WHEN_OPENED, new_log, write_a_lot},
    rig::{CLI, PATIENCE, Proxy, Rig, wait_until},
};

const UP: &str = "\x1b[A";
const CTRL_C: &str = "\x03";
const CTRL_D: &str = "\x04";

const ROWS: NonZero<u16> = NonZero::new(40).unwrap();
const COLUMNS: NonZero<u16> = NonZero::new(160).unwrap();

struct Terminal {
    screen: Arc<Mutex<Parser>>,
    /// Everything that has arrived, for when a test fails.
    raw: Arc<Mutex<String>>,
    keys: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Box<dyn Child + Send + Sync>,
    /// The program loses its terminal with this.
    _master: Box<dyn MasterPty + Send>,
}

impl Terminal {
    fn start(rig: &Rig, arguments: &[&str]) -> Self {
        Self::start_with(rig, arguments, &rig.place.pipe)
    }

    fn start_with(rig: &Rig, arguments: &[&str], pipe: &Path) -> Self {
        let size = PtySize {
            rows: ROWS.get(),
            cols: COLUMNS.get(),
            ..PtySize::default()
        };
        let pair = native_pty_system().openpty(size).unwrap();
        let mut command = CommandBuilder::new(CLI);
        command.args(arguments);
        command.cwd(rig.project());
        command.env("TERM", "xterm-256color");
        command.env_remove(kedge_link::AGENT_MARK);
        for (name, value) in rig.environment() {
            command.env(name, value);
        }
        command.env("KEDGE_PIPE", pipe);
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);

        let screen = Arc::new(Mutex::new(Parser::new(ROWS, COLUMNS, 1000)));
        let keys = Arc::new(Mutex::new(pair.master.take_writer().unwrap()));
        let raw = Arc::new(Mutex::new(String::new()));
        let mut output = pair.master.try_clone_reader().unwrap();
        thread::spawn({
            let (screen, keys, raw) = (screen.clone(), keys.clone(), raw.clone());
            move || {
                let mut buffer = [0; 4096];
                while let Ok(count @ 1..) = output.read(&mut buffer) {
                    let bytes = &buffer[..count];
                    let text = format!("{:?}\n", String::from_utf8_lossy(bytes));
                    raw.lock().unwrap().push_str(&text);
                    let mut screen = screen.lock().unwrap();
                    screen.process(bytes);
                    // Windows wants to know where the cursor is before it starts.
                    if bytes.windows(4).any(|it| it == b"\x1b[6n") {
                        let (row, column) = screen.screen().cursor_position();
                        let answer = format!("\x1b[{};{}R", row + 1, column + 1);
                        keys.lock().unwrap().write_all(answer.as_bytes()).unwrap();
                    }
                }
            }
        });
        Self {
            screen,
            raw,
            keys,
            child,
            _master: pair.master,
        }
    }

    fn press(&self, keys: &str) {
        let mut writer = self.keys.lock().unwrap();
        writer.write_all(keys.as_bytes()).unwrap();
        writer.flush().unwrap();
    }

    /// The lines that aren't empty.
    fn lines(&self) -> Vec<String> {
        let screen = self.screen.lock().unwrap();
        let text = screen.screen().contents();
        let lines = text.lines().map(|line| line.trim_end().to_owned());
        lines.filter(|line| !line.is_empty()).collect()
    }

    /// All lines from the start on, also those that aren't on the screen any more.
    fn everything(&self) -> Vec<String> {
        let mut parser = self.screen.lock().unwrap();
        let screen = parser.screen_mut();
        screen.set_scrollback(usize::MAX);
        let above = screen.scrollback();
        let mut lines = Vec::new();
        loop {
            let top = above - screen.scrollback();
            let rows = screen.rows(0, COLUMNS.get());
            let new = rows.skip(lines.len() - top);
            lines.extend(new.map(|line| line.trim_end().to_owned()));
            if screen.scrollback() == 0 {
                return lines;
            }
            screen.set_scrollback(above.saturating_sub(lines.len()));
        }
    }

    /// Waits until the last lines look like this. Only their starts count.
    fn ends_with(&self, expected: &[&str]) {
        let start = Instant::now();
        loop {
            let lines = self.lines();
            let last = &lines[lines.len().saturating_sub(expected.len())..];
            let mut pairs = last.iter().zip(expected);
            if last.len() == expected.len() && pairs.all(|(line, start)| line.starts_with(start)) {
                return;
            }
            assert!(
                start.elapsed() < PATIENCE,
                "expected {expected:#?} at the end of\n{}\n\n{}",
                lines.join("\n"),
                self.raw.lock().unwrap()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_for_end(&mut self) -> u32 {
        self.child.wait().unwrap().exit_code()
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        // Until then, Windows doesn't let anyone delete the folder that it's in.
        let _ = self.child.wait();
    }
}

#[test]
fn the_agent_speaks_while_the_user_writes() {
    let rig = Rig::new();
    let mut terminal = Terminal::start(&rig, &[]);
    terminal.ends_with(&[
        "New session in ",
        "You don't trust this folder yet",
        "/help shows what you can do.",
        ">",
    ]);

    // Each line comes in several pieces.
    let speak = |text: &str, command: &str, ms: u32| Step {
        say: text.into(),
        pieces: 5,
        pause: 50,
        ..call("run", json!({ "id": command, "ms": ms }))
    };
    let steps = [
        speak("One.\nTwo.\n", "a", 0),
        speak("Three.\nFour.\n", "b", 60_000),
    ];
    rig.hold("a");
    let prompt = prompt("Speak", &steps).replace('\n', "\\\r");
    terminal.press(&format!("{prompt}\r"));
    terminal.ends_with(&["One.", "Two.", "- Run a", ">"]);
    terminal.press("I'm still wri");
    terminal.ends_with(&["One.", "Two.", "- Run a", "> I'm still wri"]);
    rig.release("a");
    terminal.ends_with(&["Three.", "Four.", "- Run b", "> I'm still wri"]);
    terminal.press("ting");
    terminal.ends_with(&["Three.", "Four.", "- Run b", "> I'm still writing"]);

    // It steers the agent, and stays above what comes later.
    terminal.press("\r");
    terminal.ends_with(&[
        "> I'm still writing",
        "The agent gets this at its next step.",
        ">",
    ]);
    // The first Ctrl+C is for the agent, and the others for this program.
    wait_until("the command", || rig.ledger().contains_key("b"));
    terminal.press(CTRL_C);
    terminal.ends_with(&["- Run b was ended.", "Stopped.", ">"]);
    terminal.press("/waiting\r");
    terminal.ends_with(&["1. I'm still writing (steers)", ">"]);
    terminal.press("/remove 1\r");
    terminal.press(CTRL_C);
    terminal.ends_with(&["Press Ctrl+C again to leave.", ">"]);
    terminal.press(CTRL_C);
    assert_eq!(terminal.wait_for_end(), 0);
    assert_eq!(rig.ledger()["b"], (1, 0));

    // The next one knows what was written before.
    let mut terminal = Terminal::start(&rig, &["open", "last"]);
    terminal.ends_with(&["/help shows what you can do.", ">"]);
    terminal.press(UP);
    terminal.ends_with(&["> /remove 1"]);
    terminal.press(UP);
    terminal.ends_with(&["> /waiting"]);
    terminal.press(UP);
    terminal.ends_with(&["> I'm still writing"]);
    terminal.press("!\r");
    terminal.ends_with(&[
        "> I'm still writing!",
        "Deterministic echo: I'm still writing!",
        ">",
    ]);
    terminal.press(CTRL_D);
    assert_eq!(terminal.wait_for_end(), 0);
}

#[test]
fn what_is_different_is_shown_before_a_secret_is_used_in_another_way() {
    let rig = Rig::with_extensions();
    let source = |text: &str| {
        r#"
import { extension } from "kedge";
export default extension({
  name: "key",
  description: "Has a key.",
  needs: {
    network: { "api.example": "Asks" },
    secrets: { KEY: { server: "api.example", why: "Asks" } },
  },
  tools: { a: { description: "A.", run: () => "TEXT" } },
});
"#
        .replace("TEXT", text)
    };
    rig.file("key.ts", &source("one"));
    let mut add = rig.kedge(&["extension", "add", "key.ts", "--yes"]);
    assert!(add.output().unwrap().status.success());
    rig.file("key.ts", &source("two"));
    let mut terminal = Terminal::start(&rig, &["extension", "add", "key.ts"]);
    terminal.ends_with(&["There's already an extension key.", "Go on? y or n:"]);
    // Nobody can read as fast as this test.
    thread::sleep(Duration::from_secs(1));
    terminal.press("y\r");
    terminal.ends_with(&[
        "-  tools: { a: { description: \"A.\", run: () => \"one\" } },",
        "+  tools: { a: { description: \"A.\", run: () => \"two\" } },",
        " });",
        "The extension key wants to:",
        "- go on using the secret `KEY` for `api.example`.",
        "What's different from the version before:",
        "- Adds 1 line to its code and removes 1.",
        "So it could send every file",
        "Because it uses a secret, you're asked again",
        "This is version 2 (",
        "Go on? y or n:",
    ]);
    thread::sleep(Duration::from_secs(1));
    terminal.press("y\r");
    terminal.ends_with(&["Version 2 of key is live."]);
    assert_eq!(terminal.wait_for_end(), 0);
}

#[test]
fn a_single_command_asks_the_user_in_a_terminal() {
    let rig = Rig::new();
    let write = |name: &str| call("write", json!({ "path": name, "content": "new" }));
    let text = prompt(
        "Write",
        &[write("a.txt"), write("b.txt"), say("That's it.")],
    );
    let mut terminal = Terminal::start(&rig, &["new", &text]);
    terminal.ends_with(&[
        "? Write a.txt",
        "  path: a.txt",
        "  content: new",
        "  Needs",
        "  Allow it? y, or n and why:",
    ]);
    // Nobody can read as fast as this test, so it has to wait a moment.
    thread::sleep(Duration::from_secs(1));
    terminal.press("what?\r");
    terminal.ends_with(&["  Allow it?", "  Allow it?"]);
    terminal.press("y\r");
    terminal.ends_with(&[
        "  Approved: Write a.txt",
        "? Write b.txt",
        "  path: b.txt",
        "  content: new",
        "  Needs",
        "  Allow it? y, or n and why:",
    ]);
    // Somebody else may answer first.
    let mut other = rig.kedge(&["deny", "last"]);
    assert!(other.output().unwrap().status.success());
    terminal.ends_with(&[
        "Somebody else has answered.",
        "- Write b.txt wasn't",
        "That's it.",
    ]);
    assert_eq!(terminal.wait_for_end(), 0);
    let exists = |name| rig.project().join(name).exists();
    assert_eq!(["a.txt", "b.txt"].map(exists), [true, false]);
}

/// It would come at the same moment as the first words, but through another pipe. Whoever joins the
/// two could get it in the middle of a sentence.
#[test]
fn only_somebody_who_watches_learns_how_long_the_model_has_thought() {
    let rig = Rig::new();
    let session = cli::new_session(&rig);
    let thoughtful = Step {
        think: "Hm.".into(),
        say: "That's it.".into(),
        pause: 2_050,
        ..Step::default()
    };
    let text = prompt("Think", &[thoughtful]);
    let unwatched = cli::start(&mut rig.kedge(&["prompt", &session, &text]));

    let mut terminal = Terminal::start(&rig, &["new", &text]);
    terminal.ends_with(&["Thought for 2 s.", "That's it."]);
    assert_eq!(terminal.wait_for_end(), 0);
    let unwatched = cli::end(unwatched);
    assert_eq!((&*unwatched.out, &*unwatched.err), ("That's it.\n\n", ""));
}

#[test]
fn enter_never_stops_what_the_agent_says() {
    let rig = Rig::new();
    let mut terminal = Terminal::start(&rig, &[]);
    terminal.ends_with(&["/help shows what you can do.", ">"]);
    let said: Vec<String> = (1..=150).map(|number| format!("Line {number}.")).collect();
    let chatty = Step {
        say: format!("{}\n", said.join("\n")),
        pieces: 300,
        pause: 5,
        ..Step::default()
    };
    let prompt = prompt("Speak", &[chatty]).replace('\n', "\\\r");
    terminal.press(&format!("{prompt}\r"));
    let is_speaking = || terminal.lines().iter().any(|it| it.starts_with("Line "));
    wait_until("the first words", is_speaking);
    for _ in 0..80 {
        terminal.press("\r");
        thread::sleep(Duration::from_millis(7));
    }
    terminal.press("/wait\r/waiting\r");
    terminal.ends_with(&["> /waiting", "Nothing is waiting.", ">"]);
    let lines = terminal.everything().into_iter();
    let lines: Vec<String> = lines.filter(|line| line.starts_with("Line ")).collect();
    assert_eq!(lines, said);
    terminal.press("/quit\r");
    assert_eq!(terminal.wait_for_end(), 0);
}

/// The end of a large session is there at once, and nothing on the screen comes again with the rest.
#[test]
fn a_session_of_copilot_is_shown_before_all_of_it_is_there() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    let mut log = new_log(&copilot, &rig, 1);
    write_a_lot(&mut log);
    for name in ["One", "Two", "Three"] {
        log.prompt(name);
        log.reply(&format!("{name} is done."));
    }
    // It's missing, but nobody knows that yet.
    std::fs::write(log.folder.join("workspace.yaml"), "name: Old").unwrap();
    let mut terminal = Terminal::start(&rig, &["open", "Old"]);
    terminal.ends_with(&[
        "> Three",
        "Three is done.",
        "Importing this session from Copilot.",
        "/help shows what you can do.",
        ">",
    ]);
    // It waits until the agent has everything that came before.
    terminal.press("Go on\r");
    terminal.ends_with(&[
        "All of it is here now.",
        "! Its folder doesn't exist any more. /move chooses another one.",
        "> Go on",
        "From here on, the agent has other tools.",
        "Deterministic echo: Go on",
        ">",
    ]);
    let lines = terminal.everything();
    let count = |text: &str| lines.iter().filter(|line| *line == text).count();
    let shown = ["> One", "Two is done.", "> Three", "Three is done."].map(count);
    assert_eq!(shown, [1; 4], "{lines:#?}");
    terminal.press("/more\r");
    terminal.ends_with(&["Old answer 19", "Up to here, that was older.", ">"]);
    terminal.press("/quit\r");
    assert_eq!(terminal.wait_for_end(), 0);
}

#[test]
fn nobody_can_hide_what_they_want_to_do() {
    let rig = Rig::new();
    let path = "a\u{1b}[2K\u{1b}[1Gb\u{202e}.txt";
    let write = call("write", json!({ "path": path, "content": "new" }));
    let terminal = Terminal::start(&rig, &["new", &prompt("Write", &[write])]);
    terminal.ends_with(&[
        r"? Write a\u{1b}[2K\u{1b}[1Gb\u{202e}.txt",
        r"  path: a\u{1b}[2K\u{1b}[1Gb\u{202e}.txt",
        "  content: new",
        "  Needs",
        "  Allow it?",
    ]);
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_can_approve_what_isnt_on_the_screen_yet() {
    let rig = Rig::with_host();
    // Only the answer to `resourceRead` has this.
    let proxy = Proxy::holding(&rig, "\"encoding\":").await;
    let mut terminal = Terminal::start_with(&rig, &[], &proxy.place.pipe);
    terminal.ends_with(&["/help shows what you can do.", ">"]);
    let content: Vec<String> = (1..=500).map(|number| format!("Line {number}")).collect();
    let write = json!({ "path": "long.txt", "content": content.join("\n") });
    let prompt = prompt("Write", &[call("write", write)]).replace('\n', "\\\r");
    terminal.press(&format!("{prompt}\r"));
    proxy.caught().await;
    terminal.press("y\r");
    terminal.ends_with(&["! The agent has only just asked this", ">"]);

    proxy.release();
    terminal.ends_with(&["    Line 27", "  This isn't all of it.", "  Needs", ">"]);
    let is_written = || rig.project().join("long.txt").exists();
    assert!(!is_written());
    // Nobody can read as fast as this test, so it has to wait a moment.
    thread::sleep(Duration::from_secs(1));
    terminal.press("y\r");
    wait_until("the file", is_written);
    terminal.press("/quit\r");
    assert_eq!(terminal.wait_for_end(), 0);
}
