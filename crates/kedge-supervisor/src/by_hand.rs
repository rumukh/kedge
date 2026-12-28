//! What the user can do with versions by hand: look at them, and go back.
//!
//! It works whatever is broken: without a window, without a host, without a supervisor, and if the
//! programs of the version that counts don't even start. For that, the launchers have it, too.

use std::{
    collections::HashSet,
    ffi::OsString,
    io::{self, Write},
    process::ExitCode,
    time::{Duration, Instant},
};

use jiff::{Timestamp, tz::TimeZone};
use kedge_link::place::Place;
use tokio::{runtime::Builder, task::spawn_blocking, time::sleep};
use uuid::Uuid;

use crate::{
    client, launch,
    message::{Phase, ToClient, ToSupervisor},
    run::end_stuck,
    state::{self, Outcome, Stage, State, StateFile, Version, now},
    version::{Manifest, Versions},
};

/// How long a supervisor may take to answer.
const PATIENCE: Duration = Duration::from_secs(5);

/// How long nobody may be there. Hosts start the next supervisor much sooner.
const LONGEST_ABSENCE: Duration = Duration::from_secs(20);

const PAUSE: Duration = Duration::from_millis(100);

/// What `kedge versions` should do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wish {
    List,
    /// To the last one if there's no name.
    Back {
        to: Option<String>,
        at_once: bool,
    },
}

impl Wish {
    /// What's on the command line, as far as a launcher can do it. For everything else, it needs
    /// the real `kedge`.
    pub fn read(arguments: &[OsString]) -> Option<Self> {
        let arguments = arguments.iter().map(|it| it.to_str());
        let arguments: Vec<&str> = arguments.collect::<Option<_>>()?;
        let ["versions", rest @ ..] = &arguments[..] else {
            return None;
        };
        let (first, rest) = match rest.split_first() {
            None => return Some(Self::List),
            Some((first, rest)) => (*first, rest),
        };
        let at_once = rest.contains(&"--now");
        let mut names = rest.iter().filter(|it| **it != "--now");
        let to = names.next().map(|name| (*name).to_owned());
        let is_name = to.as_ref().is_none_or(|name| !name.starts_with('-'));
        let is_ours = matches!(first, "back" | "undo") && is_name && names.next().is_none();
        is_ours.then_some(Self::Back { to, at_once })
    }
}

/// Does it, for programs that have nothing else to do.
pub fn main(place: &Place, wish: &Wish) -> ExitCode {
    let runtime = Builder::new_current_thread().enable_all().build();
    let done = match runtime {
        Ok(runtime) => runtime.block_on(run(place, wish)),
        Err(error) => Err(error.to_string()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            let _ = writeln!(io::stderr(), "{problem}");
            ExitCode::FAILURE
        }
    }
}

/// Does it, and says what comes of it. The error is for the user.
pub async fn run(place: &Place, wish: &Wish) -> Result<(), String> {
    let say = |text: &str| drop(writeln!(io::stdout(), "{text}"));
    let hint = |text: &str| drop(writeln!(io::stderr(), "{text}"));
    let (state, listed) = list(place).map_err(|error| format!("Can't read them: {error}."))?;
    let Wish::Back { to, at_once } = wish else {
        match listed.is_empty() {
            true => hint("There's no version yet."),
            false => say(describe(&state, &listed).trim_end()),
        }
        hint(&format!("The logs are in {}.", place.logs().display()));
        return Ok(());
    };
    if let Gone::Done(version) = go_back(place, to.as_deref(), *at_once).await? {
        say(&format!("Kedge is the version {} again.", version.name));
        hint("It isn't running at the moment.");
        return Ok(());
    }
    let settled = settle(place, |progress| match progress {
        Progress::Pausing if !at_once => hint(
            "The agents finish what they're doing. If that takes too long, `kedge versions back \
             --now` stops their commands.",
        ),
        Progress::Changing => hint("Changing to the other version."),
        _ => {}
    });
    let state = settled.await?;
    let current = state.current.map(|version| version.name);
    let current = current.unwrap_or_default();
    match (state.ended.last(), to) {
        (_, None) => {}
        (_, Some(to)) if *to == current => {}
        (Some(outcome), _) if outcome.problem.is_some() => {
            let problem = outcome.problem.clone().unwrap_or_default();
            return Err(format!("It's still the version {current}. {problem}"));
        }
        _ => return Err(format!("It's still the version {current}.")),
    }
    say(&format!("Kedge is the version {current} again."));
    Ok(())
}

