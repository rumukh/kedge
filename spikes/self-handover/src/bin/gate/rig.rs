//! One Sepulkit installation in a folder of its own, and everything a scenario does to it.

use std::collections::HashMap;
use std::error::Error;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use self_handover::journal::{self, Entry, Record, Stage};
use self_handover::platform::{Job, Launch, Process, What, cpu_times};
use self_handover::{Root, Settings, hash, install, new_id, program_name, retry};

use crate::client::{Client, Starter};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct Rig {
    pub root: Root,
    /// Everything the test starts is in here and can't leave, so nothing is left behind even if the test crashes.
    job: Arc<Job>,
    cpu: (u64, u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    Supervisor,
    /// The host that runs the version we come from.
    Old,
    /// The host that runs the version we go to.
    New,
}

/// The `target` folder.
pub fn target() -> Result<PathBuf> {
    Ok(std::env::current_exe()?
        .ancestors()
        .nth(2)
        .ok_or("not in a target folder")?
        .to_owned())
}

/// Builds a version of its own for each pair of name and flavour. Skips those that are up to date.
pub fn build(versions: &[(String, &str)]) -> Result<()> {
    let project = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut source = Vec::new();
    for file in [
        "Cargo.lock",
        "src/lib.rs",
        "src/ipc.rs",
        "src/platform/mod.rs",
        "src/platform/windows.rs",
        "src/platform/linux.rs",
        "src/proto.rs",
        "src/pulse.rs",
        "src/store.rs",
        "src/bin/host.rs",
        "src/bin/cli.rs",
    ] {
        source.extend(fs::read(project.join(file))?);
    }
    let source = hash(&source);
    let work = target()?.join("flavours");
    for (name, flavour) in versions {
        let folder = target()?.join("builds").join(name);
        if fs::read_to_string(folder.join("source.txt")).is_ok_and(|known| known == source) {
            continue;
        }
        let start = Instant::now();
        let output = Command::new("cargo")
            .args([
                "build",
                "--release",
                "--locked",
                "--bin",
                "sepulkit-host",
                "--bin",
                "sepulkit",
                "--target-dir",
            ])
            .arg(&work)
            .current_dir(project)
            .env("SEPULKIT_BUILD", name)
            .env("SEPULKIT_FLAVOUR", flavour)
            .output()?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into());
        }
        fs::create_dir_all(&folder)?;
        for program in ["sepulkit-host", "sepulkit"].map(program_name) {
            retry("copy build", || {
                fs::copy(work.join("release").join(&program), folder.join(&program)).map(drop)
            })?;
        }
        fs::write(folder.join("source.txt"), &source)?;
        println!(
            "built {name} ({flavour}) in {:.1} s",
            start.elapsed().as_secs_f32()
        );
    }
    Ok(())
}

impl Rig {
    /// Version `v1` is installed and will be the first to run.
    pub fn new(name: &str, settings: Settings) -> Result<Rig> {
        let name: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let root = Root(target()?.join("gate").join(new_id(&name)));
        root.create_folders()?;
        fs::write(root.0.join("settings.json"), serde_json::to_vec(&settings)?)?;
        fs::create_dir(root.0.join("supervisor"))?;
        let supervisor = program_name("sepulkit-supervisor");
        fs::copy(
            target()?.join("release").join(&supervisor),
            root.0.join("supervisor").join(&supervisor),
        )?;
        let job = Job::deadly(&root.0.file_name().unwrap_or_default().to_string_lossy())?;
        let rig = Rig {
            root,
            job: Arc::new(job),
            cpu: cpu_times(),
        };
        rig.install("v1", "base")?;
        Ok(rig)
    }

    pub fn install(&self, version: &str, build: &str) -> Result<()> {
        let folder = target()?.join("builds").join(build);
        Ok(install(
            &self.root,
            version,
            &["sepulkit-host", "sepulkit"].map(|name| folder.join(program_name(name))),
        )?)
    }

    pub fn start_supervisor(&self) {
        self.starter()();
    }

    pub fn starter(&self) -> Starter {
        let (root, job) = (self.root.clone(), self.job.clone());
        let programs = std::env::current_exe()
            .ok()
            .and_then(|program| Some(program.parent()?.to_owned()))
            .unwrap_or_default();
        Arc::new(move || {
            let start = || -> Result<()> {
                let folder = root.0.join("supervisor");
                let output = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(root.log("supervisor"))?;
                let mut path = vec![programs.clone()];
                path.extend(std::env::split_paths(
                    &std::env::var_os("PATH").unwrap_or_default(),
                ));
                let path = std::env::join_paths(path)?.to_string_lossy().into_owned();
                let arguments = [
                    "--root".to_owned(),
                    root.0.display().to_string(),
                    "--current".into(),
                    "v1".into(),
                ];
                Launch {
                    what: What::Program(&folder.join(program_name("sepulkit-supervisor")), &arguments),
                    folder: &folder,
                    variables: &[("PATH", path)],
                    output: &output,
                    job: Some(&job),
                    leave_job: false,
                }
                .start()?;
                Ok(())
            };
            if let Err(error) = start() {
                eprintln!("couldn't start the supervisor: {error}");
            }
        })
    }

    /// Starts a program in this rig by hand and returns it.
    pub fn launch(&self, program: &Path, arguments: &[String], log: &str) -> Result<Process> {
        let output = File::create(self.root.log(log))?;
        let what = What::Program(program, arguments);
        let job = Some(&*self.job);
        Ok(Launch {
            what,
            folder: &self.root.0,
            variables: &[],
            output: &output,
            job,
            leave_job: false,
        }
        .start()?)
    }
    pub fn client(&self) -> Client {
        Client::start(&self.root, self.starter())
    }

