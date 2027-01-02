//! A made-up host with made-up sessions. It says everything as [`Update`]s, like a real one.

#![allow(dead_code)]

use std::time::Duration;

use base64::{Engine as _, prelude::BASE64_STANDARD};
use jiff::{Timestamp, Zoned};
use sepulkit_desktop::link::{Connection, Update};
use sepulkit_link::{
    automations::{self, DefinitionExtra, Details},
    when::When,
};
use sepulkit_transcript::document::Document;
use serde_json::{Value, json};

use crate::sample::{Chat, pictures};

const IDLE: u32 = 1;
const FAILED: u32 = 2;
const WORKS: u32 = 8;
const ASKS: u32 = 24;
const READ: u32 = 32;
const ARCHIVED: u32 = 64;

/// What the user is looking at. Its chat has the name that a [`Chat`] gives to itself.
pub const SESSION: &str = "ahp-session:/1";
const CHAT: &str = "ahp-chat:/1";

/// When the automation "New issues" runs.
const ISSUES: &str = "every weekday at 9:00";

fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("it's what the host would send")
}

fn ago(minutes: u64) -> String {
    let time = Timestamp::now() - Duration::from_secs(60 * minutes);
    time.to_string()
}

pub fn connected() -> Update {
    Update::Connection(Connection::Connected { restarted: false })
}

pub fn about(sign_in: Value) -> Update {
    about_with(sign_in, json!(null))
}

/// `change` is a change to another version that's on its way.
pub fn about_with(sign_in: Value, change: Value) -> Update {
    about_all(sign_in, change, choices("off", "on"))
}

/// For somebody who has never been here before.
pub fn about_new() -> Update {
    about_all(signed_in(), json!(null), choices("open", "open"))
}

fn credits(credits: u64) -> Value {
    json!({ "nanos": credits * 1_000_000_000, "unit": "copilot_ai_credit" })
}

/// What the host does by itself, if the user wants it.
fn choices(import_all: &str, keep_cache: &str) -> Value {
    json!({
        "importAll": import_all,
        "notCopied": { "sessions": 212, "bytes": 6_300_000_000_u64 },
        "keepCache": keep_cache,
        "keeping": {
            "model": "Claude Opus 5.6",
            "tokens": 200_000,
            "cost": credits(4),
            "saved": credits(156),
        },
    })
}

fn about_all(sign_in: Value, change: Value, choices: Value) -> Update {
    let since = Timestamp::now() - Duration::from_secs(40 * 60);
    Update::About(from(json!({
        "instance": "018f0000-0000-7000-8000-000000000000",
        "version": "0.1.0",
        "process": 1,
        "signIn": sign_in,
        "trustedFolders": [r"C:\work\sepulkit", r"C:\work\recipes"],
        "hasChats": true,
        "model": { "id": "claude-opus-5.6", "config": { "thinkingLevel": "high" } },
        "running": {
            "name": VERSION,
            "about": NEWS,
            "since": since.as_millisecond(),
        },
        "change": change,
        "choices": choices,
    })))
}

const KEYS_OF_ANTHROPIC: &str = "https://platform.claude.com/keys/api-keys";
const KEYS_OF_OPENROUTER: &str = "https://openrouter.ai/keys";

fn page_of_anthropic() -> Value {
    json!({
        "address": KEYS_OF_ANTHROPIC,
        "advice": "Under \"Scope\", choose one workspace and not the organization, because Sepulkit can't use a key \
                   for all of it. If you give that workspace a limit of its own, a lost key can't cost more than that.",
    })
}

fn page_of_openrouter() -> Value {
    json!({
        "address": KEYS_OF_OPENROUTER,
        "advice": "Also say there how much it may cost at most. Then a lost key can't cost more than that.",
    })
}

/// The user could have models of these companies.
pub fn about_with_offers(sign_in: Value, is_plain: bool) -> Update {
    let offers = json!([
        {
            "id": "anthropic", "name": "Anthropic", "about": "Claude", "keys": page_of_anthropic(),
            "isPlain": is_plain,
        },
        {
            "id": "openrouter", "name": "OpenRouter", "about": "nearly all models, from many companies",
            "keys": page_of_openrouter(), "isPlain": is_plain,
        },
    ]);
    with_sources(about(sign_in), json!([]), offers)
}

/// The user has keys of both. `problem` is what's wrong with the first one.
pub fn about_with_keys(problem: Option<&str>) -> Update {
    let sources = json!([
        {
            "id": "anthropic", "name": "Anthropic", "models": 9, "keys": page_of_anthropic(),
            "problem": problem, "needsKey": problem.is_some(),
        },
        { "id": "openrouter", "name": "OpenRouter", "models": 316, "keys": page_of_openrouter() },
    ]);
    with_sources(about(signed_in()), sources, json!([]))
}

fn with_sources(mut update: Update, sources: Value, offers: Value) -> Update {
    if let Update::About(about) = &mut update {
        (about.sources, about.offers) = (from(sources), from(offers));
    }
    update
}

/// Those of Copilot, and those of both companies.
pub fn models_with_keys() -> Update {
    let mut update = models();
    if let Update::Models(all) = &mut update {
        let more = [
            (
                "anthropic/claude-opus-5.6",
                "Claude Opus 5.6",
                936_000,
                (5.0, 25.0),
            ),
            (
                "anthropic/claude-sonnet-5.6",
                "Claude Sonnet 5.6",
                936_000,
                (3.0, 15.0),
            ),
            (
                "anthropic/claude-haiku-5.5",
                "Claude Haiku 5.5",
                168_000,
                (1.0, 5.0),
            ),
            (
                "openrouter/deepseek/deepseek-v4",
                "DeepSeek V4",
                256_000,
                (0.28, 0.42),
            ),
            (
                "openrouter/qwen/qwen3.8-max",
                "Qwen3.8 Max",
                256_000,
                (0.0, 0.0),
            ),
        ];
        all.extend(more.map(|(id, name, tokens, (input, output))| {
            let levels = ["low", "medium", "high"];
            let level = json!({ "type": "string", "title": "Thinking", "enum": levels });
            from(json!({
                "id": id, "provider": "sepulkit", "name": name, "maxPromptTokens": tokens,
                "configSchema": { "type": "object", "properties": { "thinkingLevel": level } },
                "_meta": { "sepulkit": { "prices": { "input": input, "output": output } } },
            }))
        }));
    }
    update
}

