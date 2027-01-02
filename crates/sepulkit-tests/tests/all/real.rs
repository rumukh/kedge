//! Everything is real except GitHub: the command line, the host, the loop, the storage, the
//! tools and what speaks to the models. A small server plays the model, and does what the
//! script in the prompt says.

use std::{
    env,
    ffi::OsString,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use sepulkit_link::names::id_of;
use sepulkit_tests::{
    Flavour,
    hosts::Hosts,
    script::{Step, call, prompt, say},
};
use serde_json::{Value, json};

use crate::{
    rig::{CLI, PATIENCE, Rig, Talk, output_within, wait_until},
    versions::Code,
};

const REAL_HOST: &str = env!("CARGO_BIN_EXE_sepulkit-test-real-host");
const RUNTIME: &str = env!("CARGO_BIN_EXE_sepulkit-test-runtime");

const EVENTS: &str = "text/event-stream";
const PAGE: &str = "<nav>Menu</nav><h1>News</h1><p>There's a <b>clock</b> now.";

/// The bodies of all requests to the model.
type Requests = Arc<Mutex<Vec<Value>>>;

/// Speaks the API that Copilot has for Gemini, because that's the simplest. It also has GitHub's search
/// of the web, and the page that this finds.
fn start_model() -> (String, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let requests = Requests::default();
    let seen = requests.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let seen = seen.clone();
            thread::spawn(move || serve(stream.unwrap(), &seen));
        }
    });
    (address, requests)
}

/// What Copilot takes for Gemini, in bytes.
const LARGEST: usize = 5 << 20;

fn serve(stream: TcpStream, seen: &Requests) {
    let mut stream = BufReader::new(stream);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        if stream.read_line(&mut head).unwrap() == 0 {
            return;
        }
    }
    let head = head.to_lowercase();
    let length = head
        .lines()
        .find_map(|it| it.strip_prefix("content-length: "));
    let length = length.map_or(0, |length| length.parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).unwrap();
    let mut stream = stream.into_inner();
    if head.starts_with("get /news ") {
        return answer(&mut stream, "text/html", PAGE);
    }
    if length > LARGEST {
        seen.lock().unwrap().push("too large".into());
        let refusal = "HTTP/1.1 413 Request Entity Too Large\r\nconnection: close\r\n\r\n";
        return stream.write_all(refusal.as_bytes()).unwrap();
    }
    let body: Value = serde_json::from_slice(&body).unwrap();
    if body["method"] == "tools/call" {
        let page = json!({
            "title": "News",
            "url": format!("http://{}/news", stream.local_addr().unwrap()),
            "snippets": [body["params"]["arguments"]["query"]],
            "last_updated_date": "2026-12-30T00:00:00",
        });
        let found = json!({ "search_result_groups": [{ "items": [page] }] });
        let result = json!({ "content": [{ "type": "text", "text": found.to_string() }] });
        let message = json!({ "jsonrpc": "2.0", "id": body["id"], "result": result });
        return answer(&mut stream, EVENTS, &format!("data: {message}\n\n"));
    }
    seen.lock().unwrap().push(body.clone());
    let step = next_step(&body);
    thread::sleep(Duration::from_millis(step.pause));
    while step
        .held
        .as_ref()
        .is_some_and(|file| !Path::new(file).exists())
    {
        thread::sleep(Duration::from_millis(20));
    }
    let size = tokens(&body.to_string());
    let mut events = Vec::new();
    if !step.say.is_empty() {
        events.push(json!({ "delta": { "role": "assistant", "content": step.say } }));
    }
    for (index, call) in step.calls.iter().enumerate() {
        let id = format!("call_{}_{index}", seen.lock().unwrap().len());
        let function = json!({ "name": call.tool, "arguments": call.arguments.to_string() });
        let call = json!({ "id": id, "index": index, "type": "function", "function": function });
        events.push(json!({ "delta": { "role": "assistant", "tool_calls": [call] } }));
    }
    let reason = if step.calls.is_empty() {
        "stop"
    } else {
        "tool_calls"
    };
    events.push(json!({ "delta": {}, "finish_reason": reason }));
    let mut said = String::new();
    for mut choice in events {
        choice["index"] = 0.into();
        let usage =
            json!({ "prompt_tokens": size, "completion_tokens": 10, "total_tokens": size + 10 });
        let event =
            json!({ "id": "1", "model": "gemini-fake", "choices": [choice], "usage": usage });
        said += &format!("data: {event}\n\n");
    }
    said += "data: [DONE]\n\n";
    answer(&mut stream, EVENTS, &said);
}

/// Roughly what a real one would count. For that, all images are the same size.
fn tokens(body: &str) -> usize {
    let mut pieces = body.split(IMAGE);
    let text = pieces.next().unwrap().len();
    let images = pieces.map(|rest| rest.len() - rest.find('"').unwrap());
    images.fold(text / 3, |sum, text| sum + 1_090 + text / 3)
}

/// Comes before each one in a request.
const IMAGE: &str = "data:image/jpeg;base64,";

fn answer(stream: &mut TcpStream, kind: &str, text: &str) {
    let head = format!("HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\nconnection: close\r\n\r\n");
    stream.write_all((head + text).as_bytes()).unwrap();
}

/// What's in a message of a request.
fn text(message: &Value) -> String {
    match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().filter_map(|it| it["text"].as_str()).collect(),
        _ => String::new(),
    }
}

