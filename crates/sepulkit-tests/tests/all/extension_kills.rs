//! Hosts die at random moments while extensions work and while new versions take over. No call runs
//! twice, whatever an agent or a user was told stays true, and no version gets lost.
//!
//! `SEPULKIT_KILLS` says how many hosts have to die.

use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use ahp_types::state::{ToolCallState, Turn};
use sepulkit_link::{
    client::Failure,
    extension::{self, CallEnding, CallExtra},
    extensions::{
        self as link, AboutExtension, CommandDone, ExtensionSource, ExtensionVersions,
        PublishExtension, PublishResult, RunCommand,
    },
};
use sepulkit_tests::{
    dice::Dice,
    script::{calls as step, prompt},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    extensions::{click, panel, start},
    rig::{Rig, Talk, calls, is_complete},
};

const SESSIONS: u64 = 3;

fn keeper(number: u32) -> String {
    r#"
// Number NUMBER
import { button, column, extension, sleep, text } from "sepulkit";

export default extension({
  name: "keeper",
  description: "Keeps what it gets.",
  needs: { folders: { ".": { access: "write", why: "It's a test" } } },
  sessionState: { kept: [] as string[], clicks: 0 },
  sharedState: {} as Record<string, number>,
  tools: {
    keep: {
      description: "Keeps something.",
      parameters: { id: { type: "string" }, ms: { type: "integer" } },
      async run({ id, ms }, { session, sessionState, sharedState }) {
        await session.writeFile(`kept/${id}/${Math.random()}`, "");
        await sleep(ms);
        sessionState.kept.push(id);
        sharedState[session.id] = (sharedState[session.id] ?? 0) + 1;
        await sleep(ms);
        return `Kept ${id}.`;
      },
    },
  },
  commands: {
    all: {
      title: "What it has",
      run: (_, { session, sessionState, sharedState }) =>
        JSON.stringify({ ...sessionState, shared: sharedState[session.id] ?? 0 }),
    },
  },
  panels: {
    main: {
      title: "Kept",
      view: ({ sessionState }) =>
        column([
          text(`${sessionState.kept.length} kept, ${sessionState.clicks} clicks`),
          button({ id: "more", label: "More", onClick: () => void sessionState.clicks++ }),
        ]),
    },
  },
});
"#
    .replace("NUMBER", &number.to_string())
}

/// What the extension says that it has.
#[derive(Debug, Deserialize)]
struct Kept {
    kept: Vec<String>,
    clicks: u32,
    shared: usize,
}

struct World {
    rig: Rig,
    is_over: AtomicBool,
}

impl World {
    fn goes_on(&self) -> bool {
        !self.is_over.load(Ordering::Relaxed)
    }

    /// An agent that has much to keep. Returns how many turns it has had.
    async fn work(&self, talk: &Talk, mut dice: Dice) -> usize {
        let mut client = self.rig.client().await;
        client.open(talk, Some(3)).await;
        let mut turns = 0;
        while self.goes_on() {
            let mut steps = Vec::new();
            for _ in 0..1 + dice.below(3) {
                let wanted = (0..1 + dice.below(2)).map(|_| {
                    let input = json!({ "id": Uuid::now_v7(), "ms": dice.below(60) });
                    let input = input.to_string();
                    ("ext", json!({ "tool": "keeper.keep", "arguments": input }))
                });
                steps.push(step(wanted.collect::<Vec<_>>()));
            }
            let turn = client.ask(talk, &prompt("Keep these", &steps)).await;
            assert!(is_complete(&turn), "{turn:?}");
            turns += 1;
        }
        turns
    }

    /// A user who clicks. Returns how many clicks were done for sure, and how many perhaps.
    async fn click(&self, talk: &Talk, mut dice: Dice) -> (u32, u32) {
        let mut client = self.rig.client().await;
        let uri = panel(talk, "keeper.main");
        client.open_panel(&uri).await;
        let (mut done, mut perhaps) = (0, 0);
        while self.goes_on() {
            match client.does(&uri, click("more")).await {
                Ok(()) => done += 1,
                Err(Failure::Unclear) => perhaps += 1,
                Err(problem) => panic!("a click has failed: {problem}"),
            }
            tokio::time::sleep(Duration::from_millis(dice.below(100))).await;
        }
        (done, perhaps)
    }

