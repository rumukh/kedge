//! Servers of build tools, which stay when their command is over.
//!
//! The stand-in for one is this test program, with the name and the arguments of a compiler's server.

use super::*;

const NAME: &str = if cfg!(windows) {
    "VBCSCompiler.exe"
} else {
    "VBCSCompiler"
};

/// How its maker starts such a server. This program takes it for the name of another test.
const AS_SERVER: &str = "-pipename:x";
/// Nobody else does that.
const AS_SOMETHING_ELSE: &str = "-pipe:x";

struct BuildServer {
    hearts: Hearts,
    /// Where its program is.
    program: PathBuf,
    argument: &'static str,
}

impl BuildServer {
    fn new() -> Self {
        let hearts = Hearts {
            folder: tempfile::tempdir().unwrap(),
            names: vec!["server", "work"],
        };
        let program = hearts.file(NAME);
        Self::of(hearts, program)
    }

    /// The same with its program in this folder.
    #[cfg(windows)]
    fn in_folder(folder: &Path) -> Self {
        fs::create_dir(folder).unwrap();
        Self {
            program: folder.join(NAME),
            ..Self::new()
        }
        .with_program()
    }

    fn of(hearts: Hearts, program: PathBuf) -> Self {
        Self {
            hearts,
            program,
            argument: AS_SERVER,
        }
        .with_program()
    }

    fn with_program(self) -> Self {
        copy_own_program(&self.program);
        self
    }

    /// A command that can ask this server, and does nothing itself.
    fn wait_for_it(&self) -> String {
        let client = self.hearts.file(on("dotnet.exe", "dotnet"));
        if !client.exists() {
            copy_own_program(&client);
        }
        let (client, arguments) = (client.display(), ROLE.join(" "));
        let role = format!("beat {}", self.hearts.file("client").display());
        match cfg!(windows) {
            true => format!("$env:SEPULKIT_ROLE = '{role}'; & '{client}' {arguments} | Out-Null"),
            false => format!("SEPULKIT_ROLE='{role}' '{client}' {arguments} > /dev/null 2>&1"),
        }
    }

    /// A command that starts it. As with a real one, whoever has started it is gone by then.
    fn start(&self) -> String {
        let (own, arguments) = (env::current_exe().unwrap(), ROLE.join(" "));
        let role = format!("launch {}", self.described());
        let (own, server) = (own.display(), self.hearts.file("server"));
        let server = server.display();
        match cfg!(windows) {
            true => format!(
                "$env:SEPULKIT_ROLE = '{role}'; & '{own}' {arguments}\n\
                 while (-not (Test-Path '{server}')) {{ Start-Sleep -Milliseconds 20 }}"
            ),
            false => format!(
                "SEPULKIT_ROLE='{role}' '{own}' {arguments} > /dev/null 2>&1\n\
                 while [ ! -e '{server}' ]; do sleep 0.02; done"
            ),
        }
    }

    /// For [`launch`].
    fn described(&self) -> String {
        let (folder, program) = (self.hearts.folder.path(), &self.program);
        format!(
            "{}|{}|{}",
            self.argument,
            folder.display(),
            program.display()
        )
    }

    /// A program that leaves a check to it, as `gradlew` does. That one gets the last argument.
    fn write_client(&self, folder: &Path, check: &str) {
        let (own, arguments) = (env::current_exe().unwrap(), ROLE.join(" "));
        let (own, check) = (own.display(), folder.join(check));
        let role = format!("build {}|{}", self.described(), check.display());
        let line = match cfg!(windows) {
            true => format!("set \"SEPULKIT_ROLE={role} %2\"& \"{own}\" {arguments} >nul"),
            false => format!("SEPULKIT_ROLE=\"{role} $2\" '{own}' {arguments} > /dev/null"),
        };
        write_program(folder, "gradlew", &line);
    }

    fn is_there(&self) -> bool {
        self.hearts.beats("server")
    }

    fn works(&self) -> bool {
        self.hearts.beats("work")
    }

    /// Makes it start something for a call, or for somebody in a terminal.
    async fn work_for(&self, call: Option<ExecutionId>) {
        let call = call.map(|call| call.to_string()).unwrap_or_default();
        self.tell(&format!("work {call}"));
        self.wait_until(|| self.works(), "it doesn't start to work")
            .await;
    }

    fn tell(&self, order: &str) {
        send(self.hearts.folder.path(), "order", order);
    }