/// One in the list of versions.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub version: Version,
    /// Empty if nobody has written anything down, such as for a build that runs where it was built.
    pub about: Manifest,
    pub is_current: bool,
    /// It has counted before, so Kedge can go back to it.
    pub is_before: bool,
}

/// The versions on this computer: the one that counts, then the ones before it, then the others.
/// Blocks.
pub fn list(place: &Place) -> io::Result<(State, Vec<Listed>)> {
    let versions = Versions::of(&place.folder);
    let state = state::read(&versions.state())?.unwrap_or_default();
    let all = versions.all();
    let others = all.iter().map(|it| Version::named(&*it.name));
    let mut seen = HashSet::new();
    let known = state.current.iter().chain(&state.before).cloned();
    let listed = known.chain(others).filter(|it| seen.insert(it.clone()));
    let listed = listed.map(|version| Listed {
        about: versions.manifest(&version).unwrap_or_default(),
        is_current: state.current.as_ref() == Some(&version),
        is_before: state.before.contains(&version),
        version,
    });
    let listed = listed.collect();
    Ok((state, listed))
}

/// What has come of a wish.
#[derive(Clone, Debug, PartialEq)]
pub enum Gone {
    /// The supervisor takes care of it. See [`wait`].
    OnItsWay(Uuid),
    /// Nothing of Kedge was running. The next start is this version.
    Done(Version),
}

/// Back to an earlier version, or to the last one if there's no name. The error is for the user.
pub async fn go_back(place: &Place, to: Option<&str>, at_once: bool) -> Result<Gone, String> {
    let id = Uuid::new_v4();
    let question = ToSupervisor::Back {
        id,
        to: to.map(Into::into),
        at_once,
    };
    let start = Instant::now();
    loop {
        let problem = match client::ask(&place.pipe, &question, PATIENCE).await {
            Ok(ToClient::Accepted) => return Ok(Gone::OnItsWay(id)),
            Ok(ToClient::Refused { problem }) => return Err(problem),
            Ok(_) => return Err("The supervisor doesn't know how to go back.".into()),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                // Then the next one can do it.
                end_stuck(place).await;
                error.to_string()
            }
            Err(error) => error.to_string(),
        };
        let to = to.map(str::to_owned);
        let choose = change_state(place, move |state| state.go_back(to.as_deref(), now()));
        if let Some(version) = choose.await? {
            return Ok(Gone::Done(version));
        }
        if start.elapsed() > LONGEST_ABSENCE {
            return Err(format!("Nobody answers: {problem}."));
        }
        sleep(PAUSE).await;
    }
}

/// Makes a version count that nobody can hand over to, because Kedge isn't there yet, or doesn't
/// start any more. The error is for the user.
pub async fn put(place: &Place, version: &Version) -> Result<(), String> {
    let start = Instant::now();
    loop {
        // There may be one that tries again and again to start a broken version.
        let ended = client::ask(&place.pipe, &ToSupervisor::Stop, PATIENCE).await;
        if ended.is_err_and(|error| error.kind() == io::ErrorKind::TimedOut) {
            end_stuck(place).await;
        }
        let version = version.clone();
        let put = change_state(place, move |state| {
            state.put(&version, now());
            Ok(())
        });
        if put.await?.is_some() {
            return Ok(());
        }
        if start.elapsed() > LONGEST_ABSENCE * 2 {
            return Err("Something of Kedge is still running, and doesn't end.".into());
        }
        sleep(PAUSE).await;
    }
}

/// Waits until the launchers of a version that has just started for the first time are in their
/// place. Whoever has asked for it may need them next.
pub async fn until_launchers(place: &Place, version: &Version) {
    let start = Instant::now();
    // If they don't come at all, the log says why.
    while start.elapsed() < LONGEST_ABSENCE * 2 {
        let (folder, version) = (place.folder.clone(), version.clone());
        let look = move || launch::are_there(&folder, &Versions::of(&folder), &version);
        if spawn_blocking(look).await.unwrap_or(true) {
            return;
        }
        sleep(PAUSE).await;
    }
}