    pub fn journal(&self) -> Vec<Entry> {
        retry("read journal", || journal::read(&self.root.journal())).unwrap_or_default()
    }

    /// The version that would run after a restart.
    pub fn current(&self) -> String {
        let mut current = String::new();
        for entry in self.journal() {
            match entry.record {
                Record::Current { version }
                | Record::Finished {
                    version, ok: true, ..
                }
                | Record::Reverted { to: version, .. } => current = version,
                _ => {}
            }
        }
        current
    }

    pub fn finished(&self) -> Vec<(bool, String)> {
        self.journal()
            .into_iter()
            .filter_map(|entry| match entry.record {
                Record::Finished { ok, detail, .. } => Some((ok, detail)),
                _ => None,
            })
            .collect()
    }

    /// Whether every handover that was asked for has ended.
    pub fn is_settled(&self) -> bool {
        let asked = self
            .journal()
            .iter()
            .filter(|entry| matches!(entry.record, Record::Requested { .. }))
            .count();
        asked == self.finished().len()
    }

    /// How long each stage of the last handover took, in milliseconds.
    pub fn stages(&self) -> Vec<(&'static str, u64)> {
        let mut times: Vec<(&'static str, u64)> = Vec::new();
        for Entry { at_ms, record } in self.journal() {
            let name = match record {
                Record::Requested { .. } => {
                    times.clear();
                    "waiting"
                }
                Record::Stage { stage, .. } => match stage {
                    Stage::Preflight => "preflight",
                    Stage::Draining => "draining",
                    Stage::Releasing => "releasing",
                    Stage::TakingOver => "taking_over",
                    Stage::Probation => "probation",
                    Stage::RollingBack => "rolling_back",
                },
                Record::Finished { .. } => "end",
                _ => continue,
            };
            times.push((name, at_ms));
        }
        times
            .windows(2)
            .map(|pair| (pair[0].0, pair[1].1 - pair[0].1))
            .collect()
    }

    pub async fn until(
        &self,
        what: &str,
        seconds: u64,
        mut done: impl FnMut() -> bool,
    ) -> Result<()> {
        let start = Instant::now();
        while !done() {
            if start.elapsed() > Duration::from_secs(seconds) {
                return Err(format!("waited {seconds} s for: {what}").into());
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        Ok(())
    }

    pub async fn stage(&self, wanted: Stage) -> Result<()> {
        self.until(&format!("stage {wanted:?}"), 60, || {
            self.journal()
                .iter()
                .any(|entry| matches!(entry.record, Record::Stage { stage, .. } if stage == wanted))
        })
        .await
    }

    /// Makes the next process that comes to this point end there at once.
    pub fn arm(&self, kill_point: &str) -> Result<()> {
        File::create(self.root.0.join("kill").join(kill_point))?;
        Ok(())
    }

    pub fn was_hit(&self, kill_point: &str) -> bool {
        self.root
            .0
            .join("kill")
            .join(format!("{kill_point}.hit"))
            .exists()
    }

    /// Finds a process by what the journal says about it.
    pub fn find(&self, who: Who) -> Option<Process> {
        let mut last = HashMap::new();
        for entry in self.journal() {
            match entry.record {
                Record::Supervisor { pid, created } => last.insert(0, (pid, created)),
                Record::Host {
                    standby: false,
                    pid,
                    created,
                    ..
                } => last.insert(1, (pid, created)),
                Record::Host {
                    standby: true,
                    pid,
                    created,
                    ..
                } => last.insert(2, (pid, created)),
                Record::Finished { ok, .. } => match last.remove(&2) {
                    Some(new) if ok => last.insert(1, new),
                    _ => None,
                },
                _ => None,
            };
        }
        let (pid, created) = *last.get(&match who {
            Who::Supervisor => 0,
            Who::Old => 1,
            Who::New => 2,
        })?;
        Process::find(pid, created)
    }

    /// Ends a process from outside, by its process ID. Returns whether there was one.
    pub fn kill(&self, who: Who) -> bool {
        let Some(process) = self.find(who) else {
            return false;
        };
        process.kill();
        process.wait(Some(Duration::from_secs(10))).is_some()
    }

    /// Ends everything at once and without warning. Whatever counts has to be on disk by now.
    pub fn pull_the_plug(&self) -> Result<()> {
        self.job.terminate()?;
        let start = Instant::now();
        while self.job.alive()? > 0 {
            if start.elapsed() > Duration::from_secs(10) {
                return Err(format!("{} processes didn't end", self.job.alive()?).into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    /// How busy the whole computer was since this rig was set up, from 0 to 1.
    pub fn load(&self) -> f64 {
        let (idle, total) = cpu_times();
        1.0 - (idle - self.cpu.0) as f64 / ((total - self.cpu.1) as f64).max(1.0)
    }

    /// The lines in which a process reported that it had to repeat a file operation or end what a host left behind.
    pub fn retries(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for log in fs::read_dir(self.root.0.join("logs"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let text = fs::read(log.path()).unwrap_or_default();
            lines.extend(
                String::from_utf8_lossy(&text)
                    .lines()
                    .filter(|line| line.starts_with("RETRIED") || line.starts_with("LEFTOVERS"))
                    .map(str::to_owned),
            );
        }
        lines
    }
}
