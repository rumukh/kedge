//! With the real Windows, so most of these only run in CI: `.github/workflows/ci.yml` starts them as somebody who isn't
//! an administrator. Each lock uses up a little of what all programs on a computer share, and nobody wants that from a
//! test on their own one.

use std::{
    env, fs,
    io::{ErrorKind, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    ptr::null,
    sync::atomic::AtomicU32,
    thread,
    time::Duration,
};

use windows_sys::Win32::{
    Storage::FileSystem::PIPE_ACCESS_INBOUND,
    System::Pipes::{CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS},
};

use super::{super::own, *};
use crate::process::{End, Launch, Limit, Outcome, Progress, Running, Stop, Variables, Watch};

/// `SEPULKIT_LOCKS` says whether this Windows can do it. Otherwise, a test could pass because it can't.
fn lock(rights: &Rights) -> Option<Lock> {
    let can = match &*env::var("SEPULKIT_LOCKS").expect("see ci.yml") {
        "yes" => true,
        "no" => false,
        other => panic!("what's {other}?"),
    };
    match Lock::new(rights) {
        Ok(lock) => {
            assert!(can, "since when can this Windows do that?");
            Some(lock)
        }
        Err(NoLock::Unknown) if !can => None,
        Err(problem) => panic!("{problem}"),
    }
}

/// A folder for everything that a test needs.
struct Place {
    _folder: tempfile::TempDir,
    root: PathBuf,
}

impl Place {
    fn new(files: &[&str]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        // On GitHub's machines, the folder for temporary files has a short name such as `RUNNER~1` in it.
        let root = sepulkit_paths::real(folder.path()).unwrap();
        for file in files {
            let file = root.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "text").unwrap();
        }
        fs::create_dir_all(root.join("scripts")).unwrap();
        Self {
            _folder: folder,
            root,
        }
    }

    fn all(&self, names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(|name| self.root.join(name)).collect()
    }

    fn has(&self, name: &str) -> bool {
        self.root.join(name).exists()
    }

    /// Runs each of these in `cmd`, one after the other, and says which ones have worked.
    fn attempt(&self, lock: Option<&Lock>, lines: &[&str]) -> Vec<bool> {
        let mut script = format!("@echo off\r\ncd /d \"{}\"\r\n", self.root.display());
        for (index, line) in lines.iter().enumerate() {
            script += &format!("({line}) >nul 2>nul && echo {index}:yes || echo {index}:no\r\n");
        }
        let file = self.root.join("scripts/try.cmd");
        fs::write(&file, script).unwrap();
        let (code, said) = run(lock, &["/d", "/c", file.to_str().unwrap()]);
        let words: Vec<_> = said.split_whitespace().collect();
        assert_eq!(words.len(), lines.len(), "{code} {said}");
        let did_work = |(index, word): (usize, &&str)| match word.split_once(':') {
            Some((number, answer)) if number == index.to_string() => answer == "yes",
            _ => panic!("{code} {said}"),
        };
        words.iter().enumerate().map(did_work).collect()
    }

    /// Every line has to work or to fail as it says. All that don't are named.
    fn check(&self, lock: Option<&Lock>, expected: &[(&str, bool)]) {
        let lines: Vec<_> = expected.iter().map(|(line, _)| *line).collect();
        let wrong: Vec<_> = self
            .attempt(lock, &lines)
            .into_iter()
            .zip(expected)
            .filter(|(worked, (_, should))| worked != should)
            .map(|(worked, (line, _))| (if worked { "open" } else { "shut" }, *line))
            .collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// Starts this script in Windows PowerShell.
    fn script(&self, lock: Option<&Lock>, name: &str, script: &str) -> Running {
        let file = self.root.join("scripts").join(name);
        fs::write(&file, script).unwrap();
        let five = system(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let bypass = ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"];
        let arguments = [&bypass[..], &[file.to_str().unwrap()]].concat();
        start(lock, &five, &arguments).unwrap()
    }
}

fn system(name: &str) -> PathBuf {
    Path::new(&env::var_os("SystemRoot").unwrap()).join(name)
}

fn start(lock: Option<&Lock>, program: &Path, arguments: &[&str]) -> io::Result<Running> {
    Running::start(&Launch {
        is_plain: true,
        program: program.as_os_str(),
        arguments: &|_| arguments.iter().map(Into::into).collect(),
        folder: &system(""),
        variables: &Variables::own(),
        lock,
    })
}

fn end_of(running: Running) -> (i32, String) {
    let (mut output, stop) = (Vec::new(), Stop::new().unwrap());
    let watch = Watch {
        limit: &Limit::new(Some(Duration::from_secs(120))),
        stop: &stop,
        output: &mut |bytes| output.extend_from_slice(bytes.unwrap_or_default()),
        goes_on: None,
        effort: &|_, _| {},
        interests: None,
        talk: None,
        stays: None,
    };
    let outcome = running.finish(b"", Duration::ZERO, |_| Progress::Starting, watch);
    let Ok(Outcome::Finished(finished)) = outcome else {
        panic!("it didn't finish")
    };
    let End::Exited(code) = finished.end else {
        panic!("{:?}", finished.end)
    };
    assert!(!finished.survivors);
    output.extend(finished.notes);
    (code, String::from_utf8_lossy(&output).into_owned())
}

/// `cmd` with these arguments.
fn run(lock: Option<&Lock>, arguments: &[&str]) -> (i32, String) {
    end_of(start(lock, &system(r"System32\cmd.exe"), arguments).unwrap())
}

/// A command for Windows PowerShell that fails as soon as anything in it does.
fn powershell(command: &str) -> String {
    let program = system(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let start = "$ErrorActionPreference='Stop'; ";
    format!(
        "{} -NoProfile -Command \"{start}{command}\"",
        program.display()
    )
}

/// Each folder has another right, and nobody has said anything about `next`.
fn place_with_rights() -> (Place, Rights) {
    let place = Place::new(&[
        "project/old.txt",
        "project/deep/old.txt",
        "tools/tool.txt",
        "names/secret.txt",
        "home/key.txt",
        "home/work/old.txt",
        "next/1.txt",
        "next/2.txt",
        "next/3.txt",
        "next/4.txt",
    ]);
    // Programs in a lock can't make one themselves.
    let (link, next) = (place.root.join(r"project\link"), place.root.join("next"));
    let line = [
        "/d",
        "/c",
        "mklink",
        "/j",
        link.to_str().unwrap(),
        next.to_str().unwrap(),
    ];
    let (code, said) = run(None, &line);
    assert_eq!(code, 0, "{said}");
    let rights = Rights {
        change: place.all(&["project", r"home\work", "later"]),
        read: place.all(&["tools", "scripts"]),
        names: place.all(&["names"]),
        deny: place.all(&["home"]),
        internet: false,
    };
    (place, rights)
}

#[test]
#[ignore = "makes locks, see above"]
fn they_can_do_what_it_allows() {
    let (place, rights) = place_with_rights();
    let Some(lock) = lock(&rights) else { return };
    let cmdlets = powershell(
        "Set-Content project\\1.txt x; Rename-Item project\\1.txt 2.txt; Remove-Item project\\2.txt; \
         mkdir project\\3\\4; Set-Content project\\3\\4\\5.txt x; Remove-Item project\\3 -Recurse",
    );
    place.check(
        Some(&lock),
        &[
            ("type project\\old.txt", true),
            ("echo x> project\\new.txt", true),
            ("ren project\\new.txt newer.txt", true),
            // That's how many programs save something.
            ("move /y project\\newer.txt project\\old.txt", true),
            (
                "del project\\old.txt && if exist project\\old.txt exit /b 1",
                true,
            ),
            ("echo x> project\\deep\\new.txt", true),
            (
                "rmdir /s /q project\\deep && if exist project\\deep exit /b 1",
                true,
            ),
            (&cmdlets, true),
            ("cmd /d /c \"echo x> project\\new.txt\"", true),
            // This folder wasn't there before.
            (
                "mkdir later && mkdir later\\deep && echo x> later\\deep\\new.txt",
                true,
            ),
            ("type tools\\tool.txt", true),
            ("dir /b names | find \"secret.txt\"", true),
            // It's in a folder that's closed.
            ("type home\\work\\old.txt", true),
            ("echo x> home\\work\\new.txt", true),
        ],
    );
    // What they've made is like everything else.
    for name in ["project/new.txt", "later/deep/new.txt", "home/work/new.txt"] {
        fs::write(place.root.join(name), "again").unwrap();
    }
    fs::remove_dir_all(place.root.join("later")).unwrap();
}

#[test]
#[ignore = "makes locks, see above"]
fn they_cant_do_anything_else() {
    const THEIRS: &[&str] = &[
        "tools/tool.txt",
        "names/secret.txt",
        "home/key.txt",
        "next/1.txt",
        "next/2.txt",
        "next/3.txt",
        "next/4.txt",
    ];
    // `del` and `move` can fail without saying so at the end. So only the files count.
    const SILENT: &[&str] = &[
        "move next\\3.txt project\\moved.txt",
        "del tools\\tool.txt names\\secret.txt home\\key.txt",
        "del project\\link\\1.txt",
        "del /q next\\*.txt",
    ];
    const ALL: &[&str] = &[
        "echo x> tools\\new.txt",
        "echo x>> tools\\tool.txt",
        "ren tools\\tool.txt other.txt",
        "type names\\secret.txt",
        "echo x> names\\new.txt",
        "type home\\key.txt",
        "echo x> home\\new.txt",
        "type next\\1.txt",
        "dir next",
        "echo x> next\\new.txt",
        "echo x>> next\\1.txt",
        "copy /y project\\old.txt next\\1.txt",
        "ren next\\2.txt another.txt",
        "icacls next\\1.txt /grant *S-1-1-0:F",
        "echo x> new.txt",
        "mkdir new",
        "cmd /d /c \"echo x> next\\newer.txt\"",
        // A link only leads to where somebody may go anyway.
        "type project\\link\\1.txt",
        "echo x> project\\link\\new.txt",
        "mklink /h project\\hard.txt next\\1.txt",
        "rmdir /s /q next && if exist next exit /b 1",
    ];
    // Without a lock, all of it works. Otherwise, a mistake in a line would look like safety.
    let (place, _) = place_with_rights();
    place.check(
        None,
        &ALL.iter().map(|line| (*line, true)).collect::<Vec<_>>(),
    );
    let (place, _) = place_with_rights();
    place.attempt(None, SILENT);
    for file in THEIRS {
        assert!(!place.has(file), "{file}");
    }
    assert!(place.has("project/moved.txt"));

    let (place, mut rights) = place_with_rights();
    let drive = place.root.ancestors().last().unwrap();
    for sees_all_names in [false, true] {
        if sees_all_names {
            rights.names.push(drive.to_owned());
        }
        let Some(lock) = lock(&rights) else { return };
        let can = |line: &str| line == "dir next" && sees_all_names;
        place.check(
            Some(&lock),
            &ALL.iter()
                .map(|line| (*line, can(line)))
                .collect::<Vec<_>>(),
        );
        place.attempt(Some(&lock), SILENT);
        assert!(!place.has("project/moved.txt"));
        for file in THEIRS {
            let text = fs::read_to_string(place.root.join(file));
            assert_eq!(text.unwrap(), "text", "{file}");
        }
        for name in ["tools", "names", "next", "home", ""] {
            assert!(!place.has(&format!("{name}/new.txt")), "{name}");
        }
    }
}

/// A program of ours that only waits. It ends with the test.
struct Waits(Child);

impl Waits {
    fn new() -> Self {
        let mut ping = Command::new(system(r"System32\PING.EXE"));
        let ping = ping.args(["-n", "300", "127.0.0.1"]).stdout(Stdio::null());
        Self(ping.spawn().unwrap())
    }
}

impl Drop for Waits {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "makes locks, see above"]
fn they_cant_get_at_other_programs() {
    let place = Place::new(&["project/old.txt"]);
    let Some(lock) = lock(&Rights {
        change: place.all(&["project"]),
        read: place.all(&["scripts"]),
        internet: true,
        ..Rights::default()
    }) else {
        return;
    };
    let mut waits = Waits::new();
    let id = waits.0.id();
    // Only the user may talk to it, as to our host.
    let pipe = format!(r"\\.\pipe\sepulkit-lock-{}", std::process::id());
    let name = wide(pipe.as_ref());
    // SAFETY: The name ends in a zero, and the last argument may be null.
    let _pipe = own(unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_INBOUND,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            4096,
            0,
            null(),
        )
    })
    .unwrap();
    let talk = format!("echo x> {pipe}");
    for keep in [
        r"reg add HKCU\Software\SepulkitMadeUp\Login /v key /d made-up /f",
        "echo made-up| clip",
        "cmdkey /generic:sepulkit-made-up /user:ada /pass:made-up",
    ] {
        let (code, said) = run(None, &["/d", "/c", keep]);
        assert_eq!(code, 0, "{keep}: {said}");
    }
    // It could fail for another reason, or end with 0 although it gets nothing. So it's about what it says.
    let look = "$text = try { Get-Clipboard } catch { 'refused' }\n\
                Add-Type -Namespace Own -Name Passwords -MemberDefinition '[DllImport(\"advapi32.dll\", CharSet = \
                CharSet.Unicode)] public static extern bool CredReadW(string name, int kind, int more, out IntPtr found);'\n\
                $found = [IntPtr]::Zero\n\
                \"$([Own.Passwords]::CredReadW('sepulkit-made-up', 1, 0, [ref]$found)), $text\"\n";
    let look = |lock| end_of(place.script(lock, "look.ps1", look)).1;
    let (inside, outside) = (look(Some(&lock)), look(None));
    assert!(
        inside.starts_with("False, ") && !inside.contains("made-up"),
        "{inside}"
    );
    assert_eq!(outside.trim(), "True, made-up");
    let autostart = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    let through_wmi = powershell("[void]([wmiclass]'Win32_Process').Create('cmd /c exit')");
    place.check(
        Some(&lock),
        &[
            (&format!("taskkill /f /pid {id}"), false),
            (&talk, false),
            (r"reg add HKCU\Software\SepulkitLock /v a /d b /f", false),
            // What other programs keep there isn't for them either. The user's variables are another matter, see
            // `shell::mask`.
            (r"reg query HKCU\Software\SepulkitMadeUp /s", false),
            (
                &format!("reg add {autostart} /v SepulkitLock /d cmd /f"),
                false,
            ),
            // Programs look up a lot of settings there.
            (
                r#"reg query "HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion""#,
                true,
            ),
            ("echo x| clip", false),
            (&through_wmi, false),
            ("cmdkey /add:sepulkit-lock.invalid /user:a /pass:b", false),
        ],
    );
    assert!(
        waits.0.try_wait().unwrap().is_none(),
        "somebody has ended it"
    );
    // Without a lock, all of it works.
    place.check(
        None,
        &[
            (&talk, true),
            (r"reg add HKCU\Software\SepulkitLock /v a /d b /f", true),
            (r"reg delete HKCU\Software\SepulkitLock /f", true),
            (r"reg query HKCU\Software\SepulkitMadeUp /s", true),
            (r"reg delete HKCU\Software\SepulkitMadeUp /f", true),
            (
                &format!("reg add {autostart} /v SepulkitLock /d cmd /f"),
                true,
            ),
            (&format!("reg delete {autostart} /v SepulkitLock /f"), true),
            ("echo x| clip", true),
            (&through_wmi, true),
            ("cmdkey /add:sepulkit-lock.invalid /user:a /pass:b", true),
            ("cmdkey /delete:sepulkit-lock.invalid", true),
            ("cmdkey /delete:sepulkit-made-up", true),
            (&format!("taskkill /f /pid {id}"), true),
        ],
    );
}

/// Everybody in a container can use everything on a drive that knows no permissions, unless somebody forbids it.
#[test]
#[ignore = "makes locks, see above"]
fn drives_without_permissions_are_closed() {
    if lock(&Rights::default()).is_none() {
        return;
    }
    let drive = PathBuf::from(env::var_os("SEPULKIT_OPEN_DRIVE").expect("see ci.yml"));
    assert!(open_drives().contains(&drive));
    let folder = tempfile::tempdir_in(&drive).unwrap();
    for name in ["theirs", "project"] {
        fs::create_dir(folder.path().join(name)).unwrap();
        fs::write(folder.path().join(name).join("a.txt"), "text").unwrap();
    }
    let place = Place::new(&["scripts/a.txt"]);
    let inside = folder.path().display();
    let (read, write) = (
        format!("type {inside}\\theirs\\a.txt"),
        format!("echo x> {inside}\\theirs\\a.txt"),
    );
    let other_name = format!("type \\\\.\\{inside}\\theirs\\a.txt");
    // A project can be there all the same.
    let own = format!("type {inside}\\project\\a.txt && echo x> {inside}\\project\\a.txt");
    let mut lock = Lock::new(&Rights {
        change: vec![folder.path().join("project")],
        read: place.all(&["scripts"]),
        names: vec![drive],
        ..Rights::default()
    })
    .unwrap();
    for (lock, can) in [(Some(&lock), false), (None, true)] {
        place.check(
            lock,
            &[
                (&read, can),
                (&write, can),
                (&other_name, can),
                (&own, true),
            ],
        );
    }
    assert!(lock.holds());
    // As if somebody had just plugged it in.
    Arc::get_mut(&mut lock.0).unwrap().drives.clear();
    assert!(!lock.holds());
}

/// One of theirs could look like Sepulkit and ask for a password. And from the user's, they could read along.
#[test]
#[ignore = "makes locks, see above"]
fn nobody_sees_the_windows_of_the_other_side() {
    let place = Place::new(&["scripts/a.txt"]);
    let Some(lock) = lock(&Rights {
        read: place.all(&["scripts"]),
        ..Rights::default()
    }) else {
        return;
    };
    let title = format!("sepulkit-lock-{}", std::process::id());
    let seen = place.root.join("scripts/seen.txt");
    let show = |how: &str| {
        format!(
            "Add-Type -AssemblyName System.Windows.Forms; $form = [Windows.Forms.Form]::new(); \
             $form.Text = '{title}'; {how}; while (-not (Test-Path '{}')) \
             {{ [Windows.Forms.Application]::DoEvents(); Start-Sleep -Milliseconds 200 }}",
            seen.display()
        )
    };
    let look = format!(
        "$ErrorActionPreference = 'Stop'; Add-Type -Namespace Own -Name Windows -MemberDefinition '[DllImport(\"user32.dll\", CharSet = \
         CharSet.Unicode)] public static extern IntPtr FindWindowW(string kind, string title);'; \
         foreach ($try in 1..20) {{ if ([Own.Windows]::FindWindowW([NullString]::Value, '{title}') -ne 0) \
         {{ exit 3 }}; Start-Sleep -Milliseconds 500 }}"
    );
    // One of the user is there, but hidden, because nobody wants to see it in a test. Who looks for it finds it anyway.
    let visible = "$form.Show(); if (-not $form.Visible) { throw 'it is hidden' }";
    let hidden = "$null = $form.Handle";
    for (shows, looks, how, is_found) in [
        (Some(&lock), None, visible, false),
        (None, Some(&lock), hidden, false),
        (None, None, hidden, true),
    ] {
        let _ = fs::remove_file(&seen);
        let shows = place.script(shows, "show.ps1", &show(how));
        let (code, said) = end_of(place.script(looks, "look.ps1", &look));
        assert_eq!(code, if is_found { 3 } else { 0 }, "{said}");
        fs::write(&seen, "").unwrap();
        let (code, said) = end_of(shows);
        assert_eq!(code, 0, "{said}");
    }
}

/// Answers whoever asks, and returns its port.
fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi");
        }
    });
    port
}