/// Changes the state without a supervisor. `None` if one is there, or if a host is, which starts one
/// in a moment.
async fn change_state<T: Send + 'static>(
    place: &Place,
    change: impl FnOnce(&mut State) -> Result<T, String> + Send + 'static,
) -> Result<Option<T>, String> {
    let place = place.clone();
    let changed = spawn_blocking(move || {
        let no_state = |error: io::Error| format!("Can't change which version counts: {error}.");
        let Some(_lock) = place.become_service().map_err(no_state)? else {
            return Ok(None);
        };
        if !place.wait_until_unused(Duration::ZERO).map_err(no_state)? {
            return Ok(None);
        }
        let versions = Versions::of(&place.folder);
        let (mut file, state) = StateFile::open(&versions.state()).map_err(no_state)?;
        let mut state = state.unwrap_or_default();
        let result = change(&mut state)?;
        file.save(&state).map_err(no_state)?;
        Ok(Some(result))
    });
    changed.await.map_err(|error| error.to_string())?
}

/// What's going on while a change is on its way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Another change comes first, or it's about to start.
    Waiting,
    Checking,
    /// Commands are still running.
    Pausing,
    Changing,
    /// It works. Now it's watched for a while.
    Works,
}

/// Waits until a change works or has ended, and says how it goes on. Without an outcome, it's on
/// probation. The error is for the user.
pub async fn wait(
    place: &Place,
    id: Uuid,
    show: impl FnMut(Progress),
) -> Result<Option<Outcome>, String> {
    let is_over = |state: &State, progress| {
        let mut ended = state.ended.iter().rev();
        match ended.find(|outcome| outcome.id == id) {
            Some(outcome) => Some(Some(outcome.clone())),
            None => (progress == Progress::Works).then_some(None),
        }
    };
    watch(place, |change| change == id, is_over, show).await
}

/// Waits until a version works, and nobody wants another one.
async fn settle(place: &Place, show: impl FnMut(Progress)) -> Result<State, String> {
    let is_over = |state: &State, progress| {
        let is_quiet = state.change.is_none() && state.waiting.is_empty();
        (is_quiet && progress == Progress::Works).then(|| state.clone())
    };
    watch(place, |_| true, is_over, show).await
}

/// Asks the supervisor again and again, until the answer has what somebody waits for.
async fn watch<T>(
    place: &Place,
    is_meant: impl Fn(Uuid) -> bool,
    is_over: impl Fn(&State, Progress) -> Option<T>,
    mut show: impl FnMut(Progress),
) -> Result<T, String> {
    let mut last = None;
    let mut missing = Instant::now();
    loop {
        match client::ask(&place.pipe, &ToSupervisor::Status, PATIENCE).await {
            Ok(ToClient::Status { state, host, .. }) => {
                missing = Instant::now();
                let works = host == Some(Phase::Serving);
                let change = state.change.as_ref();
                let change = change.filter(|change| is_meant(change.request.id));
                let progress = match change.map(|change| change.stage) {
                    None if works && state.change.is_none() && state.waiting.is_empty() => {
                        Progress::Works
                    }
                    None => Progress::Waiting,
                    Some(Stage::Checking) => Progress::Checking,
                    Some(Stage::Pausing) => Progress::Pausing,
                    Some(Stage::Probation) if works => Progress::Works,
                    Some(_) => Progress::Changing,
                };
                if let Some(end) = is_over(&state, progress) {
                    return Ok(end);
                }
                if last.replace(progress) != Some(progress) {
                    show(progress);
                }
            }
            // One supervisor follows another one, or it has crashed.
            _ if missing.elapsed() < LONGEST_ABSENCE => {}
            Ok(_) => return Err("The supervisor doesn't say how it goes on.".into()),
            Err(error) => return Err(format!("Nobody says how it goes on: {error}.")),
        }
        sleep(PAUSE).await;
    }
}

/// The list in words.
pub fn describe(state: &State, listed: &[Listed]) -> String {
    let mut text = String::new();
    for it in listed {
        let mark = if it.is_current { "*" } else { " " };
        text.push_str(&format!("{mark} {}", it.version.name));
        if let Some(about) = &it.about.about {
            text.push_str(&format!("  {about}"));
        }
        text.push('\n');
        let since = it
            .is_current
            .then(|| format!("counts since {}", time(state.since)));
        let never = !it.is_current && !it.is_before;
        let origin = origin(&it.about);
        let facts = since
            .into_iter()
            .chain(never.then(|| "has never run".into()));
        let facts: Vec<String> = facts.chain(origin).collect();
        if !facts.is_empty() {
            text.push_str(&format!("    {}\n", facts.join(", ")));
        }
    }
    text
}