fn dollars(cents: u64) -> Value {
    let nanos = cents * 1_000_000_000;
    json!({ "nanos": nanos, "inDollars": nanos, "unit": "copilot_ai_credit" })
}

/// Somebody else answers for this model, and isn't free.
pub fn details_with_key() -> Value {
    json!({
        "trusted": true,
        "model": { "id": "anthropic/claude-opus-5.6", "config": { "thinkingLevel": "high" } },
        "context": { "used": 82_400, "limit": 936_000 },
        "cost": dollars(231),
        "costOfNewLevel": dollars(41),
    })
}

pub const VERSION: &str = "20261228-0412-3f0c2b7";
pub const NEWS: &str = "The list of sessions shows how long each agent has been working.";

/// Another version is ready, but some commands are still running.
pub fn waiting() -> Value {
    json!({
        "id": "018f0000-0000-7000-8000-000000000001",
        "to": "20261228-0655-9d1e4a0",
        "waiting": {
            "commands": [
                { "session": "ahp-session:/2", "title": "Run all tests five times" },
                { "session": "ahp-session:/3", "title": "Build the site" },
            ],
            "asks": true,
        },
    })
}

pub fn signed_in() -> Value {
    json!({ "state": "signedIn", "account": "ada", "through": null })
}

pub fn models() -> Update {
    let model = |id: &str, name: &str, levels: &[&str], context: u64| {
        let schema = json!({
            "type": "object",
            "properties": {
                "thinkingLevel": { "type": "string", "title": "Thinking", "enum": levels },
            },
        });
        let mut model = json!({
            "id": id, "provider": "sepulkit", "name": name, "maxPromptTokens": context,
        });
        if !levels.is_empty() {
            model["configSchema"] = schema;
        }
        model
    };
    let all = ["low", "medium", "high", "xhigh", "max"];
    Update::Models(from(json!([
        model("claude-opus-5.6", "Claude Opus 5.6", &all, 200_000),
        model("claude-sonnet-5.6", "Claude Sonnet 5.6", &all, 200_000),
        model("claude-haiku-5.5", "Claude Haiku 5.5", &all, 200_000),
        model("gpt-6.3-astra", "GPT-6.3 Astra", &all, 272_000),
        model("gpt-6.2-sol", "GPT-6.2 Sol", &all, 272_000),
        model("gpt-6-luna", "GPT-6 Luna", &all[..3], 128_000),
        model("gemini-4-neon", "Gemini 4 Neon", &all[..3], 1_000_000),
        model("mai-code-2-flash", "MAI Code 2 Flash", &[], 128_000),
    ])))
}

fn summary(id: &str, title: &str, status: u32, minutes: u64, project: &str) -> Value {
    json!({
        "resource": format!("ahp-session:/{id}"),
        "title": title,
        "status": status,
        "provider": "sepulkit",
        "createdAt": ago(minutes + 60),
        "modifiedAt": ago(minutes),
        "project": { "uri": format!("file:///C:/work/{project}"), "displayName": project },
        "workingDirectories": [format!("file:///C:/work/{project}")],
    })
}

/// `status` is the one of the session that the user is looking at.
pub fn sessions(status: u32) -> Update {
    let day = 24 * 60;
    Update::Sessions(from(json!([
        summary("1", "Drafts survive a crash", status, 3, "sepulkit"),
        summary(
            "2",
            "Measure how long the start takes",
            WORKS,
            11,
            "sepulkit"
        ),
        summary("3", "Release notes for 0.1", ASKS, 26, "sepulkit"),
        summary("4", "Why does the pipe close early?", IDLE, 48, "sepulkit"),
        summary(
            "5",
            "Read the crash reports of last week",
            FAILED,
            95,
            "sepulkit"
        ),
        summary(
            "6",
            "Rename `Place` to `Spot`",
            IDLE | READ,
            190,
            "sepulkit"
        ),
        summary(
            "7",
            "Shorter words in the command line",
            IDLE | READ,
            day,
            "sepulkit"
        ),
        summary(
            "8",
            "Tidy up the tests of the store",
            IDLE | READ,
            day + 90,
            "sepulkit"
        ),
        summary(
            "9",
            "Try another allocator",
            IDLE | READ,
            2 * day,
            "sepulkit"
        ),
        summary(
            "10",
            "Licences of all crates",
            IDLE | READ,
            3 * day,
            "sepulkit"
        ),
        summary("11", "Draw the anchor", IDLE | READ, 4 * day, "sepulkit"),
        summary("20", "Move the site to static pages", IDLE, 70, "website"),
        summary(
            "21",
            "The menu jumps on small screens",
            IDLE | READ,
            5 * day,
            "website"
        ),
        summary(
            "22",
            "Compress the pictures",
            IDLE | READ,
            9 * day,
            "website"
        ),
        summary(
            "30",
            "Sort the recipes by season",
            IDLE | READ,
            2 * day + 50,
            "recipes"
        ),
        summary(
            "31",
            "Import from the old app",
            FAILED | READ,
            12 * day,
            "recipes"
        ),
        summary(
            "40",
            "Summary of the interviews",
            IDLE | READ,
            16 * day,
            "notes"
        ),
        summary(
            "50",
            "First try with GPUI",
            IDLE | READ | ARCHIVED,
            40 * day,
            "sepulkit"
        ),
    ])))
}

/// The agent of this session has started it.
fn started(by: &str, title: &str, mut summary: Value) -> Value {
    let starter = json!({ "session": format!("ahp-session:/{by}"), "title": title });
    summary["_meta"] = json!({ "sepulkit": { "startedBy": starter } });
    summary
}

