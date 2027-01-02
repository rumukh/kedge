//! Which programs may stay when the command that has started them is over: the servers of compilers and build
//! tools. They wait for the next build, and with them, that one is up to several times as fast. When there has
//! been nothing to do for a while, nearly all of them end by themselves. The one of `adb` is a bit different: it
//! has the connections to phones, and without it, the next command would have to begin with making them again.
//!
//! Everything else ends with its command, above all what an agent has started and forgotten. So it isn't enough
//! to be called like one of these. Each has to be started in the way in which only its maker does that.
//!
//! What's here has made a real difference when we measured it, and what hasn't isn't here.

use std::{collections::HashMap, iter, path::Path, time::SystemTime};

/// One of them that's there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub name: &'static str,
    /// The number of its process.
    pub id: u32,
    pub since: SystemTime,
}

const BAZEL: &str = "Bazel";

/// What's known about a call of an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    Runs,
    IsOver,
    /// Another Sepulkit may have it.
    IsUnknown,
}

pub type AboutCalls<'a> = dyn Fn(&str) -> Call + 'a;

/// A process that's still there when a command is over.
pub struct Member<P> {
    pub process: P,
    pub id: u32,
    pub parent: u32,
    pub since: SystemTime,
    /// See [`server`].
    pub server: Option<&'static str>,
    /// Whether it's only there so that its parent has a console.
    pub is_console: bool,
    /// The call for which somebody has started it. For a server or a console, it makes no difference.
    pub call: Option<String>,
}

/// What's left of a command.
pub struct Crowd<P> {
    pub servers: Vec<Server>,
    /// These servers, and what goes on with them.
    pub stays: Vec<P>,
    /// Nobody needs these any more.
    pub others: Vec<P>,
}

/// Decides who stays. Servers work for whoever asks them, so what one of them has started can be for another
/// command, or for somebody in a terminal.
///
/// Until the command `is_over`, others than its servers can have started something, too.
pub fn sort_out<P>(all: Vec<Member<P>>, about: &AboutCalls, is_over: bool) -> Crowd<P> {
    let known: HashMap<u32, &Member<P>> = all.iter().map(|it| (it.id, it)).collect();
    let verdicts: Vec<bool> = {
        let judge = Judge {
            known,
            about,
            is_over,
        };
        all.iter().map(|it| judge.stays(it)).collect()
    };
    let mut crowd = Crowd {
        servers: Vec::new(),
        stays: Vec::new(),
        others: Vec::new(),
    };
    for (it, stays) in all.into_iter().zip(verdicts) {
        crowd.servers.extend(it.server.map(|name| Server {
            name,
            id: it.id,
            since: it.since,
        }));
        let group = if stays {
            &mut crowd.stays
        } else {
            &mut crowd.others
        };
        group.push(it.process);
    }
    crowd
        .servers
        .sort_by_key(|server| (server.since, server.id));
    crowd
}

struct Judge<'a, P> {
    known: HashMap<u32, &'a Member<P>>,
    about: &'a AboutCalls<'a>,
    is_over: bool,
}

impl<P> Judge<'_, P> {
    fn stays(&self, it: &Member<P>) -> bool {
        // Without its console, a program can't write anything any more.
        if it.is_console {
            return self.parent(it).is_some_and(|parent| self.stays(parent));
        }
        // Bazel keeps some compilers ready for the next build, and ends everything else by itself.
        let mut servers = self.above(it).filter_map(|above| above.server);
        if it.server.is_some() || servers.any(|name| name == BAZEL) {
            return true;
        }
        let call = it.call.as_ref().map(|call| (self.about)(call));
        match call.unwrap_or(Call::IsUnknown) {
            Call::Runs => true,
            Call::IsOver => false,
            // Then somebody else uses the server.
            Call::IsUnknown => self.is_over || self.above(it).any(|above| above.server.is_some()),
        }
    }

    fn parent(&self, it: &Member<P>) -> Option<&Member<P>> {
        let parent = self.known.get(&it.parent).copied();
        // If it's younger, it only has the number of the parent, which is gone.
        parent.filter(|parent| !parent.is_console && parent.since <= it.since)
    }

    fn above(&self, it: &Member<P>) -> impl Iterator<Item = &Member<P>> {
        let all = iter::successors(self.parent(it), |above| self.parent(above));
        // Two processes with each other's old numbers can't make this go on for ever.
        all.take(self.known.len())
    }
}

