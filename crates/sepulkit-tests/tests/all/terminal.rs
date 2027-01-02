//! `sepulkit` in a real terminal, with someone typing.

use std::{
    io::Read,
    iter::zip,
    num::NonZero,
    path::Path,
    sync::{
        Arc, Mutex,
        mpsc::{Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use ahp_types::state::SessionStatus;
#[cfg(windows)]
use portable_pty::SlavePty;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use sepulkit_link::extensions::PLAIN_SECRETS;
use sepulkit_tests::script::{Step, call, prompt, say};
use serde_json::json;
use tokio::time::timeout;
use vt100::Parser;

use crate::{
    cli,
    copilot::Copilot,
    imports::{ONLY_WHEN_OPENED, new_log, write_a_lot},
    pair::{Pair, Weather},
    rig::{CLI, PATIENCE, Proxy, Rig},
};

const UP: &str = "\x1b[A";
const CTRL_C: &str = "\x03";
const CTRL_D: &str = "\x04";

/// Nobody is faster than this from one key to the next.
const KEY: Duration = Duration::from_millis(100);

/// By then, something would have happened.
const A_WHILE: Duration = Duration::from_millis(500);

/// Nobody can read as fast as these tests, and Sepulkit knows that.
const READING: Duration = Duration::from_secs(1);

const ROWS: NonZero<u16> = NonZero::new(40).unwrap();
const COLUMNS: NonZero<u16> = NonZero::new(160).unwrap();

struct Terminal {
    screen: Arc<Mutex<Parser>>,
    /// Everything that has arrived, for when a test fails.
    raw: Arc<Mutex<String>>,
    /// Pressing one never waits, but it only reaches the program when that reads the ones before.
    keys: Sender<String>,
    child: Box<dyn Child + Send + Sync>,
    /// The program loses its terminal with this.
    master: Box<dyn MasterPty + Send>,
    #[cfg(windows)]
    slave: Box<dyn SlavePty + Send>,
    /// What it did with keys before the program was there.
    before: String,
}

impl Terminal {
    fn start(rig: &Rig, arguments: &[&str]) -> Self {
        Self::start_with(rig, arguments, &rig.place.pipe)
    }

    fn start_with(rig: &Rig, arguments: &[&str], pipe: &Path) -> Self {
        let mut command = CommandBuilder::new(CLI);
        command.args(arguments);
        Self::run(rig, command, pipe)
    }

    fn run(rig: &Rig, mut command: CommandBuilder, pipe: &Path) -> Self {
        let size = PtySize {
            rows: ROWS.get(),
            cols: COLUMNS.get(),
            ..PtySize::default()
        };
        let pair = native_pty_system().openpty(size).unwrap();
        #[cfg(windows)]
        hear_ctrl_c();
        let before = mode(&*pair.master);
        command.cwd(rig.project());
        command.env("TERM", "xterm-256color");
        command.env_remove(sepulkit_link::AGENT_MARK);
        for (name, value) in rig.environment() {
            command.env(name, value);
        }
        command.env("SEPULKIT_PIPE", pipe);
        let child = pair.slave.spawn_command(command).unwrap();
        #[cfg(unix)]
        drop(pair.slave);

        let screen = Arc::new(Mutex::new(Parser::new(ROWS, COLUMNS, 1000)));
        let (keys, pressed) = channel::<String>();
        let mut input = pair.master.take_writer().unwrap();
        thread::spawn(move || {
            for keys in pressed {
                // The program may have ended.
                let _ = input
                    .write_all(keys.as_bytes())
                    .and_then(|()| input.flush());
            }
        });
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
                        let _ = keys.send(format!("\x1b[{};{}R", row + 1, column + 1));
                    }
                }
            }
        });
        Self {
            screen,
            raw,
            keys,
            child,
            master: pair.master,
            #[cfg(windows)]
            slave: pair.slave,
            before,
        }
    }

    /// All at once. On Windows, that's the same as pasting it.
    fn press(&self, keys: &str) {
        self.keys.send(keys.into()).unwrap();
    }

    /// Writes this and presses Enter, like a person. Returns when that has arrived.
    fn enter(&self, text: &str) {
        self.press(text);
        self.until(text, || self.shows(text));
        thread::sleep(KEY);
        let above = self.above();
        self.press("\r");
        self.until("another line", || self.above() != above);
    }

    /// Everything above the line with the cursor.
    fn above(&self) -> String {
        let screen = self.screen.lock().unwrap();
        let screen = screen.screen();
        screen.contents_between(0, 0, screen.cursor_position().0, 0)
    }

    /// Pastes this, and waits until it's there.
    fn paste(&self, text: &str) {
        self.paste_hidden(text);
        self.until("the pasted text", || self.shows(text));
    }

    /// What the terminal does when somebody pastes this.
    fn paste_hidden(&self, text: &str) {
        let keys = text.replace('\n', "\r");
        let has_marks = self.screen.lock().unwrap().screen().bracketed_paste();
        assert!(has_marks || cfg!(windows), "nobody asks for them");
        self.press(&match has_marks {
            true => format!("\x1b[200~{keys}\x1b[201~"),
            false => keys,
        });
    }

    /// Whether this is in front of the cursor. The terminal may have broken it anywhere.
    fn shows(&self, text: &str) -> bool {
        const MOST: usize = 40;
        let without_breaks = |text: &str| text.split_whitespace().collect::<String>();
        let text = without_breaks(text);
        let end = &text[text.ceil_char_boundary(text.len().saturating_sub(MOST))..];
        let screen = self.screen.lock().unwrap();
        let screen = screen.screen();
        let (row, column) = screen.cursor_position();
        without_breaks(&screen.contents_between(0, 0, row, column)).ends_with(end)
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
                // If the disk is slow, there's also how long a call has taken.
                lines.retain(|line| !line.contains(" is done after "));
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
            if start.elapsed() > PATIENCE {
                self.give_up(&format!("{expected:#?} at the end"));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits until these lines follow each other anywhere on the screen. Only their starts count.
    fn has(&self, expected: &[&str]) {
        self.until(&format!("{expected:#?}"), || {
            let lines = self.lines();
            let mut places = lines.windows(expected.len());
            places.any(|lines| zip(lines, expected).all(|(line, start)| line.starts_with(start)))
        });
    }

    /// Waits for something that isn't on the screen.
    fn until(&self, what: &str, mut look: impl FnMut() -> bool) {
        let start = Instant::now();
        while !look() {
            if start.elapsed() > PATIENCE {
                self.give_up(what);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Waits until the proxy has the message that it should hold back.
    async fn until_caught(&self, proxy: &Proxy) {
        if timeout(PATIENCE, proxy.caught()).await.is_err() {
            self.give_up("a message from the host");
        }
    }

    fn wait_for_end(&mut self) -> u32 {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                // The next program expects it as it was.
                let mode = mode(&*self.master);
                assert!(mode == self.before || mode == NO_MODE, "{mode}");
                return status.exit_code();
            }
            if start.elapsed() > PATIENCE {
                self.give_up("the end of the program");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Says what somebody has waited for in vain, and what's on the screen instead.
    fn give_up(&self, what: &str) -> ! {
        /// In bytes. More than that is only what was on the screen long ago.
        const RAW: usize = 20_000;
        let raw = self.raw.lock().unwrap();
        let end = &raw[raw.ceil_char_boundary(raw.len().saturating_sub(RAW))..];
        let screen = self.lines().join("\n");
        panic!("waited too long for {what}. The screen:\n{screen}\n\nAnd how it came:\n{end}")
    }
}

/// Git Bash makes everything that it starts ignore Ctrl+C, and that's inherited. So these tests would depend on who has
/// started them.
#[cfg(windows)]
#[allow(unsafe_code)]
fn hear_ctrl_c() {
    // SAFETY: Without a function, it only says whether this program ignores it.
    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) };
}

/// Windows has no such thing, and some systems don't say it any more after the end of the program.
const NO_MODE: &str = "None";

#[cfg(unix)]
fn mode(terminal: &dyn MasterPty) -> String {
    format!("{:?}", terminal.get_termios())
}

#[cfg(windows)]
fn mode(_: &dyn MasterPty) -> String {
    NO_MODE.into()
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        // Until then, Windows doesn't let anyone delete the folder that it's in.
        let _ = self.child.wait();
    }
}

fn nobody_works(rig: &Rig) -> bool {
    cli::json(rig, &["status"])["sessions"]["working"] == 0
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
    let prompt = prompt("Speak", &steps).replace('\n', "\\\n");
    prompt.lines().for_each(|line| terminal.enter(line));
    terminal.ends_with(&["One.", "Two.", "- Run a", ">"]);
    terminal.press("I'm still wri");
    terminal.ends_with(&["One.", "Two.", "- Run a", "> I'm still wri"]);
    rig.release("a");
    terminal.ends_with(&["Three.", "Four.", "- Run b", "> I'm still wri"]);
    terminal.press("ting");
    terminal.ends_with(&["Three.", "Four.", "- Run b", "> I'm still writing"]);

    // It steers the agent, and stays above what comes later.
    terminal.enter("");
    terminal.ends_with(&[
        "> I'm still writing",
        "The agent gets this before it starts anything else.",
        ">",
    ]);
    // The first Ctrl+C is for the agent, and the others for this program.
    terminal.until("the command", || rig.ledger().contains_key("b"));
    terminal.press(CTRL_C);
    terminal.ends_with(&["- Run b was ended.", "Stopped.", ">"]);
    terminal.enter("/waiting");
    terminal.ends_with(&["1. I'm still writing (steers)", ">"]);
    terminal.enter("/remove 1");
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
    terminal.enter("!");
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
import { extension } from "sepulkit";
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
    cli::fine(&rig, &["extension", "add", "key.ts", "--yes"]);
    rig.file("key.ts", &source("two"));
    let mut terminal = Terminal::start(&rig, &["extension", "add", "key.ts"]);
    terminal.ends_with(&[
        "-  tools: { a: { description: \"A.\", run: () => \"one\" } },",
        "+  tools: { a: { description: \"A.\", run: () => \"two\" } },",
        " });",
        "The extension key could send every file",
        "You're asked again for each new version.",
        "What it wants, and why its author says so:",
        "- go on using the secret `KEY` for `api.example`:",
        "What's different from the version before:",
        "- Adds 1 line to its code and removes 1",
        "Version 2 (",
        "Go on? y or n:",
    ]);
    thread::sleep(READING);
    terminal.enter("y");
    terminal.ends_with(&["Version 2 of key is live."]);
    assert_eq!(terminal.wait_for_end(), 0);

    // A pasted secret may bring a line break along.
    let mut terminal = Terminal::start(&rig, &["extension", "secret", "key", "KEY"]);
    let asks = "KEY for api.example (it isn't shown):";
    match cfg!(windows) {
        true => terminal.ends_with(&[asks]),
        false => terminal.ends_with(&[PLAIN_SECRETS, asks]),
    }
    terminal.paste_hidden("abc-123\n");
    terminal.until("the hidden secret", || {
        let lines = terminal.lines();
        lines.last().is_some_and(|line| line.ends_with(": *******"))
    });
    thread::sleep(A_WHILE);
    let needs_it = || cli::fine(&rig, &["extension"]).contains("It needs KEY.");
    assert!(needs_it());
    terminal.enter("");
    assert_eq!(terminal.wait_for_end(), 0);
    assert!(!needs_it());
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
    thread::sleep(READING);
    terminal.enter("what?");
    terminal.ends_with(&["  Allow it?", "  Allow it?"]);
    terminal.enter("y");
    terminal.ends_with(&[
        "  Approved: Write a.txt",
        "? Write b.txt",
        "  path: b.txt",
        "  content: new",
        "  Needs",
        "  Allow it? y, or n and why:",
    ]);
    // Another program is in this console, too, like the user's shell. It shows what they write as
    // long as nobody changes that.
    #[cfg(windows)]
    let mut other = {
        let other = ["findstr", "x"].map(Into::into);
        let other = CommandBuilder::from_argv(other.into());
        terminal.slave.spawn_command(other).unwrap()
    };
    // Somebody else may answer first.
    cli::fine(&rig, &["deny", "last"]);
    terminal.ends_with(&[
        "Somebody else has answered.",
        "- Write b.txt wasn't",
        "That's it.",
    ]);
    assert_eq!(terminal.wait_for_end(), 0);
    #[cfg(windows)]
    {
        terminal.until("the other program", || {
            terminal.press("?");
            terminal.shows("?")
        });
        other.kill().unwrap();
        other.wait().unwrap();
    }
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
    let unwatched = cli::start(&mut rig.sepulkit(&["prompt", &session, &text]));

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
    terminal.paste(&prompt("Speak", &[chatty]));
    terminal.enter("");
    let is_speaking = || terminal.lines().iter().any(|it| it.starts_with("Line "));
    terminal.until("the first words", is_speaking);
    const LINES: usize = 80;
    for _ in 0..LINES {
        terminal.press("\r");
        thread::sleep(Duration::from_millis(7));
    }
    let count = |text: &str| {
        let lines = terminal.everything().into_iter();
        lines.filter(|line| line == text).count()
    };
    terminal.until("an empty line for each Enter", || count(">") == LINES + 1);
    terminal.until("the last words", || count("Line 150.") == 1);
    terminal.enter("/wait");
    terminal.ends_with(&["> /wait", ">"]);
    // Somebody may hold it down.
    terminal.press("\r\r\r");
    terminal.ends_with(&["> /wait", ">", ">", ">", ">"]);
    terminal.enter("/waiting");
    terminal.ends_with(&["> /waiting", "Nothing is waiting.", ">"]);
    let lines = terminal.everything().into_iter();
    let lines: Vec<String> = lines.filter(|line| line.starts_with("Line ")).collect();
    assert_eq!(lines, said);
    terminal.enter("/quit");
    assert_eq!(terminal.wait_for_end(), 0);
}

/// While Sepulkit does something else, nobody edits a line. Then a terminal on Unix would drop what's
/// too long for a line, on macOS that's after 1,024 characters and on Linux after 4,096.
#[test]
fn whatever_is_typed_while_sepulkit_is_busy_comes_next() {
    let rig = Rig::new();
    let mut terminal = Terminal::start(&rig, &[]);
    terminal.ends_with(&["/help shows what you can do.", ">"]);
    rig.hold("a");
    terminal.paste(&prompt("Work", &[call("run", json!({ "id": "a" }))]));
    terminal.enter("");
    terminal.ends_with(&["- Run a", ">"]);
    terminal.enter("/wait");
    terminal.ends_with(&["> /wait"]);
    let mut expected = vec!["Nobody types that fast. ".repeat(400) + "The end."];
    terminal.press(&format!("{}\r", expected[0]));
    if cfg!(unix) {
        let marks_pastes = || terminal.screen.lock().unwrap().screen().bracketed_paste();
        terminal.until("marks around pasted text", marks_pastes);
        terminal.press("\x1b[200~A paste\rwith two lines\x1b[201~\r");
        expected.push("A paste".into());
    }
    thread::sleep(Duration::from_millis(300));
    rig.release("a");
    if cfg!(windows) {
        // There, nobody knows whether that was typed or pasted, so it waits for another Enter.
        terminal.until("the typed text", || terminal.shows(&expected[0]));
        terminal.enter("");
    }
    let prompts = || {
        let titles = rig.requests().into_iter().map(|it| it.title);
        titles.filter(|title| title != "Work").collect::<Vec<_>>()
    };
    terminal.until("all prompts", || prompts().len() >= expected.len());
    assert_eq!(prompts(), expected);
    terminal.enter("/quit");
    assert_eq!(terminal.wait_for_end(), 0);
}

/// On Windows, nobody else can see whether the user's line is over.
#[cfg(unix)]
#[test]
fn ctrl_c_works_while_sepulkit_is_busy() {
    let rig = Rig::new();
    let mut terminal = Terminal::start(&rig, &[]);
    terminal.ends_with(&["/help shows what you can do.", ">"]);
    rig.hold("a");
    terminal.paste(&prompt("Work", &[call("run", json!({ "id": "a" }))]));
    terminal.enter("");
    terminal.ends_with(&["- Run a", ">"]);
    terminal.enter("/wait");
    // While the user writes a line, Ctrl+C is a key like all others.
    let is_busy = || mode(&*terminal.master).contains("ISIG");
    terminal.until("the end of the line", is_busy);
    terminal.press(CTRL_C);
    terminal.ends_with(&["- Run a was ended.", "Stopped.", ">"]);
    terminal.enter("/quit");
    assert_eq!(terminal.wait_for_end(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_leaves_a_host_that_doesnt_answer() {
    let rig = Rig::with_host();
    let proxy = Proxy::holding(&rig, "Another title").await;
    let mut terminal = Terminal::start_with(&rig, &[], &proxy.place.pipe);
    terminal.ends_with(&["/help shows what you can do.", ">"]);
    let work = call("run", json!({ "id": "a", "ms": 60_000 }));
    terminal.paste(&prompt("Work", &[work]));
    terminal.enter("");
    terminal.ends_with(&["- Run a", ">"]);
    terminal.enter("/rename Another title");
    terminal.until_caught(&proxy).await;
    // The first one is for the agent. The host does hear that, but nobody hears the host.
    terminal.press(CTRL_C);
    terminal.until("the end of the turn", || nobody_works(&rig));
    terminal.press(CTRL_C);
    assert_eq!(terminal.wait_for_end(), 0);
    terminal.ends_with(&["The host doesn't answer, so the agent may go on."]);
}

/// It's about more than one device, and not all of them answer.
#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_shows_what_a_search_has_found_by_then() {
    let pair = Pair::new().await;
    let prompt = "Where is the pearl?";
    cli::fine(&pair.laptop, &["new", "--id", "mine", prompt]);
    pair.line.set(Weather::Gone);
    let mut terminal = Terminal::start(&pair.laptop, &["find", "--everywhere", "pearl"]);
    terminal.ends_with(&["Still waiting for server."]);
    terminal.press(CTRL_C);
    assert_eq!(terminal.wait_for_end(), 0);
    terminal.ends_with(&[
        "  sepulkit show mine --turn mine",
        "This is without server.",
    ]);
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_works_from_the_start() {
    let rig = Rig::with_host();
    // Nothing can be shown without this.
    let proxy = Proxy::holding(&rig, "\"turns\":").await;
    let mut terminal = Terminal::start_with(&rig, &[], &proxy.place.pipe);
    terminal.until_caught(&proxy).await;
    terminal.press(CTRL_C);
    assert_eq!(terminal.wait_for_end(), 130);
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
    terminal.has(&[
        "> Three",
        "Three is done.",
        "Importing this session from Copilot.",
        "/help shows what you can do.",
    ]);
    // It waits until the agent has everything that came before.
    terminal.enter("Go on");
    terminal.ends_with(&[
        "From here on, the agent has other tools.",
        "Deterministic echo: Go on",
        ">",
    ]);
    terminal.has(&[
        "All of it is here now.",
        "! Its folder doesn't exist any more. /move chooses another one.",
    ]);
    let lines = terminal.everything();
    let count = |text: &str| lines.iter().filter(|line| *line == text).count();
    let shown = ["> One", "Two is done.", "> Three", "Three is done."].map(count);
    assert_eq!(shown, [1; 4], "{lines:#?}");
    terminal.enter("/more");
    terminal.ends_with(&["Old answer 19", "Up to here, that was older.", ">"]);
    terminal.enter("/quit");
    assert_eq!(terminal.wait_for_end(), 0);
}

/// Each question comes only once, and nobody has to answer one before they work.
#[test]
fn a_new_user_is_asked_before_the_first_prompt() {
    let copilot = Copilot::new();
    let new_rig = |session| {
        let rig = Rig::of_new_user(copilot.home());
        new_log(&copilot, &rig, session).prompt("Hi");
        rig
    };
    let settings = |rig: &Rig| {
        let settings = cli::json(rig, &["settings"]);
        ["importAll", "keepCache"].map(|name| settings[name].as_str().unwrap().to_owned())
    };
    let import = [
        "  n  Only what I open (recommended)",
        "  y  Copy all",
        "  Or just write your prompt.",
        ">",
    ];
    let keep = [
        "  y  Keep them ready (recommended)",
        "  n  Don't keep them ready",
        "  Or just write your prompt.",
        ">",
    ];
    let done = "Done. /settings changes it later.";

    let rig = new_rig(1);
    let mut terminal = Terminal::start(&rig, &[]);
    terminal.has(&[
        "/help shows what you can do.",
        "Copy all sessions of Copilot?",
        "  It's in the list already, ",
    ]);
    terminal.ends_with(&import);
    thread::sleep(READING);
    terminal.enter("n");
    terminal.has(&[done, "Keep long conversations ready while you're away?"]);
    terminal.ends_with(&keep);
    thread::sleep(READING);
    terminal.enter("y");
    terminal.ends_with(&[done, ">"]);
    // From here on, that's a prompt.
    terminal.enter("y");
    terminal.ends_with(&["Deterministic echo: y", ">"]);
    terminal.enter("/quit");
    assert_eq!(terminal.wait_for_end(), 0);
    assert_eq!(settings(&rig), ["off", "on"]);

    let rig = new_rig(2);
    for (question, now) in [(import, ["asked", "open"]), (keep, ["asked", "asked"])] {
        let mut terminal = Terminal::start(&rig, &[]);
        terminal.ends_with(&question);
        terminal.enter("Hello");
        terminal.ends_with(&["Deterministic echo: Hello", ">"]);
        terminal.enter("/quit");
        assert_eq!(terminal.wait_for_end(), 0);
        assert_eq!(settings(&rig), now);
    }
    let mut terminal = Terminal::start(&rig, &[]);
    terminal.ends_with(&["/help shows what you can do.", ">"]);
    terminal.enter("Hello again");
    terminal.ends_with(&["Deterministic echo: Hello again", ">"]);
    let lines = terminal.everything();
    let is_asked = lines.iter().any(|line| line.contains("recommended"));
    assert!(!is_asked, "{lines:#?}");
    terminal.enter("/quit");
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
        "  ! Some of this has characters that are usually invisible.",
        "  path: a␛[2K␛[1Gb[U+202E].txt",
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
    terminal.paste(&prompt("Write", &[call("write", write)]));
    terminal.enter("");
    terminal.until_caught(&proxy).await;
    terminal.enter("y");
    terminal.ends_with(&["! The agent has only just asked this", ">"]);

    proxy.release();
    terminal.ends_with(&["    Line 27", "  This isn't all of it.", "  Needs", ">"]);
    let is_written = || rig.project().join("long.txt").exists();
    assert!(!is_written());
    thread::sleep(READING);
    terminal.enter("y");
    terminal.until("the file", is_written);
    terminal.enter("/quit");
    assert_eq!(terminal.wait_for_end(), 0);
}

/// Otherwise, a log of 50 lines would start 50 prompts, and a `y` would approve something.
#[test]
fn nothing_is_sent_or_approved_because_somebody_pastes_it() {
    let rig = Rig::new();
    let mut terminal = Terminal::start(&rig, &[]);
    terminal.ends_with(&["/help shows what you can do.", ">"]);
    let log: String = (1..=50).map(|line| format!("Line {line}\n")).collect();
    terminal.paste(&log);
    terminal.ends_with(&["Line 48", "Line 49", "Line 50"]);
    let end = "\n\tГотово: 100 € 🦀\n";
    terminal.paste(end);
    thread::sleep(A_WHILE);
    assert!(rig.requests().is_empty());
    terminal.enter("");
    terminal.ends_with(&["Line 50", "        Готово: 100 € 🦀", ">"]);
    let shown = cli::json(&rig, &["show", "last"]);
    assert_eq!(shown["turns"].as_array().unwrap().len(), 1);
    assert_eq!(shown["turns"][0]["message"]["text"], log + end);

    let write = call("write", json!({ "path": "a.txt", "content": "new" }));
    terminal.paste(&prompt("Write", &[write]));
    terminal.enter("");
    terminal.ends_with(&["  content: new", "  Needs", ">"]);
    let is_written = || rig.project().join("a.txt").exists();
    thread::sleep(READING);
    terminal.paste("y\n");
    thread::sleep(A_WHILE);
    assert!(!is_written());
    terminal.enter("");
    terminal.until("the file", is_written);
    terminal.enter("/quit");
    assert_eq!(terminal.wait_for_end(), 0);
}

#[test]
fn a_single_command_doesnt_take_a_pasted_yes() {
    let rig = Rig::new();
    let write = call("write", json!({ "path": "a.txt", "content": "new" }));
    let mut terminal = Terminal::start(&rig, &["new", &prompt("Write", &[write])]);
    terminal.ends_with(&["  Allow it? y, or n and why:"]);
    let is_written = || rig.project().join("a.txt").exists();
    thread::sleep(READING);
    terminal.paste("y\n");
    terminal.ends_with(&["  Allow it? y, or n and why: y"]);
    thread::sleep(A_WHILE);
    assert!(!is_written());
    terminal.enter("");
    terminal.ends_with(&["  Approved: Write a.txt", "Done."]);
    assert_eq!(terminal.wait_for_end(), 0);
    assert!(is_written());
}

/// Whoever keeps a conversation in a file still writes in a terminal.
#[test]
fn pasted_text_also_waits_for_enter_if_the_output_goes_into_a_file() {
    let rig = Rig::new();
    let mut command = if cfg!(windows) {
        rig.file("run.cmd", &format!("@\"{CLI}\" > out.txt"));
        CommandBuilder::from_argv(["cmd", "/d", "/c", "run.cmd"].map(Into::into).into())
    } else {
        let script = "\"$0\" > out.txt";
        CommandBuilder::from_argv(["sh", "-c", script, CLI].map(Into::into).into())
    };
    command.env("TERM", "xterm-256color");
    let mut terminal = Terminal::run(&rig, command, &rig.place.pipe);
    if cfg!(unix) {
        let has_marks = || terminal.screen.lock().unwrap().screen().bracketed_paste();
        terminal.until("marks around pasted text", has_marks);
    }
    terminal.paste("One\nTwo\n");
    thread::sleep(A_WHILE);
    assert!(rig.requests().is_empty());
    terminal.enter("");
    terminal.until("the prompt", || !rig.requests().is_empty());
    terminal.press(CTRL_D);
    assert_eq!(terminal.wait_for_end(), 0);
    assert_eq!(rig.requests().len(), 1);
    let output = std::fs::read_to_string(rig.project().join("out.txt")).unwrap();
    let reply = "\nDeterministic echo: One\nTwo\n";
    assert!(output.contains(reply), "{output:?}");
    assert!(!output.contains('\x1b'), "{output:?}");
}

/// Otherwise, their phone would tell them what they already see.
#[test]
fn whoever_is_there_has_seen_the_end_of_a_turn() {
    let rig = Rig::new();
    let mut terminal = Terminal::start(&rig, &[]);
    terminal.ends_with(&["/help shows what you can do.", ">"]);
    let is_read = || {
        let status = cli::json(&rig, &["list"])[0]["status"].as_u64().unwrap();
        SessionStatus(status as u32).contains(SessionStatus::IsRead)
    };
    terminal.enter("Hello");
    terminal.ends_with(&["Deterministic echo: Hello", ">"]);
    terminal.until("the host to hear of it", is_read);
    terminal.press(CTRL_D);
    assert_eq!(terminal.wait_for_end(), 0);

    // Nobody knows who has seen what a script did.
    cli::fine(&rig, &["prompt", "last", "Again"]);
    assert!(!is_read());

    // Whoever opens the session sees it, and may leave at once.
    let mut terminal = Terminal::start(&rig, &["open", "last"]);
    terminal.ends_with(&[
        "Deterministic echo: Again",
        "/help shows what you can do.",
        ">",
    ]);
    terminal.press(CTRL_D);
    assert_eq!(terminal.wait_for_end(), 0);
    assert!(is_read());
}

#[test]
fn ctrl_c_works_at_a_question() {
    let rig = Rig::new();
    let write = call("write", json!({ "path": "a.txt", "content": "new" }));
    let mut terminal = Terminal::start(&rig, &["new", &prompt("Write", &[write])]);
    terminal.ends_with(&["  Allow it? y, or n and why:"]);
    terminal.press(CTRL_C);
    terminal.ends_with(&["If the agent is working, it goes on."]);
    assert_eq!(terminal.wait_for_end(), 130);
}

/// If it changed something in the terminal, the system would stop it there.
#[cfg(unix)]
#[test]
fn a_command_goes_on_in_the_background_after_a_question() {
    let rig = Rig::new();
    rig.hold("a");
    let write = call("write", json!({ "path": "a.txt", "content": "new" }));
    let run = call("run", json!({ "id": "a" }));
    let shell = ["bash", "--norc", "--noprofile", "-i"].map(Into::into);
    let mut shell = CommandBuilder::from_argv(shell.into());
    shell.env("PS1", "$ ");
    shell.env("PROMPT", prompt("Work", &[write, run]));
    let mut terminal = Terminal::run(&rig, shell, &rig.place.pipe);
    terminal.ends_with(&["$"]);
    terminal.enter(&format!("{CLI} new \"$PROMPT\""));
    terminal.ends_with(&["  Allow it? y, or n and why:"]);
    thread::sleep(READING);
    terminal.enter("y");
    terminal.ends_with(&["  Approved: Write a.txt", "- Run a"]);
    terminal.press("\x1a");
    terminal.ends_with(&["[1]+  Stopped", "$"]);
    terminal.enter("bg");
    rig.release("a");
    terminal.until("the agent's last words", || terminal.shows("Done."));
    terminal.enter("wait %1; echo \"It ended with $?.\"");
    terminal.ends_with(&["It ended with 0.", "$"]);
    terminal.enter("exit");
    assert_eq!(terminal.wait_for_end(), 0);
}

/// Only the finger that's still on the key tells somebody who's fast from a clipboard.
#[cfg(windows)]
#[test]
fn nobody_is_too_fast_for_enter() {
    let rig = Rig::new();
    let mut terminal = Terminal::start(&rig, &[]);
    terminal.ends_with(&["/help shows what you can do.", ">"]);
    let key = |code: u8, key: char, is_down: u8| {
        format!("\x1b[{code};0;{};{is_down};0;1_", u32::from(key))
    };
    let keys = [(b'H', 'h'), (b'I', 'i'), (13, '\r')];
    let [h, i, enter] = keys.map(|(code, letter)| key(code, letter, 1));
    terminal.press(&h);
    terminal.until("the first letter", || terminal.shows(">h"));
    terminal.press(&i);
    terminal.until("the second letter", || terminal.shows(">hi"));
    terminal.press(&enter);
    terminal.ends_with(&["Deterministic echo: hi", ">"]);
    let released: String = keys.map(|(code, letter)| key(code, letter, 0)).concat();
    terminal.press(&released);
    terminal.press(CTRL_D);
    assert_eq!(terminal.wait_for_end(), 0);
}
