//! Throwaway code for the model access gate. See docs/gates/model-access.md.

mod agent;
mod call;
mod convo;
mod lab;
mod runs;
mod runtime;
mod secret;
mod socket;
mod source;
mod sse;
mod tools;
mod wire;
mod wire_chat;
mod wire_messages;
mod wire_responses;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use agent::EndpointSource;
use copilot_sdk::rpc::{
    AccountAuthenticateAdvanceRequest, AccountAuthenticateBeginRequest,
    AccountAuthenticateBeginRequestGitHub, AccountAuthenticateBeginRequestGitHubKind,
    AccountAuthenticateStep, AuthenticateMethod,
};
use lab::Lab;
use runtime::{Options, Runtime, describe};
use serde_json::{Value, json};

const USAGE: &str = "usage: model-access <command> [model...]
  probe      what the runtime returns for each model
  catalogue  API, thinking and prices of all models
  task       a task with several tool calls, with thinking effort EFFORT (default low)
  switch     changes the model between prompts and inside a tool loop
  renew      refused and expiring credentials
  kill       kills the runtime during a reply and between tool calls
  find       lists installed runtimes
  leaks      searches files for pieces of the credential: <folder...>
  transport  which transport the runtime reports for models
  login      signs in with a code entered in a browser on any device
  logout     signs out, then looks for what is left of the credential: <folder...>
  forget     deletes helper sessions: <session id...>
  auto       the endpoint of a session that lets Copilot choose the model
  measure    start time and memory of the runtime: [rounds]
  thinking   what a model accepts after thinking: <author> <other model with the same API>
  advertised  which models can use a WebSocket: <any model>
  compare    HTTP and WebSocket for one GPT model: <model> <rounds>
  socket     a lost and an idle WebSocket: <GPT model> <minutes>
  soak       how long one credential keeps working: <model> <minutes>
SEPULKIT_RUNTIME has to name the copilot-runtime program. WAY=socket or WAY=socket-only-new uses a
WebSocket for GPT.";

#[tokio::main]
async fn main() {
    let mut arguments = std::env::args().skip(1);
    let command = arguments.next().unwrap_or_default();
    let models: Vec<String> = arguments.collect();
    if let Err(error) = run(&command, &models).await {
        eprintln!("failed: {error}");
        std::process::exit(1);
    }
}

async fn run(command: &str, models: &[String]) -> Result<(), String> {
    if command == "find" {
        for program in runtime::installed() {
            println!("{}", program.display());
        }
        return Ok(());
    }
    let program = std::env::var_os("SEPULKIT_RUNTIME")
        .map(PathBuf::from)
        .ok_or(USAGE)?;
    let options = Options {
        program,
        home: std::env::var_os("SEPULKIT_RUNTIME_HOME").map(PathBuf::from),
        allow_endpoint: std::env::var_os("SEPULKIT_NO_OPT_IN").is_none(),
    };
    let effort = std::env::var("EFFORT").unwrap_or_else(|_| "low".to_owned());
    match (command, models) {
        ("probe", _) => probe(&options, models).await,
        ("catalogue", _) => catalogue(&options).await,
        ("auto", _) => auto(&options).await,
        ("login", _) => login(&options).await,
        ("logout", folders) => logout(&options, folders).await,
        ("transport", _) => transport(&options, models).await,
        ("leaks", folders) => leaks(&options, folders).await,
        ("forget", sessions) => forget(&options, sessions).await,
        ("measure", rounds) => measure(&options, rounds.first()).await,
        ("task", _) => runs::task(options, &effort, models).await,
        ("switch", _) => runs::switch(options, &effort, models).await,
        ("renew", _) => runs::renew(options, models).await,
        ("kill", _) => runs::kill(options, models).await,
        ("thinking", [author, other]) => runs::thinking(options, &effort, author, other).await,
        ("advertised", [model]) => runs::advertised(options, model).await,
        ("compare", [model, rounds]) => {
            let rounds = rounds.parse().map_err(|_| USAGE)?;
            runs::compare(options, model, rounds).await
        }
        ("socket", [model, minutes]) => {
            let minutes = minutes.parse().map_err(|_| USAGE)?;
            runs::socket(options, model, minutes).await
        }
        ("soak", [model, minutes]) => {
            let minutes = minutes.parse().map_err(|_| USAGE)?;
            runs::soak(options, model, minutes).await
        }
        _ => Err(USAGE.to_owned()),
    }
}