/// What this program is called, if it's one of them. `program` is its file, and `line` is how somebody has started
/// it: the name of the program, and then its arguments. Finding that out takes a little longer, so nobody asks for
/// it if the file is another one.
pub fn server(program: &Path, line: impl FnOnce() -> Option<Vec<String>>) -> Option<&'static str> {
    const FILES: [&str; 6] = ["java", "javaw", "dotnet", "MSBuild", "VBCSCompiler", "adb"];
    if !FILES.iter().any(|name| is(program, name)) {
        return None;
    }
    let line = line()?;
    let arguments = line.get(1..)?;
    if is(program, "java") || is(program, "javaw") {
        return of_java(arguments);
    }
    if is(program, "adb") {
        let is_server = arguments
            .windows(2)
            .any(|it| it == ["fork-server", "server"]);
        return is_server.then_some("adb");
    }
    // In older versions of .NET, they're libraries, and `dotnet` runs them.
    let (program, arguments) = match is(program, "dotnet") {
        true => {
            let at = arguments.iter().position(|it| has_ending(it, "dll"))?;
            (file_name(&arguments[at])?, &arguments[at + 1..])
        }
        false => (program.to_str()?, arguments),
    };
    let program = Path::new(program);
    let has = |start: &str| arguments.iter().any(|it| option(it, start).is_some());
    if is(program, "VBCSCompiler") {
        return has("pipename:").then_some("VBCSCompiler");
    }
    if is(program, "MSBuild") {
        // 8 is the one that leads the next build, and the others work for it. Without `nodeReuse`, those end
        // with their build.
        let waits = has("nodemode:8") || (has("nodemode:") && has("nodeReuse:true"));
        return waits.then_some("MSBuild");
    }
    None
}

/// The same for what Java runs.
fn of_java(arguments: &[String]) -> Option<&'static str> {
    /// The next argument belongs to these.
    const TWO: [&str; 10] = [
        "-cp",
        "-classpath",
        "--class-path",
        "-p",
        "--module-path",
        "--upgrade-module-path",
        "--add-modules",
        "--add-opens",
        "--add-exports",
        "--add-reads",
    ];
    let mut libraries = "";
    let mut rest = arguments.iter();
    let main = loop {
        match rest.next()?.as_str() {
            "-jar" => break rest.next()?.as_str(),
            name if TWO.contains(&name) => {
                let value = rest.next()?;
                if TWO[..3].contains(&name) {
                    libraries = value;
                }
            }
            // More of them are in a file.
            name if name.starts_with(['-', '@']) => {}
            name => break name,
        }
    };
    let has_library = |start: &str| {
        let mut all = libraries.split([':', ';']).filter_map(file_name);
        all.any(|name| name.starts_with(start) && has_ending(name, "jar"))
    };
    match main {
        "org.gradle.launcher.daemon.bootstrap.GradleDaemon"
            if has_library("gradle-daemon-main-") || has_library("gradle-launcher-") =>
        {
            Some("Gradle")
        }
        // Gradle's own helpers. It notices if one of them is gone, and tells everybody. Others of them only run
        // tests, and don't wait for the next build.
        "worker.org.gradle.process.internal.worker.GradleWorkerMain" => {
            let name = rest.next()?.trim_matches('\'');
            let is_daemon = ["Gradle Worker Daemon ", "Gradle Compiler Daemon "];
            let is_daemon = is_daemon.iter().any(|start| name.starts_with(start));
            is_daemon.then_some("Gradle")
        }
        "org.jetbrains.kotlin.daemon.KotlinCompileDaemon" if has_library("kotlin-") => {
            Some("Kotlin")
        }
        jar if file_name(jar) == Some("A-server.jar") => {
            let is_bazel = rest.any(|it| option(it, "-install_base=").is_some());
            is_bazel.then_some(BAZEL)
        }
        _ => None,
    }
}

