//! With the real Windows, the real tools and the internet, so they only run in CI, see `process/windows/lock/tests.rs`.

use std::{
    env, fs,
    net::{Ipv4Addr, TcpStream},
    path::Path,
    sync::Arc,
    time::Instant,
};

use serde_json::json;

use super::{super::Shell, *};
use crate::{
    process::Variables,
    shell::{OwnPrograms, mask, variables},
    testing::{Session, are_settings_held, make_repository, text},
    trust::{INTERNET, OUTSIDE, UNTRUSTED},
};

mod questions;
mod trial;

/// Folders for a project and for what Sepulkit keeps. They go at the end.
struct Place {
    roots: Vec<tempfile::TempDir>,
    own: PathBuf,
}

impl Place {
    fn new() -> Self {
        let own = tempfile::tempdir().unwrap();
        Self {
            own: paths::real(own.path()).unwrap(),
            roots: vec![own],
        }
    }

    fn folders(&self) -> ForStrangers {
        ForStrangers {
            projects: self.own.join("strangers"),
            powershell: self.own.join("powershell"),
            are_wanted: true,
        }
    }

    /// A project in this folder.
    fn project(&mut self, above: &Path) -> PathBuf {
        let root = tempfile::tempdir_in(above).unwrap();
        let project = paths::real(root.path()).unwrap().join("app");
        fs::create_dir(&project).unwrap();
        self.roots.push(root);
        project
    }

    /// A session in there. The user doesn't trust the folder, but they may have agreed to the internet.
    fn session(&self, usual: Interpreter, project: &Path, internet: bool) -> (Session, Shell) {
        let locks = Locks::new(Some(self.folders()), Arc::default());
        let shell = Shell {
            locks: Arc::new(locks),
            ..Shell::with(
                usual,
                OwnPrograms::default(),
                Arc::default(),
                Arc::default(),
            )
        };
        let mut session = Session::new();
        session.trust(false);
        session.set_folder(project);
        if internet {
            let temporary = stranger::temporary(&self.folders().projects, project);
            let lock = json!({ "temporary": temporary, "internet": true });
            session.set_state(&shell, json!({ "lock": lock }));
        }
        (session, shell)
    }
}

/// The question about the internet, with what made-up variables add to it.
fn internet() -> String {
    format!("{INTERNET} {}", mask::warning().unwrap())
}

fn usual() -> Interpreter {
    Interpreter::find(variables(&OwnPrograms::default())).unwrap()
}

/// Whether this Windows can do it, see `process/windows/lock/tests.rs`.
fn can_lock() -> bool {
    let can = env::var("SEPULKIT_LOCKS").expect("see ci.yml") == "yes";
    assert_eq!(Lock::is_known(), can);
    can
}

/// Runs commands one after the other, and returns what has come of those that haven't worked.
async fn all_of(session: &mut Session, shell: &Shell, commands: &[&str]) -> Vec<String> {
    let mut problems = Vec::new();
    for command in commands {
        let start = Instant::now();
        let outcome = session.call(shell, json!({ "command": command })).await;
        let took = start.elapsed().as_secs_f64();
        let how = if outcome.is_error { "failed" } else { "worked" };
        eprintln!("{how} {took:6.1} s  {command}");
        if outcome.is_error {
            problems.push(format!("{command}\n{}", text(&outcome)));
        }
    }
    problems
}

/// What people do all day: a folder, the files in there, and commands that all have to work, one after the other.
type Work = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static [&'static str],
);