/// Shows what the runtime reports, without making a model call.
async fn probe(options: &Options, models: &[String]) -> Result<(), String> {
    let runtime = Runtime::start(options).await?;
    println!(
        "runtime {} started in {} ms",
        runtime.version,
        runtime.started_in.as_millis()
    );
    let status = runtime
        .client
        .get_auth_status()
        .await
        .map_err(|error| error.to_string())?;
    println!(
        "signed in: {}, how: {}",
        status.is_authenticated,
        status.auth_type.as_deref().unwrap_or("-")
    );
    for model in models {
        match runtime.endpoint(model).await {
            Ok(endpoint) => println!("{model}: {}", describe(&endpoint)),
            Err(error) => println!("{model}: refused: {error}"),
        }
    }
    println!("stopped in {:?}", runtime.stop().await);
    Ok(())
}

/// Lists every model with the API it uses and what it costs, without making a model call.
async fn catalogue(options: &Options) -> Result<(), String> {
    let runtime = Runtime::start(options).await?;
    println!("runtime {}", runtime.version);
    let models = runtime
        .client
        .list_models()
        .await
        .map_err(|error| format!("models: {error}"))?;
    for model in models {
        let endpoint = runtime
            .endpoint(&model.id)
            .await
            .map_err(|error| format!("{}: {error}", model.id))?;
        let supports = model.capabilities.supports.as_ref();
        let limits = model.capabilities.limits.as_ref();
        let prices = model
            .billing
            .as_ref()
            .and_then(|billing| billing.token_prices.as_ref());
        println!(
            "{}",
            json!({
                "id": model.id,
                "vendor": model.vendor,
                "type": endpoint.r#type,
                "wireApi": endpoint.wire_api,
                "transport": endpoint.transport,
                "sessionToken": endpoint.session_token.is_some(),
                "adaptive": supports.and_then(|supports| supports.adaptive_thinking.clone()),
                "efforts": model.supported_reasoning_efforts,
                "context": limits.and_then(|limits| limits.max_context_window_tokens),
                "prices": prices.map(|prices| json!({
                    "batch": prices.batch_size,
                    "in": prices.input_price,
                    "cacheRead": prices.cache_read_price,
                    "cacheWrite": prices.cache_write_price,
                    "out": prices.output_price,
                    // Longer prompts than this cost more.
                    "upTo": prices.max_prompt_tokens,
                    "inBeyond": prices.long_context.as_ref().and_then(|long| long.input_price),
                })).unwrap_or(Value::Null),
            })
        );
    }
    runtime.stop().await.map(|_| ())
}

/// Looks for a credential with a real expiry, and whether asking again gives a different one.
async fn auto(options: &Options) -> Result<(), String> {
    let runtime = Runtime::start(options).await?;
    match runtime.auto_endpoint().await {
        Ok(endpoint) => println!("auto: {}", describe(&endpoint)),
        Err(error) => println!("auto: refused: {error}"),
    }
    let model = "claude-haiku-5.5";
    let first = runtime.endpoint(model).await.map_err(|e| e.to_string())?;
    let second = runtime.endpoint(model).await.map_err(|e| e.to_string())?;
    println!(
        "asked twice, same credential: {}",
        first.api_key == second.api_key
    );
    let changed: Vec<&String> = first
        .headers
        .iter()
        .filter(|(name, value)| second.headers.get(*name) != Some(value))
        .map(|(name, _)| name)
        .collect();
    println!("headers that differ: {changed:?}");
    runtime.stop().await?;
    let restarted = Runtime::start(options).await?;
    let third = restarted.endpoint(model).await.map_err(|e| e.to_string())?;
    println!(
        "after a restart, same credential: {}",
        first.api_key == third.api_key
    );
    restarted.stop().await.map(|_| ())
}

