//! Sepulkit as a service of Linux. systemd isn't necessary for most of it: all it does is to start a
//! program, and to start it again if it ends.
//!
//! The last test needs a real one, see there.

use std::{
    fs,
    os::unix::{fs::PermissionsExt, net::UnixDatagram},
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use rustix::process::{Pid, Signal, kill_process};
use sepulkit_link::client::Event;
#[cfg(target_os = "linux")]
use sepulkit_link::{
    client::{Options, Target},
    extension::{BackgroundEnd, BackgroundKind},
    place::Place,
};
#[cfg(target_os = "linux")]
use sepulkit_supervisor::{state::Version, version::program};
use sepulkit_tests::Flavour;
#[cfg(target_os = "linux")]
use sepulkit_tests::script;

use crate::{
    cli,
    rig::{Follower, Rig, end_of, eventually, is_complete, wait_until},
};

/// What systemd does. Goes first, or it would start everything again.
struct Service {
    child: Arc<Mutex<Child>>,
    is_over: Arc<AtomicBool>,
    keeper: Option<JoinHandle<()>>,
}

impl Drop for Service {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::SeqCst);
        let _ = self.child.lock().unwrap().kill();
        if let Some(keeper) = self.keeper.take() {
            let _ = keeper.join();
        }
    }
}

impl Service {
    fn start(rig: &Rig, shell: &Path) -> Self {
        let command = |rig: &Rig| {
            let mut command = rig.service();
            command.env("SHELL", shell).env("FROM_SYSTEM", "1");
            command.stderr(Stdio::inherit());
            command
        };
        let mut command = command(rig);
        let child = Arc::new(Mutex::new(command.spawn().unwrap()));
        let is_over = Arc::<AtomicBool>::default();
        let (service, stop) = (child.clone(), is_over.clone());
        let keeper = thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let mut child = service.lock().unwrap();
                if child.try_wait().unwrap().is_some() && !stop.load(Ordering::SeqCst) {
                    *child = command.spawn().unwrap();
                }
                drop(child);
                thread::sleep(Duration::from_millis(20));
            }
        });
        Self {
            child,
            is_over,
            keeper: Some(keeper),
        }
    }

    fn number(&self) -> u32 {
        self.child.lock().unwrap().id()
    }

    /// The computer shuts down. Returns when everything has ended.
    fn stop(&self) {
        self.is_over.store(true, Ordering::SeqCst);
        let mut child = self.child.lock().unwrap();
        let process = Pid::from_raw(child.id().try_into().unwrap()).unwrap();
        kill_process(process, Signal::TERM).unwrap();
        assert!(end_of(&mut child).success());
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
    let rig = Rig::supervised();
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
    cli::fine(&rig, &["stop-host"]);
    let second = next_host(&mut client, first).await;
    if cfg!(target_os = "linux") {
        assert!(variables_of(second).contains(&"NEW=1".to_owned()));
    }

    // Without an answer of the shell, it still works.
    write_shell(&rig, "exit 1");
    cli::fine(&rig, &["stop-host"]);
    let third = next_host(&mut client, second).await;
    if cfg!(target_os = "linux") {
        assert!(variables_of(third).contains(&"FROM_SYSTEM=1".to_owned()));
    }
}

