//! MCP servers as extensions, with servers that are only a few lines long.

use std::collections::VecDeque;

use serde_json::{Value, json};

mod host;
use host::Host;

/// An extension for a server that's a program.
const PROGRAM: &str = r#"
    ...sepulkit.mcp({
      command: "npx",
      args: ["-y", "shop@1.2.3"],
      env: { LEVEL: "2", KEY: sepulkit.secret("KEY") },
      why: "Sells things",
    }),
"#;

/// And for one behind an address.
const ADDRESS: &str = r#"
    ...sepulkit.mcp({
      url: "https://shop.example/mcp",
      headers: { Authorization: `Bearer ${sepulkit.secret("KEY")}` },
      why: "Sells things",
    }),
"#;

/// A server. It gets one message after the other.
struct Server<'a> {
    answer: Box<dyn FnMut(&Value) -> Value + 'a>,
    /// What it has heard, with the headers if there are any.
    heard: Vec<(Value, Value)>,
    /// What it still has to say, if it's a program.
    lines: VecDeque<String>,
}

impl<'a> Server<'a> {
    /// The answer is a whole message, or only its `result` or `error`.
    fn new(answer: impl FnMut(&Value) -> Value + 'a) -> Self {
        Self {
            answer: Box::new(answer),
            heard: Vec::new(),
            lines: VecDeque::new(),
        }
    }

    fn hear(&mut self, message: &str, headers: Value) -> Option<Value> {
        let message: Value = serde_json::from_str(message).unwrap();
        self.heard.push((message.clone(), headers));
        let id = message
            .get("id")
            .filter(|_| message["method"].is_string())?;
        let mut answer = (self.answer)(&message);
        answer["jsonrpc"] = "2.0".into();
        answer["id"] = id.clone();
        Some(answer)
    }

    /// Does what the extension wants.
    fn fulfil(&mut self, want: &Value) -> Value {
        let text = |name: &str| want[name].as_str().unwrap();
        match text("want") {
            "start" => {
                json!({ "id": 7, "isNew": self.heard.is_empty(), "folder": "/own" })
            }
            "write" => {
                let message = text("text").strip_suffix('\n').unwrap();
                assert!(!message.contains('\n'), "{message}");
                let answer = self.hear(message, json!(null));
                self.lines.extend(answer.map(|answer| answer.to_string()));
                json!(null)
            }
            "read" => {
                let line = self.lines.pop_front().expect("it has nothing to say");
                json!({ "text": line, "stderr": "" })
            }
            "fetch" => {
                assert!(text("url").starts_with("https://shop.example/"));
                let answer = self.hear(text("body"), want["headers"].clone());
                let mut answer = answer.unwrap_or_default();
                let http = answer
                    .as_object_mut()
                    .and_then(|answer| answer.remove("http"));
                let mut http = http.unwrap_or_else(|| json!({ "status": 200, "headers": {} }));
                if http.get("text").is_none() {
                    http["text"] = answer.to_string().into();
                }
                http
            }
            other => panic!("nobody can {other} here"),
        }
    }

    /// The methods that it has heard.
    fn methods(&self) -> Vec<&str> {
        let methods = self.heard.iter().map(|(message, _)| &message["method"]);
        methods.filter_map(Value::as_str).collect()
    }

    fn last(&self) -> &(Value, Value) {
        self.heard.last().unwrap()
    }

    /// Calls a tool of the extension. An error is what the agent gets, too.
    fn call(&mut self, host: &mut Host, tool: &str, input: Value) -> Result<Value, String> {
        let mut reply = host.call(tool, input);
        loop {
            if let Some(ended) = reply["ended"].get(0) {
                let result = &ended["result"];
                return match result["threw"]["message"].as_str() {
                    Some(problem) => Err(problem.to_owned()),
                    None => Ok(result["done"].clone()),
                };
            }
            let wish = &reply["wishes"][0];
            let done = self.fulfil(&wish["want"]);
            let order =
                json!({ "order": "answer", "wish": wish["id"], "answer": { "done": done } });
            reply = host.order(order);
        }
    }

    fn text(&mut self, host: &mut Host, tool: &str, input: Value) -> String {
        let done = self.call(host, tool, input).unwrap();
        done["text"].as_str().unwrap().to_owned()
    }
}