/// Times the way to an endpoint and leaves the runtime idle for a while so it can be measured.
async fn measure(options: &Options, rounds: Option<&String>) -> Result<(), String> {
    let rounds: usize = rounds.and_then(|text| text.parse().ok()).unwrap_or(10);
    let model = "claude-haiku-5.5";
    println!("connected, session, first endpoint, second endpoint, stopped (ms)");
    for _ in 0..rounds {
        let begin = Instant::now();
        let runtime = Runtime::start(options).await?;
        runtime.endpoint(model).await.map_err(|e| e.to_string())?;
        let first = begin.elapsed();
        let again = Instant::now();
        runtime.endpoint(model).await.map_err(|e| e.to_string())?;
        let second = again.elapsed();
        let (connected, session) = (runtime.connected_in, runtime.started_in);
        let stopped = runtime.stop().await?;
        println!(
            "{}, {}, {}, {}, {}",
            connected.as_millis(),
            session.as_millis(),
            first.as_millis(),
            second.as_millis(),
            stopped.as_millis()
        );
    }
    if let Some(seconds) = std::env::var("HOLD")
        .ok()
        .and_then(|text| text.parse().ok())
    {
        let runtime = Runtime::start(options).await?;
        runtime.endpoint(model).await.map_err(|e| e.to_string())?;
        println!("idle, pid {}", runtime.pid().unwrap_or_default());
        tokio::time::sleep(Duration::from_secs(seconds)).await;
        runtime.stop().await?;
    }
    Ok(())
}

async fn forget(options: &Options, sessions: &[String]) -> Result<(), String> {
    let runtime = Runtime::start(options).await?;
    let mut deleted = 0;
    for session in sessions {
        match runtime.forget(&session.as_str().into()).await {
            Ok(()) => deleted += 1,
            Err(error) => println!("{session}: {error}"),
        }
    }
    println!("deleted {deleted} of {}", sessions.len());
    runtime.stop().await.map(|_| ())
}

/// Signs in without a browser on this machine. DRY_RUN stops as soon as there is a code.
/// ALLOW_PLAINTEXT is the user's decision to save the credential unencrypted if there is no keyring.
async fn login(options: &Options) -> Result<(), String> {
    let runtime = Runtime::start(options).await?;
    let outcome = sign_in(&runtime).await;
    runtime.stop().await?;
    outcome
}

async fn sign_in(runtime: &Runtime) -> Result<(), String> {
    let rpc = runtime.client.rpc();
    let account = rpc.account();
    let flow = account
        .authenticate()
        .begin(AccountAuthenticateBeginRequest::GitHub(
            AccountAuthenticateBeginRequestGitHub {
                kind: AccountAuthenticateBeginRequestGitHubKind::GitHub,
                method: Some(AuthenticateMethod::DeviceCode),
            },
        ))
        .await
        .map_err(|error| error.to_string())?;
    let mut allow_plaintext = None;
    loop {
        let step = account
            .authenticate()
            .advance(AccountAuthenticateAdvanceRequest {
                allow_plaintext: allow_plaintext.take(),
                flow_id: flow.flow_id.clone(),
            })
            .await
            .map_err(|error| error.to_string())?;
        match step {
            AccountAuthenticateStep::DeviceCode(step) => {
                let minutes = step.expires_in / 60;
                if std::env::var_os("DRY_RUN").is_some() {
                    println!(
                        "got a code for {}, valid for {minutes} minutes",
                        step.verification_uri
                    );
                    account
                        .authenticate()
                        .cancel(flow)
                        .await
                        .map_err(|error| error.to_string())?;
                    break;
                }
                println!(
                    "Open {} on any device and enter {} within {minutes} minutes.",
                    step.verification_uri, step.user_code
                );
            }
            AccountAuthenticateStep::PlaintextConsentRequired(_) => {
                let allowed = std::env::var_os("ALLOW_PLAINTEXT").is_some();
                println!("no keyring here, saving as plain text allowed: {allowed}");
                allow_plaintext = Some(allowed);
            }
            AccountAuthenticateStep::Completed(step) => {
                println!(
                    "signed in, usable for models: {}",
                    step.account.supports_inference
                );
                break;
            }
            AccountAuthenticateStep::Failed(step) => {
                return Err(format!("{:?}: {}", step.reason, step.message));
            }
            AccountAuthenticateStep::OpenUrl(_) => {
                return Err("the runtime wants a browser on this machine".to_owned());
            }
        }
    }
    Ok(())
}

