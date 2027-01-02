//! A small trial for a computer that somebody works with. GitHub only has Windows 11 on Arm.
//!
//! **This is all that it does:**
//!
//! 1. It writes into the folder that `TEMP` names, and nowhere else. At the end, it deletes what it has made.
//! 2. It makes 4 locks, one after the other. Windows makes a folder for each of them in `%LOCALAPPDATA%\Packages` and
//!    deletes it with the lock. Nothing else stays, except that Windows has counted 4 further. It can count to about
//!    64,000 until its next start.
//! 3. In a lock, it starts programs that are there already, without a window: Windows PowerShell and `cmd`, and if they
//!    are in `PATH`, Git, Node, Python, Java and Cargo. They work with a few made-up files.
//! 4. Without a lock, it only starts Windows PowerShell, for `echo`. That's to compare how long it takes.
//! 5. It looks at where the tools from `PATH` are. It says what has worked, and how long that took.
//!
//! **What it doesn't do:** it uses no network and has no server, and the locks don't allow any. It installs nothing and
//! changes no setting. It ends no program that it hasn't started itself. It doesn't look for a Sepulkit, and has nothing
//! to do with one that's running. What has to stay closed in a lock are files that it has made itself, so it doesn't try
//! to open any of the user's.
//!
//! To run it, give `TEMP` a folder that's only for this:
//!
//! ```text
//! $env:TEMP = $env:TMP = 'D:\trial'; mkdir D:\trial
//! cargo test -p sepulkit-tools --lib -- --ignored --exact --nocapture shell::locked::tests::trial::on_this_computer
//! ```

use std::{collections::BTreeMap, thread, time::Duration};

use super::*;
use crate::{
    process::{Limit, Watch},
    shell::{Command, Went},
};

/// A tool, the files that it gets, and what it does with them.
const TOOLS: &[Work] = &[
    (
        "git.exe",
        &[("a.txt", "a")],
        &[
            "git init -q .",
            "git add .",
            "git -c user.name=ada -c user.email=ada@example.com commit -q -m one",
            "git status --short",
        ],
    ),
    (
        "node.exe",
        &[(
            "a.js",
            "const fs = require('fs'); fs.writeFileSync('b.txt', 'b'); fs.unlinkSync('b.txt');",
        )],
        &["node a.js"],
    ),
    (
        "python.exe",
        &[(
            "a.py",
            "import os\nopen('b.txt', 'w').write('b')\nos.remove('b.txt')\n",
        )],
        &["python a.py"],
    ),
    (
        "java.exe",
        &[(
            "A.java",
            "public class A { public static void main(String[] a) throws Exception { \
             System.out.println(java.nio.file.Path.of(\"A.java\").toRealPath().getFileName()); } }",
        )],
        &["java A.java"],
    ),
    (
        "cargo.exe",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"made-up\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
            ),
            (
                "src/main.rs",
                "fn main() {\n    println!(\"it works\");\n}\n",
            ),
        ],
        &["cargo run -q --offline"],
    ),
];

#[tokio::test]
#[ignore = "for a computer that somebody works with, see above"]
async fn on_this_computer() {
    if !Lock::is_known() {
        println!("This Windows can't lock programs in.");
        return;
    }
    let mut place = Place::new();
    // The usual one may be from the Store, and then another one would have to be downloaded.
    let usual = || Interpreter::old(variables(&OwnPrograms::default())).unwrap();
    let project = place.project(&env::temp_dir());
    let plans = place.project(&env::temp_dir()).join("plans.txt");
    fs::write(&plans, "made up").unwrap();

    let (mut session, shell) = place.session(usual(), &project, false);
    println!("What has to work in the first lock:");
    let files = [
        "Set-Content a.txt x; Rename-Item a.txt b.txt -ErrorAction Stop; Remove-Item b.txt -ErrorAction Stop",
        "cmd /d /c 'echo x> a.txt && del a.txt && if exist a.txt exit /b 1'",
    ];
    let mut problems = all_of(&mut session, &shell, &files).await;
    for tool in TOOLS {
        let find = format!("Get-Command {} -ErrorAction Stop", tool.0);
        if !all_of(&mut session, &shell, &[&find]).await.is_empty() {
            println!("       It isn't there, or it's in a place that strangers can't read.");
            continue;
        }
        problems.extend(work(&mut session, &shell, &project, &[*tool]).await);
    }
    println!("And what mustn't work:");
    let plans = plans.display();
    let closed = [
        format!("Get-Content '{plans}' -ErrorAction Stop"),
        format!("Set-Content '{plans}' x -ErrorAction Stop"),
        format!("Set-Content '{plans}.txt' x -ErrorAction Stop"),
    ];
    for command in &closed {
        let refused = all_of(&mut session, &shell, &[command]).await;
        if refused.is_empty() {
            problems.push(format!("This should have failed: {command}"));
        }
    }

    println!("How long it takes, in milliseconds:");
    let (usual, mut locks) = (usual(), Vec::new());
    for _ in 0..3 {
        let start = Instant::now();
        let wanted = Wanted {
            project: project.clone(),
            is_from_trusted: false,
            internet: false,
        };
        let (stop, say) = (Stop::new().unwrap(), &mut |_: &str| {});
        locks.push(lock_in(&usual, &place.folders(), &wanted, &[], &stop, say).unwrap());
        println!("  to make a lock: {}", start.elapsed().as_millis());
    }
    for (name, shell) in [("with a lock", &locks[2]), ("without one", &usual)] {
        let mut took = [(); 5].map(|()| how_long(shell, &project));
        took.sort();
        let took = took.map(|(cold, warm)| (cold.as_millis(), warm.as_millis()));
        println!("  PowerShell and `echo` {name} (new, and one that was waiting): {took:?}");
    }
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
    println!("All of it is as it should be.");
}

/// For a PowerShell that has to start first, and for one that's ready.
fn how_long(shell: &Interpreter, folder: &Path) -> (Duration, Duration) {
    let stop = Stop::new().unwrap();
    let run = || {
        let start = Instant::now();
        let command = Command {
            text: "echo works",
            folder,
            variables: &BTreeMap::new(),
            knows_other: None,
        };
        let watch = Watch {
            limit: &Limit::new(None),
            stop: &stop,
            output: &mut |_| {},
            goes_on: None,
            effort: &|_, _| {},
            interests: None,
            talk: None,
            stays: None,
        };
        let ran = shell.run(&command, watch, &|| {});
        assert!(matches!(ran, Ok(Went::Ended(_))));
        start.elapsed()
    };
    shell.kill_spares();
    let cold = run();
    thread::sleep(Duration::from_secs(2));
    (cold, run())
}