    async fn wait_until(&self, is_so: impl Fn() -> bool, problem: &str) {
        let begun = Instant::now();
        while !is_so() {
            assert!(begun.elapsed() < LONGEST_START, "{problem}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn wait_until_gone(&self) {
        self.wait_until(|| !self.is_there(), "it doesn't end").await;
        #[cfg(windows)]
        process::settle();
    }
}

fn copy_own_program(to: &Path) {
    let own = env::current_exe().unwrap();
    #[cfg(windows)]
    fs::copy(own, to).unwrap();
    // If we wrote it ourselves, a process that another test starts at this moment would have it open for writing,
    // too, and until that ends, nobody could run it.
    #[cfg(unix)]
    assert!(
        Command::new("cp")
            .arg(own)
            .arg(to)
            .status()
            .unwrap()
            .success()
    );
}

/// Whoever sees the file sees all of it.
fn send(folder: &Path, name: &str, text: &str) {
    let early = folder.join(format!("{name}.early"));
    fs::write(&early, text).unwrap();
    fs::rename(early, folder.join(name)).unwrap();
}

/// Starts the stand-in, and is gone then. On Unix, real ones stay in the group of the command, too.
pub fn launch(what: &str) {
    let mut parts = what.split('|');
    let mut next = || parts.next().unwrap();
    let (argument, folder, program) = (next(), next(), next());
    let mut server = Command::new(program);
    server.args(ROLE).args(["--", argument]);
    leave_behind(server.env("SEPULKIT_ROLE", format!("serve {folder}")));
}

/// Starts the stand-in if there's none, lets it run a check, and ends with the exit code of that.
pub fn build(what: &str) {
    let (server, check) = what.rsplit_once('|').unwrap();
    let folder = Path::new(server.split('|').nth(1).unwrap());
    if !folder.join("server").exists() {
        launch(server);
    }
    // Real ones get the variables of whoever asks them.
    let call = env::var(CALL_MARK).unwrap();
    send(folder, "order", &format!("check {call}|{check}"));
    let (begun, result) = (Instant::now(), folder.join("result"));
    while !result.exists() {
        assert!(begun.elapsed() < LONGEST_START, "the server doesn't answer");
        thread::sleep(Duration::from_millis(20));
    }
    let code = fs::read_to_string(&result).unwrap();
    fs::remove_file(result).unwrap();
    std::process::exit(code.parse().unwrap());
}

/// What the stand-in does.
pub fn serve(folder: &Path) {
    let file = |name: &str| folder.join(name).display().to_string();
    let _heart = beat(&file("server"));
    // In case that a test fails.
    let end = Instant::now() + Duration::from_secs(180);
    let mut all = Vec::new();
    while Instant::now() < end {
        // Windows counts what a program does in steps of 16 ms, and on a busy computer, each look can cost a whole one.
        // With a second look within `PAUSE`, this would seem to be at work.
        thread::sleep(Duration::from_millis(100));
        let Ok(order) = fs::read_to_string(file("order")) else {
            continue;
        };
        fs::remove_file(file("order")).unwrap();
        match order.split_once(' ') {
            Some(("work", call)) => {
                let mut work = Command::new(env::current_exe().unwrap());
                work.args(ROLE).stdout(Stdio::null());
                work.env("SEPULKIT_ROLE", format!("beat {}", file("work")));
                match call {
                    "" => work.env_remove(CALL_MARK),
                    call => work.env(CALL_MARK, call),
                };
                // Real ones don't always take care of those either.
                all.push(work.spawn().unwrap());
            }
            Some(("check", what)) => {
                let (call, line) = what.split_once('|').unwrap();
                let (program, code) = line.rsplit_once(' ').unwrap();
                let mut check = match cfg!(windows) {
                    true => Command::new("cmd"),
                    false => Command::new(program),
                };
                if cfg!(windows) {
                    check.args(["/c", &format!("{program}.cmd")]);
                }
                check.arg(code).env(CALL_MARK, call).stdout(Stdio::null());
                let code = check.status().unwrap().code().unwrap();
                send(folder, "result", &code.to_string());
            }
            Some(("compute", seconds)) => compute(seconds.parse().unwrap()),
            // On a busy computer, a single thread gets so little that this wouldn't count as work.
            _ => thread::scope(|scope| {
                (0..4).for_each(|_| drop(scope.spawn(|| compute(0.5))));
            }),
        }
    }
}

fn compute(seconds: f64) {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {}
}

fn names(ongoing: &Ongoing, session: Option<SessionId>) -> Vec<&'static str> {
    let servers = ongoing.build_servers(session);
    servers.iter().map(|server| server.name).collect()
}

fn pause() -> tokio::time::Sleep {
    tokio::time::sleep(Duration::from_secs(1))
}

const SLEEP: &str = if cfg!(windows) {
    "\nStart-Sleep 600"
} else {
    "\nsleep 600"
};

#[tokio::test]
async fn a_build_server_stays_and_everything_else_ends() {
    let _turn = turn().await;
    for shell in shells() {
        let (mut session, hearts) = (Session::new(), Hearts::new());
        let server = BuildServer::new();
        let fake = BuildServer {
            argument: AS_SOMETHING_ELSE,
            ..BuildServer::new()
        };
        let all = [server.start(), fake.start(), hearts.start_all()].join("\n");
        let outcome = run(&mut session, &shell, &all).await;
        assert_eq!(outcome.details["exit_code"], 0, "{}", text(&outcome));
        assert!(
            !text(&outcome).contains("VBCSCompiler"),
            "{}",
            text(&outcome)
        );
        hearts.assert_none_beats("their command is over");
        fake.hearts.assert_none_beats("its name isn't enough");
        assert!(server.is_there());

        // Nobody has to look after it, but they can find it.
        let (id, ongoing) = (session.place(&shell).session, shell.ongoing());
        assert_eq!(ongoing.of(id), []);
        assert_eq!(names(ongoing, None), ["VBCSCompiler"]);
        assert_eq!(names(ongoing, Some(id)), ["VBCSCompiler"]);
        assert!(names(ongoing, Some(SessionId::new())).is_empty());

        // It stays for the next one, until its session is over.
        run(&mut session, &shell, "echo a").await;
        pause().await;
        assert!(server.is_there());
        ongoing.release_build_servers(SessionId::new());
        ongoing.release_build_servers(id);
        server.wait_until_gone().await;
        assert!(names(ongoing, None).is_empty());

        // And at the latest when the host is.
        let server = BuildServer::new();
        run(&mut session, &shell, &server.start()).await;
        assert!(server.is_there());
        drop(shell);
        server.hearts.assert_all_stop("the host is gone");
    }
}

/// Whoever needs such a server gets one that's there, also if somebody else has started it.
#[tokio::test]
async fn what_it_does_for_a_call_ends_with_that_call() {
    let _turn = turn().await;
    for shell in shells() {
        let (mut session, other) = (Session::new(), Session::new());
        let server = BuildServer::new();
        run(&mut session, &shell, &server.start()).await;
        let arguments = json!({ "command": SLEEP, "background": "task" });
        let (call, _) = start(&shell, &other, arguments).await;
        server.work_for(Some(call)).await;
        // Its session is over, but not the other one.
        let id = session.place(&shell).session;
        shell.ongoing().release_build_servers(id);
        pause().await;
        run(&mut session, &shell, "echo a").await;
        assert!(server.is_there() && server.works());
        shell.ongoing().stop(call);
        end_of(&shell, call).await;
        server
            .wait_until(|| !server.works(), "its work doesn't end")
            .await;
        server.wait_until_gone().await;

        // Nobody knows when somebody in a terminal doesn't need it any more, or another Sepulkit.
        for call in [None, Some(ExecutionId::new())] {
            let server = BuildServer::new();
            run(&mut session, &shell, &server.start()).await;
            server.work_for(call).await;
            run(&mut session, &shell, "echo a").await;
            pause().await;
            assert!(server.works());
            shell.ongoing().end_build_servers(None);
            server.hearts.assert_all_stop("the user wants that");
        }
    }
}

/// As long as its own command runs, all of it is still there.
#[tokio::test]
async fn what_it_has_done_for_an_earlier_call_doesnt_stay() {
    let _turn = turn().await;
    for shell in shells() {
        let session = Session::new();
        let server = BuildServer::new();
        let command = server.start() + SLEEP;
        let arguments = json!({ "command": command, "background": "server" });
        let (first, _) = start(&shell, &session, arguments).await;
        server
            .wait_until(|| server.is_there(), "it doesn't start")
            .await;
        let context = session.context(&shell);
        server.work_for(Some(context.execution)).await;
        shell.run(json!({ "command": "echo a" }), context).await;
        shell.ongoing().stop(first);
        end_of(&shell, first).await;
        assert!(server.is_there());
        server
            .wait_until(|| !server.works(), "its work doesn't end")
            .await;
    }
}

/// Otherwise, a server that doesn't answer any more would hold up the next command, too.
#[tokio::test]
async fn a_command_that_has_to_be_stopped_takes_servers_along() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let server = BuildServer::new();
        let context = session.context(&shell);
        let cancel = context.cancel.clone();
        let command = server.start() + SLEEP;
        let call = shell.run(json!({ "command": command }), context);
        let stop = async {
            server
                .wait_until(|| server.is_there(), "it doesn't start")
                .await;
            cancel.cancel();
        };
        let (outcome, ()) = tokio::join!(call, stop);
        assert_eq!(outcome.details["ended"], "stopped");
        server
            .hearts
            .assert_none_beats("its command was interrupted");