/// Agents have started others, and some of them have left a lot behind. The user also asks things that have nothing
/// to do with a project.
pub fn families() -> Update {
    let day = 24 * 60;
    let plan = ("60", "Plan the next version");
    let below_plan = |id: &str, title: &str, status: u32, minutes: u64| {
        started(
            plan.0,
            plan.1,
            summary(id, title, status, minutes, "sepulkit"),
        )
    };
    let phone = ("62", "The list on the phone");
    let below_phone = |id: &str, title: &str, status: u32, minutes: u64| {
        started(
            phone.0,
            phone.1,
            summary(id, title, status, minutes, "sepulkit"),
        )
    };
    let hearing = ("70", "Which models can hear a recording?");
    let tests = [
        "Is the voice clear?",
        "Write down what the two voices say",
        "Which instrument plays first?",
        "How many times does the bell ring?",
        "Is there a noise behind the voice?",
        "Which of the two songs is faster?",
        "What language is that?",
        "Is the voice clear? Once more, with noise",
        "Where does the song change its key?",
        "How long is the silence in the middle?",
        "Is this the same voice as before?",
        "What does the last line say?",
    ];
    let tests = tests.iter().zip(0..).map(|(title, number)| {
        let (id, title) = (
            format!("8{number}"),
            format!("You can listen to audio. {title}"),
        );
        let test = summary(&id, &title, IDLE | READ, day + 20 + 7 * number, "sepulkit");
        started(hearing.0, hearing.1, test)
    });
    let left = [
        (
            "90",
            "Check the pictures of the start page",
            IDLE | READ,
            6 * day,
        ),
        (
            "91",
            "Does the search find all of it?",
            IDLE | READ,
            6 * day + 10,
        ),
        (
            "92",
            "Look for mistakes in the last change",
            IDLE,
            6 * day + 30,
        ),
    ];
    let left = left.into_iter().map(|(id, title, status, minutes)| {
        started(
            "gone",
            "A faster start page",
            summary(id, title, status, minutes, "website"),
        )
    });
    let chats = [
        ("100", "How long do lentils have to cook?", IDLE, 34),
        (
            "101",
            "A present for somebody who likes maps",
            IDLE | READ,
            5 * 60,
        ),
        (
            "102",
            "What does “idempotent” mean?",
            IDLE | READ,
            day + 100,
        ),
        (
            "103",
            "Compare three washing machines",
            IDLE | READ,
            3 * day,
        ),
    ];
    let chats = chats.into_iter().map(|(id, title, status, minutes)| {
        let mut chat = summary(id, title, status, minutes, "");
        chat["project"] = Value::Null;
        let folder = format!("file:///C:/Users/ada/AppData/Local/Sepulkit/chats/{id}");
        chat["workingDirectories"] = json!([folder]);
        chat["_meta"] = json!({ "sepulkit": { "isChat": true, "chatFolder": folder } });
        chat
    });
    let own = [
        summary(plan.0, plan.1, WORKS, 2, "sepulkit"),
        below_plan("61", "The window for it", WORKS, 4),
        below_plan(phone.0, phone.1, WORKS, 9),
        below_phone("63", "Measure how it scrolls", ASKS, 6),
        below_phone("64", "Look at it with large letters", IDLE | READ, 50),
        below_plan("65", "What the host has to know for it", IDLE, 31),
        below_plan("66", "Find out how others show it", FAILED, 80),
        below_plan("67", "Words for the release notes", IDLE | READ, 3 * 60),
        summary("1", "Drafts survive a crash", IDLE | READ, 3, "sepulkit"),
        summary("4", "Why does the pipe close early?", IDLE, 48, "sepulkit"),
        summary(hearing.0, hearing.1, IDLE | READ, day, "sepulkit"),
        summary(
            "8",
            "Tidy up the tests of the store",
            IDLE | READ,
            day + 90,
            "sepulkit",
        ),
        summary("20", "Move the site to static pages", IDLE, 70, "website"),
        summary(
            "21",
            "The menu jumps on small screens",
            IDLE | READ,
            5 * day,
            "website",
        ),
        summary(
            "30",
            "Sort the recipes by season",
            IDLE | READ,
            2 * day + 50,
            "recipes",
        ),
    ];
    let all = own.into_iter().chain(tests).chain(left).chain(chats);
    Update::Sessions(from(all.collect()))
}

/// The same sessions, but all of them are Copilot's. That's what a new user has.
pub fn sessions_of_copilot() -> Update {
    let mut update = sessions(IDLE | READ);
    let Update::Sessions(all) = &mut update else {
        return update;
    };
    for session in all {
        let import = json!({ "from": "copilot", "client": "cli" });
        session.meta = from(json!({ "sepulkit": { "import": import } }));
        session.status = IDLE | READ;
    }
    update
}

/// The devices that get in somewhere.
pub fn guests() -> Update {
    Update::Guests(from(json!({
        "devices": [
            {
                "id": "a1", "name": "laptop", "rights": "full", "pairedAt": ago(60 * 24 * 12),
                "connectedSince": ago(95), "lastSeen": ago(0),
            },
            {
                "id": "b2", "name": "living room", "rights": "viewOnly",
                "pairedAt": ago(60 * 24 * 3), "pairedBy": "laptop", "lastSeen": ago(60 * 26),
            },
        ],
        "network": { "port": 7373 },
    })))
}

/// An automation as its host shows it. `how` changes what's usual, and `state` is what has come of it
/// so far.
fn automation(name: &str, prompt: &str, how: Details, runs: Vec<Value>, state: Value) -> Value {
    let now = Zoned::now();
    let mut definition = automations::define(name, prompt);
    how.apply(&mut definition, &now)
        .expect("everybody understands that");
    let mut extra = DefinitionExtra::of(&definition);
    extra.session.clone_from(&how.session);
    extra.put_into(&mut definition);
    definition.session.working_directories = how.folder.map(|folder| vec![folder]);
    definition.enabled = state["problem"].is_null();
    let when = how.when.and_then(|when| When::read(&when, &now).ok());
    let next = when.and_then(|when| when.next(now.timestamp()));
    let next = next.filter(|_| definition.enabled);
    json!({
        "resource": format!("ahp-automation:/{}", name.replace(' ', "-").to_lowercase()),
        "definition": definition,
        "nextRunAt": next.map(|next| next.to_string()),
        "runs": runs,
        "operations": [],
        "createdAt": ago(60 * 24 * 40),
        "modifiedAt": ago(60 * 24 * 40),
        "_meta": { "sepulkit": state },
    })
}

/// How many minutes ago it was the last time.
fn minutes_since(when: &str) -> u64 {
    let now = Zoned::now();
    let when = When::read(when, &now).expect("everybody understands that");
    let mut last = now.timestamp() - Duration::from_secs(8 * 24 * 60 * 60);
    while let Some(next) = when.next(last).filter(|next| *next <= now.timestamp()) {
        last = next;
    }
    now.timestamp()
        .duration_since(last)
        .as_secs()
        .unsigned_abs()
        / 60
}