/// Where a version comes from, in words.
pub fn origin(about: &Manifest) -> Option<String> {
    if about.is_release {
        return Some("a release".into());
    }
    let source = about.source.as_ref()?;
    let mut text = format!("from {}", source.display());
    let commit = about.commit.as_deref().and_then(|it| it.get(..7));
    let mut facts = Vec::new();
    facts.extend(
        about
            .branch
            .as_ref()
            .map(|branch| format!("branch {branch}")),
    );
    facts.extend(commit.map(|commit| format!("commit {commit}")));
    if about.has_changes {
        facts.push("with changes".into());
    }
    if !facts.is_empty() {
        text.push_str(&format!(" ({})", facts.join(", ")));
    }
    Some(text)
}

/// For people, with the clock of this computer.
pub fn time(at: u64) -> String {
    let at = i64::try_from(at).ok();
    let at = at.and_then(|at| Timestamp::from_millisecond(at).ok());
    let at = at.unwrap_or_default().to_zoned(TimeZone::system());
    at.strftime("%Y-%m-%d %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn place(folder: &tempfile::TempDir) -> Place {
        Place::new(&folder.path().join("kedge")).unwrap()
    }

    fn save(place: &Place, state: &State) {
        let path = Versions::of(&place.folder).state();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let (mut file, _) = StateFile::open(&path).unwrap();
        file.save(state).unwrap();
    }

    #[tokio::test]
    async fn the_way_back_needs_nobody() {
        let folder = tempfile::tempdir().unwrap();
        let place = place(&folder);
        let [a, b, c] = ["a", "b", "c"].map(Version::named);
        let state = State {
            current: Some(c.clone()),
            before: vec![b.clone(), a.clone()],
            ..State::default()
        };
        save(&place, &state);

        let gone = go_back(&place, None, false).await;
        assert_eq!(gone, Ok(Gone::Done(b.clone())));
        let (state, listed) = list(&place).unwrap();
        assert_eq!(state.current, Some(b.clone()));
        let names: Vec<_> = listed.iter().map(|it| &*it.version.name).collect();
        assert_eq!(names, ["b", "a", "c"]);
        // Again and again, this leads to all of them.
        for expected in [&a, &c, &b] {
            let gone = go_back(&place, None, false).await;
            assert_eq!(gone, Ok(Gone::Done(expected.clone())));
        }
        assert!(go_back(&place, Some("x"), false).await.is_err());
        let gone = go_back(&place, Some("c"), false).await;
        assert_eq!(gone, Ok(Gone::Done(c)));
    }

    #[test]
    fn a_launcher_only_does_what_it_can() {
        let read = |line: &str| {
            let arguments: Vec<OsString> = line.split_whitespace().map(Into::into).collect();
            Wish::read(&arguments)
        };
        let back = |to: Option<&str>, at_once| {
            let to = to.map(Into::into);
            Some(Wish::Back { to, at_once })
        };
        assert_eq!(read("versions"), Some(Wish::List));
        assert_eq!(read("versions back"), back(None, false));
        assert_eq!(read("versions undo --now"), back(None, true));
        assert_eq!(read("versions back 0.1.0 --now"), back(Some("0.1.0"), true));
        for other in [
            "",
            "list",
            "versions --json",
            "versions back --help",
            "versions wait",
        ] {
            assert_eq!(read(other), None, "{other}");
        }
    }

    #[test]
    fn a_list_says_where_each_version_comes_from() {
        let listed = |name: &str, about: Manifest, is_current, is_before| Listed {
            version: Version::named(name),
            about,
            is_current,
            is_before,
        };
        let build = Manifest {
            about: Some("A clock".into()),
            source: Some("/code/kedge".into()),
            branch: Some("clock".into()),
            commit: Some("0123456789".into()),
            has_changes: true,
            ..Manifest::default()
        };
        let release = Manifest {
            is_release: true,
            ..Manifest::default()
        };
        let all = [
            listed("one", build, true, false),
            listed("0.1.0", release.clone(), false, true),
            listed("0.2.0", release, false, false),
        ];
        let state = State {
            since: now(),
            ..State::default()
        };
        let expected = format!(
            "* one  A clock\n    counts since {}, from /code/kedge (branch clock, commit 0123456, \
             with changes)\n  0.1.0\n    a release\n  0.2.0\n    has never run, a release\n",
            time(state.since)
        );
        assert_eq!(describe(&state, &all), expected);
    }
}
