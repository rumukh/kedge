//! The endurance test says what grows, see `tests/desktop/endurance.rs`. This one looks whether it
//! would find it: with hosts that lose something all the time.

use std::{fs, path::Path};

use sepulkit_tests::{
    leaks::{KINDS, LEAK, MEMORY},
    measure::{files, processes, started_by, used},
    script::{prompt, say},
};

use crate::rig::Rig;

/// The others need more time than there is here.
const MEASURED: usize = 5;

/// What the host has at the moment, in the order of [`KINDS`].
fn look(rig: &Rig, temp: &Path) -> [f64; MEASURED] {
    let host = rig.host_id();
    let now = used(host).unwrap();
    let children = started_by(host, &processes().unwrap()).len();
    [
        now.memory as f64 / MEMORY as f64,
        now.handles.unwrap() as f64,
        now.threads as f64,
        children as f64,
        files(temp).count as f64,
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn whatever_a_host_loses_is_measured() {
    const REQUESTS: usize = 60;
    let lost = async |kind: &str| {
        let rig = Rig::new();
        let temp = rig.project().with_file_name("temp");
        fs::create_dir(&temp).unwrap();
        let place = temp.to_str().unwrap();
        let variables = [
            (LEAK, kind),
            ("TMPDIR", place),
            ("TEMP", place),
            ("TMP", place),
        ];
        rig.start_host_with(&variables);
        let mut client = rig.client().await;
        let talk = client.new_session(&rig).await;
        // Whatever it needs only once is there after these.
        for _ in 0..20 {
            client.ask(&talk, &prompt("Again", &[say("Yes")])).await;
        }
        let before = look(&rig, &temp);
        for _ in 0..REQUESTS {
            client.ask(&talk, &prompt("Again", &[say("Yes")])).await;
        }
        let after = look(&rig, &temp);
        std::array::from_fn::<f64, MEASURED, _>(|at| after[at] - before[at])
    };
    let usual = lost("").await;
    for (at, kind) in KINDS[..MEASURED].iter().enumerate() {
        let more = lost(kind).await[at] - usual[at];
        let expected = REQUESTS as f64;
        assert!(
            (0.6 * expected..2.0 * expected).contains(&more),
            "of {kind}, it was {more:.0} instead of {expected}"
        );
    }
}