    /// Somebody who publishes one version after another. Returns those that were published for sure,
    /// with the number in their source.
    async fn publish(&self) -> BTreeMap<u32, u32> {
        let mut client = self.rig.client().await;
        client.follow_extensions().await;
        let mut newest = client.extension("keeper", |_| true).await.newest;
        let mut published = BTreeMap::new();
        let mut number = 1;
        while self.goes_on() {
            number += 1;
            let wanted = PublishExtension {
                id: Uuid::now_v7(),
                channel: link::EXTENSIONS.into(),
                source: keeper(number),
                file: None,
                change: format!("Number {number}"),
                replaces: Some(newest),
                approved: None,
            };
            let result = client.ask_host::<PublishResult>(link::PUBLISH_EXTENSION, wanted);
            match result.await {
                Ok(PublishResult::Published { version, .. }) => {
                    published.insert(version, number);
                    newest = version;
                }
                Ok(PublishResult::Conflict { newest: other, .. }) => newest = other,
                Ok(other) => panic!("{other:?}"),
                Err(Failure::Unclear) => {}
                Err(problem) => panic!("a version has failed: {problem}"),
            }
        }
        published
    }

    async fn kill(&self, count: u64, mut dice: Dice) {
        for _ in 0..count {
            tokio::time::sleep(Duration::from_millis(dice.below(2_500))).await;
            self.rig.kill_host();
            self.rig.begin_host(&[]);
        }
        // The last one has time to go on with everything.
        tokio::time::sleep(Duration::from_secs(1)).await;
        self.is_over.store(true, Ordering::Relaxed);
    }

    /// How often each call has really begun.
    fn begun(&self) -> BTreeMap<String, usize> {
        let calls = fs::read_dir(self.rig.project().join("kept")).unwrap();
        let calls = calls.map(|call| {
            let call = call.unwrap();
            let count = fs::read_dir(call.path()).unwrap().count();
            (call.file_name().into_string().unwrap(), count)
        });
        calls.collect()
    }
}

/// Which one it was, and what became of it.
fn ending(call: &ToolCallState) -> (String, Option<CallEnding>) {
    let ToolCallState::Completed(call) = call else {
        panic!("a call isn't over: {call:?}");
    };
    let input = serde_json::to_value(&call.tool_input).unwrap();
    let input: Value = serde_json::from_str(input.as_str().unwrap()).unwrap();
    let input: Value = serde_json::from_str(input["arguments"].as_str().unwrap()).unwrap();
    let extra: CallExtra = extension::from_meta(call.meta.as_ref()).unwrap_or_default();
    assert_eq!(call.success, extra.end.is_none(), "{call:?}");
    (input["id"].as_str().unwrap().to_owned(), extra.end)
}

fn check(turns: &[Turn], kept: &Kept, begun: &mut BTreeMap<String, usize>) -> [usize; 3] {
    let all: HashSet<&String> = kept.kept.iter().collect();
    assert_eq!(all.len(), kept.kept.len(), "something was kept twice");
    // Both states of a call are saved together.
    assert_eq!(kept.shared, kept.kept.len());
    let mut endings = [0; 3];
    let mut known = 0;
    for call in turns.iter().flat_map(|turn| calls(&turn.response_parts)) {
        let (id, end) = ending(call);
        let begun = begun.remove(&id).unwrap_or_default();
        let is_kept = all.contains(&id);
        known += usize::from(is_kept);
        assert!(begun <= 1, "{id} ran {begun} times");
        assert!(begun == 1 || !is_kept, "{id} was kept without a call");
        match end {
            None => {
                assert!(is_kept, "the agent was told that {id} was kept");
                endings[0] += 1;
            }
            Some(CallEnding::Unknown) => endings[1 + usize::from(is_kept)] += 1,
            Some(other) => panic!("{id} was {other:?}"),
        }
    }
    assert_eq!(known, all.len(), "something was kept that nobody knows");
    endings
}