/// `status` is AHP's, such as `completed`.
fn run(status: &str, session: &str, minutes: u64, said: &str) -> Value {
    json!({
        "resource": format!("ahp-automation-run:/{session}"),
        "automation": "ahp-automation:/a",
        "origin": { "kind": "trigger", "triggerId": "time-1", "scheduledFor": ago(minutes) },
        "lifecycle": {
            "status": status,
            "createdAt": ago(minutes),
            "startedAt": ago(minutes),
            "completedAt": ago(minutes.saturating_sub(4)),
            "error": { "errorType": "other", "message": said },
        },
        "primarySession": format!("ahp-session:/{session}"),
        "sessionCount": 1,
        "_meta": { "sepulkit": { "turn": "", "said": said } },
    })
}

/// The session of a run, in which the user hasn't done anything.
fn session_of(automation: &str, mut summary: Value) -> Update {
    summary["origin"] = json!({
        "kind": "automation", "automation": format!("ahp-automation:/{automation}"),
        "run": "ahp-automation-run:/1",
    });
    summary["_meta"] = json!({ "sepulkit": { "onlyRun": true } });
    Update::SessionAdded(from(summary))
}

fn all_automations(entries: Vec<Value>) -> Update {
    Update::Automations(from(json!({ "entries": entries })))
}

fn how(when: &str, project: &str) -> Details {
    Details {
        when: Some(when.into()),
        folder: Some(format!("file:///C:/work/{project}")),
        ..Details::default()
    }
}

/// Prompts that start by themselves, and the sessions of their runs.
pub fn automations() -> Vec<Update> {
    let every_day = minutes_since(ISSUES);
    let every_week = minutes_since("every Monday at 7:00");
    let mut issues = automation(
        "New issues",
        "Look at the issues that are new since the last run. Say which ones are urgent, and why. If \
         one is easy to fix, do that on a branch of its own.",
        how(ISSUES, "website"),
        vec![run(
            "completed",
            "60",
            every_day,
            "Three new issues, and one of them is urgent.",
        )],
        json!({ "costOfDay": credits(6), "costOfMonth": credits(94), "allowsAll": true }),
    );
    issues["definition"]["session"]["model"] =
        json!({ "id": "claude-haiku-5.5", "config": { "thinkingLevel": "low" } });
    let build = automation(
        "The release build",
        "Look whether the build is through. If it is, finish the release notes.",
        Details {
            once: true,
            look: Some("gh run view 8142 --json conclusion -q .conclusion".into()),
            session: Some("ahp-session:/3".into()),
            folder: None,
            ..how("every 2 minutes", "")
        },
        Vec::new(),
        json!({ "lookedAt": ago(minutes_since("every 2 minutes")) }),
    );
    let dependencies = automation(
        "Update the dependencies",
        "Update all dependencies, run the tests, and commit what works.",
        how("every Monday at 7:00", "recipes"),
        vec![run("running", "61", every_week, "")],
        json!({ "costOfMonth": credits(31) }),
    );
    let summary_of_week = automation(
        "Summary of the week",
        "Sum up what has changed this week, for people who don't know the code.",
        Details {
            session: Some("ahp-session:/99".into()),
            folder: None,
            ..how("every Friday at 17:00", "")
        },
        vec![run(
            "completed",
            "99",
            minutes_since("every Friday at 17:00"),
            "Drafts survive a crash now, and the start takes half as long.",
        )],
        json!({
            "problem": "Its session was deleted.",
            "lostSession": { "folder": "file:///C:/work/sepulkit" },
            "costOfMonth": credits(8),
        }),
    );
    let of_issues = summary(
        "60",
        "New issues",
        IDLE,
        every_day.saturating_sub(4),
        "website",
    );
    let of_dependencies = summary(
        "61",
        "Update the dependencies",
        ASKS,
        every_week.saturating_sub(4),
        "recipes",
    );
    vec![
        session_of("new-issues", of_issues),
        session_of("update-the-dependencies", of_dependencies),
        all_automations(vec![issues, build, dependencies, summary_of_week]),
    ]
}

/// What automations have done while nobody was there: one has six results, one has a single one, one has
/// failed, and one needs the user.
pub fn unread_runs() -> Vec<Update> {
    let issues = [
        "Two new issues, and one of them is urgent: nobody can sign in.",
        "One new issue. It's a question about the menu.",
        "Nobody has written anything since the last run, but #212 is still open.",
        "Four new issues. Three of them are about the same mistake in the search.",
        "One new issue, and it's already repaired.",
        "Two new issues about small screens.",
    ];
    let (mut updates, mut entries) = (Vec::new(), Vec::new());
    let mut add = |name: &str, project: &str, when: &str, runs: &[(u32, u64, &str)]| {
        let id = name.replace(' ', "-").to_lowercase();
        let runs = runs
            .iter()
            .enumerate()
            .map(|(index, (status, minutes, said))| {
                let session = format!("{id}-{index}");
                let summary = summary(&session, name, *status, *minutes, project);
                updates.push(session_of(&id, summary));
                let lifecycle = match *status & (WORKS | FAILED) {
                    0 => "completed",
                    FAILED => "failed",
                    _ => "running",
                };
                run(lifecycle, &session, *minutes, said)
            });
        let runs = runs.collect();
        let state = json!({ "costOfMonth": credits(31) });
        entries.push(automation(name, "Look", how(when, project), runs, state));
    };
    let hours = (0..).map(|hour| 14 + 60 * hour);
    let issues: Vec<_> = hours
        .zip(issues)
        .map(|(at, said)| (IDLE, at, said))
        .collect();
    add("New issues", "website", "every hour", &issues);
    let slow = "The nightly build needs 40 minutes. Most of that is the tests of the store.";
    let nightly = [(IDLE, 330, slow)];
    add("Nightly build", "sepulkit", "every day at 3:00", &nightly);
    let backups = [
        (FAILED, 200, "There's no folder D:\\backup."),
        (IDLE | READ, 1_640, "All of them are there."),
    ];
    add(
        "Look at the backups",
        "notes",
        "every day at 6:00",
        &backups,
    );
    let dependencies = [
        (ASKS, 75, ""),
        (
            IDLE,
            1_515,
            "All 41 are up to date, and the tests are fine.",
        ),
    ];
    add(
        "Update the dependencies",
        "recipes",
        "every day at 8:00",
        &dependencies,
    );
    updates.push(all_automations(entries));
    updates
}

