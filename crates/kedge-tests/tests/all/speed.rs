//! How long people wait. These are measurements, not tests:
//!
//! ```text
//! cargo test --release -p kedge-tests --test all -- --ignored --nocapture speed
//! ```

use std::{
    collections::HashMap,
    process::Stdio,
    time::{Duration, Instant},
};

use kedge_tests::script::{Step, call, micros_now, prompt, say};
use serde_json::json;

use crate::rig::{Follower, Rig, Talk};

/// The median, what 95% stay below, and the longest, in milliseconds.
fn sum_up(what: &str, mut times: Vec<Duration>) -> Duration {
    times.sort();
    let at = |percent: usize| times[(times.len() * percent / 100).min(times.len() - 1)];
    let ms = |time: Duration| time.as_secs_f64() * 1_000.0;
    println!(
        "{what:<58} {:>7.1} {:>7.1} {:>7.1}   ({} times)",
        ms(at(50)),
        ms(at(95)),
        ms(at(100)),
        times.len()
    );
    at(95)
}

/// The time from sending a prompt in the client to the request to the model.
async fn prompts(rig: &Rig, client: &mut Follower, talk: &Talk, name: &str) -> Vec<Duration> {
    let mut sent = HashMap::new();
    for number in 0..200 {
        let title = format!("{name} {number}");
        sent.insert(title.clone(), micros_now());
        client.ask(talk, &title).await;
        // People don't write prompts one right after another.
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let requests = rig.requests().into_iter();
    let times = requests.filter_map(|request| {
        let sent = sent.get(&request.title)?;
        Some(Duration::from_micros(request.at - sent))
    });
    let times: Vec<Duration> = times.collect();
    assert_eq!(times.len(), sent.len());
    times
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "it only measures"]
async fn speed_from_a_prompt_to_the_request() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    println!(
        "{:<58} {:>7} {:>7} {:>7}",
        "in milliseconds", "median", "95%", "longest"
    );

    let talk = client.new_session(&rig).await;
    let times = prompts(&rig, &mut client, &talk, "short").await;
    sum_up("from a prompt to the request, in a new session", times);

    for number in 0..1_500 {
        client.ask(&talk, &format!("earlier {number}")).await;
    }
    let times = prompts(&rig, &mut client, &talk, "long").await;
    sum_up("the same after 1,700 turns", times);

    // Three others are busy: each streams a reply, then runs a command that prints a lot.
    let mut busy = rig.client().await;
    let steps: Vec<Step> = (0..400)
        .map(|step| Step {
            say: format!("Step {step}. {}", "Some words. ".repeat(40)),
            pieces: 100,
            pause: 10,
            ..call(
                "run",
                json!({ "id": format!("busy{step}"), "ms": 200, "lines": 200 }),
            )
        })
        .collect();
    for _ in 0..3 {
        let talk = busy.new_session(&rig).await;
        busy.prompt(&talk, "busy", &prompt("Busy", &steps))
            .await
            .unwrap();
    }
    let quiet = client.new_session(&rig).await;
    let times = prompts(&rig, &mut client, &quiet, "load").await;
    sum_up("the same while three other agents are busy", times);

    let mut waits = Vec::new();
    for _ in 0..200 {
        let start = Instant::now();
        client
            .client
            .request::<serde_json::Value>("ping", json!({}))
            .await
            .unwrap();
        waits.push(start.elapsed());
    }
    sum_up("from a question to the answer, at the same time", waits);
}

#[test]
#[ignore = "it only measures"]
fn speed_of_starting_the_client() {
    let rig = Rig::new();
    let run = |arguments: &[&str]| {
        let mut command = rig.kedge(arguments);
        let command = command.stdout(Stdio::null()).stderr(Stdio::null());
        let start = Instant::now();
        assert!(command.status().unwrap().success());
        start.elapsed()
    };
    println!(
        "{:<58} {:>7} {:>7} {:>7}",
        "in milliseconds", "median", "95%", "longest"
    );
    run(&["list"]);
    sum_up(
        "`kedge --version`, to compare",
        (0..50).map(|_| run(&["--version"])).collect(),
    );
    let times = (0..100).map(|_| run(&["list"])).collect();
    sum_up("`kedge list` with a running host, from start to end", times);
    let cold = (0..30).map(|_| {
        run(&["stop-host"]);
        run(&["list"])
    });
    sum_up("the same if it has to start the host", cold.collect());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "it only measures"]
async fn speed_of_opening_a_long_session() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    // The newest turns are heavy, with 300 calls each.
    for number in 0..1_000 {
        client.ask(&talk, &format!("earlier {number}")).await;
    }
    for turn in 0..5 {
        let mut steps: Vec<Step> = (0..300)
            .map(|step| Step {
                say: format!("Step {step} of turn {turn}."),
                ..call("print", json!({ "bytes": 1_500 }))
            })
            .collect();
        steps.push(say("Done."));
        client
            .ask(&talk, &prompt(&format!("Heavy {turn}"), &steps))
            .await;
    }
    println!(
        "{:<58} {:>7} {:>7} {:>7}",
        "in milliseconds", "median", "95%", "longest"
    );
    for turns in [1, 3, 20] {
        let mut times = Vec::new();
        for _ in 0..20 {
            let mut other = rig.client().await;
            let start = Instant::now();
            other.open(&talk, Some(turns)).await;
            times.push(start.elapsed());
        }
        sum_up(
            &format!("opening a session, with its last {turns} turns"),
            times,
        );
    }
}
