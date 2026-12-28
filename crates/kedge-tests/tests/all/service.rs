//! The host as a service of Linux. systemd isn't necessary here: all it does is to start a program,
//! and to start it again if it ends.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    time::{Duration, Instant},
};

use kedge_link::client::Event;
#[cfg(target_os = "linux")]
use kedge_link::{
    client::{Options, Target},
    place::Place,
};
use rustix::process::{Pid, Signal, kill_process};

use crate::rig::{Follower, Rig, eventually, is_complete};

/// Goes first, or it would start another host.
struct Service(Child);

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Service {
    fn start(rig: &Rig, shell: &Path) -> Self {
        let mut command = rig.service();
        command.env("SHELL", shell).env("FROM_SYSTEM", "1");
        Self(command.stderr(Stdio::inherit()).spawn().unwrap())
    }

    fn pid(&self) -> Pid {
        Pid::from_raw(self.0.id().try_into().unwrap()).unwrap()
    }
}

/// A shell that reads these lines when it starts, like `.profile` and `.bashrc`.
fn write_shell(rig: &Rig, lines: &str) -> PathBuf {
    let path = rig.place.folder.join("shell");
    let rest = "while [ \"$1\" != -c ]; do shift; done\neval \"$2\"";
    fs::write(&path, format!("#!/bin/sh\n{lines}\n{rest}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn process(client: &Follower) -> u32 {
    client.mirror.host.as_ref().unwrap().identity.process
}

/// The variables of a process.
fn variables_of(process: u32) -> Vec<String> {
    let all = fs::read(format!("/proc/{process}/environ")).unwrap();
    let all = all.split(|byte| *byte == 0);
    all.map(|it| String::from_utf8(it.to_vec()).unwrap())
        .collect()
}

async fn next_host(client: &mut Follower, before: u32) -> u32 {
    let next = |it: &Follower| Some(process(it)).filter(|process| *process != before);
    client.until("the next host", next).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_knows_what_the_users_shell_knows() {
    let rig = Rig::new();
    let shell = write_shell(
        &rig,
        "echo Welcome\nexport PATH=\"/special:$PATH\" LINES_OF_TEXT='a\nb' INVOCATION_ID=x",
    );
    let _service = Service::start(&rig, &shell);
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    let first = process(&client);
    if cfg!(target_os = "linux") {
        let variables = variables_of(first);
        let has = |it: &str| variables.iter().any(|line| line.starts_with(it));
        assert!(has("PATH=/special:"), "{variables:?}");
        assert!(has("LINES_OF_TEXT=a\nb"));
        assert!(has("FROM_SYSTEM=1"), "the shell has it from the service");
        assert!(!has("INVOCATION_ID="));
    }

    // Somebody has changed their settings, and wants a new host for them.
    write_shell(&rig, "export NEW=1");
    let stopped = rig.kedge(&["stop-host"]).output().unwrap();
    assert!(stopped.status.success());
    let second = next_host(&mut client, first).await;
    if cfg!(target_os = "linux") {
        assert!(variables_of(second).contains(&"NEW=1".to_owned()));
    }

    // Without an answer of the shell, it still works.
    write_shell(&rig, "exit 1");
    assert!(rig.kedge(&["stop-host"]).output().unwrap().status.success());
    let third = next_host(&mut client, second).await;
    if cfg!(target_os = "linux") {
        assert!(variables_of(third).contains(&"FROM_SYSTEM=1".to_owned()));
    }
}

/// Some users keep their data somewhere else, and only their shell knows where. Their other programs
/// look there, too.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_service_is_where_the_shell_says() {
    let rig = Rig::new();
    let home = rig.project().join("home");
    fs::create_dir(&home).unwrap();
    let elsewhere = home.join("elsewhere");
    let pipe = home.join("another.sock");
    let usual = Place::new(&home.join(".local/share/kedge")).unwrap();
    for (variable, value, place) in [
        (
            "XDG_DATA_HOME",
            &elsewhere,
            Place::new(&elsewhere.join("kedge")).unwrap(),
        ),
        (
            "KEDGE_PIPE",
            &pipe,
            Place {
                pipe: pipe.clone(),
                ..usual.clone()
            },
        ),
    ] {
        let shell = write_shell(&rig, &format!("export {variable}='{}'", value.display()));
        let mut command = rig.service();
        command.env("SHELL", shell).env("HOME", &home);
        command.env_remove("KEDGE_FOLDER").env_remove("KEDGE_PIPE");
        let mut service = Service(command.spawn().unwrap());
        let wanted = Options {
            to: Target::Here {
                place: place.clone(),
                host: None,
            },
            ..rig.options()
        };
        let mut client = Follower::connect(wanted).await;
        client.until("the host", |it| it.mirror.host.clone()).await;
        assert!(place.has_service());
        assert_eq!(usual.has_service(), usual.folder == place.folder);
        // So that its host ends, too.
        kill_process(service.pid(), Signal::TERM).unwrap();
        assert!(service.0.wait().unwrap().success());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_survives_crashes_and_ends_when_it_should() {
    let rig = Rig::new();
    let shell = write_shell(&rig, "");
    let mut service = Service::start(&rig, &shell);
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    let talk = client.new_session(&rig).await;
    for number in 0..3 {
        let before = process(&client);
        let start = Instant::now();
        assert_eq!(rig.kill_started_hosts(), 1);
        next_host(&mut client, before).await;
        println!("the next host was there after {:?}", start.elapsed());
        let turn = client.ask(&talk, &format!("number {number}")).await;
        assert!(is_complete(&turn));
    }
    let is_new = |event: &&Event| {
        matches!(
            event,
            Event::Connected {
                restarted: true,
                ..
            }
        )
    };
    assert_eq!(client.events.iter().filter(is_new).count(), 3);
    // A client that could start one itself leaves it to the service.
    rig.kill_started_hosts();
    let listed = rig.kedge(&["list"]).output().unwrap();
    assert!(listed.status.success(), "{listed:?}");
    let status = rig.kedge(&["status", "--json"]).output().unwrap();
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    let parent = std::process::Command::new("ps")
        .args(["-o", "ppid=", "-p", &status["host"]["process"].to_string()])
        .output();
    let parent = String::from_utf8(parent.unwrap().stdout).unwrap();
    assert_eq!(parent.trim(), service.0.id().to_string());

    // The computer shuts down.
    kill_process(service.pid(), Signal::TERM).unwrap();
    assert!(service.0.wait().unwrap().success());
    assert_eq!(rig.kill_started_hosts(), 0, "the host has ended, too");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_waits_for_its_turn() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    let first = process(&client);
    let shell = write_shell(&rig, "");
    let _service = Service::start(&rig, &shell);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(process(&client), first);
    rig.kill_host();
    next_host(&mut client, first).await;
    eventually("a second client", || async {
        kedge_link::client::Client::connect(rig.options())
            .await
            .ok()
    })
    .await;
}