/// Some users keep their data somewhere else, and only their shell knows where. Their other programs
/// look there, too. A Sepulkit that's installed is always in the folder that it belongs to.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_service_is_where_the_shell_says() {
    let rig = Rig::supervised();
    let home = rig.project().join("home");
    fs::create_dir(&home).unwrap();
    // The path of a socket has at most 107 bytes, and the CI is close to that.
    let elsewhere = home.join("data");
    let pipe = home.join("another.sock");
    let usual = Place::new(&home.join(".local/share/sepulkit")).unwrap();
    let with_pipe = |place: &Place| Place {
        pipe: pipe.clone(),
        ..place.clone()
    };
    let folder = format!("XDG_DATA_HOME='{}'", elsewhere.display());
    let pipe = format!("SEPULKIT_PIPE='{}'", pipe.display());
    let installed = rig.versions().folder(&Version::named("first"));
    // As cargo leaves it behind.
    let built = rig.project().join("built");
    fs::create_dir(&built).unwrap();
    for entry in fs::read_dir(&installed).unwrap().flatten() {
        if entry.file_name() != "version.json" {
            fs::hard_link(entry.path(), built.join(entry.file_name())).unwrap();
        }
    }
    for (programs, says, place) in [
        (
            &built,
            folder.clone(),
            Place::new(&elsewhere.join("sepulkit")).unwrap(),
        ),
        (&built, pipe.clone(), with_pipe(&usual)),
        (
            &installed,
            format!("{folder} {pipe}"),
            with_pipe(&rig.place),
        ),
    ] {
        let shell = write_shell(&rig, &format!("export {says}"));
        let mut command = rig.command_for(program::path(programs, program::SUPERVISOR));
        command.arg("--service");
        command.env("SHELL", shell).env("HOME", &home);
        command
            .env_remove("SEPULKIT_FOLDER")
            .env_remove("SEPULKIT_PIPE");
        let mut service = command.spawn().unwrap();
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
        let process = Pid::from_raw(service.id().try_into().unwrap()).unwrap();
        kill_process(process, Signal::TERM).unwrap();
        assert!(end_of(&mut service).success());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_survives_crashes_and_ends_when_it_should() {
    let rig = Rig::supervised();
    let shell = write_shell(&rig, "");
    let service = Service::start(&rig, &shell);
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
    cli::fine(&rig, &["list"]);
    let status = cli::json(&rig, &["status"]);
    let parent = std::process::Command::new("ps")
        .args(["-o", "ppid=", "-p", &status["host"]["process"].to_string()])
        .output();
    let parent = String::from_utf8(parent.unwrap().stdout).unwrap();
    assert_eq!(parent.trim(), service.number().to_string());

    // The next supervisor finds the host that the last one has left behind.
    let before = status["host"]["process"].as_u64().unwrap();
    let is_it = |it: &Follower| (u64::from(process(it)) == before).then_some(());
    client.until("the last host", is_it).await;
    let supervisor = service.number();
    service.child.lock().unwrap().kill().unwrap();
    wait_until("the next supervisor", || {
        let state = rig.state();
        let process = state.process.map(|process| process.number);
        service.number() != supervisor && process == Some(service.number())
    });
    let turn = client.ask(&talk, "still there?").await;
    assert!(is_complete(&turn));
    is_it(&client).expect("it's still the same host");

    service.stop();
    assert!(!rig.is_running());
    assert_eq!(rig.kill_started_hosts(), 0, "the host has ended, too");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_waits_for_its_turn() {
    let rig = Rig::supervised();
    // Nobody looks after this one.
    rig.start_host();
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
        sepulkit_link::client::Client::connect(rig.options())
            .await
            .ok()
    })
    .await;
}

/// With another version, the supervisor changes, too. systemd has to know its new number, and that
/// one has to know everything that the shell has said.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_changes_to_another_version() {
    let rig = Rig::supervised();
    let shell = write_shell(&rig, "export FROM_SHELL=1");
    let socket = rig.project().join("notify");
    let system = UnixDatagram::bind(&socket).unwrap();
    system
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    let hear = || {
        let mut words = [0; 100];
        let length = system.recv(&mut words).unwrap();
        String::from_utf8_lossy(&words[..length]).into_owned()
    };
    let mut command = rig.service();
    command.env("SHELL", &shell).env("NOTIFY_SOCKET", &socket);
    let mut first = command.stderr(Stdio::inherit()).spawn().unwrap();
    assert_eq!(hear(), "READY=1");
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;

    rig.add_version("second", Flavour::Good);
    let changed = rig.sepulkit(&["list"]).output().unwrap();
    assert!(changed.status.success());
    client.want("second", None).await;
    client.settles("second").await;
    let words = hear();
    // The new one says it as well.
    let words = if words == "READY=1" { hear() } else { words };
    let next = words.strip_prefix("MAINPID=").unwrap().to_owned();
    assert!(first.wait().unwrap().success());
    let state = rig.state();
    assert_eq!(state.supervisor.unwrap().name, "second");
    assert_eq!(state.process.unwrap().number.to_string(), next);
    if cfg!(target_os = "linux") {
        let variables = variables_of(process(&client));
        assert!(variables.contains(&"FROM_SHELL=1".to_owned()));
        let is_from_system = |it: &String| it.starts_with("NOTIFY_SOCKET=");
        assert!(!variables.iter().any(is_from_system), "{variables:?}");
        let supervisor = variables_of(next.parse().unwrap());
        assert!(supervisor.iter().any(is_from_system));
    }
}