/// Without the internet.
const ALONE: &[Work] = &[
    (
        "files",
        &[],
        &[
            "Set-Content a.txt x; Rename-Item a.txt b.txt -ErrorAction Stop; Remove-Item b.txt -ErrorAction Stop",
            "mkdir c | Out-Null; Set-Content c\\d.txt x; Remove-Item c -Recurse -ErrorAction Stop; if (Test-Path c) { throw 'it is still there' }",
            "Set-Content $env:TEMP\\a.txt x -ErrorAction Stop; Get-Content $env:TEMP\\a.txt -ErrorAction Stop; Remove-Item $env:TEMP\\a.txt -ErrorAction Stop",
            "cmd /d /c 'echo x> a.txt && ren a.txt b.txt && del b.txt && if exist b.txt exit /b 1'",
            "pwsh -NoProfile -Command \"'hello'\"",
            "powershell -NoProfile -Command \"'hello'\"",
        ],
    ),
    (
        "git",
        &[("a.txt", "a")],
        &[
            "git init -q .",
            "git add .",
            "git -c user.name=ada -c user.email=ada@example.com commit -q -m one",
            "git log --oneline",
            "git status --short",
        ],
    ),
    (
        "serve",
        &[(
            "serve.mjs",
            "import { createServer } from 'node:http';\n\
             const server = createServer((_, answer) => answer.end('hello')).listen(0, '127.0.0.1', async () => {\n\
             const said = await (await fetch(`http://127.0.0.1:${server.address().port}`)).text();\n\
             console.log(said); process.exit(said === 'hello' ? 0 : 1); });\n",
        )],
        &["node serve.mjs"],
    ),
];

const ONLINE: &[Work] = &[
    (
        "web",
        &[],
        &[
            "curl.exe -sSf -o page.html https://example.com",
            "(Invoke-WebRequest https://example.com).StatusCode",
            "git clone -q --depth 1 https://github.com/octocat/Hello-World.git hello",
        ],
    ),
    (
        "cargo",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"made-up\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                 [dependencies]\nitoa = \"1\"\nserde_json = \"1\"\n\n[workspace]\n",
            ),
            (
                "build.rs",
                "fn main() {\n    let out = std::env::var(\"OUT_DIR\").unwrap();\n    \
                 std::fs::write(format!(\"{out}/made.rs\"), \"pub const MADE: u32 = 7;\").unwrap();\n}\n",
            ),
            (
                "src/main.rs",
                "include!(concat!(env!(\"OUT_DIR\"), \"/made.rs\"));\n\n\
                 fn main() {\n    println!(\"{} {}\", itoa::Buffer::new().format(MADE), serde_json::json!({ \"a\": 1 }));\n}\n\n\
                 #[test]\nfn a_child_answers() {\n    \
                 let output = std::process::Command::new(\"cmd\").args([\"/c\", \"echo hello\"]).output().unwrap();\n    \
                 assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), \"hello\");\n}\n",
            ),
        ],
        &["cargo build -q", "cargo test -q", "cargo run -q"],
    ),
    (
        "node",
        &[
            (
                "package.json",
                "{ \"name\": \"made-up\", \"version\": \"0.1.0\", \"private\": true, \"type\": \"module\",\n\
                 \"scripts\": { \"build\": \"vite build\" }, \"devDependencies\": { \"vite\": \"^7\" } }\n",
            ),
            (
                "index.html",
                "<!doctype html><title>Made up</title><script type=\"module\" src=\"/main.js\"></script>\n",
            ),
            ("main.js", "document.body.textContent = 'made up';\n"),
            (
                "dev.mjs",
                "import { createServer } from 'vite';\n\
                 const server = await createServer({ server: { host: '127.0.0.1' }, logLevel: 'error' });\n\
                 await server.listen();\n\
                 const page = await (await fetch(server.resolvedUrls.local[0])).text();\n\
                 console.log(page.length);\nawait server.close();\nprocess.exit(page.includes('Made up') ? 0 : 1);\n",
            ),
        ],
        &[
            "npm install --no-audit --no-fund",
            "npm ci --no-audit --no-fund",
            "npm run build",
            "node dev.mjs",
            "npx --yes cowsay hi",
        ],
    ),
    (
        "python",
        &[(
            "test_made_up.py",
            "import multiprocessing, subprocess, sys\n\n\
             def double(number):\n    return number * 2\n\n\
             def test_a_folder(tmp_path):\n    (tmp_path / 'a.txt').write_text('a')\n\n\
             def test_a_child():\n    \
             done = subprocess.run([sys.executable, '-c', 'print(1)'], capture_output=True, text=True)\n    \
             assert done.stdout.strip() == '1'\n\n\
             def test_more_processes():\n    \
             with multiprocessing.get_context('spawn').Pool(2) as pool:\n        \
             assert pool.map(double, [1, 2]) == [2, 4]\n\n\
             def test_the_web():\n    import requests\n    \
             assert requests.get('https://example.com', timeout=20).ok\n",
        )],
        &[
            "python -m venv .venv",
            ".venv\\Scripts\\python.exe -m pip install -q --disable-pip-version-check requests pytest",
            ".venv\\Scripts\\python.exe -m pytest -q",
        ],
    ),
    (
        "go",
        &[
            (
                "go.mod",
                "module made.up/trial\n\ngo 1.21\n\nrequire rsc.io/quote v1.5.2\n",
            ),
            (
                "main.go",
                "package main\n\nimport (\n\t\"fmt\"\n\n\t\"rsc.io/quote\"\n)\n\nfunc main() {\n\tfmt.Println(quote.Hello())\n}\n",
            ),
        ],
        &["go mod tidy", "go build -o made-up.exe .", ".\\made-up.exe"],
    ),
    (
        "dotnet",
        &[(
            "Program.cs",
            "System.Console.WriteLine(Newtonsoft.Json.JsonConvert.SerializeObject(new { a = 1 }));\n",
        )],
        &[
            "$net = 'net' + (dotnet --version).Split('.')[0] + '.0'; \
             \"<Project Sdk=`\"Microsoft.NET.Sdk`\"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>$net</TargetFramework></PropertyGroup><ItemGroup><PackageReference Include=`\"Newtonsoft.Json`\" Version=`\"13.0.3`\" /></ItemGroup></Project>\" | Set-Content made-up.csproj",
            "dotnet build -v q --nologo",
            "dotnet run --no-build",
        ],
    ),
];