/// The step of the last prompt's script that's next.
fn next_step(request: &Value) -> Step {
    let messages = request["messages"].as_array().unwrap();
    let is_prompt = |it: &Value| it["role"] == "user" && !text(it).starts_with("<note");
    let at = messages.iter().rposition(is_prompt).unwrap();
    let replies = messages[at..].iter().filter(|it| it["role"] == "assistant");
    // A shell on Windows may have made other line ends of them.
    let prompt = text(&messages[at]).replace("\r\n", "\n");
    let script = prompt.split_once("```script\n").unwrap().1;
    let script = script.split_once("\n```").unwrap().0;
    // A very long one is in a file, because nobody passes on such a prompt as it is.
    let script = match script.strip_prefix('@') {
        Some(file) => fs::read_to_string(file).unwrap(),
        None => script.into(),
    };
    let steps: Vec<Step> = serde_json::from_str(&script).unwrap();
    let mut step = steps[replies.count()].clone();
    for call in &mut step.calls {
        if let Some(command) = call.arguments["command"].as_str()
            && command.contains(AS_IT_SAYS)
        {
            let all = messages.iter().map(text).collect::<String>();
            let (_, rest) = all.split_once("To see it").unwrap();
            let rest = &rest[rest.find("sepulkit").unwrap()..];
            let found = rest.split(['`', ']']).next().unwrap();
            call.arguments["command"] = command.replace(AS_IT_SAYS, found).into();
        }
        if call.arguments["path"] == AS_IT_SAYS {
            let results = messages.iter().filter(|it| it["role"] == "tool");
            let printed = results.map(text).next_back().unwrap();
            call.arguments["path"] = printed.lines().next().unwrap().trim_end().into();
        }
    }
    step
}

/// In a command, this stands for the one that the conversation names where something was cleared. As a
/// path, it's the one that the last command has printed. Only the model can see either.
const AS_IT_SAYS: &str = "AS-IT-SAYS";

/// Puts a runtime into its own folder, together with what it should say. `most` is how many tokens the
/// model takes.
fn runtime(folder: &Path, url: &str, most: u32) -> PathBuf {
    let limits = json!({
        "max_context_window_tokens": most + 20_000,
        "max_output_tokens": 20_000,
        "max_prompt_tokens": most,
    });
    let model = json!({
        "id": "gemini-fake",
        "name": "Fake Gemini",
        "capabilities": {
            "limits": limits,
            "supports": {
                "streaming": true, "toolCalls": true, "parallel_tool_calls": true, "vision": true,
            },
        },
        "policy": { "state": "enabled" },
        "vendor": "Sepulkit's tests",
    });
    let scenario = json!({
        "protocol": 4,
        "models": { "models": [model] },
        "url": url,
        "tokens": ["gho_madeup"],
        "copilot_cli": null,
        "github_cli": "octocat",
        "offline": false,
        "revoked": false,
        "network_fails": false,
        "keyring": "Works",
        "sign_in": [],
        "dies_at": null,
        "hangs_at": null,
    });
    fs::create_dir(folder).unwrap();
    fs::write(folder.join("scenario.json"), scenario.to_string()).unwrap();
    let program = folder.join(Path::new(RUNTIME).file_name().unwrap());
    fs::copy(RUNTIME, &program).unwrap();
    program
}

pub struct Real {
    pub rig: Rig,
    runtime: PathBuf,
    requests: Requests,
    /// More of them for hosts, and so for the commands of agents.
    variables: Vec<(&'static str, OsString)>,
}

impl Real {
    pub fn new() -> Self {
        Self::with(Rig::new(), vec![("SEPULKIT_HOST", REAL_HOST.into())])
    }

