use std::error::Error;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use self_handover::ipc::Listener;
use self_handover::platform::{Job, Launch, Process, What};
use self_handover::{Root, new_id};
use tokio::net::windows::named_pipe::ServerOptions;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Lab {
    root: Root,
    probe: PathBuf,
}

pub fn run() -> Result<()> {
    let programs = std::env::current_exe()?
        .parent()
        .ok_or("no folder")?
        .to_owned();
    let lab = Lab {
        root: Root(programs.join(new_id("facts"))),
        probe: programs.join("probe.exe"),
    };
    lab.root.create_folders()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;

    runtime.block_on(lab.pipe_names())?;
    lab.locks()?;
    lab.jobs()?;
    lab.first_starts()?;
    lab.renames()?;
    fs::remove_dir_all(&lab.root.0)?;
    Ok(())
}

impl Lab {
    /// Starts the probe in a job of its own and waits until it says it's ready.
    fn probe(&self, arguments: &[&str]) -> Result<(Job, Process)> {
        let job = Job::deadly("probe")?;
        let process = self.probe_in(arguments, Some(&job))?;
        Ok((job, process))
    }

    fn probe_in(&self, arguments: &[&str], job: Option<&Job>) -> Result<Process> {
        let log = self.root.log(&new_id("probe"));
        let process = self.launch(&self.probe, arguments, &log, job)?;
        let start = Instant::now();
        while !fs::read_to_string(&log)?.contains("ready") {
            if let Some(code) = process.wait(Some(Duration::from_millis(1))) {
                return Err(format!(
                    "probe {arguments:?} ended with {code}: {}",
                    fs::read_to_string(&log)?
                )
                .into());
            }
            if start.elapsed() > Duration::from_secs(10) {
                return Err(format!("probe {arguments:?} isn't ready").into());
            }
        }
        Ok(process)
    }

    fn launch(
        &self,
        program: &Path,
        arguments: &[&str],
        log: &Path,
        job: Option<&Job>,
    ) -> io::Result<Process> {
        let variables = [("SEPULKIT_ROOT", self.root.0.display().to_string())];
        let output = File::create(log)?;
        let arguments: Vec<String> = arguments.iter().map(|text| text.to_string()).collect();
        let what = What::Program(program, &arguments);
        Launch {
            what,
            folder: &self.root.0,
            variables: &variables,
            output: &output,
            job,
            leave_job: false,
        }
        .start()
    }

    fn ledger(&self) -> String {
        fs::read_to_string(self.root.0.join("ledger.txt")).unwrap_or_default()
    }

    async fn pipe_names(&self) -> Result<()> {
        println!("1. A pipe name after its host was killed while a client still holds its end");
        let name = self.root.pipe(&new_id("a"));
        let (_job, server) = self.probe(&["serve-pipe", &name])?;
        let (_job, client) = self.probe(&["hold-pipe", &name])?;
        println!(
            "   while the host lives, a second first instance: {}",
            say(Listener::bind(&name).map(drop))
        );
        server.kill();
        server.wait(None);
        println!(
            "   host killed, client still there, with the first-instance flag: {}",
            say(Listener::bind(&name).map(drop))
        );
        println!(
            "   the same without the flag: {}",
            say(ServerOptions::new().create(&name).map(drop))
        );
        tokio::time::sleep(Duration::from_secs(3)).await;
        println!(
            "   three seconds later, with the flag: {}",
            say(Listener::bind(&name).map(drop))
        );
        client.kill();
        client.wait(None);
        println!(
            "   client gone too, with the flag: {}",
            say(Listener::bind(&name).map(drop))
        );

        let name = self.root.pipe(&new_id("b"));
        let (_job, server) = self.probe(&["serve-pipe-politely", &name])?;
        let (_job, _client) = self.probe(&["hold-pipe", &name])?;
        server.wait(None);
        println!(
            "   host disconnected its clients before it ended, with the flag: {}",
            say(Listener::bind(&name).map(drop))
        );
        Ok(())
    }