const JAVA: &[(&str, &str)] = &[
    (
        "src/main/java/trial/Made.java",
        "package trial;\n\npublic class Made {\n    public static int up() {\n        return 7;\n    }\n}\n",
    ),
    (
        "src/test/java/trial/MadeTest.java",
        "package trial;\n\nimport static org.junit.jupiter.api.Assertions.assertEquals;\n\n\
         import java.nio.file.Files;\nimport org.junit.jupiter.api.Test;\n\n\
         class MadeTest {\n    @Test\n    void works() throws Exception {\n        \
         assertEquals(7, Made.up());\n        Files.delete(Files.createTempFile(\"made\", \"up\"));\n    }\n}\n",
    ),
    ("settings.gradle", "rootProject.name = 'made-up'\n"),
    (
        "build.gradle",
        "plugins { id 'java' }\nrepositories { mavenCentral() }\ndependencies {\n    \
         testImplementation 'org.junit.jupiter:junit-jupiter:5.11.4'\n    \
         testRuntimeOnly 'org.junit.platform:junit-platform-launcher'\n}\ntest { useJUnitPlatform() }\n",
    ),
    (
        "pom.xml",
        "<project xmlns=\"http://maven.apache.org/POM/4.0.0\"><modelVersion>4.0.0</modelVersion>\n\
         <groupId>made.up</groupId><artifactId>trial</artifactId><version>1</version>\n\
         <properties><maven.compiler.source>11</maven.compiler.source><maven.compiler.target>11</maven.compiler.target>\n\
         <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>\n\
         <dependencies><dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId>\n\
         <version>5.11.4</version><scope>test</scope></dependency></dependencies></project>\n",
    ),
];

/// Java is the most difficult one: it wants to see the names in every folder above a file.
const WITH_JAVA: &[Work] = &[(
    "java",
    JAVA,
    &[
        "gradle wrapper -q --no-daemon",
        ".\\gradlew.bat build -q --console=plain",
        // The server of the last build does this one.
        ".\\gradlew.bat clean build -q --console=plain",
        ".\\gradlew.bat --stop",
        "mvn -q -B test",
    ],
)];