/// The user is looking at the run of an automation, and has allowed everything there.
pub fn run_without_questions() -> Vec<Update> {
    let minutes = minutes_since(ISSUES).saturating_sub(4);
    let mut details = details(true, 21_000);
    (details["allowsAll"], details["forAllRuns"]) = (true.into(), true.into());
    vec![
        session_of(
            "new-issues",
            summary("1", "New issues", IDLE | READ, minutes, "website"),
        ),
        session("New issues", details),
        chat(&automatic()),
    ]
}

/// Two of them go on in [`SESSION`].
pub fn automations_in_session() -> Update {
    let here = |name: &str, when: &str| {
        let how = Details {
            session: Some(SESSION.into()),
            folder: None,
            ..how(when, "")
        };
        automation(name, "Look at the drafts.", how, Vec::new(), json!({}))
    };
    all_automations(vec![
        here("Look for lost drafts", "every day at 9:00"),
        here("Clean up", "every Friday at 17:00"),
    ])
}

/// These only go on if the user does something about it.
pub fn stuck_automations() -> Update {
    let mut halted = run("failed", "5", minutes_since("every day at 8:00"), "");
    halted["lifecycle"]["error"]["errorType"] = "limit".into();
    let reports = automation(
        "Crash reports",
        "Read the crash reports of the last day. Repair what you can.",
        Details {
            limit: Some("20".into()),
            ..how("every day at 8:00", "sepulkit")
        },
        vec![halted],
        json!({ "isAtLimit": true, "costOfDay": credits(20), "costOfMonth": credits(74) }),
    );
    let when = "tomorrow at 10:00";
    let tomorrow = When::read(when, &Zoned::now()).ok();
    let tomorrow = tomorrow.and_then(|when| when.next(Timestamp::now()));
    let tomorrow = tomorrow.map(|time| time.to_string());
    let again = automation(
        "Look at the fix again",
        "Look whether the crash is gone.",
        Details {
            once: true,
            session: Some("ahp-session:/5".into()),
            folder: None,
            ..how(when, "")
        },
        Vec::new(),
        json!({ "isAtLimit": true, "paidBy": "Crash reports", "onlyTime": &tomorrow }),
    );
    let archived = automation(
        "Tidy up",
        "Remove what nobody needs any more.",
        Details {
            session: Some("ahp-session:/50".into()),
            folder: None,
            ..how("every Friday at 17:00", "")
        },
        Vec::new(),
        json!({
            "problem": "Its session is archived. Once it's out of the archive, this goes on.",
            "costOfMonth": credits(12),
        }),
    );
    let lost = automation(
        "Call the printer",
        "Remind me to call the printer about the posters.",
        Details {
            once: true,
            session: Some("ahp-session:/99".into()),
            folder: None,
            ..how(when, "")
        },
        Vec::new(),
        json!({ "lostSession": {}, "onlyTime": tomorrow }),
    );
    all_automations(vec![reports, again, archived, lost])
}

/// The same on another device.
pub fn automations_there() -> Vec<Update> {
    let backups = automation(
        "Look at the backups",
        "Look whether last night's backup is there and can be read.",
        Details {
            when: Some("every day at 3:00".into()),
            folder: Some("file:///srv/monitoring".into()),
            ..Details::default()
        },
        vec![run(
            "failed",
            "62",
            minutes_since("every day at 3:00"),
            "There's no folder /srv/backup.",
        )],
        json!({
            "problem": "It has failed 3 times in a row. The last time: There's no folder /srv/backup.",
            "costOfMonth": { "nanos": 4_200_000_000_u64, "unit": "copilot_ai_credit" },
        }),
    );
    vec![all_automations(vec![backups])]
}

/// A device with an older version.
pub fn no_automations() -> Update {
    Update::Gone(automations::AUTOMATIONS.into())
}

/// The sessions on another device, which has other paths. The user is looking at the first one.
pub fn sessions_there(status: u32) -> Update {
    let day = 24 * 60;
    let summary = |id: &str, title: &str, status: u32, minutes: u64, project: &str| {
        let mut summary = summary(id, title, status, minutes, project);
        let uri = json!(format!("file:///home/ada/{project}"));
        summary["workingDirectories"] = json!([uri]);
        summary["project"]["uri"] = uri;
        summary
    };
    Update::Sessions(from(json!([
        summary("1", "Drafts survive a crash", status, 5, "sepulkit"),
        summary(
            "2",
            "Why is the nightly build so slow?",
            IDLE,
            40,
            "sepulkit"
        ),
        summary("3", "Renew the certificate", IDLE | READ, 100, "gateway"),
        summary("4", "Backups to the new disk", IDLE | READ, day, "gateway"),
    ])))
}

/// `rights` is `full` or `viewOnly`.
pub fn welcome(rights: &str) -> Update {
    Update::Welcome(from(json!({
        "instance": "018f0000-0000-7000-8000-000000000001",
        "version": "0.1.0",
        "process": 1,
        "rights": rights,
        "home": "file:///home/ada",
        "pathStyle": "posix",
    })))
}

pub fn away() -> Update {
    let problem = "Can't reach server. It doesn't answer. Maybe it's off, or one of the two isn't \
                   in the network.";
    Update::Connection(Connection::NoHost(problem.into()))
}

/// So many quiet sessions in a few projects.
pub fn many_sessions(count: usize) -> Update {
    let projects = [
        "sepulkit", "website", "recipes", "notes", "garden", "tools", "travel",
    ];
    let sessions = (1..=count).map(|index| {
        let title = format!("Something that was done a while ago, number {index}");
        let project = projects[index * index % projects.len()];
        let status = if index % 17 == 0 { WORKS } else { IDLE | READ };
        summary(
            &index.to_string(),
            &title,
            status,
            7 * index as u64,
            project,
        )
    });
    Update::Sessions(from(sessions.collect()))
}

/// The state of [`SESSION`]. `details` are what only Sepulkit says about it.
pub fn session(title: &str, details: Value) -> Update {
    Update::Session {
        session: SESSION.into(),
        state: from(json!({
            "provider": "sepulkit",
            "title": title,
            "status": 1,
            "lifecycle": "ready",
            "activeClients": [],
            "defaultChat": CHAT,
            "chats": [{ "resource": CHAT, "title": "Chat", "status": 1, "modifiedAt": ago(3) }],
            "workingDirectories": ["file:///C:/work/sepulkit"],
            "_meta": { "sepulkit": details },
        })),
    }
}