/// Everything about control groups, and that systemd knows which process counts. It needs the
/// systemd of a user who has no service of Sepulkit, so it only runs if somebody wants that:
/// `cargo test -p sepulkit-tests --test all -- --ignored with_a_real_systemd`.
#[cfg(target_os = "linux")]
#[ignore = "it needs systemd, and makes a real service of this user"]
#[tokio::test(flavor = "multi_thread")]
async fn a_service_with_a_real_systemd() {
    let rig = Rig::supervised();
    let sepulkit = |arguments: &[&str]| {
        let output = rig.sepulkit(arguments).output().unwrap();
        assert!(output.status.success(), "{arguments:?}: {output:?}");
    };
    let systemctl = |arguments: &[&str]| {
        let mut systemctl = std::process::Command::new("systemctl");
        let output = systemctl.arg("--user").args(arguments).output().unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let main_process = || systemctl(&["show", "-P", "MainPID", "sepulkit-host.service"]);
    let group_of = |process: u32| {
        let group = fs::read_to_string(format!("/proc/{process}/cgroup")).unwrap();
        group.trim().strip_prefix("0::").unwrap().to_owned()
    };
    // Also after a failure, or the next test would find it.
    struct Remove<'a>(&'a dyn Fn(&[&str]) -> String);
    impl Drop for Remove<'_> {
        fn drop(&mut self) {
            (self.0)(&["disable", "--now", "sepulkit-host.service"]);
        }
    }
    let _remove = Remove(&systemctl);

    sepulkit(&["service", "install"]);
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    let talk = client.new_session(&rig).await;
    let whole = systemctl(&["show", "-P", "ControlGroup", "sepulkit-host.service"]);
    // One supervisor watches the next one for a moment, and only then systemd hears of that.
    let systemd_knows = |version: &str| {
        wait_until("systemd knows the supervisor", || {
            let state = rig.state();
            let process = state.process.map(|it| it.number.to_string());
            state.supervisor.is_some_and(|it| it.name == version) && process == Some(main_process())
        });
    };
    let check = |client: &Follower, version: &str| {
        systemd_knows(version);
        assert_eq!(group_of(main_process().parse().unwrap()), whole);
        // The host has a scope of its own, and moves itself further down in there. So nothing keeps
        // it from giving limits to the extensions that it starts next to that.
        let group = group_of(process(client));
        let scope = group.strip_suffix("/host").unwrap();
        let slice = whole.strip_suffix("/sepulkit-host.service").unwrap();
        let name = scope.strip_prefix(slice).unwrap();
        assert!(
            name.starts_with("/sepulkit-") && name.ends_with(".scope"),
            "{group}"
        );
        let controllers = format!("/sys/fs/cgroup{scope}/cgroup.subtree_control");
        assert_eq!(
            fs::read_to_string(controllers).unwrap().trim(),
            "memory pids"
        );
        scope.to_owned()
    };
    check(&client, "first");

    // Without the supervisor, the host and its commands go on, and the next one finds them.
    rig.hold("long");
    let long = script::call("run", serde_json::json!({ "id": "long" }));
    let long = script::prompt("A long one", &[long]);
    client.prompt(&talk, "long", &long).await.unwrap();
    rig.command("long").await;
    let (host, supervisor) = (process(&client), main_process());
    systemctl(&[
        "kill",
        "--kill-whom=main",
        "--signal=KILL",
        "sepulkit-host.service",
    ]);
    wait_until("the next supervisor", || {
        let process = rig.state().process.map(|it| it.number.to_string());
        process != Some(supervisor.clone())
    });
    rig.release("long");
    let turn = client.end_of(&talk, "long").await;
    assert!(is_complete(&turn));
    assert_eq!(rig.ledger()["long"], (1, 1));
    assert_eq!(process(&client), host);
    let mut first = check(&client, "first");

    // Another version, with its own supervisor. The next host looks after what goes on in the
    // background, but that stays in the group of the one that has started it. So it has to be gone,
    // too, when nobody looks after it any more.
    let is_there = |group: &str| Path::new(&format!("/sys/fs/cgroup{group}")).exists();
    for (version, dies) in [("second", true), ("third", false)] {
        rig.hold(version);
        let server = serde_json::json!({ "id": version, "background": "server" });
        let server = [script::call("run", server), script::say("It runs.")];
        let server = script::prompt("A server", &server);
        assert!(is_complete(&client.ask(&talk, &server).await));
        rig.command(version).await;
        rig.add_version(version, Flavour::Good);
        client.want(version, None).await;
        client.settles(version).await;
        let next = check(&client, version);
        assert_ne!(first, next);
        assert!(is_there(&first));
        let server = |ended| [(BackgroundKind::Server, ended, false)];
        client.background(&talk, &server(None)).await;
        if dies {
            let host = Pid::from_raw(process(&client) as i32).unwrap();
            kill_process(host, Signal::KILL).unwrap();
        } else {
            systemctl(&["restart", "sepulkit-host.service"]);
        }
        wait_until("the end of the server", || !is_there(&first));
        let ended = Some(BackgroundEnd::WithHost);
        client.background(&talk, &server(ended)).await;
        client.settles(version).await;
        rig.release(version);
        assert_eq!(rig.ledger()[version], (1, 0));
        first = check(&client, version);
    }

    // It also starts again, with the version that counts. Here, everything of this user looks for
    // systemd in the wrong place. Then the host has no group of its own, but it works.
    systemctl(&["set-environment", "XDG_RUNTIME_DIR=/nowhere"]);
    systemctl(&["restart", "sepulkit-host.service"]);
    let turn = client.ask(&talk, "Are you there?").await;
    assert!(is_complete(&turn));
    client.settles("third").await;
    assert!(group_of(process(&client)).starts_with(&whole));
    systemctl(&["unset-environment", "XDG_RUNTIME_DIR"]);
    systemctl(&["restart", "sepulkit-host.service"]);
    let turn = client.ask(&talk, "And now?").await;
    assert!(is_complete(&turn));
    client.settles("third").await;
    let scope = check(&client, "third");

    sepulkit(&["service", "remove"]);
    assert!(!rig.is_running());
    for group in [&whole, &scope] {
        wait_until(&format!("{group} is gone"), || !is_there(group));
    }
}