        // These two were there before. Only one of them is at work during the command.
        let (server, idle) = (BuildServer::new(), BuildServer::new());
        run(&mut session, &shell, &server.start()).await;
        run(&mut session, &shell, &idle.start()).await;
        pause().await;
        for (command, asks) in [(SLEEP.to_owned(), false), (server.wait_for_it(), true)] {
            // On macOS, nobody knows what such a command could ask.
            if !asks && cfg!(target_os = "macos") {
                continue;
            }
            let command = || {
                server.tell("compute");
                command.clone()
            };
            until_stopped(&shell, &session, command).await;
            if asks {
                server
                    .hearts
                    .assert_all_stop("the command may have waited for it");
            }
            pause().await;
            assert_eq!(server.is_there(), !asks);
            assert!(idle.is_there());
        }
    }
}

/// `gradlew` says nothing and does nothing while its daemon builds. But whoever can't ask that daemon may hang all the
/// same.
#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn a_command_is_at_work_as_long_as_its_build_server_is() {
    let _turn = turn().await;
    for shell in shells() {
        let (mut session, other) = (Session::new(), Session::new());
        let server = BuildServer::new();
        run(&mut session, &shell, &server.start()).await;
        pause().await;
        server.tell("compute 15");
        let ask = json!({ "command": server.wait_for_it(), "timeout": 8 });
        let hang = json!({ "command": SLEEP, "timeout": 8 });
        let (asks, hangs) = tokio::join!(start(&shell, &session, ask), start(&shell, &other, hang));
        let (call, outcome) = asks;
        let said = text(&outcome);
        assert!(said.contains(" (build servers: "), "{said}");
        assert_eq!(outcome.background, Some(Background::Task), "{said}");
        let (_, outcome) = hangs;
        assert_eq!(outcome.details["ended"], "timed_out", "{}", text(&outcome));
        assert!(server.is_there());
        shell.ongoing().stop(call);
        end_of(&shell, call).await;
    }
}