/// A session that comes from Copilot's own app, with what its sub-agents did.
pub fn imported(title: &str, more: Value) -> Update {
    let mut update = session(title, more);
    let Update::Session { state, .. } = &mut update else {
        return update;
    };
    let names = [
        "Find out where drafts are saved",
        "Look for other places with the same mistake",
        "Review the change",
    ];
    for (index, name) in (2_u64..).zip(names) {
        state.chats.push(from(json!({
            "resource": format!("ahp-chat:/1/{index}"),
            "title": name,
            "status": if index == 4 { WORKS } else { IDLE },
            "modifiedAt": ago(40 - 5 * index),
            "origin": { "kind": "tool", "chat": CHAT, "toolCallId": index.to_string() },
            "interactivity": "read-only",
        })));
    }
    update
}

pub fn details(is_trusted: bool, used: u64) -> Value {
    json!({
        "trusted": is_trusted,
        "model": { "id": "claude-opus-5.6", "config": { "thinkingLevel": "high" } },
        "context": { "used": used, "limit": 200_000 },
        "cost": { "nanos": 12_400_000_000_u64, "unit": "copilot_ai_credit" },
    })
}

pub fn chat(chat: &Chat) -> Update {
    Update::Chat {
        chat: CHAT.into(),
        state: Box::new(chat.state.clone()),
        document: Box::new(Document::new(&chat.state)),
    }
}

/// Its agent lets others work for it, and nothing asks the user.
pub fn details_with_others() -> Value {
    let mut details = details(true, 82_400);
    details["allowsAll"] = true.into();
    details["together"] = json!({ "cost": credits(3_412), "others": 4 });
    details
}

/// Another level isn't free with this model.
pub fn details_with_price() -> Value {
    json!({
        "trusted": true,
        "model": { "id": "gemini-4-neon", "config": { "thinkingLevel": "medium" } },
        "context": { "used": 214_000, "limit": 1_000_000 },
        "cost": { "nanos": 91_300_000_000_u64, "unit": "copilot_ai_credit" },
        "costOfNewLevel": { "nanos": 64_200_000_000_u64, "unit": "copilot_ai_credit" },
    })
}

/// A conversation that has come to an end.
pub fn conversation() -> Chat {
    let start = Timestamp::now() - Duration::from_secs(34 * 60);
    let mut chat = Chat::starting(start);
    chat.prompt(
        "When the app is killed while I'm typing, the last words are gone. Please make sure that \
         a draft is **never older than a second**, and add a test.",
    );
    let id = chat.think("");
    chat.thought(
        &id,
        "The draft is saved when the editor loses the focus. So a crash while typing loses \
         everything since then.",
        Some(6_000),
    );
    chat.say("I'll look at how drafts are saved now.");
    chat.read(
        "crates/sepulkit-desktop/src/store.rs",
        "pub fn save(&self, draft: &Draft) {\n    self.sender.send(draft.clone());\n}\n",
    );
    chat.command(
        "rg -n \"fn save\" crates",
        "crates/sepulkit-desktop/src/store.rs:41",
        0,
        90,
    );
    chat.say(
        "`Store::save` is only called when the editor loses the focus. I'll save after every \
         change instead, but at most every 400 ms, and never on the UI thread.",
    );
    chat.edit(
        "crates/sepulkit-desktop/src/store.rs",
        "@@ -38,7 +38,13 @@\n impl Store {\n-    /// Saves the draft when the editor loses the \
         focus.\n-    pub fn save(&self, draft: &Draft) {\n-        self.sender.send(draft.clone());\
         \n+    /// Saves it soon, and waits for nothing.\n+    pub fn save_soon(&self, draft: Draft) \
         {\n+        self.next.lock().replace(draft);\n+        self.wake.notify_one();\n     }\n",
    );
    chat.command(
        "cargo test -p sepulkit-desktop store",
        "running 4 tests\ntest store::a_draft_is_there_after_a_kill ... ok\ntest result: ok. 4 \
         passed; 0 failed",
        0,
        8_400,
    );
    chat.say(
        "A draft is now on the disk **at most 400 ms** after you've typed it.\n\n- The store \
         keeps only the newest draft of each session and writes it on its own thread.\n- It \
         writes to a new file first and then replaces the old one, so a crash can't leave half \
         a draft.\n- The new test kills the app while somebody is typing:\n\n```rust\n#[test]\nfn \
         a_draft_is_there_after_a_kill() {\n    let app = App::start();\n    app.type_text(\"half \
         a sen\");\n    app.kill_after(Duration::from_millis(500));\n    \
         assert_eq!(App::start().draft(), \"half a sen\");\n}\n```\n\nIt has passed 200 times in a \
         row.",
    );
    chat.usage(2_100_000_000);
    chat.end(96_000);
    chat.prompt("Does that also work for pictures in a prompt?");
    chat.say(
        "Yes. A picture is saved once, under the hash of its content, before the draft that \
         mentions it. So the draft stays small, and a picture that you've pasted is there again \
         after a restart.",
    );
    chat.usage(400_000_000);
    chat.end(7_000);
    chat
}

/// One call has changed several files.
pub fn with_edits() -> Chat {
    let start = Timestamp::now() - Duration::from_secs(12 * 60);
    let mut chat = Chat::starting(start);
    chat.prompt("`save` doesn't save at once. Please find a better name for it.");
    let diff = "@@ -42,3 +42,3 @@\n     /// Saves it a moment later.\n-    pub fn save(&self, draft: Draft) {\n+    \
                pub fn save_soon(&self, draft: Draft) {\n         self.next.lock().replace(draft);\n";
    chat.edit_all(&[
        ("crates/sepulkit-desktop/src/store.rs", diff, 1, 1),
        (
            "crates/sepulkit-desktop/src/view/pane/composer/attachments.rs",
            diff,
            4,
            4,
        ),
        ("crates/sepulkit-desktop/tests/drafts.rs", diff, 12, 7),
    ]);
    chat.command(
        "cargo test -p sepulkit-desktop",
        "test result: ok. 214 passed; 0 failed",
        0,
        9_100,
    );
    chat.say("It's called `save_soon` now, in all three files.");
    chat.usage(1_200_000_000);
    chat.end(48_000);
    chat
}