/// Undoes `login`, then checks whether the server still takes the old credential and whether any
/// file below the given folders still contains it.
///
/// The sign-in is shared with the user's other Copilot programs. On Windows the tests used one that
/// was already there, so it must not be removed.
async fn logout(options: &Options, folders: &[String]) -> Result<(), String> {
    if cfg!(windows) {
        return Err("this would sign out all Copilot programs on this PC".to_owned());
    }
    let model = "claude-haiku-5.5";
    let lab = Lab::new(options.clone(), true).await?;
    let old = (&lab.source).fetch(model).await?;
    let runtime = Runtime::start(options).await?;
    let endpoint = runtime.endpoint(model).await.map_err(|e| e.to_string())?;
    let key = endpoint.api_key.ok_or("the endpoint has no key")?;
    let mut signed_out = false;
    for way in [
        "account.logoutCurrent",
        "account.logout",
        "session.account.logout",
    ] {
        match runtime.sign_out(way).await {
            Ok(left) => {
                println!("{way}: saved accounts left: {left}");
                signed_out = left == 0;
            }
            Err(error) => println!("{way}: {error}"),
        }
        if signed_out {
            break;
        }
    }
    if let Err(error) = runtime.stop().await {
        println!("the runtime didn't stop cleanly: {error}");
    }
    if !signed_out {
        // Without a keyring, runtime 1.0.130-9 saves the token in config.json but can't remove it.
        println!("None of them worked. Remove the token by hand, then press Enter.");
        std::io::stdin()
            .read_line(&mut String::new())
            .map_err(|error| error.to_string())?;
    }
    let searched = search(&key, folders);

    let runtime = Runtime::start(options).await?;
    let status = runtime
        .client
        .get_auth_status()
        .await
        .map_err(|error| error.to_string())?;
    println!("signed in after a restart: {}", status.is_authenticated);
    runtime.stop().await?;
    let answer = runs::try_out(&lab, model, &old).await?;
    println!("server's answer to the old credential: {answer}");
    searched
}

/// Searches everything below the given folders for any 12 characters in a row of the credential.
async fn leaks(options: &Options, folders: &[String]) -> Result<(), String> {
    let runtime = Runtime::start(options).await?;
    let endpoint = runtime
        .endpoint("claude-haiku-5.5")
        .await
        .map_err(|error| error.to_string())?;
    let key = endpoint.api_key.ok_or("the endpoint has no key")?;
    runtime.stop().await?;
    search(&key, folders)
}

fn search(key: &str, folders: &[String]) -> Result<(), String> {
    // The first characters only name the kind of credential.
    let pieces: Vec<&[u8]> = key.as_bytes()[4..].windows(12).collect();
    let leaks = |bytes: &[u8]| bytes.windows(12).any(|window| pieces.contains(&window));
    let middle = &key[key.len() / 2 - 6..key.len() / 2 + 6];
    let control = leaks(format!("{{\"a\": \"{middle}\"}}").as_bytes());
    println!("finds 12 characters from the middle in a test text: {control}");
    if !control {
        return Err("the search doesn't work".to_owned());
    }
    let mut open: Vec<PathBuf> = folders.iter().map(PathBuf::from).collect();
    let (mut files, mut hits, mut unreadable) = (0, 0, 0);
    while let Some(path) = open.pop() {
        if path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            match std::fs::read_dir(&path) {
                Ok(entries) => open.extend(entries.flatten().map(|entry| entry.path())),
                Err(_) => unreadable += 1,
            }
        } else if path.is_file() {
            match std::fs::read(&path) {
                Ok(bytes) => {
                    files += 1;
                    if leaks(&bytes) {
                        hits += 1;
                        println!("found in {}", path.display());
                    }
                }
                Err(_) => unreadable += 1,
            }
        }
    }
    println!("{files} files searched, {unreadable} unreadable, credential found in {hits}");
    if hits == 0 {
        Ok(())
    } else {
        Err("the credential was written to disk".to_owned())
    }
}

/// Shows what the raw model list says about endpoints, and when the runtime reports a transport.
async fn transport(options: &Options, models: &[String]) -> Result<(), String> {
    let runtime = Runtime::start(options).await?;
    let list = runtime
        .client
        .call("models.list", Some(json!({})))
        .await
        .map_err(|error| error.to_string())?;
    for model in models {
        let entry = list["models"]
            .as_array()
            .and_then(|entries| entries.iter().find(|entry| entry["id"] == **model))
            .ok_or_else(|| format!("{model} isn't in the list"))?;
        println!("{model}: {entry}");
        for allowed in [None, Some(true), Some(false)] {
            let endpoint = runtime.own_endpoint(model, allowed).await?;
            println!(
                "  websocket {allowed:?}: transport {:?}",
                endpoint.transport
            );
        }
    }
    runtime.stop().await.map(|_| ())
}