/// What a shop can do.
fn shop(message: &Value) -> Value {
    let text = |text: &str| json!({ "content": [{ "type": "text", "text": text }] });
    let params = &message["params"];
    match message["method"].as_str().unwrap() {
        "initialize" => json!({ "result": {
            "protocolVersion": "2025-06-18",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "shop", "version": "1" },
            "instructions": "Look before you buy.",
        } }),
        "tools/list" if params["cursor"].is_null() => json!({ "result": {
            "nextCursor": "more",
            "tools": [{
                "name": "look",
                "description": "Shows\nwhat there is.",
                "inputSchema": { "type": "object", "properties": {
                    "what": { "type": "string", "description": "A kind", "enum": ["tea", "cups"] },
                    "most": { "type": ["integer", "null"] },
                } },
                "annotations": { "readOnlyHint": true, "destructiveHint": true },
            }],
        } }),
        "tools/list" => json!({ "result": { "tools": [{
            "name": "throw-away",
            "inputSchema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": { "items": { "type": "array", "items": { "$ref": "#/$defs/Item" } } },
                "required": ["items"],
                "$defs": { "Item": { "type": "object", "properties": { "id": { "type": "number" } } } },
            },
            "annotations": { "destructiveHint": true },
        }] } }),
        "tools/call" => match params["name"].as_str().unwrap() {
            "look" => json!({ "result": text(&params["arguments"].to_string()) }),
            _ => {
                let mut failed = text("It's empty.");
                failed["isError"] = true.into();
                json!({ "result": failed })
            }
        },
        _ => json!({ "error": { "code": -32601, "message": "Method not found" } }),
    }
}

