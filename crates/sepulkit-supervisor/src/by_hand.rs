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
use sepulkit_link::place::Place;
use tokio::{runtime::Builder, task::spawn_blocking, time::sleep};
use uuid::Uuid;

use crate::{
    client, launch,
    message::{Phase, ToClient, ToSupervisor},
    run::end_stuck,
    state::{self, Stage, State, StateFile, Version, now},
    version::{LAUNCHERS, Manifest, Versions},
};

/// How long a supervisor may take to answer.
const PATIENCE: Duration = Duration::from_secs(5);

/// How long nobody may be there. Hosts start the next supervisor much sooner.
const LONGEST_ABSENCE: Duration = Duration::from_secs(20);

/// How long there may be no host that works, if there's a reason for it. Maybe it goes away, but
/// whoever waits should know it.
const LONGEST_TROUBLE: Duration = Duration::from_secs(60);

const PAUSE: Duration = Duration::from_millis(100);

/// What `sepulkit versions` should do.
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
    /// the real `sepulkit`.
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
    let id = match go_back(place, to.as_deref(), *at_once).await? {
        Gone::OnItsWay(id) => id,
        Gone::Done(version) => {
            say(&format!("Sepulkit is the version {} again.", version.name));
            hint("It isn't running at the moment.");
            return Ok(());
        }
    };
    let end = wait(place, id, |progress| match progress {
        Progress::Pausing if !at_once => hint(
            "The agents finish what they're doing. If that takes too long, `sepulkit versions back \
             --now` stops their commands.",
        ),
        Progress::Changing => hint("Changing to the other version."),
        _ => {}
    });
    let end = end.await?;
    match end.problem {
        Some(problem) => Err(format!("It's still the version {}. {problem}", end.version)),
        None => {
            say(&format!("Sepulkit is the version {} again.", end.version));
            Ok(())
        }
    }
}

/// One in the list of versions.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub version: Version,
    /// Empty if nobody has written anything down, such as for a build that runs where it was built.
    pub about: Manifest,
    /// The one that everybody works with. It may be on probation still.
    pub is_current: bool,
    /// It has counted before, so Sepulkit can go back to it.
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
    let (current, before) = state.in_use();
    let known = current.into_iter().chain(before.iter().copied()).cloned();
    let listed = known.chain(others).filter(|it| seen.insert(it.clone()));
    let listed = listed.map(|version| Listed {
        about: versions.manifest(&version).unwrap_or_default(),
        is_current: current == Some(&version),
        is_before: before.contains(&&version),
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
    /// Nothing of Sepulkit was running. The next start is this version.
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
        let (to, versions) = (to.map(str::to_owned), Versions::of(&place.folder));
        let choose = change_state(place, move |state| {
            let other = to.as_deref().map(Version::named);
            let other = other.filter(|it| versions.manifest(it).is_some());
            match (state.go_back(to.as_deref(), now()), other) {
                // It isn't one that has counted before this one. But it's there, so why not?
                (Err(_), Some(other)) => {
                    state.put(&other, now());
                    Ok(other)
                }
                (gone, _) => gone,
            }
        });
        if let Some(version) = choose.await? {
            return Ok(Gone::Done(version));
        }
        if start.elapsed() > LONGEST_ABSENCE {
            return Err(format!("Nobody answers: {problem}."));
        }
        sleep(PAUSE).await;
    }
}

/// Makes a version count that nobody can hand over to, because Sepulkit isn't there yet, or doesn't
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
            return Err("Something of Sepulkit is still running, and doesn't end.".into());
        }
        sleep(PAUSE).await;
    }
}

/// Makes sure that the launchers of the version that counts are in their place. Without them, nobody
/// finds Sepulkit. The error is for the user.
pub async fn put_launchers(place: &Place) -> Result<(), String> {
    let folder = place.folder.clone();
    let put = spawn_blocking(move || {
        let versions = Versions::of(&folder);
        let state = state::read(&versions.state()).ok().flatten();
        let Some(current) = state.and_then(|state| state.current) else {
            return Ok(());
        };
        // Also if there's one that somebody has damaged. An earlier one is good enough, for example
        // because it's just running.
        let put = launch::update(&folder, &versions, &current);
        match launch::are_there(&folder, &versions, &current) {
            true => Ok(()),
            false => put,
        }
    });
    put.await
        .map_err(|error| error.to_string())?
        .map_err(|problem| {
            let place = place.folder.join(LAUNCHERS);
            let place = place.display();
            format!("The programs that start Sepulkit can't be put into {place}. {problem}")
        })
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
}