/// The second time, the server is there already, and nobody sees what it starts. So that never counts. Otherwise, a
/// check that has failed would have another name than the same one when it passes, and nobody would know that they
/// belong together.
#[tokio::test]
async fn a_check_has_the_same_name_with_a_new_server_and_with_an_old_one() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let folder = session.folder().to_owned();
        write_checks(&folder);
        let server = BuildServer::new();
        server.write_client(&folder, "pytest");
        for code in [7, 0] {
            let outcome = run(&mut session, &shell, &format!("./gradlew test {code}")).await;
            let expected = format!("gradlew test {code}: {code}");
            assert_eq!(
                checks_in(&outcome, &folder),
                [expected],
                "{}",
                text(&outcome)
            );
            assert!(server.is_there());
        }

        // The command that has started it can go on for longer. What it does for others is none of its checks.
        let server = BuildServer::new();
        server.write_client(&folder, "pytest");
        let arguments = json!({ "command": server.start() + SLEEP, "background": "server" });
        let (first, _) = start(&shell, &session, arguments).await;
        server
            .wait_until(|| server.is_there(), "it doesn't start")
            .await;
        let outcome = run(&mut session, &shell, "./gradlew test 3").await;
        assert_eq!(checks_in(&outcome, &folder), ["gradlew test 3: 3"]);
        shell.ongoing().stop(first);
        assert_eq!(checks_in(&end_of(&shell, first).await, &folder), [""; 0]);
    }
}