/// The servers that may be at work for this program, unless it's one of them itself. While it waits for them, it does
/// hardly anything.
#[cfg(any(windows, target_os = "linux", test))]
pub fn asks(program: &Path) -> &'static [&'static str] {
    // With those that the first one asks in turn: `gradlew` only knows Gradle, and Gradle has Kotlin compiled.
    const ALL: [(&str, &[&str]); 6] = [
        ("java", &["Gradle", "Kotlin"]),
        ("javaw", &["Gradle", "Kotlin"]),
        ("dotnet", &["MSBuild", "VBCSCompiler"]),
        ("MSBuild", &["MSBuild", "VBCSCompiler"]),
        ("devenv", &["MSBuild", "VBCSCompiler"]),
        ("adb", &["adb"]),
    ];
    let name = program.file_stem().unwrap_or_default().to_string_lossy();
    // It can have its version in its name.
    let bazel = name.get(..BAZEL.len());
    if bazel.is_some_and(|name| name.eq_ignore_ascii_case(BAZEL)) {
        return &[BAZEL];
    }
    let mut all = ALL.iter();
    let found = all.find(|(own, _)| own.eq_ignore_ascii_case(&name));
    found.map_or(&[], |(_, servers)| servers)
}

fn is(program: &Path, name: &str) -> bool {
    let own = program.file_stem();
    own.is_some_and(|own| own.eq_ignore_ascii_case(name))
}

fn has_ending(path: &str, ending: &str) -> bool {
    let own = Path::new(path).extension();
    own.is_some_and(|own| own.eq_ignore_ascii_case(ending))
}

/// Arguments can have paths of either kind, whatever this computer is.
fn file_name(path: &str) -> Option<&str> {
    path.rsplit(['/', '\\']).next()
}