/// The agent wants to do that where it has to ask.
pub fn asking_for_edits() -> Chat {
    let start = Timestamp::now() - Duration::from_secs(60);
    let mut chat = Chat::starting(start);
    chat.prompt("Use the port 8443 everywhere, please.");
    let id = chat.plan("edit");
    let changes = json!([
        { "path": "C:/Tools/proxy/proxy.toml", "old_text": "port = 443\n", "new_text": "port = 8443\n" },
        { "path": "C:/Tools/proxy/README.md", "old_text": ":443", "new_text": ":8443", "all": true },
    ]);
    let title = "Edit C:\\Tools\\proxy\\proxy.toml and 1 more file";
    let reason = "This is outside of the session's folder.";
    chat.ask(&id, title, json!({ "changes": changes }), reason);
    chat
}

/// A conversation in which turns have changed something, filled by `sample::outcome`.
pub fn with_outcomes(fill: fn(&mut Chat)) -> Chat {
    let mut chat = Chat::starting(Timestamp::now() - Duration::from_secs(52 * 60));
    fill(&mut chat);
    chat
}

/// A run of an automation.
pub fn automatic() -> Chat {
    let start = Timestamp::now() - Duration::from_secs(60 * minutes_since(ISSUES));
    let mut chat = Chat::starting(start);
    chat.start(json!({
        "text": "Look at the issues that are new since the last run. Say which ones are urgent, and \
                 why. If one is easy to fix, do that on a branch of its own.",
        "origin": { "kind": "automation" },
        "attachments": [{
            "type": "simple", "label": "What the command has printed",
            "modelRepresentation": "+ #212 The menu is empty\n+ #213 Two typos",
        }],
        "_meta": { "sepulkit": { "sender": "New issues" } },
    }));
    chat.command(
        "gh issue view 212 --comments",
        "The menu is empty\nSince the last release, the menu has no entries on phones.",
        0,
        640,
    );
    chat.say(
        "Three new issues, and one of them is urgent.\n\n1. **#212 The menu is empty** on phones \
         since the last release. That's urgent, because nobody gets anywhere from the start page.\n\
         2. **#213 Two typos** are repaired on the branch `typos`.\n3. **#214** is a question. It \
         can wait.",
    );
    chat.usage(1_300_000_000);
    chat.end(74_000);
    chat
}

fn in_background(id: &str, kind: &str, command: &str, minutes: u64) -> Value {
    json!({
        "id": id, "kind": kind, "command": command, "startedAt": ago(minutes),
        "file": "file:///C:/temp/1.txt",
    })
}

pub fn server() -> Value {
    in_background("1", "server", "npm run dev -- --port 5173", 132)
}

/// The agent waits for it, unless somebody has stopped it.
pub fn build(is_awaited: bool) -> Value {
    let command = "cargo test --workspace --release -- --include-ignored";
    let mut build = in_background("2", "task", command, 4);
    build["awaited"] = is_awaited.into();
    build
}

/// A server that has ended by itself.
pub fn broken() -> Value {
    let mut server = in_background("3", "server", "python -m http.server 8080", 9);
    server["ended"] = json!({ "how": "exited", "code": 1 });
    server
}

/// The list, with this in the background of [`SESSION`] and of another one.
pub fn sessions_with_background(all: &[Value]) -> Update {
    let mut update = sessions(IDLE | READ);
    let Update::Sessions(sessions) = &mut update else {
        return update;
    };
    for (session, background) in [(0, all), (6, &[server()][..]), (12, &[broken()])] {
        let meta = json!({ "sepulkit": { "background": background } });
        sessions[session].meta = from(meta);
    }
    update
}

/// The agent has left something running.
pub fn with_background(is_stopped: bool) -> Chat {
    let start = Timestamp::now() - Duration::from_secs(150 * 60);
    let mut chat = Chat::starting(start);
    chat.prompt("Start the site, and run all tests while I look at it.");
    chat.command_in_background("npm run dev -- --port 5173", "server");
    chat.command_in_background("cargo build --release", "task");
    chat.say("The site is at http://localhost:5173. I'm building it for the tests.");
    chat.usage(300_000_000);
    chat.end(9_000);
    let end = "This has ended after 4 min with exit code 101: `cargo build --release`\nerror[E0308]: \
               mismatched types\n  --> crates/sepulkit-store/src/lib.rs:41:9\n   |\n41 |         \
               0\n   |         ^ expected `Option<u64>`, found integer\nIts output: C:\\temp\\2.txt";
    chat.start(json!({ "text": end, "origin": { "kind": "systemNotification" } }));
    chat.say("I'll repair that first.");
    chat.command_in_background(
        "cargo test --workspace --release -- --include-ignored",
        "task",
    );
    chat.note(
        &end.replace("build", "doc"),
        json!({ "kind": "background" }),
    );
    chat.say("Now all tests run.");
    chat.usage(200_000_000);
    if is_stopped {
        chat.stop(8_000);
    } else {
        chat.end(8_000);
    }
    chat
}

/// A made-up image, right in the chat. So nobody has to load it.
fn image(content: &[u8]) -> String {
    format!("data:image/png;base64,{}", BASE64_STANDARD.encode(content))
}

/// A conversation about images.
pub fn images() -> Chat {
    let start = Timestamp::now() - Duration::from_secs(12 * 60);
    let mut chat = Chat::starting(start);
    let attached = |name: &str, content: &[u8]| {
        json!({
            "type": "resource", "label": name, "uri": image(content), "contentType": "image/png",
        })
    };
    chat.start(json!({
        "text": "The sidebar has another width since the last update. What has changed?",
        "origin": { "kind": "user" },
        "attachments": [
            attached("before.png", &pictures::window(2, 1_920, 1_080)),
            attached("after.png", &pictures::window(7, 1_920, 1_080)),
        ],
    }));
    chat.say("I'll look at it in all themes.");
    for number in 1..=9 {
        let size = (1_600, 900 + number % 3 * 200);
        let content = pictures::window(number as usize, size.0, size.1);
        chat.look_at(&format!("shots/theme-{number}.png"), &image(&content));
    }
    chat.say("The sidebar had lost its width. And here's a picture for the start page:");
    let landscape = image(&pictures::landscape(0, 1_536, 1_024));
    let title = "Generate an image: a quiet landscape in the evening";
    chat.make_images("image_generation", title, &[&landscape]);
    chat.say("Shall I put it into the app?");
    chat.usage(230_000_000);
    chat.end(74_000);
    chat.start(json!({
        "text": "And this one?",
        "origin": { "kind": "user" },
        "attachments": [
            attached("logo on nothing.png", &pictures::drawing(600, 300)),
            attached("half of it.png", &pictures::drawing(600, 300)[..900]),
        ],
    }));
    chat.say("The first one is a drawing without a background. The second one is damaged.");
    chat.usage(40_000_000);
    chat.end(9_000);
    chat
}