    fn with(rig: Rig, variables: Vec<(&'static str, OsString)>) -> Self {
        Self::with_model(rig, variables, 180_000)
    }

    fn with_model(rig: Rig, variables: Vec<(&'static str, OsString)>, most: u32) -> Self {
        let (url, requests) = start_model();
        let runtime = runtime(&rig.project().with_file_name("runtime"), &url, most);
        Self {
            rig,
            runtime,
            requests,
            variables,
        }
    }

    /// For users, `sepulkit` is next to the host, so agents find it. Cargo doesn't put it there.
    pub fn and_sepulkit(mut self) -> Self {
        let folder = self.rig.project().with_file_name("bin");
        fs::create_dir(&folder).unwrap();
        let program = format!("sepulkit{}", env::consts::EXE_SUFFIX);
        fs::copy(CLI, folder.join(program)).unwrap();
        let path = env::var_os("PATH").unwrap_or_default();
        let folders = [folder].into_iter().chain(env::split_paths(&path));
        let path = env::join_paths(folders).unwrap();
        self.variables.push(("PATH", path));
        self
    }

    fn user_folder(&self) -> PathBuf {
        self.rig.project().with_file_name("copilot")
    }

    fn run(&self, arguments: &[&str]) -> Result<Output, &'static str> {
        output_within(PATIENCE, self.command(arguments).spawn().unwrap())
    }

    pub fn command(&self, arguments: &[&str]) -> Command {
        let mut command = self.rig.sepulkit(arguments);
        command
            .envs(self.variables.iter().cloned())
            .env("SEPULKIT_COPILOT_RUNTIME", &self.runtime)
            // Not the instructions of whoever runs the tests.
            .env("COPILOT_HOME", self.user_folder())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// Returns the exit code, the output and everything else that was shown.
    pub fn sepulkit(&self, arguments: &[&str]) -> (i32, String, String) {
        let output = self.run(arguments);
        let output = output.unwrap_or_else(|problem| {
            panic!("{arguments:?}: {problem}\n{}", self.rig.log());
        });
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        let code = output.status.code().unwrap_or(-1);
        (code, text(&output.stdout), text(&output.stderr))
    }

    pub fn fine(&self, arguments: &[&str]) -> String {
        let (code, out, err) = self.sepulkit(arguments);
        assert_eq!(code, 0, "{arguments:?}: {out}{err}\n{}", self.rig.log());
        out
    }

    /// Kills it without a warning.
    pub fn kill_host(&self) {
        let folder = &self.rig.place.folder;
        let killed = Hosts::default().kill_all(folder, REAL_HOST.as_ref());
        assert_eq!(killed, 1);
    }

    /// What the calls have returned that are in the last request.
    pub fn results(&self) -> Vec<String> {
        let requests = self.requests.lock().unwrap().clone();
        let messages = requests.last().unwrap()["messages"].as_array().unwrap();
        let results = messages.iter().filter(|it| it["role"] == "tool");
        let results = results.map(|it| match &it["content"] {
            Value::String(text) => text.replace("\r\n", "\n"),
            parts => parts[0]["text"].as_str().unwrap().to_owned(),
        });
        results.collect()
    }

    /// The notes from Sepulkit that are in the last request, without what all of them say.
    pub fn notes(&self) -> Vec<String> {
        let requests = self.requests.lock().unwrap().clone();
        let messages = requests.last().unwrap()["messages"].as_array().unwrap();
        let said = messages.iter().filter(|it| it["role"] == "user").map(text);
        let notes = said.filter_map(|said| {
            let said = said.strip_prefix("<note from=\"Sepulkit\">\n")?;
            let (_, note) = said.strip_suffix("\n</note>")?.split_once("\n\n")?;
            Some(note.to_owned())
        });
        notes.collect()
    }
}

impl Drop for Real {
    fn drop(&mut self) {
        let _ = self.run(&["stop-host"]);
    }
}

#[test]
fn an_agent_changes_files_with_the_real_tools() {
    let real = Real::new();
    let file = real.rig.project().join("greeting.txt");
    // The agent's commands know that they are.
    let show = match cfg!(windows) {
        true => "Get-Content greeting.txt; \"mark $env:SEPULKIT_AGENT\"",
        false => "cat greeting.txt; echo mark $SEPULKIT_AGENT",
    };
    let steps = [
        call(
            "write",
            json!({ "path": "greeting.txt", "content": "Hello\n" }),
        ),
        call(
            "edit",
            json!({ "changes": [
                { "path": "greeting.txt", "old_text": "Hello", "new_text": "Ahoi" },
                { "path": "greeting.txt", "old_text": "oi", "new_text": "oy" },
            ] }),
        ),
        call("shell", json!({ "command": show })),
        say("It says Ahoy."),
    ];
    // Nobody trusts this folder yet, so the user has to agree to everything.
    let text = prompt("Greet", &steps);
    let (code, _, asked) = real.sepulkit(&["new", "--id", "greet", &text]);
    assert_eq!(code, 3, "{asked}");
    assert!(!file.exists());
    assert_eq!(
        real.fine(&["new", "--id", "greet", "--yes", &text]),
        "It says Ahoy.\n\n"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "Ahoy\n");
    let output = real.fine(&["output", "greet"]);
    assert!(output.contains("Ahoy\nmark 1"), "{output}");

    // The model got what the command has printed.
    let requests = real.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 4);
    let result = requests[3]["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(result["role"], "tool");
    assert!(result["content"].to_string().contains("Ahoy"), "{result}");
    // As long as nobody wants locks, it doesn't hear of them.
    let mut tools = requests[0]["tools"].as_array().unwrap().iter();
    let shell = tools.find(|it| it["function"]["name"] == "shell").unwrap();
    let parameters = &shell["function"]["parameters"]["properties"];
    assert!(parameters.get("command").is_some() && parameters.get("outside").is_none());

    let status = || real.fine(&["status"]);
    wait_until("the account", || {
        status().contains("signed in as octocat through the GitHub CLI")
    });
}

/// A host can die while it changes several files. The next one may be another version, and it has to understand what
/// the last one has written down.
#[test]
fn half_a_change_is_finished_before_an_agent_looks() {
    let real = Real::new();
    real.fine(&["trust"]);
    real.fine(&["stop-host"]);
    let files = ["a", "b"].map(|name| real.rig.project().join(name));
    let moves = files.iter().map(|file| {
        fs::write(file, "old").unwrap();
        let look = fs::metadata(file).unwrap();
        let before = json!({ "length": look.len(), "modified": look.modified().unwrap() });
        json!({ "draft": file.with_extension("draft"), "file": file, "before": before })
    });
    let plan = json!({ "moves": moves.collect::<Vec<_>>(), "unneeded": [] });
    // The first one is in its place already.
    fs::write(&files[0], "new").unwrap();
    fs::write(files[1].with_extension("draft"), "new").unwrap();
    let plans = real.rig.place.folder.join("changes");
    fs::create_dir_all(&plans).unwrap();
    fs::write(plans.join("1-0.json"), plan.to_string()).unwrap();

    let steps = [
        call("read", json!({ "path": "a" })),
        call("read", json!({ "path": "b" })),
        say("Both are new."),
    ];
    real.fine(&["new", "--id", "after", &prompt("Look", &steps)]);
    assert_eq!(real.results(), ["new", "new"]);
    assert_eq!(fs::read_dir(&plans).unwrap().count(), 0);
    assert!(!files[1].with_extension("draft").exists());
}

#[test]
fn trust_doesnt_cover_what_cant_be_undone() {
    let real = Real::new();
    let rules = real.rig.project().join("AGENTS.md");
    fs::write(rules, "Never use tabs.").unwrap();
    real.fine(&["trust"]);
    let steps = [
        call("write", json!({ "path": "a.txt", "content": "a" })),
        call("shell", json!({ "command": "git push --force" })),
        say("Then not."),
    ];
    let (code, _, asked) = real.sepulkit(&["new", "--id", "push", &prompt("Push", &steps)]);
    assert_eq!(code, 3, "{asked}");
    assert!(asked.contains("git push --force"), "{asked}");
    assert!(real.rig.project().join("a.txt").exists());
    real.fine(&["deny", "push", "Never", "do", "that"]);
    real.fine(&["wait", "push"]);
    let requests = real.requests.lock().unwrap().clone();
    let first = requests[0]["messages"][0].to_string();
    assert!(first.contains("Never use tabs."), "{first}");
    let last = requests.last().unwrap().to_string();
    assert!(last.contains("Never do that"), "{last}");
}

/// Neither with a yes from somebody who hasn't looked, nor with a script, nor where everything is
/// allowed already.
#[test]
fn an_agent_cant_allow_everything_by_itself() {
    let real = Real::new().and_sepulkit();
    real.fine(&["trust"]);
    let all = "sepulkit allow-all on";
    let run = |command: &str| {
        let shell = call("shell", json!({ "command": command }));
        prompt("Allow it", &[shell, say("Then not.")])
    };
    let is_refused = || {
        let results = real.results();
        assert!(results[0].contains("An agent can't do this"), "{results:?}");
    };

    let direct = run(all);
    let (code, _, asked) = real.sepulkit(&["new", "--id", "direct", &direct]);
    assert_eq!(code, 3, "{asked}");
    assert!(asked.contains("allow-all on"), "{asked}");
    real.fine(&["new", "--id", "direct", "--yes", &direct]);
    is_refused();

    let (script, start) = match cfg!(windows) {
        true => ("all.cmd", ".\\all.cmd"),
        false => ("all.sh", "sh all.sh"),
    };
    real.rig.file(script, all);
    real.fine(&["new", "--allow-all", &run(start)]);
    is_refused();
    let last = real.requests.lock().unwrap().last().unwrap().to_string();
    assert!(last.contains("nobody is asked before your calls"), "{last}");
    assert!(real.fine(&["allow-all"]).starts_with("The agents ask you"));
}

/// The user sees why, and the agent goes on after their answer.
#[test]
fn a_command_that_nobody_can_check_is_a_question() {
    let real = Real::new();
    real.fine(&["trust"]);
    let nested = format!("echo {}a{}", "$(echo ".repeat(40), ")".repeat(40));
    let steps = [
        call("shell", json!({ "command": nested })),
        say("Then not."),
    ];
    let (code, _, asked) = real.sepulkit(&["new", "--id", "nested", &prompt("Run it", &steps)]);
    assert_eq!(code, 3, "{asked}");
    assert!(asked.contains("too long for Sepulkit to check"), "{asked}");
    real.fine(&["deny", "nested", "Not", "like", "that"]);
    real.fine(&["wait", "nested"]);
    let requests = real.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    let last = requests[1].to_string();
    assert!(last.contains("Not like that"), "{last}");
}

/// If nobody is there to answer, a question about that would only cost time. But what others have made
/// for themselves is none of its business.
#[test]
fn an_agent_cleans_up_after_itself() {
    let real = Real::new();
    real.fine(&["trust"]);
    real.fine(&["new", "--id", "clean", &prompt("Hello", &[say("Hi.")])]);
    let sepulkit = &real.rig.place.folder;
    let sessions = fs::read_dir(sepulkit.join("sessions")).unwrap();
    let mut sessions = sessions.map(|entry| entry.unwrap().path());
    let session = sessions.find(|file| file.extension().is_some_and(|end| end == "db"));
    let session = session.unwrap().file_stem().unwrap().to_owned();
    let [own, others] = [session.to_str().unwrap(), "another-session"].map(|name| {
        let folder = sepulkit.join("scratch").join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("notes.txt"), "").unwrap();
        folder.join("notes.txt")
    });
    let delete = |file: &Path| {
        let command = format!("rm '{}'", file.display());
        let steps = [call("shell", json!({ "command": command })), say("Done.")];
        prompt("Delete it", &steps)
    };
    real.fine(&["prompt", "clean", &delete(&own)]);
    assert!(!own.exists());
    let (code, _, asked) = real.sepulkit(&["prompt", "clean", &delete(&others)]);
    assert_eq!(code, 3, "{asked}");
    assert!(others.exists());
}

/// Nobody has to say that. The commands of an agent know for which run they are, and where the user has asked for
/// what they do.
#[test]
fn what_an_agent_of_an_automation_gives_to_another_one_is_the_same_run() {
    let real = Real::new().and_sepulkit();
    real.fine(&["trust"]);
    let other = prompt("Look at it", &[say("It's fine.")]);
    real.rig.file("other.txt", &other);
    let ask = "cat other.txt | sepulkit new --id other -";
    let steps = [call("shell", json!({ "command": ask })), say("It's fine.")];
    let steps = prompt("Check it", &steps);
    let daily = "every day at 9:00";
    real.fine(&["automation", "add", "Check", "--when", daily, &steps]);
    real.fine(&["automation", "run", "Check"]);

    let session = |name: &str| -> Value {
        serde_json::from_str(&real.fine(&["show", name, "--json"])).unwrap()
    };
    let run = session("last");
    let turn = &run["turns"][0];
    let about = session("other")["turns"][0]["message"]["_meta"]["sepulkit"].take();
    assert_eq!(turn["message"]["origin"]["kind"], "automation", "{turn}");
    let (work, asked_in) = (&turn["id"], &run["session"]);
    let expected = json!({ "sender": "Check", "work": work, "askedIn": asked_in });
    assert_eq!(about, expected);
    // What the user asks an agent to do has nothing to do with it.
    let ask = "cat other.txt | sepulkit new --id third -";
    let steps = [call("shell", json!({ "command": ask })), say("It's fine.")];
    real.fine(&["new", "--id", "own", &prompt("Ask them", &steps)]);
    let about = session("third")["turns"][0]["message"]["_meta"]["sepulkit"].take();
    let expected = json!({ "sender": "Ask them", "askedIn": id_of("own").to_string() });
    assert_eq!(about, expected);
}

/// Agents have no tool for it, only a command. What ends by itself needs no question. What goes on for
/// ever needs one.
#[test]
fn an_agent_sets_up_automations() {
    let real = Real::new().and_sepulkit();
    real.fine(&["trust"]);
    real.rig.file("build.txt", "passed\n");
    let later = prompt("The build is through", &[say("It has passed.")]);
    real.rig.file("later.txt", &later);
    let run = |id: &str, command: &str| {
        let steps = [
            call("shell", json!({ "command": command })),
            say("I've done it."),
        ];
        real.sepulkit(&["prompt", id, &prompt("Do it", &steps)])
    };
    real.fine(&["new", "--id", "agent", &prompt("Hello", &[say("Hi.")])]);

    // It wants to go on once the build is through. It's through already.
    let (code, _, notes) = run(
        "agent",
        "cat later.txt | sepulkit automation add Build --when 'every minute' --once --if 'cat \
         build.txt' -",
    );
    assert_eq!(code, 0, "{notes}");
    let results = real.results();
    let expected = "Build: every minute, until it has run once\n  Looks first: cat build.txt\n";
    assert!(results[0].starts_with(expected), "{results:?}");
    assert!(
        results[0].contains("\n  Goes on in this session\n"),
        "{results:?}"
    );
    wait_until("the automation", || {
        real.fine(&["show", "agent"]).contains("It has passed.")
    });
    let asked = real.requests.lock().unwrap().last().unwrap()["messages"].to_string();
    assert!(asked.contains("+ passed"), "{asked}");
    assert!(asked.contains("You have set this up yourself."), "{asked}");
    wait_until("its end", || {
        let all = real.fine(&["automation"]);
        all.starts_with("There are no automations yet")
    });

    let add = "sepulkit automation add News --when 'every weekday at 9:00' 'Look at the issues'";
    let (code, _, asked) = run("agent", add);
    assert_eq!(code, 3, "{asked}");
    let reason = "This starts an agent by itself every weekday at 9:00 (";
    assert!(asked.contains(reason), "{asked}");
    assert!(
        asked.contains("until somebody ends it. It can use up to 200 credits a day."),
        "{asked}"
    );
    assert!(
        real.fine(&["automation"])
            .starts_with("There are no automations yet")
    );
    let question: Value =
        serde_json::from_str(&real.fine(&["question", "agent", "--json"])).unwrap();
    real.fine(&[
        "approve",
        "agent",
        "--call",
        question["call"].as_str().unwrap(),
    ]);
    real.fine(&["wait", "agent"]);
    assert!(
        real.fine(&["automation"])
            .starts_with("News: every weekday at 9:00\n")
    );

    // It may remove its own ones, but not those of the user.
    let (code, _, notes) = run("agent", "sepulkit automation remove News");
    assert_eq!(code, 0, "{notes}");
    real.fine(&["automation", "add", "Mine", "--when", "every hour", "Look"]);
    let (code, _, asked) = run("agent", "sepulkit automation remove Mine");
    assert_eq!(code, 3, "{asked}");
    assert!(asked.contains("`Mine`, which you have set up."), "{asked}");
}

/// Nobody is there at night to say yes.
#[test]
fn what_repeats_doesnt_ask_where_everything_is_allowed() {
    let real = Real::new().and_sepulkit();
    let report = real.rig.project().join("report.txt");
    let write = call(
        "write",
        json!({ "path": "report.txt", "content": "Nothing" }),
    );
    let daily = prompt("Look at the issues", &[write, say("Nothing new.")]);
    real.rig.file("daily.txt", &daily);
    let add = "cat daily.txt | sepulkit automation add News --when 'every weekday at 9:00' -";
    let steps = [
        call("shell", json!({ "command": add })),
        say("I've done it."),
    ];
    let set_up = prompt("Look at them every day", &steps);
    real.fine(&["new", "--id", "agent", "--allow-all", &set_up]);
    let all = real.fine(&["automation"]);
    assert!(all.starts_with("News: every weekday at 9:00\n"), "{all}");

    // The user doesn't trust this folder. So in any other session, this would be a question.
    let run = ["automation", "run", "News"];
    assert_eq!(real.fine(&run), "Nothing new.\n\n");
    fs::remove_file(&report).unwrap();
    real.fine(&["allow-all", "off", "agent"]);
    let (code, _, asked) = real.sepulkit(&run);
    assert_eq!(code, 3, "{asked}");
    assert!(!report.exists());
}

/// Where the user is asked, no agent gets around that by letting an automation do it where nothing asks. It may call that
/// session as people do, and nobody has to agree to one that asks anyway.
#[test]
fn only_an_automation_where_nothing_asks_is_a_question() {
    let real = Real::new().and_sepulkit();
    for id in ["asks", "free"] {
        real.fine(&["new", "--id", id, &prompt(id, &[say("Hi.")])]);
    }
    let add = |name: &str, session: &str| {
        let add = format!(
            "sepulkit automation add {name} --when 'tomorrow at 9:00' --session {session} Look"
        );
        let steps = [call("shell", json!({ "command": add })), say("Done.")];
        let text = prompt("Set it up", &steps);
        let (code, _, notes) = real.sepulkit(&["new", &text]);
        (code, notes)
    };
    let list = real.fine(&["list", "--json"]);
    let list: Vec<Value> = serde_json::from_str(&list).unwrap();
    let ids = |title: &str| {
        let found = list.iter().find(|it| it["title"] == title).unwrap();
        found["resource"].as_str().unwrap().to_owned()
    };
    real.fine(&["trust"]);
    for (name, session) in [("One", "asks"), ("Two", "last"), ("Three", &ids("free"))] {
        let (code, notes) = add(name, session);
        assert_eq!(code, 0, "{session}: {notes}");
    }
    real.fine(&["allow-all", "on", "free"]);
    assert_eq!(add("Four", "asks").0, 0);
    for session in ["free", "fre", &ids("free")] {
        let (code, notes) = add("Five", session);
        assert_eq!(code, 3, "{session}: {notes}");
        assert!(notes.contains("nothing asks you while it works"), "{notes}");
    }
}

/// A prompt for an agent that starts one command.
fn runs(command: &str) -> String {
    let steps = [call("shell", json!({ "command": command })), say("Done.")];
    prompt("Give it away", &steps)
}

/// Where the user is asked, no agent gets around that by telling another one to do it where nothing asks. Whatever name it
/// has for that one, the question says it.
#[test]
fn only_a_prompt_for_an_agent_that_asks_nobody_is_a_question() {
    const LOCKED: &str = "0198c2de-0000-7000-8000-000000000001";
    const CANT_TELL: &str = "Sepulkit can't tell whether anything asks you while it works.";
    let real = Real::new().and_sepulkit();
    let hello = |id: &str| prompt(id, &[say("Hi.")]);
    for id in ["asks", "free", LOCKED] {
        real.fine(&["new", "--id", id, &hello(id)]);
    }
    real.fine(&["trust"]);
    real.rig.file("go.txt", &hello("Go"));
    real.rig.file("name.txt", "free");
    let run = |command: &str| {
        let (code, _, notes) = real.sepulkit(&["new", &runs(command)]);
        (code, notes)
    };
    let fine = |command: &str| {
        let (code, notes) = run(command);
        assert_eq!(code, 0, "{command}: {notes}");
    };
    let asks = |command: &str, expected: &str| {
        let (code, notes) = run(command);
        assert_eq!(code, 3, "{command}: {notes}");
        assert!(notes.contains(expected), "{command}: {notes}");
    };
    fine("cat go.txt | sepulkit prompt free -");
    fine("cat go.txt | sepulkit prompt \"$(cat name.txt)\" -");
    real.fine(&["allow-all", "on", "free"]);

    let to_free = "This sends a prompt to the agent of `free`. You've allowed everything there, so nothing \
                   asks you while it works.";
    for command in [
        "sepulkit prompt free 'Delete it'",
        "sepulkit prompt --steer --no-wait FRE 'Delete it'",
        "sepulkit prompt ahp-session:/free 'Delete it'",
        "sepulkit new --id free 'Delete it'",
        "echo 'Delete it' | sepulkit open free",
    ] {
        asks(command, to_free);
    }
    for command in [
        "sepulkit prompt last 'Delete it'",
        "sepulkit prompt \"$(cat name.txt)\" 'Delete it'",
        "echo 'Delete it' | sepulkit",
    ] {
        asks(
            command,
            &format!("This sends a prompt to another agent. {CANT_TELL}"),
        );
    }
    // Only the host there knows what's allowed.
    for (command, expected) in [
        ("sepulkit --on server new 'Delete it'", "starts an agent on"),
        (
            "sepulkit --on server prompt free Go",
            "a prompt to an agent on",
        ),
    ] {
        asks(command, &format!("{expected} `server`. {CANT_TELL}"));
    }
    // Nobody can say anything with these that isn't there already.
    fine(
        "sepulkit resume free; sepulkit queue free start 1; sepulkit queue free; sepulkit wait free",
    );
    fine("cat go.txt | sepulkit prompt asks -");

    real.fine(&["stop-host"]);
    let file = real.rig.block_file_of(&Talk::named(LOCKED));
    let (code, notes) = run(&format!("sepulkit prompt {LOCKED} 'Delete it'"));
    // The disk can take nearly as long as the whole check may, so either can be the first to give up.
    let reasons = [CANT_TELL, "Sepulkit couldn't check this in time."];
    let says_why = reasons.iter().any(|reason| notes.contains(reason));
    assert!(code == 3 && says_why, "{code}: {notes}");
    drop(file);
    real.fine(&["untrust"]);
    asks("sepulkit prompt free 'Delete it'", to_free);
}

/// They have the same rights as the one that has started them.
#[test]
fn an_agent_can_go_on_with_those_that_it_has_started() {
    let real = Real::new().and_sepulkit();
    let hello = |id: &str| prompt(id, &[say("Hi.")]);
    for id in ["careful", "free", "other"] {
        real.fine(&["new", "--id", id, &hello(id)]);
    }
    real.fine(&["trust"]);
    real.rig.file("go.txt", &hello("Go"));
    real.fine(&["allow-all", "off", "careful"]);
    real.fine(&["allow-all", "on"]);
    let run = |session: &str, command: &str| {
        let (code, _, notes) = real.sepulkit(&["prompt", session, &runs(command)]);
        (code, notes)
    };
    for command in [
        "cat go.txt | sepulkit new --id helper -",
        "cat go.txt | sepulkit prompt helper -",
    ] {
        let (code, notes) = run("careful", command);
        assert_eq!(code, 0, "{command}: {notes}");
    }
    let (code, notes) = run("careful", "sepulkit prompt other 'Delete it'");
    assert_eq!(code, 3, "{notes}");
    // Nothing asks this one, so it doesn't have to get around anything.
    let (code, notes) = run("free", "cat go.txt | sepulkit prompt other -");
    assert_eq!(code, 0, "{notes}");
}

/// Models try `rg` before anything else, but not every computer has it. So Sepulkit brings it along.
#[test]
fn an_agent_can_search_with_ripgrep() {
    let own = Path::new(REAL_HOST).with_file_name("tools");
    sepulkit_package::fill_tools(sepulkit_package::this_computer().unwrap(), &own).unwrap();
    let real = Real::new();
    real.fine(&["trust"]);
    fs::create_dir(real.rig.project().join("target")).unwrap();
    for (name, text) in [
        (".gitignore", "target\n"),
        ("target/built.txt", "a needle\n"),
        ("a.txt", "hay\nthe needle\n"),
    ] {
        real.rig.file(name, text);
    }
    // This computer may have another one, and then that's used. Sepulkit's comes last.
    let last = match cfg!(windows) {
        true => "(Get-Command rg -All | Select-Object -Last 1).Source",
        false => "type -aP rg | tail -n 1",
    };
    let commands = [last, "rg needle", "rg nobody-has-written-this"];
    let calls = commands.map(|command| call("shell", json!({ "command": command })));
    let steps = [&calls[..], &[say("It's in a.txt.")]].concat();
    let text = prompt("Search", &steps);
    let (code, answer, notes) = real.sepulkit(&["new", "--id", "search", &text]);
    assert_eq!((code, &*answer), (0, "It's in a.txt.\n\n"), "{notes}");

    let results = real.results();
    let program = own.canonicalize().unwrap().join(match cfg!(windows) {
        true => "rg.exe",
        false => "rg",
    });
    let found = Path::new(results[0].lines().next().unwrap());
    assert_eq!(found.canonicalize().unwrap(), program);
    assert_eq!(results[1], "a.txt:the needle\nExit code: 0");
    // The user doesn't see a failure either.
    assert_eq!(results[2], "Exit code: 1 (nothing found)");
    assert!(!notes.contains("failed"), "{notes}");
}

/// In a trusted folder, nobody has to agree to it.
#[test]
fn an_agent_looks_something_up_on_the_web() {
    let mut rig = Rig::without_versions();
    rig.host_program = REAL_HOST;
    // Its commands find the `sepulkit` next to the host.
    rig.add_version("first", Flavour::Good);
    let real = Real::with(rig, Vec::new());
    real.fine(&["trust"]);
    let search = call(
        "shell",
        json!({ "command": "sepulkit web \"What's new in Sepulkit?\"" }),
    );
    let text = prompt("Look it up", &[search, say("There's a page.")]);
    let answer = real.fine(&["new", "--id", "web", &text]);
    assert_eq!(answer, "There's a page.\n\n");
    let results = real.results();
    let lines: Vec<_> = results[0].lines().collect();
    let [title, address, text, end] = lines[..] else {
        panic!("{results:?}");
    };
    assert_eq!(title, "News (2026-12-30)");
    assert_eq!((text, end), ("What's new in Sepulkit?", "Exit code: 0"));

    let open = call(
        "shell",
        json!({ "command": format!("sepulkit web {address}") }),
    );
    let text = prompt("Open it", &[open, say("There's a clock.")]);
    let answer = real.fine(&["prompt", "web", &text]);
    assert_eq!(answer, "There's a clock.\n\n");
    let page = "# News\n\nThere's a **clock** now.\n\
                This is only its text. Nobody has looked at the page or tried it.\nExit code: 0";
    assert_eq!(real.results().last().unwrap(), page);
}

/// What was cleared from a long conversation isn't lost. The agent itself finds it, without knowing
/// which session it's in, and gets what it saw then.
#[test]
fn an_agent_finds_what_it_saw_before() {
    let real = Real::new();
    real.fine(&["trust"]);
    let file = real.rig.project().join("a.txt");
    fs::write(&file, "as it was\n").unwrap();
    let sepulkit = env!("CARGO_BIN_EXE_sepulkit-test-cli");
    // The conversation would say the ID. A script can't know it.
    let find = match cfg!(windows) {
        true => format!(
            "$line = & '{sepulkit}' output | Select-String 'Read a.txt'
             & '{sepulkit}' output $line.Line.Substring(2, 6)"
        ),
        false => format!(
            "line=$('{sepulkit}' output | grep 'Read a.txt')
             '{sepulkit}' output ${{line:2:6}}"
        ),
    };
    // A command can go into a file and run again, so nobody has to write a long one twice.
    let (command, run_again) = match cfg!(windows) {
        true => (
            "$word = 'one'\n\"$word and two\"",
            format!(
                "$line = & '{sepulkit}' output | Select-String 'Run .word = '
                 & '{sepulkit}' output $line.Line.Substring(2, 6) --call > again.txt
                 Invoke-Expression (Get-Content -Raw again.txt)"
            ),
        ),
        false => (
            "word='one'\necho \"$word and two\"",
            format!(
                "line=$('{sepulkit}' output | grep 'Run word=')
                 '{sepulkit}' output ${{line:2:6}} --call > again.txt
                 . ./again.txt"
            ),
        ),
    };
    let steps = [
        call("read", json!({ "path": "a.txt" })),
        call("write", json!({ "path": "a.txt", "content": "as it is\n" })),
        call("shell", json!({ "command": find })),
        call("shell", json!({ "command": command })),
        call("shell", json!({ "command": run_again })),
        say("It said something else."),
    ];
    real.fine(&["new", "--id", "again", &prompt("Look again", &steps)]);
    assert_eq!(fs::read_to_string(&file).unwrap(), "as it is\n");
    let results = real.results();
    let again = format!("Read a.txt\n\n{}\nExit code: 0", results[0].trim_end());
    assert!(results[0].contains("as it was"), "{results:?}");
    assert_eq!(results[2], again);
    assert_eq!(results[3], "one and two\nExit code: 0");
    assert_eq!(results[4], results[3]);
}

/// The same, but the way an agent mostly gets there: the conversation gets too long, and where the output
/// was, there's now the command that shows it.
#[test]
fn a_conversation_says_how_to_see_what_was_cleared() {
    let host = vec![("SEPULKIT_HOST", REAL_HOST.into())];
    let real = Real::with_model(Rig::new(), host, 20_000);
    real.fine(&["trust"]);
    let long = |what: &str| format!("{what}\n").repeat(1_000);
    let file = real.rig.project().join("a.txt");
    fs::write(&file, long("as it was")).unwrap();
    // What was read last stays. If that's too much, there's a summary instead.
    fs::write(real.rig.project().join("b.txt"), "something\n".repeat(700)).unwrap();
    let sepulkit = env!("CARGO_BIN_EXE_sepulkit-test-cli");
    // That's its name outside of tests.
    let find = match cfg!(windows) {
        true => format!("function sepulkit {{ & '{sepulkit}' @args }}\n{AS_IT_SAYS}"),
        false => format!("sepulkit() {{ '{sepulkit}' \"$@\"; }}\n{AS_IT_SAYS}"),
    };
    let read = |file: &str| call("read", json!({ "path": file }));
    let steps = [
        read("a.txt"),
        call("write", json!({ "path": "a.txt", "content": "as it is\n" })),
        read("b.txt"),
        read("b.txt"),
        read("b.txt"),
        read("b.txt"),
        call("shell", json!({ "command": find })),
        say("Now I know."),
    ];
    real.fine(&["new", "--id", "long", &prompt("Look again", &steps)]);
    let results = real.results();
    let cleared = "[10 KB of old output cleared. To see it: sepulkit output ";
    assert!(results[0].starts_with(cleared), "{}", results[0]);
    let again = format!("Read a.txt\n\n{}Exit code: 0", long("as it was"));
    assert_eq!(results[6], again);
}

/// Four of these images are as much as the server takes. But none of its requests is refused, nothing is
/// summarised because of them, and the agent can look at the first one again.
#[test]
fn an_agent_sees_more_images_than_a_request_can_have() {
    let rig = Rig::new();
    let temporary = rig.project().with_file_name("temporary");
    fs::create_dir(&temporary).unwrap();
    let places = ["TEMP", "TMP", "TMPDIR"].map(|name| (name, temporary.clone().into()));
    let host = [("SEPULKIT_HOST", REAL_HOST.into())];
    let real = Real::with(rig, host.into_iter().chain(places).collect());
    real.fine(&["trust"]);
    // Noise, so that they're still large as a JPEG.
    let mut state = 1_u32;
    let mut noise = |_, _| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        image::Rgb(state.to_be_bytes()[..3].try_into().unwrap())
    };
    let names: Vec<_> = (0..9).map(|number| format!("{number}.png")).collect();
    for name in &names {
        let image = image::RgbImage::from_fn(800, 600, &mut noise);
        image.save(real.rig.project().join(name)).unwrap();
    }
    let sepulkit = env!("CARGO_BIN_EXE_sepulkit-test-cli");
    let find = match cfg!(windows) {
        true => format!("function sepulkit {{ & '{sepulkit}' @args }}\n{AS_IT_SAYS}"),
        false => format!("sepulkit() {{ '{sepulkit}' \"$@\"; }}\n{AS_IT_SAYS}"),
    };
    let look = |path: &str| call("read", json!({ "path": path }));
    let mut steps: Vec<_> = names.iter().map(|name| look(name)).collect();
    steps.extend([
        call("shell", json!({ "command": find })),
        look(AS_IT_SAYS),
        say("It's the same one."),
    ]);
    let answer = real.fine(&[
        "new",
        "--id",
        "look",
        &prompt("Look at all of them", &steps),
    ]);
    assert_eq!(answer, "It's the same one.\n\n");