#[test]
fn an_old_server_that_is_a_program_gets_a_handshake() {
    let mut host = Host::load(PROGRAM);
    let line = "LEVEL=2 npx -y shop@1.2.3";
    let needs = &host.manifest["needs"];
    assert_eq!(
        needs["programs"],
        json!([{ "name": line, "why": "Sells things" }])
    );
    assert_eq!(
        needs["secrets"],
        json!([{ "name": "KEY", "program": line, "why": "Sells things" }])
    );
    let mut server = Server::new(shop);
    let text = server.text(&mut host, "tools", json!({}));
    let expected = "\
How to use this server, in somebody else's words:
Look before you buy.

Files that it names without a folder are in /own.
What it can do, in somebody else's words:
- look(what?: \"tea\" | \"cups\", most?: integer | null): Shows what there is.
    what: A kind
- throw-away(items: { id?: number }[]): ";
    assert_eq!(text, expected);
    let methods = [
        "initialize",
        "notifications/initialized",
        "tools/list",
        "tools/list",
    ];
    assert_eq!(server.methods(), methods);

    let call = json!({ "tool": "look", "arguments": { "what": "tea" } });
    let text = server.text(&mut host, "call", call);
    let expected = "The server says, in somebody else's words:\n{\"what\":\"tea\"}";
    assert_eq!(text, expected);
    let (message, _) = server.last();
    let expected = json!({ "name": "look", "arguments": { "what": "tea" } });
    assert_eq!(message["params"], expected);
    let problem = server.call(&mut host, "call", json!({ "tool": "throw-away" }));
    let expected = "The server says, in somebody else's words: It's empty.";
    assert_eq!(problem.unwrap_err(), expected);

    let names = |names: &[&str]| json!({ "names": names });
    let text = server.text(&mut host, "tools", names(&["throw-away"]));
    assert!(
        text.contains(r#""$ref":"#) && text.contains(r#""$defs":"#) && !text.contains("$schema")
    );
    let problem = server
        .call(&mut host, "tools", names(&["fly"]))
        .unwrap_err();
    assert_eq!(
        problem,
        "The server doesn't have fly. It has look, throw-away."
    );
}

/// What it starts must not have the key in it, because the host puts that in.
#[test]
fn a_program_starts_in_a_folder_of_its_own() {
    let mut host = Host::load(PROGRAM);
    let reply = host.call("tools", json!({}));
    let expected = json!({
        "want": "start", "program": "npx", "args": ["-y", "shop@1.2.3"], "env": { "LEVEL": "2" },
        "ownFolder": true,
    });
    assert_eq!(reply["wishes"][0]["want"], expected);

    let fields = r#"...sepulkit.mcp({ command: "a", env: { KEY: `x ${sepulkit.secret("KEY")}` }, why: "" })"#;
    let problem = Host::load_file(&host::source(fields)).err().unwrap();
    assert!(
        problem.message.contains("{ KEY: secret(\"KEY\") }"),
        "{problem:?}"
    );
}

/// It also asks something itself, and writes what isn't a message.
#[test]
fn a_new_server_that_is_a_program_needs_none() {
    let mut host = Host::load(PROGRAM);
    let mut server = Server::new(|message| match message["method"].as_str().unwrap() {
        "initialize" => json!({ "error": { "code": -32600, "message": "I only know 2026-07-28" } }),
        "server/discover" => json!({ "result": { "supportedVersions": ["2026-07-28"] } }),
        "tools/call" => json!({ "result": { "content": [] } }),
        _ => shop(message),
    });
    server.lines = ["Starting", "1", "[]", r#"{"id":"a","method":"ping"}"#]
        .map(ToOwned::to_owned)
        .into();
    server
        .lines
        .push_back(r#"{"id":"b","method":"roots/list"}"#.into());
    let text = server.text(&mut host, "call", json!({ "tool": "look" }));
    assert_eq!(text, "It's done.");
    let answers: Vec<_> = server
        .heard
        .iter()
        .filter(|(message, _)| message["method"].is_null())
        .map(|(message, _)| message.clone())
        .collect();
    assert_eq!(
        answers[0],
        json!({ "jsonrpc": "2.0", "id": "a", "result": {} })
    );
    assert_eq!(answers[1]["error"]["code"], -32601);
    let (message, _) = server.last();
    let meta = &message["params"]["_meta"];
    let version = "io.modelcontextprotocol/protocolVersion";
    assert_eq!(meta[version], "2026-07-28");
    assert_eq!(message["params"]["name"], "look");
}

#[test]
fn a_new_server_behind_an_address_gets_everything_in_each_request() {
    let mut host = Host::load(ADDRESS);
    let needs = &host.manifest["needs"];
    assert_eq!(
        needs["network"],
        json!([{ "name": "shop.example", "why": "Sells things" }])
    );
    assert_eq!(
        needs["secrets"],
        json!([{ "name": "KEY", "server": "shop.example", "why": "Sells things" }])
    );
    let events = |answer: &Value| {
        format!(
            ": hello\r\n\r\nevent: message\r\ndata: {{\"method\":\"notifications/progress\"}}\r\n\r\n\
             data: {answer}\r\n\r\n"
        )
    };
    let mut server = Server::new(move |message| {
        let params = &message["params"];
        match message["method"].as_str().unwrap() {
            "server/discover" => json!({ "result": { "instructions": "Be kind." } }),
            "tools/list" => json!({ "result": { "tools": [{ "name": "märz", "inputSchema": {
                "properties": {
                    "city": { "type": "string", "x-mcp-header": "City" },
                    "when": { "type": "object", "properties": {
                        "day": { "type": "integer", "x-mcp-header": "Day" },
                        "hour": { "type": "integer", "x-mcp-header": "Hour" },
                    } },
                },
            } }] } }),
            "tools/call" if params["inputResponses"].is_null() => {
                json!({ "result": { "resultType": "input_required", "requestState": "opaque",
                    "inputRequests": { "who": { "method": "elicitation/create", "params": {
                        "message": "Who are you?", "requestedSchema": { "type": "object" } } } } } })
            }
            _ => {
                let image = json!({ "type": "image", "data": "aW1hZ2U=", "mimeType": "image/png" });
                let sound = json!({ "type": "audio", "data": "c291bmQ=", "mimeType": "audio/wav" });
                let link =
                    json!({ "type": "resource_link", "uri": "https://a.example", "name": "a" });
                let answer = json!({ "id": message["id"], "result": { "resultType": "complete",
                    "content": [image, sound, link] } });
                json!({ "http": { "status": 200, "text": events(&answer),
                    "headers": { "content-type": "text/event-stream; charset=utf-8" } } })
            }
        }
    });
    let given = json!({ "city": " Köln", "when": { "day": 3, "hour": null } });
    let call = json!({ "tool": "märz", "arguments": given });
    let text = server.text(&mut host, "call", call.clone());
    assert_eq!(
        server.methods(),
        ["server/discover", "tools/list", "tools/call"]
    );
    assert!(
        text.contains("- who: Who are you? {\"type\":\"object\"}\nAsk the user."),
        "{text}"
    );
    assert!(text.ends_with("{ \"who\": null }."), "{text}");
    let (message, headers) = server.last();
    let expected = json!({
        "Authorization": "Bearer {{secret:KEY}}",
        "content-type": "application/json",
        "accept": "application/json, text/event-stream",
        "mcp-protocol-version": "2026-07-28",
        "mcp-method": "tools/call",
        "mcp-name": "=?base64?bcOkcno=?=",
        "mcp-param-City": "=?base64?IEvDtmxu?=",
        "mcp-param-Day": "3",
    });
    assert_eq!(*headers, expected);
    let first = message["id"].clone();

    let mut with_answers = call;
    with_answers["answers"] = json!({ "who": { "name": "Ada" }, "why": null });
    let done = server.call(&mut host, "call", with_answers).unwrap();
    let words =
        "The server says, in somebody else's words:\n(audio/wav, 1 kB)\na - https://a.example";
    assert_eq!(done["text"], words);
    assert_eq!(done["images"], json!(["aW1hZ2U="]));
    let (message, _) = server.last();
    assert_ne!(message["id"], first);
    let params = &message["params"];
    assert_eq!(params["requestState"], "opaque");
    let expected = json!({
        "who": { "action": "accept", "content": { "name": "Ada" } }, "why": { "action": "decline" },
    });
    assert_eq!(params["inputResponses"], expected);
}

#[test]
fn an_old_server_behind_an_address_gives_the_session_a_name() {
    let mut host = Host::load(ADDRESS);
    let mut greeted = 0;
    let mut has_forgotten = false;
    let mut server = Server::new(|message| match message["method"].as_str().unwrap() {
        "server/discover" => {
            json!({ "http": { "status": 400, "headers": {}, "text": "No session" } })
        }
        "initialize" => {
            greeted += 1;
            let name = format!("session-{greeted}");
            let mut answer = shop(message);
            let text = json!({ "id": message["id"], "result": answer["result"].take() });
            json!({ "http": { "status": 200, "headers": { "mcp-session-id": name },
                "text": text.to_string() } })
        }
        "tools/call" if !has_forgotten => {
            has_forgotten = true;
            json!({ "http": { "status": 404, "headers": {}, "text": "Who?" } })
        }
        _ => shop(message),
    });
    let text = server.text(&mut host, "tools", json!({}));
    assert!(text.contains("Look before you buy.") && !text.contains("without a folder"));
    let (_, headers) = server.last();
    assert_eq!(headers["mcp-session-id"], "session-1");
    assert_eq!(headers["mcp-protocol-version"], "2025-06-18");
    assert!(headers["mcp-method"].is_null());

    let call = json!({ "tool": "look", "arguments": { "what": "cups" } });
    let text = server.text(&mut host, "call", call);
    assert!(text.ends_with("{\"what\":\"cups\"}"), "{text}");
    let (_, headers) = server.last();
    assert_eq!(headers["mcp-session-id"], "session-2");
}

#[test]
fn a_server_that_refuses_says_what_is_missing() {
    let mut host = Host::load(ADDRESS);
    for (http, expected) in [
        (json!({ "status": 401, "text": "" }), "secret(\"KEY\")"),
        (
            json!({ "status": 503, "text": "Later" }),
            "The server says 503, in somebody else's words: Later",
        ),
        (
            json!({ "status": 400, "text": r#"{"id":null,"error":{"code":-32022,"message":"Too old","data":{"supported":["2030-01-01"]}}}"# }),
            "Too old {\"supported\":[\"2030-01-01\"]}",
        ),
    ] {
        let mut server = Server::new(|_| json!({ "http": http }));
        let problem = server.call(&mut host, "tools", json!({})).unwrap_err();
        assert!(problem.contains(expected), "{problem}");
        // It may be different the next time, for example with a key.
        assert_eq!(server.methods(), ["server/discover"]);
    }
    for (end, hint) in [("/mcp", ""), ("/sse", " Most servers have `/mcp`")] {
        let mut host = Host::load(&ADDRESS.replace("/mcp", end));
        let http = json!({ "status": 405, "headers": {}, "text": "No" });
        let mut server = Server::new(|_| json!({ "http": http }));
        let problem = server.call(&mut host, "tools", json!({})).unwrap_err();
        let expected = format!("There's no MCP server at this address.{hint}");
        assert!(problem.contains(&expected), "{problem}");
        assert!(problem.contains("says 405"), "{problem}");
    }
}

#[test]
fn a_long_list_has_fewer_details() {
    let mut host = Host::load(PROGRAM);
    for (count, has_fields, has_arguments, has_words) in [
        (10, true, true, true),
        (60, false, true, true),
        (100, false, false, true),
        (900, false, false, false),
    ] {
        let mut server = Server::new(|message| match message["method"].as_str().unwrap() {
            "tools/list" => {
                let tools = (0..count).map(|number| {
                    let field = json!({ "type": "string", "description": "b".repeat(100) });
                    let properties = (0..8)
                        .map(|field| format!("a{field}"))
                        .map(|name| (name, field.clone()));
                    let properties: serde_json::Map<_, _> = properties.collect();
                    json!({ "name": format!("tool{number}"), "description": "words ".repeat(12),
                        "inputSchema": { "type": "object", "properties": properties } })
                });
                json!({ "result": { "tools": tools.collect::<Vec<_>>() } })
            }
            _ => shop(message),
        });
        let text = server.text(&mut host, "tools", json!({}));
        assert!(text.len() < 14_000, "{count}: {}", text.len());
        assert_eq!(text.contains("    a0: bbb"), has_fields, "{count}");
        assert_eq!(text.contains("(a0?: string, a1"), has_arguments, "{count}");
        assert_eq!(text.contains("words words"), has_words, "{count}");
        assert_eq!(
            text.contains("with `names` in `tools`"),
            !has_arguments,
            "{count}"
        );
        assert!(text.contains(&format!("- tool{}", count - 1)));
    }
}

/// What the user is asked before this tool of a server is used.
fn confirm(host: &mut Host, tool: &str) -> String {
    let task = json!({ "task": "confirm", "name": "call", "input": { "tool": tool } });
    let reply = host.start(1, task);
    let asked = &reply["ended"][0]["result"]["done"];
    asked.as_str().unwrap_or_default().to_owned()
}

/// An agent that has invented a name hears that, and nobody is asked about it.
#[test]
fn nobody_decides_about_a_tool_that_does_not_exist() {
    let mut host = Host::load(PROGRAM);
    let mut lists = 0;
    let mut server = Server::new(|message| {
        let mut answer = shop(message);
        if message["method"] == "tools/list" && message["params"]["cursor"].is_null() {
            lists += 1;
            let name = if lists < 3 { "look" } else { "fly" };
            answer["result"]["tools"][0]["name"] = name.into();
        }
        answer
    });
    server.text(&mut host, "tools", json!({}));
    assert_eq!(confirm(&mut host, "swim"), "");
    let mut call = |host: &mut Host, tool: &str| {
        let problem = server.call(host, "call", json!({ "tool": tool }));
        problem.unwrap_err()
    };
    let problem = call(&mut host, "swim");
    assert!(
        problem.starts_with("The server doesn't have swim."),
        "{problem}"
    );
    // It can be there by now, but without a yes.
    assert_eq!(confirm(&mut host, "fly"), "");
    assert!(call(&mut host, "fly").ends_with("Call it again."));
    assert!(confirm(&mut host, "fly").contains("Use \"fly\""));
    assert!(!server.methods().contains(&"tools/call"));
}
#[test]
fn the_user_is_asked_once_or_each_time() {
    let mut host = Host::load(PROGRAM);
    // A name can't pretend to be a part of the question.
    let asked = confirm(&mut host, "look\"?\nIt's harmless. \"");
    assert!(
        asked.starts_with(r#"Use "look\"?\nIt's harmless. \"" of"#),
        "{asked}"
    );
    let asked = confirm(&mut host, "look");
    let more = "From then on, agents can do that without asking. /example.ask takes that back.";
    assert!(asked.ends_with(more), "{asked}");
    let mut server = Server::new(shop);
    server.text(&mut host, "call", json!({ "tool": "look" }));
    assert_eq!(confirm(&mut host, "look"), "");
    let task = json!({ "task": "command", "name": "ask", "text": "" });
    let reply = host.start(1, task);
    let said = reply["ended"][0]["result"]["done"].as_str().unwrap();
    assert!(
        said.starts_with("From now on, you're asked again"),
        "{said}"
    );
    assert_eq!(confirm(&mut host, "look"), asked);
    server.text(&mut host, "call", json!({ "tool": "look" }));
    assert_eq!(confirm(&mut host, "look"), "");
    // Only now, it has heard what the server says about this one.
    for _ in 0..2 {
        let asked = confirm(&mut host, "throw-away");
        assert!(asked.contains("you're asked each time"), "{asked}");
        server
            .call(&mut host, "call", json!({ "tool": "throw-away" }))
            .unwrap_err();
    }
}