/// The agent shows what it has made, in the middle of its answer.
pub fn answer_with_images() -> Chat {
    let mut chat = Chat::starting(Timestamp::now() - Duration::from_secs(4 * 60));
    chat.prompt("Make the start page wider, please, and show me how it looks.");
    chat.command("npm run shots", "3 pages in 3 sizes\n", 0, 4_200);
    let show = |chat: &mut Chat, address: &str, number: usize, size: (u32, u32)| {
        let content = image(&pictures::window(number, size.0, size.1));
        chat.find_image(address, &content, Some(size));
    };
    chat.say("It has 200 pixels more now:\n\n![The start page](shots/start.png)\n\n");
    show(&mut chat, "shots/start.png", 3, (1_600, 900));
    chat.say(
        "On small screens, nothing changes, because it was as wide as they are already:\n\n\
         ![On a tablet](shots/tablet.png) ![On a phone](shots/phone.png)\n\n",
    );
    show(&mut chat, "shots/tablet.png", 5, (1_180, 820));
    show(&mut chat, "shots/phone.png", 8, (390, 844));
    chat.say("Shall I do the same with the settings?");
    chat.usage(310_000_000);
    chat.end(52_000);
    chat
}

/// Where the host has these recordings.
fn recording(name: &str, millis: u64) -> String {
    format!("x-sepulkit-content:/blob/{name}?millis={millis}")
}

/// The user has sent a recording and named another one, the agent has heard some, and its answer has two.
pub fn recordings() -> Chat {
    let mut chat = Chat::starting(Timestamp::now() - Duration::from_secs(6 * 60));
    let text = "The jump should sound shorter than `sounds/jump.wav`, and the ending sadder than this one.";
    let jump = "`sounds/jump.wav`";
    let start = text.find(jump).unwrap_or_default();
    let file = json!({ "path": "sounds/jump.wav", "label": "jump.wav" });
    chat.start(json!({
        "text": text,
        "origin": { "kind": "user" },
        "attachments": [{
            "type": "resource", "label": "ending-1.ogg", "uri": recording("ending-1", 156_000),
            "contentType": "audio/ogg",
        }],
        "_meta": { "sepulkit": { "chips": [
            { "start": start, "end": start + jump.len(), "file": file },
        ] } },
    }));
    chat.say("I'll make a few of them and listen to each.");
    chat.command("python sounds/make.py", "5 sounds\n", 0, 2_300);
    for (name, millis) in [
        ("jump-1.ogg", 310),
        ("jump-2.ogg", 280),
        ("jump-3.ogg", 420),
        ("ending-2.ogg", 161_000),
        ("ending-3.ogg", 163_400),
    ] {
        chat.hear(&format!("sounds/{name}"), &recording(name, millis));
    }
    chat.say(
        "The new jump is a third shorter, and brighter:\n\n![Jump](sounds/jump-2.ogg)\n\nThe ending keeps \
         the melody, but in a minor key and without the drums:\n\n![The ending](sounds/ending-3.ogg)\n\n",
    );
    let content = |name: &str| format!("x-sepulkit-content:/blob/{name}");
    chat.find_recording("sounds/jump-2.ogg", &content("jump-2.ogg"), Some(280));
    chat.find_recording(
        "sounds/ending-3.ogg",
        &content("ending-3.ogg"),
        Some(163_400),
    );
    chat.say("Shall I put both into the game?");
    chat.usage(190_000_000);
    chat.end(41_000);
    chat
}

/// The agent is at work, and two more prompts wait.
pub fn at_work() -> Chat {
    let mut chat = conversation();
    chat.prompt("Then do the same for the scroll position of every session.");
    let id = chat.think("");
    chat.thought(&id, "Where is the scroll position?", Some(3_000));
    chat.say(
        "The transcript knows the position as a turn and an offset, so it can be saved next to \
         the draft. I'll add it to the store and then run all tests.",
    );
    chat.read(
        "crates/sepulkit-transcript/src/scroll.rs",
        "pub struct Scroll {}\n",
    );
    let id = chat.plan("shell");
    chat.run(
        &id,
        "Run cargo test --workspace",
        json!({ "command": "cargo test --workspace" }),
    );
    chat.print(
        &id,
        "   Compiling sepulkit-desktop v0.1.0\n    Finished in 12.41s\n     Running 212 tests",
    );
    let wait = |chat: &mut Chat, id: &str, kind: &str, text: &str| {
        chat.act(json!({
            "type": "chat/pendingMessageSet",
            "kind": kind,
            "id": id,
            "message": { "text": text, "origin": { "kind": "user" } },
        }));
    };
    wait(&mut chat, "w1", "queued", "Update the README, too");
    wait(
        &mut chat,
        "w2",
        "queued",
        "And then commit everything with a short message",
    );
    wait(
        &mut chat,
        "w0",
        "steering",
        "Leave out the archived sessions",
    );
    chat
}

/// The same while an automation waits for its turn.
pub fn before_a_run() -> Chat {
    let mut chat = at_work();
    chat.act(json!({
        "type": "chat/pendingMessageSet", "kind": "queued", "id": "w3",
        "message": {
            "text": "Look whether the build is through. If it is, finish the release notes.",
            "origin": { "kind": "automation" },
            "_meta": { "sepulkit": { "sender": "The release build" } },
        },
    }));
    chat
}

/// An automation is at work in the session of the user.
pub fn in_a_run() -> Chat {
    let mut chat = conversation();
    chat.start(json!({
        "text": "Look whether the build is through. If it is, finish the release notes.",
        "origin": { "kind": "automation" },
        "_meta": { "sepulkit": { "sender": "The release build" } },
    }));
    let id = chat.plan("shell");
    let command = "gh run view 8142 --log-failed";
    chat.run(
        &id,
        &format!("Run {command}"),
        json!({ "command": command }),
    );
    chat
}

/// The agent wants to do something that the user has to allow.
pub fn asking() -> Chat {
    let mut chat = conversation();
    chat.prompt("Fine. Publish it.");
    chat.say("Everything is committed. I'd now push the branch and make a release from it.");
    let id = chat.plan("shell");
    chat.ask(
        &id,
        "Run git push origin main --tags",
        json!({ "command": "git push origin main --tags" }),
        "This publishes commits and tags. Other people may have them right after that.",
    );
    chat
}