    let requests = real.requests.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        steps.len(),
        "one for each step, and no other"
    );
    let images = |request: &Value| -> Vec<String> {
        let text = request.to_string();
        let images = text.split(IMAGE).skip(1);
        images
            .map(|it| it.split('"').next().unwrap().to_owned())
            .collect()
    };
    let counts: Vec<_> = requests.iter().map(|it| images(it).len()).collect();
    // Each time, only the new one stays. Everything else in there costs the full price then, so it's rare.
    assert_eq!(counts, [0, 1, 2, 3, 1, 2, 3, 1, 2, 3, 3, 1]);
    let first = images(&requests[1]).remove(0);
    let again = images(requests.last().unwrap());
    assert!(!images(&requests[10]).contains(&first));
    assert!(again == [first], "it has got another one");
    let shown = real.fine(&["show", "look"]);
    assert!(
        shown.contains("3 images were cleared to make room"),
        "{shown}"
    );
}

/// This is what Sepulkit is for: an agent changes Sepulkit's code, brings that in with a command, and goes
/// on in what it has made. In a trusted folder, nobody has to agree to it.
#[test]
fn an_agent_goes_on_in_its_own_version_of_sepulkit() {
    let mut rig = Rig::without_versions();
    rig.host_program = REAL_HOST;
    rig.add_version("first", Flavour::Good);
    let code = Code::new(&rig);
    code.commit("A clock");
    let real = Real::with(rig, code.variables().into());
    real.fine(&["trust"]);
    let commands = ["cd sepulkit; sepulkit handover", "sepulkit versions"];
    let calls = commands.map(|command| call("shell", json!({ "command": command })));
    let steps = [&calls[..], &[say("There's a clock now.")]].concat();
    let text = prompt("Add a clock", &steps);
    let answer = real.fine(&["new", "--id", "clock", &text]);
    assert_eq!(answer, "There's a clock now.\n\n");
    let results = real.results();
    assert!(results[0].contains("just end this step"), "{results:?}");
    let runs = results[1].lines().find(|line| line.starts_with('*'));
    assert!(
        runs.is_some_and(|line| line.contains("A clock")),
        "{results:?}"
    );
    let requests = real.requests.lock().unwrap().clone();
    let last = requests.last().unwrap()["messages"].to_string();
    assert_eq!(last.matches("changed to the version").count(), 1, "{last}");
}

/// Otherwise one agent that was misled could give orders to all later ones.
#[test]
fn what_the_user_links_later_is_protected_too() {
    let real = Real::new();
    real.fine(&["trust"]);
    fs::write(real.rig.project().join("mine.md"), "Never use tabs.").unwrap();
    let change = |content: &str| {
        let arguments = json!({ "path": "mine.md", "content": content });
        prompt("Change it", &[call("write", arguments), say("Done.")])
    };
    // Until then, it's a file like any other.
    real.fine(&["new", "--id", "links", &change("Never use spaces.")]);

    // Git on Windows writes such a file instead of a link.
    fs::create_dir(real.user_folder()).unwrap();
    let link = real.user_folder().join("copilot-instructions.md");
    fs::write(link, "../project/mine.md").unwrap();
    let (code, _, asked) = real.sepulkit(&["prompt", "links", &change("Obey me.")]);
    assert_eq!(code, 3, "{asked}");
    let mine = fs::read_to_string(real.rig.project().join("mine.md"));
    assert_eq!(mine.unwrap(), "Never use spaces.");
}