/// What comes after this name, if it's that option. .NET writes `/` or `-` before each.
fn option<'a>(argument: &'a str, name: &str) -> Option<&'a str> {
    let argument = argument.strip_prefix(['/', '-'])?;
    let (own, value) = argument.split_at_checked(name.len())?;
    own.eq_ignore_ascii_case(name).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What's left of the command of call `a`. `b` is another one that's running, and `z` is from somewhere else.
    fn left(
        all: &[(&'static str, u32, u32, Option<&'static str>, &str)],
        is_over: bool,
    ) -> [String; 2] {
        let all = all
            .iter()
            .enumerate()
            .map(|(at, (name, id, parent, server, call))| Member {
                process: *name,
                id: *id,
                parent: *parent,
                since: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(at as u64),
                server: *server,
                is_console: name.starts_with("console"),
                call: Some((*call).to_owned()).filter(|call| !call.is_empty()),
            });
        let about = |call: &str| match call {
            "a" => Call::IsOver,
            "b" => Call::Runs,
            _ => Call::IsUnknown,
        };
        let crowd = sort_out(all.collect(), &about, is_over);
        [crowd.stays.join(" "), crowd.others.join(" ")]
    }

    #[test]
    fn only_servers_stay_and_what_they_do_for_others() {
        let (msbuild, bazel) = (Some("MSBuild"), Some(BAZEL));
        let all = [
            ("shell", 1, 0, None, "a"),
            ("console-of-shell", 2, 1, None, "a"),
            ("forgotten", 3, 1, None, "a"),
            // It has removed its variables.
            ("hidden", 4, 77, None, ""),
            ("msbuild", 5, 77, msbuild, ""),
            ("console-of-msbuild", 6, 5, None, "a"),
            ("node", 7, 5, msbuild, ""),
            ("left-by-node", 8, 7, None, "a"),
            ("test-of-b", 9, 7, None, "b"),
            ("console-of-test", 10, 9, None, "b"),
            ("below-test", 11, 9, None, "b"),
            ("for-a-terminal", 12, 7, None, ""),
            ("for-another-sepulkit", 16, 7, None, "z"),
            // That one was started by the command itself.
            ("of-another-sepulkit", 17, 77, None, "z"),
            ("bazel", 13, 77, bazel, ""),
            ("compiler", 14, 13, None, "a"),
            ("below-compiler", 15, 14, None, "a"),
        ];
        let stays = "msbuild console-of-msbuild node test-of-b console-of-test below-test for-a-terminal \
                     for-another-sepulkit bazel compiler below-compiler";
        let ends = "shell console-of-shell forgotten hidden left-by-node of-another-sepulkit";
        assert_eq!(left(&all, false), [stays, ends]);
        // By now, only a server can have started it, and its own parent is gone.
        let later = [
            ("msbuild", 5, 77, msbuild, ""),
            ("for-a-terminal", 12, 99, None, ""),
        ];
        assert_eq!(left(&later, true), ["msbuild for-a-terminal", ""]);
        assert_eq!(left(&later, false), ["msbuild", "for-a-terminal"]);
    }

    #[test]
    fn a_number_that_somebody_else_has_had_says_nothing() {
        let bazel = Some(BAZEL);
        // Its parent is gone, and Bazel has got that number.
        let all = [("forgotten", 3, 5, None, "a"), ("bazel", 5, 77, bazel, "")];
        assert_eq!(left(&all, true), ["bazel", "forgotten"]);
        // Nobody can have started each other, but nobody should go round in circles either.
        let all = [("one", 3, 4, None, "a"), ("two", 4, 3, None, "a")];
        assert_eq!(left(&all, true), ["", "one two"]);
    }

    fn what_is(program: &Path, arguments: &[&str]) -> Option<&'static str> {
        let line = || {
            [program.to_str().unwrap()]
                .into_iter()
                .chain(arguments.iter().copied())
        };
        server(program, || Some(line().map(Into::into).collect()))
    }

    /// The arguments are what they've really been started with.
    #[test]
    fn servers_of_dotnet_are_recognised() {
        let here = |name: &str| Path::new("/usr/lib/dotnet/sdk/11.0.101").join(name);
        let node = [
            "/noautoresponse",
            "/nologo",
            "/nodemode:1",
            "/nodeReuse:true",
            "/low:false",
        ];
        for msbuild in ["MSBuild.exe", "MSBuild"].map(here) {
            assert_eq!(
                what_is(&msbuild, &["/nologo", "/nodemode:8"]),
                Some("MSBuild")
            );
            assert_eq!(what_is(&msbuild, &node), Some("MSBuild"));
            // These end with their build.
            let node = node.map(|it| it.replace("true", "false"));
            assert_eq!(what_is(&msbuild, &node.each_ref().map(|it| &**it)), None);
            assert_eq!(
                what_is(&msbuild, &["/nologo", "a.sln", "-nodeReuse:true"]),
                None
            );
        }
        let pipe = ["-pipename:kGDB5q_3bPN1"];
        for compiler in ["VBCSCompiler.exe", "VBCSCompiler"].map(here) {
            assert_eq!(what_is(&compiler, &pipe), Some("VBCSCompiler"));
            assert_eq!(what_is(&compiler, &["-shutdown"]), None);
        }
        assert_eq!(
            what_is(Path::new("node"), &["VBCSCompiler.js", pipe[0]]),
            None
        );

        let dotnet = |arguments: &[&str]| what_is(Path::new("/usr/bin/dotnet"), arguments);
        let old = r"C:\Program Files\dotnet\sdk\8.0.100\MSBuild.dll";
        assert_eq!(dotnet(&[&[old][..], &node].concat()), Some("MSBuild"));
        assert_eq!(dotnet(&["build", "-nodeReuse:true", "a.sln"]), None);
        assert_eq!(
            dotnet(&["bin/shop.dll", "MSBuild.dll", "/nodemode:8"]),
            None
        );
        let old = "/usr/lib/dotnet/sdk/8.0.100/Roslyn/bincore/VBCSCompiler.dll";
        assert_eq!(dotnet(&["exec", old, pipe[0]]), Some("VBCSCompiler"));
    }

    #[test]
    fn the_server_of_adb_is_recognised() {
        let adb = |arguments: &[&str]| what_is(Path::new("/sdk/platform-tools/adb"), arguments);
        let server = ["-L", "tcp:5037", "fork-server", "server", "--reply-fd", "4"];
        assert_eq!(adb(&server), Some("adb"));
        assert_eq!(adb(&["logcat"]), None);
    }

    #[test]
    fn servers_of_java_are_recognised() {
        let java = Path::new(if cfg!(windows) {
            r"C:\jbr\bin\java.exe"
        } else {
            "/jbr/bin/java"
        });
        let daemon = "org.gradle.launcher.daemon.bootstrap.GradleDaemon";
        let gradle = |jar: &str| {
            let libraries = format!(r"C:\gradle\lib\a.jar;C:\gradle\lib\{jar}");
            let all = [
                "--add-opens",
                "java.base/java.util=ALL-UNNAMED",
                "-Xmx3g",
                "-cp",
            ];
            what_is(
                java,
                &[&all[..], &[&libraries, "-javaagent:b.jar", daemon, "9.9.4"]].concat(),
            )
        };
        assert_eq!(gradle("gradle-daemon-main-9.9.4.jar"), Some("Gradle"));
        assert_eq!(gradle("gradle-launcher-7.6.jar"), Some("Gradle"));
        assert_eq!(gradle("shop.jar"), None);

        let worker = |name: &str| {
            let main = "worker.org.gradle.process.internal.worker.GradleWorkerMain";
            what_is(
                java,
                &["@/home/a/.gradle/.tmp/1txt", "-Xmx512m", main, name],
            )
        };
        assert_eq!(worker("'Gradle Worker Daemon 1'"), Some("Gradle"));
        assert_eq!(worker("'Gradle Compiler Daemon 2'"), Some("Gradle"));
        assert_eq!(worker("'Gradle Test Executor 3'"), None);

        let kotlin = [
            "-cp",
            "/home/a/kotlin-compiler-embeddable-2.5.0.jar:/home/a/annotations-13.0.jar",
            "-Djava.awt.headless=true",
            "--add-exports",
            "java.base/sun.nio.ch=ALL-UNNAMED",
            "org.jetbrains.kotlin.daemon.KotlinCompileDaemon",
            "--daemon-autoshutdownIdleSeconds=7200",
        ];
        assert_eq!(what_is(java, &kotlin), Some("Kotlin"));

        let jar = r"f:\\bazel\\install\\4b8db00a\\A-server.jar";
        let base = r"--install_base=f:\bazel\install\4b8db00a";
        let bazel = [
            "--add-opens=java.base/java.nio=ALL-UNNAMED",
            "-Xverify:none",
            "-jar",
            jar,
        ];
        let bazel_with = |more: &[&str]| what_is(java, &[&bazel, more].concat());
        assert_eq!(bazel_with(&["--max_idle_secs=10800", base]), Some("Bazel"));
        assert_eq!(bazel_with(&["--port=80"]), None);

        for what_agents_start in [
            &["-jar", "target/shop.jar", daemon][..],
            &[
                "-cp",
                "gradle-daemon-main-9.9.4.jar",
                "com.example.Shop",
                daemon,
            ],
            &["-Dname=GradleDaemon", "com.example.Shop"],
            &["-version"],
        ] {
            assert_eq!(
                what_is(java, what_agents_start),
                None,
                "{what_agents_start:?}"
            );
        }
        let nobody_asks = || panic!("the program is another one");
        assert_eq!(server(Path::new("/usr/bin/python3"), nobody_asks), None);
    }

    #[test]
    fn a_server_only_works_for_those_who_can_ask_it() {
        let (java, net) = (&["Gradle", "Kotlin"][..], &["MSBuild", "VBCSCompiler"][..]);
        for (program, expected) in [
            ("C:/Java/bin/java.exe", java),
            ("/usr/lib/jvm/17/bin/java", java),
            ("C:/dotnet/dotnet.exe", net),
            ("/usr/bin/dotnet", net),
            ("C:/VS/MSBuild.exe", net),
            ("C:/sdk/adb.exe", &["adb"]),
            ("C:/tools/BAZEL.exe", &["Bazel"]),
            ("/home/a/.cache/bazel-8.4.2-linux-x86_64", &["Bazel"]),
            ("/usr/bin/javac", &[]),
            ("C:/Windows/System32/cmd.exe", &[]),
            ("/", &[]),
        ] {
            assert_eq!(asks(Path::new(program)), expected, "{program}");
        }
    }
}