#[tokio::test(flavor = "multi_thread")]
async fn extensions_never_do_anything_twice_and_keep_what_they_have_told() {
    let kills = env::var("SEPULKIT_KILLS").map_or(10, |kills| kills.parse().unwrap());
    let seed = env::var("SEPULKIT_SEED").map_or_else(
        |_| Uuid::new_v4().as_u64_pair().0,
        |seed| seed.parse().unwrap(),
    );
    println!("SEPULKIT_SEED={seed}");
    let dice = |number: u64| Dice(seed ^ number.wrapping_mul(0xa076_1d64_78bd_642f));

    let (rig, mut client, _) = start().await;
    let mut first = PublishExtension {
        id: Uuid::now_v7(),
        channel: link::EXTENSIONS.into(),
        source: keeper(1),
        file: None,
        change: String::new(),
        replaces: None,
        approved: None,
    };
    let result = client.ask_host::<PublishResult>(link::PUBLISH_EXTENSION, &first);
    let PublishResult::Question(question) = result.await.unwrap() else {
        panic!("it wants to write");
    };
    first.id = Uuid::now_v7();
    first.approved = Some(question.fingerprint);
    let result = client.ask_host::<PublishResult>(link::PUBLISH_EXTENSION, &first);
    result.await.unwrap();
    let mut talks = Vec::new();
    for _ in 0..SESSIONS {
        talks.push(client.new_session(&rig).await);
    }
    drop(client);

    let world = Arc::new(World {
        rig,
        is_over: AtomicBool::new(false),
    });
    let mut agents = Vec::new();
    let mut users = Vec::new();
    for (number, talk) in (0..).zip(&talks) {
        let (it, its_talk, its_dice) = (world.clone(), talk.clone(), dice(10 + number));
        agents.push(tokio::spawn(
            async move { it.work(&its_talk, its_dice).await },
        ));
        let (it, its_talk, its_dice) = (world.clone(), talk.clone(), dice(20 + number));
        users.push(tokio::spawn(
            async move { it.click(&its_talk, its_dice).await },
        ));
    }
    let it = world.clone();
    let author = tokio::spawn(async move { it.publish().await });
    world.kill(kills, dice(1)).await;
    let published = author.await.unwrap();
    let mut turns = 0;
    for agent in agents {
        turns += agent.await.unwrap();
    }
    let mut clicked = Vec::new();
    for user in users {
        clicked.push(user.await.unwrap());
    }

    let mut begun = world.begun();
    let mut client = world.rig.client().await;
    client.follow_extensions().await;
    let mut endings = [0; 3];
    for (talk, clicked) in talks.iter().zip(&clicked) {
        client.open(talk, None).await;
        let wanted = RunCommand {
            id: Uuid::now_v7(),
            channel: talk.session.clone(),
            extension: "keeper".into(),
            command: "all".into(),
            text: String::new(),
            confirmed: None,
        };
        let kept = client.ask_host::<CommandDone>(link::RUN_COMMAND, wanted);
        let kept: Kept = serde_json::from_str(&kept.await.unwrap().text.unwrap()).unwrap();
        let (done, perhaps) = *clicked;
        assert!(
            (done..=done + perhaps).contains(&kept.clicks),
            "{} clicks, but {done} were done and {perhaps} perhaps",
            kept.clicks
        );
        let more = check(&client.chat(talk).turns, &kept, &mut begun);
        endings = std::array::from_fn(|index| endings[index] + more[index]);
    }
    assert!(begun.is_empty(), "nobody has asked for these: {begun:?}");

    let about = |version: Option<u32>| AboutExtension {
        channel: link::EXTENSIONS.into(),
        extension: "keeper".into(),
        version,
    };
    let versions = client.ask_host::<ExtensionVersions>(link::EXTENSION_VERSIONS, about(None));
    let versions = versions.await.unwrap().versions;
    assert!(versions.iter().all(|it| it.broken.is_none()));
    for (version, number) in &published {
        let source =
            client.ask_host::<ExtensionSource>(link::EXTENSION_SOURCE, about(Some(*version)));
        assert_eq!(source.await.unwrap().source, keeper(*number));
    }
    let listed = client.extension("keeper", |_| true).await;
    assert_eq!(listed.setback, None);
    assert_eq!(
        (listed.version, versions[0].number),
        (listed.newest, listed.newest)
    );
    assert!(published.keys().all(|version| *version <= listed.newest));

    let log = world.rig.log();
    let is_bad = |line: &&str| line.contains(" ERROR ") || line.contains("got lost");
    let crashes: Vec<&str> = log.lines().filter(is_bad).collect();
    assert!(crashes.is_empty(), "{}", crashes.join("\n"));
    println!(
        "{turns} turns, {} versions of which {} are certain, clicks: {clicked:?}, calls [that \
         worked, lost before their end, lost after it]: {endings:?}",
        versions.len(),
        published.len(),
    );
}
