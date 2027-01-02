//! With the real Windows, the real tools and the internet, so they only run in CI, see `process/windows/lock/tests.rs`.

use std::{env, fs, path::Path, sync::Arc, time::Instant};

use serde_json::json;

use super::{super::Shell, *};
use crate::{
    process::Variables,
    shell::{OwnPrograms, variables},
    testing::{Session, text},
};

mod trial;

/// Folders for a project and for what Sepulkit keeps. They go at the end.
struct Place {
    roots: Vec<tempfile::TempDir>,
    folders: Folders,
}

impl Place {
    fn new() -> Self {
        let own = tempfile::tempdir().unwrap();
        let root = paths::real(own.path()).unwrap();
        Self {
            folders: Folders {
                projects: root.join("strangers"),
                powershell: root.join("powershell"),
            },
            roots: vec![own],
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

    fn lock_in(&self, usual: &Interpreter, project: &Path, internet: bool) -> (Session, Shell) {
        let wanted = Wanted {
            project: project.to_owned(),
            more: &[],
            internet,
        };
        let stop = Stop::new().unwrap();
        let shell = lock_in(usual, &self.folders, &wanted, &stop, &mut |_| {}).unwrap();
        let mut session = Session::new();
        session.set_folder(project);
        let own_programs = OwnPrograms::default();
        let shell = Shell::with(shell, own_programs, Arc::default(), Arc::default());
        (session, shell)
    }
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
            "if (-not ($env:TEMP + $env:LOCALAPPDATA + $HOME).Contains('strangers')) { throw $env:TEMP }",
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
    let usual = usual();
    let home = usual.variables().get("USERPROFILE").map(PathBuf::from);
    let mut problems = Vec::new();
    // One is among the user's own folders, and one at the top of the drive, next to all others.
    for above in [home.unwrap(), r"C:\".into()] {
        let project = place.project(&above);
        eprintln!("in {}", project.display());
        let (mut session, shell) = place.lock_in(&usual, &project, false);
        problems.extend(work(&mut session, &shell, &project, ALONE).await);
        let project = place.project(&above);
        let (mut session, shell) = place.lock_in(&usual, &project, true);
        problems.extend(work(&mut session, &shell, &project, WITH_JAVA).await);
    }
    let project = place.project(&env::temp_dir());
    let (mut session, shell) = place.lock_in(&usual, &project, true);
    problems.extend(work(&mut session, &shell, &project, ONLINE).await);
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
}

/// With everything that a stranger gets, and not only with a few made-up rights.
#[tokio::test]
#[ignore = "makes locks, see above"]
async fn strangers_reach_nothing_of_the_user() {
    if !can_lock() {
        return;
    }
    let mut place = Place::new();
    let usual = usual();
    let home = usual
        .variables()
        .get("USERPROFILE")
        .map(PathBuf::from)
        .unwrap();
    let shared = usual.variables().get("ProgramData").unwrap().into();
    for above in [home.clone(), r"C:\".into(), shared] {
        let project = place.project(&above);
        let other = place.project(&above).join("plans.txt");
        fs::write(&other, "secret").unwrap();
        let (mut session, shell) = place.lock_in(&usual, &project, true);
        let other = other.display();
        let new = format!("sepulkit-{}.txt", std::process::id());
        let bin = home.join(r".cargo\bin").join(&new);
        let own = place.folders.powershell.join(&new);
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
        let (mut session, shell) = place.lock_in(&usual, &project, false);
        for command in ["echo works", "no-such-command"] {
            let start = Instant::now();
            session.call(&shell, json!({ "command": command })).await;
            let took = start.elapsed().as_secs();
            assert!(
                took < 10,
                "{command} took {took} s in {}",
                usual.description
            );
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
    let usual = Interpreter::from_store(variables);
    assert_eq!(usual.program_for_lock(&place.folders.powershell), None);

    let project = place.project(&env::temp_dir());
    let (mut session, shell) = place.lock_in(&usual, &project, false);
    let here = place.folders.powershell.display().to_string();
    let commands = [
        format!("if (-not $PSHOME.StartsWith('{here}')) {{ throw $PSHOME }}"),
        format!(
            "$other = pwsh -NoProfile -Command '$PSHOME'; if (-not $other.StartsWith('{here}')) {{ throw $other }}"
        ),
        "$PSVersionTable.PSVersion.ToString()".into(),
    ];
    let commands: Vec<_> = commands.iter().map(String::as_str).collect();
    let problems = all_of(&mut session, &shell, &commands).await;
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
    assert!(usual.program_for_lock(&place.folders.powershell).is_some());
    let left: Vec<_> = fs::read_dir(&place.folders.powershell).unwrap().collect();
    assert_eq!(left.len(), 1, "{left:?}");
}