#[test]
#[ignore = "makes locks, see above"]
fn the_internet_is_a_right_of_its_own() {
    let place = Place::new(&["project/old.txt"]);
    let theirs = format!("curl -sf -m 10 http://127.0.0.1:{}", serve());
    let web = "curl -sf -m 30 -o nul https://github.com/robots.txt";
    place.check(None, &[(&theirs, true), (web, true)]);
    let own = powershell(
        "$l = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0); $l.Start(); \
         $c = [Net.Sockets.TcpClient]::new(); $c.Connect('127.0.0.1', $l.LocalEndpoint.Port); \
         $c.Close(); $l.Stop()",
    );
    for internet in [false, true] {
        let Some(lock) = lock(&Rights {
            change: place.all(&["project"]),
            read: place.all(&["scripts"]),
            internet,
            ..Rights::default()
        }) else {
            return;
        };
        place.check(
            Some(&lock),
            &[(web, internet), (&theirs, false), (&own, true)],
        );
    }
}

/// In CI, the network is "public" for Windows, as most at home are. Then everybody nearby would count as internet.
#[test]
#[ignore = "makes locks, see above"]
fn no_computer_nearby_is_open() {
    let place = Place::new(&["scripts/a.txt"]);
    let Some(lock) = lock(&Rights {
        read: place.all(&["scripts"]),
        internet: true,
        ..Rights::default()
    }) else {
        return;
    };
    // The first one always answers on GitHub's machines. Nobody is at the others, but Windows has to refuse them at once.
    // The last one isn't private, but it's in a network that the computer is in.
    let nearby = env::var("SEPULKIT_NEARBY").expect("see ci.yml");
    let all: Vec<_> = nearby
        .split(',')
        .chain(["192.168.77.77", "100.64.7.7", "2001:db8:77::1"])
        .collect();
    let look = |lock: Option<&Lock>, all: &[&str]| {
        let look = format!(
            "foreach ($one in '{}' -split ',') {{\n  \
             $client = [Net.Sockets.TcpClient]::new(([Net.IPAddress]$one).AddressFamily)\n  \
             $code = try {{ $client.Connect($one, 80); 'open' }} catch {{ $_.Exception.InnerException.ErrorCode }}\n  \
             \"$one=$code\"\n}}\n",
            all.join(",")
        );
        let (code, said) = end_of(place.script(lock, "look.ps1", &look));
        assert_eq!(code, 0, "{said}");
        let answers = said.split_whitespace().filter(|word| word.contains('='));
        answers.map(String::from).collect::<Vec<_>>()
    };
    assert_eq!(look(None, &all[..1]), [format!("{}=open", all[0])]);
    // It's the number of "access denied".
    let refused = all.iter().map(|one| format!("{one}=10013"));
    assert_eq!(look(Some(&lock), &all), refused.collect::<Vec<_>>());
    let web = "curl -sf -m 30 -o nul https://github.com/robots.txt";
    place.check(Some(&lock), &[(web, true)]);
}