    fn locks(&self) -> Result<()> {
        println!("2. A lock file right after its owner was killed");
        let path = self.root.lock("fact");
        let (rounds, mut held) = (30, 0);
        let mut times: [Vec<Duration>; 4] = Default::default();
        for _ in 0..rounds {
            let mut last = Instant::now();
            let mut lap = |times: &mut Vec<Duration>| {
                times.push(last.elapsed());
                last = Instant::now();
            };
            let (_job, owner) = self.probe(&["hold-lock", &path.to_string_lossy()])?;
            lap(&mut times[0]);
            owner.kill();
            owner.wait(None);
            lap(&mut times[1]);
            let file = OpenOptions::new().write(true).open(&path)?;
            lap(&mut times[2]);
            if file.try_lock().is_err() {
                held += 1;
                file.lock()?;
            }
            lap(&mut times[3]);
        }
        println!("   still held in {held} of {rounds} rounds");
        for (name, times) in [
            "start until ready",
            "kill until ended",
            "open the file",
            "lock it",
        ]
        .iter()
        .zip(&mut times)
        {
            println!("   {name}: {}", spread(times));
        }
        Ok(())
    }
    fn jobs(&self) -> Result<()> {
        println!("3. Jobs");
        let (job, process) = self.probe(&["hold-lock", &self.root.lock("a").to_string_lossy()])?;
        println!("   created inside its job: {} process in it", job.alive()?);
        drop(job);
        println!("   job closed: process {}", state(&process, 2000));

        let (job, process) = self.probe(&["hold-lock", &self.root.lock("b").to_string_lossy()])?;
        job.defuse()?;
        drop(job);
        println!(
            "   kill-on-close lifted, then closed: process {}",
            state(&process, 500)
        );
        process.kill();

        // As in the product: the host's job allows leaving it, the job of the command inside doesn't.
        let outer = Job::deadly("outer")?;
        outer.defuse()?;
        let log = self.root.log("nested");
        let host = self.launch(
            &self.probe,
            &["run-in-job", "escape", "escaped", "300"],
            &log,
            Some(&outer),
        )?;
        host.wait(None);
        println!(
            "   command in a job inside the host's job: {}",
            fs::read_to_string(&log)?.trim()
        );
        let host = self.launch(
            &self.probe,
            &["escape", "host-escaped", "0"],
            &log,
            Some(&outer),
        )?;
        host.wait(None);
        println!("   the host itself: {}", fs::read_to_string(&log)?.trim());

        let inner = Job::deadly("inner")?;
        self.launch(
            &self.probe,
            &["detach", "detached", "300"],
            &log,
            Some(&inner),
        )?
        .wait(None);
        println!(
            "   left in the command's job when the command had ended: {} processes",
            inner.alive()?
        );
        drop(inner);
        std::thread::sleep(Duration::from_millis(1000));
        println!(
            "   what they had written a second later: {:?}",
            self.ledger()
        );
        Ok(())
    }

    fn first_starts(&self) -> Result<()> {
        println!("4. Starting a program file nobody has seen before");
        let (mut first, mut second) = (Vec::new(), Vec::new());
        let original = fs::read(&self.probe)?;
        for round in 0..20 {
            let copy = self
                .root
                .0
                .join("versions")
                .join(format!("probe-{round}.exe"));
            // Data after the end of a program is ignored, but makes it a different file.
            let mut content = original.clone();
            content.extend(new_id("unique").as_bytes());
            fs::write(&copy, &content)?;
            for times in [&mut first, &mut second] {
                let start = Instant::now();
                self.launch(&copy, &["sleep", "0"], &self.root.log("start"), None)?
                    .wait(None);
                times.push(start.elapsed());
            }
        }
        println!(
            "   first start: {}, second start: {}",
            spread(&mut first),
            spread(&mut second)
        );
        Ok(())
    }

    fn renames(&self) -> Result<()> {
        println!("5. Renaming a folder right after writing programs into it");
        let original = fs::read(&self.probe)?;
        let (rounds, mut refused, mut worst) = (100, 0, Duration::ZERO);
        for round in 0..rounds {
            let (from, to) = (
                self.root.version(&format!("f{round}")),
                self.root.version(&format!("t{round}")),
            );
            fs::create_dir(&from)?;
            for part in 0..3 {
                let mut content = original.clone();
                content.extend(new_id("unique").as_bytes());
                fs::write(from.join(format!("{part}.exe")), &content)?;
            }
            let start = Instant::now();
            if let Err(error) = fs::rename(&from, &to) {
                refused += 1;
                if refused == 1 {
                    println!("   first refusal: {error}");
                }
                while fs::rename(&from, &to).is_err() {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            worst = worst.max(start.elapsed());
            fs::remove_dir_all(&to)?;
        }
        println!("   refused at first in {refused} of {rounds} rounds, longest wait {worst:?}");
        Ok(())
    }
}

fn say(result: io::Result<()>) -> String {
    match result {
        Ok(()) => "works".into(),
        Err(error) => format!("refused, {error}"),
    }
}

fn state(process: &Process, ms: u64) -> &'static str {
    if process.wait(Some(Duration::from_millis(ms))).is_some() {
        "ended"
    } else {
        "still running"
    }
}

fn spread(times: &mut [Duration]) -> String {
    times.sort();
    let last = times.len() - 1;
    format!(
        "median {:.1?}, longest {:.1?}",
        times[last / 2],
        times[last]
    )
}