/// What has come of a wish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arrival {
    /// The name of the version that runs now.
    pub version: String,
    /// It works, but it can still fail.
    pub is_on_probation: bool,
    /// Why it isn't the one that somebody wanted.
    pub problem: Option<String>,
}

/// Waits until a wish has led to a version that works, or to nothing. The error is for the user.
pub async fn wait(
    place: &Place,
    id: Uuid,
    mut show: impl FnMut(Progress),
) -> Result<Arrival, String> {
    let mut last = None;
    // Since when nobody knows this wish, and since when no host works.
    let (mut missing, mut trouble) = (Instant::now(), None);
    loop {
        let status = client::ask(&place.pipe, &ToSupervisor::Status, PATIENCE).await;
        // Otherwise, one supervisor follows another one, or it has crashed.
        if let Ok(ToClient::Status {
            state,
            host,
            problem,
            ..
        }) = status
        {
            let arrival = |is_on_probation, problem| Arrival {
                version: (state.in_use().0).map_or(String::new(), |it| it.name.clone()),
                is_on_probation,
                problem,
            };
            if let Some(problem) = state.end_of(id) {
                return Ok(arrival(false, problem));
            }
            let works =
                |host: &Phase| matches!(host, Phase::Serving | Phase::Pausing | Phase::Paused);
            let works = host.as_ref().is_some_and(works);
            let progress = progress(&state, id);
            match progress {
                Some(Stage::Probation) if works => return Ok(arrival(true, None)),
                Some(_) => missing = Instant::now(),
                // It may be on its way to the supervisor.
                None => {}
            }
            let progress = match progress {
                None if state.waiting.iter().any(|request| request.id == id) => {
                    missing = Instant::now();
                    Progress::Waiting
                }
                None => Progress::Waiting,
                Some(Stage::Checking) => Progress::Checking,
                Some(Stage::Pausing) => Progress::Pausing,
                Some(_) => Progress::Changing,
            };
            if last.replace(progress) != Some(progress) {
                show(progress);
            }
            if works {
                trouble = None;
            }
            let since: &mut Instant = trouble.get_or_insert_with(Instant::now);
            if let Some(problem) = problem.filter(|_| since.elapsed() > LONGEST_TROUBLE) {
                return Err(format!("No version works at the moment. {problem}"));
            }
        }
        if missing.elapsed() > LONGEST_ABSENCE {
            return Err(
                "Nobody says how it goes on. `sepulkit versions` says which version it is \
                        now."
                    .into(),
            );
        }
        sleep(PAUSE).await;
    }
}

/// How far the change is that this wish is about. `None` if it isn't its turn.
fn progress(state: &State, id: Uuid) -> Option<Stage> {
    let echo = state.echoes.iter().find(|echo| echo.id == id);
    let of = echo.map_or(id, |echo| echo.of);
    let change = state.change.as_ref()?;
    (change.request.id == of).then_some(change.stage)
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
        let since = it.is_current.then(|| {
            // It takes some minutes until everything has shown that it works.
            match state.current.as_ref() == Some(&it.version) {
                true => format!("counts since {}", time(state.since)),
                false => "on probation".into(),
            }
        });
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
        Place::new(&folder.path().join("sepulkit")).unwrap()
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
            source: Some("/code/sepulkit".into()),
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
        let state = |current: &str| State {
            current: Some(Version::named(current)),
            since: 1_800_000_000_000,
            ..State::default()
        };
        let expected = |since: &str| {
            format!(
                "* one  A clock\n    {since}, from /code/sepulkit (branch clock, commit 0123456, with \
                 changes)\n  0.1.0\n    a release\n  0.2.0\n    has never run, a release\n"
            )
        };
        let since = format!("counts since {}", time(1_800_000_000_000));
        assert_eq!(describe(&state("one"), &all), expected(&since));
        assert_eq!(describe(&state("0.1.0"), &all), expected("on probation"));
    }
}