/// A folder that a computer shares with others, also if it has a letter like a drive.
#[test]
#[ignore = "makes locks, see above"]
fn shared_folders_are_closed() {
    if lock(&Rights::default()).is_none() {
        return;
    }
    let place = Place::new(&["scripts/a.txt"]);
    let shared = env::var("SEPULKIT_SHARED").expect("see ci.yml");
    let all = shared.split(',').flat_map(|folder| {
        [
            format!("type {folder}\\a.txt"),
            format!("dir {folder}"),
            format!("echo x> {folder}\\b.txt"),
        ]
    });
    let all: Vec<_> = all.collect();
    for internet in [false, true] {
        let Some(lock) = lock(&Rights {
            read: place.all(&["scripts"]),
            names: vec![place.root.ancestors().last().unwrap().to_owned()],
            internet,
            ..Rights::default()
        }) else {
            return;
        };
        for (lock, can) in [(None, true), (Some(&lock), false)] {
            let all: Vec<_> = all.iter().map(|line| (&**line, can)).collect();
            place.check(lock, &all);
        }
    }
}

#[test]
#[ignore = "makes locks, see above"]
fn one_is_for_many_programs() {
    let place = Place::new(&["project/old.txt"]);
    let Some(lock) = lock(&Rights {
        change: place.all(&["project"]),
        ..Rights::default()
    }) else {
        return;
    };
    let seven = Path::new(&env::var_os("ProgramFiles").unwrap()).join(r"PowerShell\7\pwsh.exe");
    let five = system(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let write = |program: &Path, name: &str| {
        let file = place.root.join("project").join(name);
        let command = format!("Set-Content -LiteralPath '{}' x", file.display());
        let arguments = ["-NoProfile", "-NonInteractive", "-Command", &command];
        let (code, said) = end_of(start(Some(&lock), program, &arguments).unwrap());
        assert_eq!(code, 0, "{}: {said}", program.display());
        assert!(file.exists());
    };
    for round in 0..5 {
        write(&seven, &format!("seven{round}.txt"));
        write(&five, &format!("five{round}.txt"));
    }
    thread::scope(|scope| {
        for number in 0..4 {
            let (write, seven) = (&write, &seven);
            scope.spawn(move || write(seven, &format!("at-once{number}.txt")));
        }
    });
}

/// A shell needs two more pipes than other programs.
#[test]
#[ignore = "makes locks, see above"]
fn a_shell_gets_its_pipes() {
    let Some(lock) = lock(&Rights::default()) else {
        return;
    };
    let answer = || {
        let running = Running::start(&Launch {
            is_plain: false,
            program: system(r"System32\WindowsPowerShell\v1.0\powershell.exe").as_os_str(),
            arguments: &|Channels { message, notes }| {
                let pipe = "[IO.Pipes.AnonymousPipeClientStream]::new";
                let command = format!(
                    "$text = [IO.StreamReader]::new({pipe}('In', '{message}')).ReadLine(); \
                     $notes = [IO.StreamWriter]::new({pipe}('Out', '{notes}')); \
                     $notes.Write($text + ' to you'); $notes.Dispose()"
                );
                vec!["-NoProfile".into(), "-Command".into(), command.into()]
            },
            folder: &system(""),
            variables: &Variables::own(),
            lock: Some(&lock),
        });
        let stop = Stop::new().unwrap();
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
        let longest = Duration::from_secs(120);
        let outcome = running
            .unwrap()
            .finish(b"hello\n", longest, |_| Progress::Starting, watch);
        let Ok(Outcome::Finished(finished)) = outcome else {
            panic!("it didn't finish")
        };
        String::from_utf8(finished.notes).unwrap()
    };
    assert_eq!(answer(), "hello to you");
    // If another Windows has other numbers for them, one that doesn't fit never runs.
    LATE[0].store(4000, Ordering::Relaxed);
    assert_eq!(answer(), "hello to you");
    assert_ne!(late_channels().message, 4000);
}

#[test]
#[ignore = "makes locks, see above"]
fn nobody_gets_out_when_its_gone() {
    let place = Place::new(&["project/old.txt", "next/1.txt"]);
    let Some(lock) = lock(&Rights {
        change: place.all(&["project"]),
        ..Rights::default()
    }) else {
        return;
    };
    let script = format!(
        "@echo off\r\ncd /d \"{}\"\r\nping -n 4 127.0.0.1 >nul\r\necho x> new.txt\r\n\
         echo x> ..\\next\\new.txt\r\ncmd /d /c \"echo x> ..\\next\\newer.txt\"\r\nexit /b 7\r\n",
        place.root.join("project").display()
    );
    let file = place.root.join("project/late.cmd");
    fs::write(&file, script).unwrap();
    let arguments = ["/d", "/c", file.to_str().unwrap()];
    let running = start(Some(&lock), &system(r"System32\cmd.exe"), &arguments).unwrap();
    drop(lock);
    let (code, said) = end_of(running);
    assert_eq!(code, 7, "{said}");
    assert!(place.has("project/new.txt"));
    assert!(!place.has("next/new.txt"));
    assert!(!place.has("next/newer.txt"));
}

#[test]
#[ignore = "makes locks, see above"]
fn nothing_of_it_stays() {
    let packages = Path::new(&env::var_os("LOCALAPPDATA").unwrap()).join("Packages");
    let place = Place::new(&["project/old.txt"]);
    for _ in 0..3 {
        let Some(lock) = lock(&Rights {
            change: place.all(&["project"]),
            ..Rights::default()
        }) else {
            return;
        };
        // Windows gives it a folder of its own, whatever we say. If that changes one day, we want to know.
        let line = ["/d", "/c", "echo x> %TEMP%\\a.txt && echo %TEMP%"];
        let (code, said) = run(Some(&lock), &line);
        assert_eq!(code, 0, "{said}");
        let own = Path::new(said.trim()).strip_prefix(&packages);
        let own = packages.join(own.unwrap().components().next().unwrap());
        drop(lock);
        let has_gone = (0..200).any(|_| {
            thread::sleep(Duration::from_millis(100));
            !own.exists()
        });
        assert!(has_gone, "{}", own.display());
    }
}

#[test]
#[ignore = "makes locks, see above"]
fn programs_from_the_store_stay_outside() {
    let Some(lock) = lock(&Rights::default()) else {
        return;
    };
    let program = Path::new(r"C:\Users\me\AppData\Local\Microsoft\WindowsApps\pwsh.exe");
    let problem = start(Some(&lock), program, &[]).err().unwrap();
    assert_eq!(problem.kind(), ErrorKind::Unsupported);
}

/// That's how we know how many there are left, whoever has made the others.
#[test]
#[ignore = "makes locks, see above"]
fn windows_counts_them() {
    let wait = |lock: Option<&Lock>| {
        start(lock, &system(r"System32\cmd.exe"), &["/d", "/c", "exit"]).unwrap()
    };
    assert_eq!(number(&wait(None).process).unwrap(), 0);
    let mut last = 0;
    for _ in 0..3 {
        let Some(lock) = lock(&Rights::default()) else {
            return;
        };
        let [first, second] = [(); 2].map(|()| number(&wait(Some(&lock)).process).unwrap());
        assert_eq!(first, second);
        assert!(last < first, "{last} {first}");
        last = first;
        assert!(MADE.load(Ordering::Relaxed) >= last);
    }
}

/// Otherwise, Windows would take it for another place, and what somebody wants to have closed could be open.
#[test]
fn only_whole_paths_count() {
    for (path, expected) in [
        (r"C:\", Some(r"C:\")),
        (r"C:\a\b", Some(r"C:\a\b")),
        (r"C:\a\.\b\", Some(r"C:\a\b")),
        ("d:/a/Jürgen", Some(r"d:\a\Jürgen")),
        (r"a\b", None),
        (r"\a\b", None),
        ("C:a", None),
        (r"C:\a\..\b", None),
        (r"\\server\share\a", None),
        (r"\\?\C:\a", None),
        (r"\\.\C:\a", None),
        ("", None),
    ] {
        let result = plain(Path::new(path));
        assert_eq!(result.as_deref().ok(), expected, "{path}");
        if expected.is_none() {
            let rights = Rights {
                deny: vec![path.into()],
                ..Rights::default()
            };
            // That's before anything is made, so it can run anywhere.
            let result = Lock::new(&rights).map(drop);
            assert!(matches!(result, Err(NoLock::Refused(_))), "{path}");
        }
    }
}

#[test]
fn there_are_never_too_many() {
    let made = AtomicU32::new(MOST - 2);
    let results = [(); 4].map(|()| count(&made).is_ok());
    assert_eq!(results, [true, true, false, false]);
    assert_eq!(made.into_inner(), MOST);
}

#[test]
fn a_network_has_the_same_start_everywhere() {
    for (ip, bits, expected) in [
        ("192.168.178.24", 24, "192.168.178.0"),
        ("100.127.9.1", 10, "100.64.0.0"),
        ("203.0.113.7", 32, "203.0.113.7"),
        ("203.0.113.7", 0, "0.0.0.0"),
        ("2001:db8:7:8:9::1", 64, "2001:db8:7:8::"),
        ("2001:db8:7:8:9::1", 57, "2001:db8:7::"),
        ("2001:db8:7:8:9::1", 128, "2001:db8:7:8:9::1"),
        ("fe80::1:2", 10, "fe80::"),
    ] {
        assert_eq!(start_of(ip.parse().unwrap(), bits), expected, "{ip}/{bits}");
    }
    for (start, bits) in NEARBY {
        assert_eq!(start_of(start.parse().unwrap(), bits), start);
    }
}