/// That's the only way in which such a command ends.
#[tokio::test]
async fn a_build_server_stays_when_somebody_stops_a_server_of_the_agent() {
    let _turn = turn().await;
    for shell in shells() {
        let (session, hearts) = (Session::new(), Hearts::new());
        let server = BuildServer::new();
        let command = [&server.start(), &*hearts.start_all(), SLEEP].join("\n");
        let arguments = json!({ "command": command, "background": "server" });
        let (call, outcome) = start(&shell, &session, arguments).await;
        assert!(outcome.background.is_some(), "{}", text(&outcome));
        hearts.wait_until_all_beat().await;
        shell.ongoing().stop(call);
        let end = text(&end_of(&shell, call).await);
        assert!(end.starts_with("This was stopped after "), "{end}");
        hearts.assert_none_beats("somebody has stopped it");
        assert!(server.is_there());
    }
}

#[tokio::test]
async fn build_servers_move_to_the_next_host() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let server = BuildServer::new();
        run(&mut session, &shell, &server.start()).await;
        let arguments = json!({ "command": SLEEP, "background": "task" });
        let (call, _) = start(&shell, &session, arguments).await;
        server.work_for(Some(call)).await;

        let (here, next) = (shell.ongoing(), Ongoing::default());
        move_over(here, &next, call).await;
        here.forget(call);
        // It's still here, and mustn't take the work away from a command that isn't.
        pause().await;
        assert!(server.works());
        let packed = here.servers_for_next();
        assert_eq!(packed.len(), 1);
        for (package, things) in packed {
            assert!(next.take_servers(&package, Vec::new()).is_err());
            assert!(next.take_servers(b"{}", Vec::new()).is_err());
            next.take_servers(&package, things).unwrap();
        }
        here.let_servers_go();
        drop(shell);
        // That's what a host does when it takes over.
        let host = Ongoing::default();
        host.join(&next);
        drop(next);
        pause().await;
        assert!(server.is_there() && server.works());
        assert_eq!(names(&host, None), ["VBCSCompiler"]);
        host.stop(call);
        host.end_of(call).await.unwrap();
        server
            .wait_until(|| !server.works(), "its work doesn't end")
            .await;
        assert!(server.is_there());
        drop(host);
        server.hearts.assert_all_stop("nobody has it any more");
    }
}

#[test]
fn build_servers_dont_outlive_a_killed_host() {
    for (number, _) in shells().iter().enumerate() {
        let server = BuildServer::new();
        let mut host = Command::new(env::current_exe().unwrap());
        host.args(ROLE)
            .env("SEPULKIT_ROLE", format!("host {number}"))
            .env("SEPULKIT_COMMAND", server.start())
            .env("SEPULKIT_MAY_END", "1")
            .stdout(Stdio::null());
        let mut host = host.spawn().unwrap();
        let begun = Instant::now();
        while !server.is_there() && begun.elapsed() < LONGEST_START {
            thread::sleep(Duration::from_millis(20));
        }
        // By then, its command is over.
        thread::sleep(Duration::from_secs(2));
        let was_there = server.is_there();
        host.kill().unwrap();
        host.wait().unwrap();
        assert!(was_there);
        server.hearts.assert_all_stop("the host was killed");
    }
}

/// Windows refuses that as long as a server has something open in there.
#[cfg(windows)]
#[tokio::test]
async fn a_folder_with_a_waiting_server_in_it_can_be_deleted() {
    let _turn = turn().await;
    for shell in shells() {
        let mut session = Session::new();
        let folder = |name: &str| session.folder().join(name);
        let (tools, place) = (folder("tools"), folder("place"));
        fs::create_dir(&place).unwrap();
        let (in_tools, in_place) = (BuildServer::in_folder(&tools), BuildServer::new());
        run(&mut session, &shell, &in_tools.start()).await;
        let command = format!("Push-Location place\n{}\nPop-Location", in_place.start());
        run(&mut session, &shell, &command).await;
        assert!(in_tools.is_there() && in_place.is_there());
        let outcome = run(&mut session, &shell, "Remove-Item tools -Recurse -Force").await;
        assert!(!tools.exists(), "{}", text(&outcome));
        assert!(!in_tools.is_there() && in_place.is_there());
        let outcome = run(&mut session, &shell, "cmd /c rd /s /q place").await;
        assert!(!place.exists(), "{}", text(&outcome));
        assert!(!in_place.is_there());
    }
}