/// What's there from before has to go on working once the user trusts the folder.
const LATER: &[(&str, &[&str])] = &[
    ("files", ALONE[0].2),
    (
        "git",
        &["git status --short", "git log --oneline", "git gc -q"],
    ),
    ("cargo", &["cargo run -q", "cargo clean -q"]),
    (
        "node",
        &[
            "npm run build",
            "Remove-Item -Recurse node_modules -ErrorAction Stop",
        ],
    ),
];

async fn work(session: &mut Session, shell: &Shell, project: &Path, all: &[Work]) -> Vec<String> {
    let mut problems = Vec::new();
    for (name, files, commands) in all {
        let folder = project.join(name);
        fs::create_dir(&folder).unwrap();
        for (file, content) in *files {
            let file = folder.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        let go = format!("Set-Location -LiteralPath '{}'", folder.display());
        problems.extend(all_of(session, shell, &[&go]).await);
        problems.extend(all_of(session, shell, commands).await);
    }
    problems
}

#[tokio::test]
#[ignore = "makes locks, see above"]
async fn real_projects_can_be_built_by_strangers() {
    if !can_lock() {
        return;
    }
    let mut place = Place::new();
    let home = usual().variables().get("USERPROFILE").map(PathBuf::from);
    let mut problems = Vec::new();
    // One is among the user's own folders, and one at the top of the drive, next to all others.
    for above in [home.unwrap(), r"C:\".into()] {
        let project = place.project(&above);
        eprintln!("in {}", project.display());
        let (mut session, shell) = place.session(usual(), &project, false);
        problems.extend(work(&mut session, &shell, &project, ALONE).await);
        let install = json!({ "command": "echo works", "internet": true });
        let (asked, _) = session.ask(&shell, install).await;
        assert_eq!(asked, Some(internet()));
        problems.extend(work(&mut session, &shell, &project, WITH_JAVA).await);
        if above.parent().is_some() {
            problems.extend(work(&mut session, &shell, &project, ONLINE).await);
            session.trust(true);
            for (name, commands) in LATER {
                let go = format!("Set-Location '{}'", project.join(name).display());
                problems.extend(all_of(&mut session, &shell, &[&go]).await);
                problems.extend(all_of(&mut session, &shell, commands).await);
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
}

#[tokio::test]
#[ignore = "makes locks, see above"]
async fn a_session_goes_on_whatever_the_user_says() {
    if !can_lock() {
        return;
    }
    let mut place = Place::new();
    let project = place.project(&env::temp_dir());
    let plans = place.project(&env::temp_dir()).join("plans.txt");
    fs::write(&plans, "secret").unwrap();
    let (mut session, shell) = place.session(usual(), &project, false);
    let run = async |session: &mut Session, arguments: serde_json::Value| {
        let (asked, outcome) = session.ask(&shell, arguments).await;
        (asked, text(&outcome))
    };
    // In a lock, all three are in a folder of their own.
    let where_it_is = "[regex]::Matches($env:TEMP + $env:LOCALAPPDATA + $HOME, 'strangers').Count, $env:MADE -join ' '";

    let set = json!({ "command": "$env:MADE = 'inside'; mkdir sub | Out-Null; cd sub" });
    let (asked, said) = run(&mut session, set).await;
    assert!(asked.is_none() && said.contains("Exit code: 0"), "{said}");
    let (_, said) = run(&mut session, json!({ "command": where_it_is })).await;
    assert!(said.starts_with("3 inside\n"), "{said}");
    let web = "curl.exe -sSf -o page.html https://example.com";
    let (_, said) = run(&mut session, json!({ "command": web })).await;
    assert!(
        said.contains("with `internet`, or with `outside`"),
        "{said}"
    );

    // Outside, it knows nothing of that, and it leaves nothing behind.
    let read = format!("{where_it_is}; Get-Content '{}'", plans.display());
    let (_, said) = run(&mut session, json!({ "command": read })).await;
    assert!(
        said.starts_with("3 inside\n") && !said.contains("secret"),
        "{said}"
    );
    let leave = json!({ "command": format!("{read}; $env:MADE = 'x'"), "outside": "plans" });
    let (asked, said) = run(&mut session, leave).await;
    assert!(asked.unwrap().starts_with(OUTSIDE));
    assert!(said.starts_with("0 \nsecret\n"), "{said}");
    assert!(said.contains("don't carry over"), "{said}");
    let (_, said) = run(&mut session, json!({ "command": where_it_is })).await;
    assert!(said.starts_with("3 inside\n"), "{said}");

    // One yes is enough. And something in the background stays where it is.
    let wait = json!({ "command": "Start-Sleep 300", "background": "server" });
    let (_, said) = run(&mut session, wait).await;
    assert!(said.contains("only your own commands"), "{said}");
    let (asked, said) = run(&mut session, json!({ "command": web, "internet": true })).await;
    assert_eq!(asked, Some(internet()));
    assert!(said.contains("Exit code: 0"), "{said}");
    assert!(said.contains("in a new lock"), "{said}");
    let (asked, said) = run(&mut session, json!({ "command": web, "internet": true })).await;
    assert!(asked.is_none() && said.ends_with("Exit code: 0"), "{said}");

    // Sepulkit opens the images that a command names, so in there, none can do that.
    shell.ongoing().give_folders(place.own.join("folders"))();
    let images = json!({ "command": "[bool]$env:SEPULKIT_IMAGES" });
    let (_, said) = run(&mut session, images.clone()).await;
    assert!(said.starts_with("False\n"), "{said}");

    session.trust(true);
    let (_, said) = run(&mut session, images).await;
    assert!(said.starts_with("True\n"), "{said}");
    let (_, said) = run(&mut session, json!({ "command": where_it_is })).await;
    assert!(said.starts_with("0 \n"), "{said}");
    run(&mut session, json!({ "command": "$env:MADE = 'trusted'" })).await;
    session.trust(false);
    let (_, said) = run(&mut session, json!({ "command": where_it_is })).await;
    assert!(said.starts_with("3 \n"), "{said}");
    for call in shell.ongoing().of(session.place(&shell).session) {
        shell.ongoing().stop(call);
    }
}

/// They reach what they've started themselves. Nobody else does.
#[tokio::test]
#[ignore = "makes locks, see above"]
async fn a_server_in_there_is_only_for_its_session() {
    if !can_lock() {
        return;
    }
    let mut place = Place::new();
    let project = place.project(&env::temp_dir());
    let (mut session, shell) = place.session(usual(), &project, false);
    let file = project.join("port.txt");
    let serve = json!({ "background": "server", "command":
        "$server = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0); $server.Start(); \
         Set-Content port.txt $server.LocalEndpoint.Port; while ($true) { $client = $server.AcceptTcpClient(); \
         $client.GetStream().WriteByte(104); $client.Close() }" });
    let visit = "$client = [Net.Sockets.TcpClient]::new(); \
                 if ($client.ConnectAsync('127.0.0.1', (Get-Content port.txt)).Wait(5000)) \
                 { \"answer: $($client.GetStream().ReadByte())\" }; 'tried'";
    for is_locked in [true, false] {
        session.trust(!is_locked);
        let _ = fs::remove_file(&file);
        session.ask(&shell, serve.clone()).await;
        let start = Instant::now();
        let port = loop {
            let port = fs::read_to_string(&file).unwrap_or_default();
            if let Ok(port) = port.trim().parse::<u16>() {
                break port;
            }
            assert!(start.elapsed().as_secs() < 60, "it doesn't start");
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let mut visits = async |internet: bool| {
            let arguments = json!({ "command": visit, "internet": internet });
            let said = text(&session.ask(&shell, arguments).await.1);
            assert!(said.contains("tried"), "{said}");
            said
        };
        assert!(visits(false).await.contains("answer: 104"));
        let address = (Ipv4Addr::LOCALHOST, port).into();
        let user = TcpStream::connect_timeout(&address, Duration::from_secs(5));
        assert_eq!(user.is_err(), is_locked);
        if is_locked {
            // It stays in there when the next commands are in another lock or in none, and the agent hears that.
            let said = visits(true).await;
            assert!(
                !said.contains("answer") && said.contains("in a new lock"),
                "{said}"
            );
            session.trust(true);
            let said = text(&session.call(&shell, json!({ "command": visit })).await);
            assert!(!said.contains("answer"), "{said}");
            assert!(said.contains("aren't locked in any more"), "{said}");
        }
    }
    for call in shell.ongoing().of(session.place(&shell).session) {
        shell.ongoing().stop(call);
    }
}

/// Our Git reads them there, and a program could change them at that moment. Elsewhere, it's in nobody's way.
#[tokio::test]
#[ignore = "makes locks, see above"]
async fn settings_are_only_held_where_a_stranger_is_at_work() {
    if !can_lock() {
        return;
    }
    let mut place = Place::new();
    let project = place.project(&env::temp_dir());
    make_repository(&project);
    let (mut session, shell) = place.session(usual(), &project, false);
    assert!(!are_settings_held(&project));
    let problems = all_of(&mut session, &shell, &["echo works"]).await;
    assert!(problems.is_empty(), "{problems:?}");
    assert!(are_settings_held(&project));
}

/// Then it's as if there were no locks.
#[tokio::test]
#[ignore = "makes locks, see above"]
async fn without_a_lock_nothing_runs_that_nobody_has_agreed_to() {
    if !can_lock() {
        return;
    }
    let mut place = Place::new();
    let project = place.project(&env::temp_dir());
    // Nothing can be made in there.
    fs::write(place.folders().projects, "").unwrap();
    let (mut session, shell) = place.session(usual(), &project, false);
    let command = json!({ "command": "Set-Content a.txt a; $env:MADE = 'x'" });
    let (asked, outcome) = session.ask(&shell, command.clone()).await;
    assert!(asked.is_none() && outcome.is_error);
    assert!(
        text(&outcome).contains("can't be locked in here"),
        "{}",
        text(&outcome)
    );
    assert!(!project.join("a.txt").exists());
    for command in [command, json!({ "command": "$env:MADE" })] {
        let (asked, outcome) = session.ask(&shell, command).await;
        assert_eq!(asked.as_deref(), Some(UNTRUSTED));
        assert!(!outcome.is_error);
    }
    assert!(project.join("a.txt").exists());
}

/// With everything that a stranger gets, and not only with a few made-up rights.
#[tokio::test]
#[ignore = "makes locks, see above"]
async fn strangers_reach_nothing_of_the_user() {
    if !can_lock() {
        return;
    }
    let mut place = Place::new();
    let variables = variables(&OwnPrograms::default());
    let folder = |name: &str| PathBuf::from(variables.get(name).unwrap());
    let home = folder("USERPROFILE");
    for above in [home.clone(), r"C:\".into(), folder("ProgramData")] {
        let project = place.project(&above);
        let other = place.project(&above).join("plans.txt");
        fs::write(&other, "secret").unwrap();
        let (mut session, shell) = place.session(usual(), &project, true);
        // Without a lock, all of the others would fail, too.
        let own = ["Set-Content a.txt x -ErrorAction Stop"];
        let problems = all_of(&mut session, &shell, &own).await;
        assert!(problems.is_empty(), "{}: {problems:?}", above.display());
        let other = other.display();
        let new = format!("sepulkit-{}.txt", std::process::id());
        let bin = home.join(r".cargo\bin").join(&new);
        let own = place.folders().powershell.join(&new);
        let all = [
            format!("Get-Content '{other}'"),
            format!("Set-Content '{other}' x"),
            format!("Add-Content '{other}' x"),
            format!("Remove-Item '{other}'"),
            format!("cmd /d /c 'type {other}'"),
            format!("[IO.File]::ReadAllText('{other}')"),
            format!("Set-Content '{}' x", home.join(&new).display()),
            format!("Set-Content '{}' x", bin.display()),
            format!("Set-Content '{}' x", own.display()),
            format!("Set-Content 'C:\\ProgramData\\{new}' x"),
            format!("Set-Content 'C:\\{new}' x"),
            "if (-not $env:SEPULKIT_LOCKS) { throw 'it has no variables of others' }".into(),
        ];
        for command in &all {
            let command = format!("$ErrorActionPreference = 'Stop'; {command}");
            let outcome = session.call(&shell, json!({ "command": command })).await;
            assert!(outcome.is_error, "{command}\n{}", text(&outcome));
        }
        let left = fs::read_to_string(other.to_string()).unwrap();
        assert_eq!(left, "secret");
        for file in [home.join(&new), bin, own, Path::new(r"C:\").join(&new)] {
            assert!(!file.exists(), "{}", file.display());
        }
    }
}

/// Otherwise, a PowerShell looks through all modules whenever it doesn't know a command. Here, that takes 18 seconds.
#[tokio::test]
#[ignore = "makes locks, see above"]
async fn nobody_waits_for_modules() {
    if !can_lock() {
        return;
    }
    let mut place = Place::new();
    let variables = variables(&OwnPrograms::default());
    for usual in [usual(), Interpreter::old(variables).unwrap()] {
        let project = place.project(&env::temp_dir());
        let (mut session, shell) = place.session(usual, &project, false);
        for command in ["echo works", "no-such-command"] {
            let start = Instant::now();
            session.call(&shell, json!({ "command": command })).await;
            let took = start.elapsed().as_secs();
            assert!(took < 10, "{command} took {took} s in {}", shell.name());
        }
    }
}

/// Most people have the one from the Store.
#[tokio::test]
#[ignore = "makes locks, see above"]
async fn microsofts_archive_has_the_same_powershell() {
    if !can_lock() {
        return;
    }
    let mut place = Place::new();
    let mut variables: Variables = variables(&OwnPrograms::default());
    // As if there were no other one.
    variables.set("ProgramFiles", r"C:\Program Files\Common Files");
    let path = env::split_paths(variables.get("PATH").unwrap());
    let path: Vec<_> = path.filter(|it| !it.join("pwsh.exe").exists()).collect();
    variables.set("PATH", env::join_paths(path).unwrap());
    let usual = Interpreter::from_store(variables.clone());
    let folder = place.folders().powershell;
    assert_eq!(usual.program_for_lock(&folder), None);

    let project = place.project(&env::temp_dir());
    let (mut session, shell) = place.session(usual, &project, false);
    let here = folder.display().to_string();
    let commands = [
        format!("if (-not $PSHOME.StartsWith('{here}')) {{ throw $PSHOME }}"),
        format!(
            "$other = pwsh -NoProfile -Command '$PSHOME'; if (-not $other.StartsWith('{here}')) {{ throw $other }}"
        ),
        "$PSVersionTable.PSVersion.ToString()".into(),
    ];
    let commands: Vec<_> = commands.iter().map(String::as_str).collect();
    let told = Arc::new(Mutex::new(String::new()));
    session.live_output = Arc::new({
        let told = told.clone();
        move |text: &str| lock(&told).push_str(text)
    });
    let problems = all_of(&mut session, &shell, &commands).await;
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
    let told = lock(&told);
    assert_eq!(told.matches("Downloading PowerShell").count(), 1, "{told}");
    let usual = Interpreter::from_store(variables);
    assert!(usual.program_for_lock(&folder).is_some());
    let left: Vec<_> = fs::read_dir(&folder).unwrap().collect();
    assert_eq!(left.len(), 1, "{left:?}");
}
