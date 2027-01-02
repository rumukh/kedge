//! What the window says about automations: prompts that start by themselves.

use ahp_types::{
    common::Uri,
    state::{
        AutomationDefinition, AutomationDefinitionPatch, AutomationEntry, AutomationRunLifecycle,
        AutomationRunOrigin, AutomationRunSummary, Message,
    },
};
use jiff::{SignedDuration, Timestamp, Zoned};
use sepulkit_link::{
    automations::{
        self, Allowed as Where, DELETED, DefinitionExtra, Details, EntryExtra, IS_OVER,
        LeaveReason, LeftOut, RunEnd, RunExtra, RunResult, Standing, Waits, describe_to_change,
        describe_when, difference, going_on_in, is_over, is_single, message, only_time, repeats,
        set_folder, set_when, standing,
    },
    extension::{Cost, MessageExtra, SessionExtra, from_meta},
    when::{self, When},
};
use sepulkit_transcript::safe;

use crate::{
    folder::Folder,
    host::{self, Host, Said},
    key::{self, HostId, SessionKey},
    sessions::{Entry, Runs, State},
    words,
};

/// An automation belongs to a host, like a session.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub host: HostId,
    pub automation: Uri,
}

impl Key {
    pub fn new(host: &HostId, automation: &str) -> Self {
        Self {
            host: host.clone(),
            automation: automation.to_owned(),
        }
    }

    /// Its name without the rest of the URI.
    pub fn id(&self) -> &str {
        key::id(&self.automation)
    }
}

/// How many there are, and how many of them have stopped by themselves.
pub fn count<'a>(hosts: impl Iterator<Item = &'a Host>) -> (usize, usize) {
    let all = hosts.flat_map(|host| &host.automations);
    let all = all.flat_map(|automations| &automations.entries);
    all.map(has_stopped).fold((0, 0), |(all, stopped), it| {
        (all + 1, stopped + usize::from(it))
    })
}

/// Whether nothing comes of it any more, and nobody has paused it. A reminder that has lost its session still
/// waits for its time, but then it could only fail.
pub fn has_stopped(entry: &AutomationEntry) -> bool {
    match standing(entry) {
        Standing::Stopped(_) => true,
        Standing::Waits | Standing::AtLimit(_) => EntryExtra::of(entry).lost_session.is_some(),
        Standing::Works(_) | Standing::Paused => false,
    }
}

fn runs_in<'a>(host: &'a Host, session: &str) -> impl Iterator<Item = &'a AutomationRunSummary> {
    let all = host.automations.iter().flat_map(|it| &it.entries);
    let runs = all.flat_map(|entry| &entry.runs).chain(&host.last_runs);
    runs.filter(move |run| run.primary_session.as_deref() == Some(session))
}

/// What has come of a run, if its end is the last thing that has happened in this session. So a
/// notification can say more than that an agent is done, or nothing at all.
pub fn last_run(host: &Host, session: &str) -> Option<RunExtra> {
    let changed = host.sessions.get(session)?.changed;
    let ends = runs_in(host, session).filter_map(|run| match &run.lifecycle {
        AutomationRunLifecycle::Completed(it) => Some((time(Some(&it.completed_at))?, run)),
        _ => None,
    });
    let (ended, run) = ends.max_by_key(|(ended, _)| *ended)?;
    // Both are from the same clock.
    let is_last = changed.duration_since(ended).abs() < SignedDuration::from_secs(5);
    let extra = RunExtra::of(run);
    is_last.then(|| RunExtra {
        said: safe::line(&extra.said),
        ..extra
    })
}

/// So many of its last runs an automation knows.
const KNOWN_RUNS: usize = 20;

/// The automation that has made this session for one of its runs, if it's still there.
fn starter<'a>(host: &'a Host, session: &Entry) -> Option<&'a AutomationEntry> {
    host.automation(session.automation.as_ref()?)
}

/// What that one is called. Somebody may have given the session another name.
pub fn name(host: &Host, session: &Entry) -> String {
    let name = starter(host, session).map(|entry| safe::title(&entry.definition.title));
    name.unwrap_or_else(|| session.title.clone())
}

/// What has come of the run that this session was made for, in one line. `None` as long as it isn't over, once
/// the user has gone on there, and if neither the session nor its automation says it.
pub fn result(host: &Host, session: &Entry) -> Option<String> {
    let automation = session.automation.as_ref().filter(|_| session.only_run)?;
    // Older hosts don't say it in the session. And if the model couldn't be reached, only this knows whether it's
    // over.
    let from_automation = || {
        let known = host.automation(automation).map(|entry| &entry.runs);
        let mut runs = known.into_iter().flatten().chain(&host.last_runs);
        let run = runs.find(|run| run.primary_session.as_ref() == Some(&session.key.session))?;
        RunResult::of(run)
    };
    let RunResult { how, said } = session.result.clone().or_else(from_automation)?;
    let said = safe::line(&said);
    Some(match how {
        RunEnd::Completed if said.is_empty() => "Done.".into(),
        RunEnd::Completed => said,
        RunEnd::Cancelled => "It was stopped.".into(),
        RunEnd::AtLimit => "It has stopped at its limit.".into(),
        RunEnd::Failed => words::sentence(&self::said(&said)),
    })
}

/// The same for the last one of several runs that's over.
pub fn last_result(host: &Host, runs: &Runs) -> Option<String> {
    let last = runs.all.iter().take(KNOWN_RUNS);
    let mut last = last.filter_map(|key| host.sessions.get(&key.session));
    last.find_map(|session| result(host, session))
}

/// The same where only this says which run it is. If there's no result, it's when that was.
pub fn result_or_time(host: &Host, session: &Entry, now: &Zoned) -> String {
    let time = || words::at_the_start(&when::moment(session.started, now));
    result(host, session).unwrap_or_else(time)
}

fn is_running(run: &AutomationRunSummary) -> bool {
    matches!(run.lifecycle, AutomationRunLifecycle::Running(_))
}

/// Whether the agent works in this session because of an automation.
pub fn works_in(host: &Host, session: &str) -> bool {
    runs_in(host, session).any(is_running)
}

/// Whether what the agent does there right now is for an automation. It doesn't wait for anything.
pub fn is_at_work_in(host: &Host, session: &str) -> bool {
    let is_at_work =
        |run: &AutomationRunSummary| is_running(run) && RunExtra::of(run).waits.is_none();
    runs_in(host, session).any(is_at_work)
}

/// Whether nothing goes on in a session that would end in the archive.
pub fn is_at_rest(host: &Host, session: &Entry) -> bool {
    !session.is_busy() && !session.has_running && !works_in(host, &session.key.session)
}

/// The one whose runs all go by the same choice as this session.
fn chooser<'a>(host: &'a Host, session: &str) -> Option<&'a AutomationEntry> {
    let is_for_runs = host.said_in(session).for_all_runs;
    let session = host.sessions.get(session).filter(|_| is_for_runs)?;
    starter(host, session)
}

/// What the user has to say in a session to have everything allowed there, or not. If it's like that in all of
/// them, that's nothing, so the switch for all goes on counting there.
///
/// `for_all_runs` if they've read that it's for all runs of an automation. Without a word about these, something else
/// may count there, too. So a no always has to be said, and a yes if there's a no.
pub fn own_choice(host: &Host, session: &str, is_on: bool, for_all_runs: bool) -> Said {
    let starter = || starter(host, host.sessions.get(session)?);
    let is_no = || starter().is_some_and(|it| EntryExtra::of(it).allows_all == Some(false));
    let must_say = for_all_runs && (!is_on || is_no());
    Said {
        allows_all: (must_say || is_on != host.allows_all()).then_some(is_on),
        for_all_runs,
    }
}

/// The name of the automation that this prompt is for.
pub fn sender(message: &Message, host: &Host) -> String {
    let extra: MessageExtra = from_meta(message.meta.as_ref()).unwrap_or_default();
    // It may be from another agent that works for the automation.
    let work = extra.work.map(|work| work.to_string());
    let is_its = |run: &AutomationRunSummary| Some(RunExtra::of(run).turn) == work;
    let mut all = host.automations.iter().flat_map(|it| &it.entries);
    let entry = all.find(|entry| entry.runs.iter().any(is_its));
    let name = entry.map_or(&extra.sender, |entry| &entry.definition.title);
    match safe::title(name) {
        name if name.trim().is_empty() => "An automation".into(),
        name => name,
    }
}

/// Everything that the page says about one.
#[derive(Clone, Debug, PartialEq)]
pub struct About {
    pub name: String,
    pub when: String,
    pub state: State,
    /// What the user should know at a glance.
    pub note: Option<&'static str>,
    /// What it's doing, or why it does nothing. The state is the one that it's about.
    pub now: Option<(State, String)>,
    /// Only if nothing asks the user in its runs, and not just because that's so in all sessions.
    pub allowed: Option<Allowed>,
    pub place: Place,
    /// The command that looks first.
    pub look: Option<String>,
    pub looked: Option<String>,
    pub last: Option<Last>,
    pub left_out: Option<String>,
    /// Also its model, if it has one of its own. It can be empty.
    pub costs: String,
    pub is_on: bool,
    /// Whether the user can let it go on. What's only for once can't if its run is at work, or if its time
    /// is over.
    pub can_go_on: bool,
    /// What the user has to do before anything comes of it again.
    pub way_out: Option<WayOut>,
    /// Where its agent is at work, or what it waits for.
    pub at_work: Option<SessionKey>,
    /// Whether it's still there after it has run.
    pub repeats: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WayOut {
    /// It has stopped by itself.
    GoOn,
    /// It has stopped because this session is archived. Once that isn't so any more, its host lets it go on.
    Unarchive(SessionKey),
    /// It has used up its limit.
    RaiseLimit,
    /// It shares the one of another automation, and that's used up.
    GiveLimit,
    /// The session where it went on was deleted. Each run can get a new one instead.
    NewSessions {
        /// That one was a chat, so the others don't need a folder either.
        is_chat: bool,
        /// Where that one has worked. If nobody knows it, the user has to choose a folder.
        folder: Option<Folder>,
        /// That's probably close to this one. See [`About::in_another_folder`].
        near: Option<Folder>,
        /// There's only one run.
        once: bool,
    },
}

/// The user has allowed everything where it runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Allowed {
    /// Says so, and where that is.
    pub text: String,
    /// The automation or the session about which they've said that.
    pub channel: Uri,
    /// What they have to say about it if they want to be asked again.
    pub off: Said,
}

/// How the host begins if a session is archived in which an automation should go on.
const ARCHIVED: &str = "Its session is archived.";

/// The same if somebody wants something in a folder that isn't there.
pub const NO_FOLDER: &str = "There's no folder ";

/// Of a name in a sentence about something else, in characters.
const LONGEST_NAME: usize = 48;

const USED_UP: &str = "It has used up what it may use in a day.";

/// Where its runs go, as a sentence. It's empty if there's nothing to say about that.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    pub start: String,
    /// If it's always the same session, this one and its title come next.
    pub session: Option<(SessionKey, String)>,
    /// What comes after a comma, if there's more to say.
    pub end: Option<&'static str>,
}

/// What has come of the last run.
#[derive(Clone, Debug, PartialEq)]
pub struct Last {
    pub text: String,
    /// Where the user can read more about it.
    pub session: Option<SessionKey>,
}

fn time(text: Option<&str>) -> Option<Timestamp> {
    text?.parse().ok()
}

fn created(run: &AutomationRunSummary) -> Option<Timestamp> {
    time(Some(match &run.lifecycle {
        AutomationRunLifecycle::Pending(it) => &it.created_at,
        AutomationRunLifecycle::Running(it) => &it.created_at,
        AutomationRunLifecycle::Completed(it) => &it.created_at,
        AutomationRunLifecycle::Failed(it) => &it.created_at,
        AutomationRunLifecycle::Cancelled(it) => &it.created_at,
    }))
}

/// `9:04`, or `Monday at 7:04` if that wasn't today.
fn since(at: Option<Timestamp>, now: &Zoned) -> String {
    let Some(at) = at else { return String::new() };
    let there = at.to_zoned(now.time_zone().clone());
    match there.date() == now.date() {
        true => there.strftime("%-H:%M").to_string(),
        false => when::moment(at, now),
    }
}

/// The session where it goes on, if that's in the archive. What only comes once brings it back from there.
fn archived(about: &DefinitionExtra, host: &Host) -> Option<SessionKey> {
    let session = about.session.as_ref().filter(|_| !about.once)?;
    let session = host.sessions.get(session)?;
    session.is_archived.then(|| session.key.clone())
}

/// The state of one that's at work, its note, and what it says about that.
type Doing = (State, Option<&'static str>, Option<(State, String)>);

fn needs_you(text: String) -> Doing {
    (State::Asks, Some("needs you"), Some((State::Asks, text)))
}

/// `state` is only for the text.
fn works(state: State, text: &str) -> Doing {
    (State::Works, None, Some((state, text.to_owned())))
}

fn stopped(text: String) -> Doing {
    (State::Failed, Some("stopped"), Some((State::Failed, text)))
}

/// Its session was deleted, and this is how it can go on.
fn describe_lost(is_chat: bool, folder: Option<&Folder>, once: bool) -> String {
    if is_chat {
        let how = match once {
            true => "It can still run in a new chat",
            false => "It can go on in new chats",
        };
        return format!("{DELETED} {how}.");
    }
    let how = match once {
        true => "It can still run in a new session",
        false => "It can go on in new sessions",
    };
    let place = match folder {
        Some(folder) => format!(" in the folder {}", safe::line(folder.name())),
        None => ", in a folder that you choose".into(),
    };
    format!("{DELETED} {how}{place}.")
}

/// What a host says, with the quotation marks of the window. What a command has printed is at the end, and
/// stays as it is.
pub fn said(text: &str) -> String {
    let end = text.find("exit code").unwrap_or(text.len());
    let (own, printed) = text.split_at(end);
    words::curly(own) + printed
}

impl About {
    /// `now` is in the time zone of whoever reads this.
    pub fn new(entry: &AutomationEntry, host: &Host, now: &Zoned) -> Self {
        let definition = &entry.definition;
        let (about, extra) = (DefinitionExtra::of(definition), EntryExtra::of(entry));
        let next = time(entry.next_run_at.as_deref());
        let has_ended = |run: &&AutomationRunSummary| {
            use AutomationRunLifecycle::{Pending, Running};
            !matches!(run.lifecycle, Pending(_) | Running(_))
        };
        let last = entry.runs.iter().find(has_ended);
        let session = |run: &AutomationRunSummary| {
            let session = run.primary_session.as_ref()?;
            host.sessions.get(session)
        };
        // In a session that's always the same, it could be about something else.
        let news = last.filter(|_| about.session.is_none()).and_then(session);
        let news = news.map_or(State::Quiet, |session| match session.state {
            State::New => State::New,
            State::Failed if !session.is_read => State::Failed,
            _ => State::Quiet,
        });

        let (mut at_work, mut can_go_on) = (None, !definition.enabled);
        let mut way_out = None;
        let is_lost =
            |it: &Standing| extra.lost_session.is_some() && !matches!(it, Standing::Works(_));
        let (state, note, doing) = match standing(entry) {
            // Whatever else there is about it, it can only fail before it has another place.
            it if is_lost(&it) => {
                can_go_on = false;
                let lost = extra.lost_session.clone().unwrap_or_default();
                let (is_chat, once) = (lost.is_chat, about.once);
                let folder = lost.folder.filter(|_| !is_chat);
                let folder = folder.and_then(|uri| host.paths.folder(&uri));
                let text = describe_lost(is_chat, folder.as_ref(), once);
                way_out = Some(WayOut::NewSessions {
                    is_chat,
                    folder,
                    near: None,
                    once,
                });
                match it {
                    Standing::Paused => (news, Some("paused"), Some((State::Quiet, text))),
                    Standing::Stopped(why) if !why.starts_with(DELETED) => {
                        let why = words::sentence(&said(&safe::line(&why)));
                        stopped(format!("{why} {text}"))
                    }
                    _ => stopped(text),
                }
            }
            Standing::Stopped(problem) => {
                let session = about.session.as_ref();
                let archived = session.filter(|_| problem.starts_with(ARCHIVED));
                can_go_on &= archived.is_none();
                way_out = match archived {
                    Some(session) => Some(WayOut::Unarchive(host.key(session))),
                    None => can_go_on.then_some(WayOut::GoOn),
                };
                stopped(words::sentence(&said(&safe::line(&problem))))
            }
            Standing::Works(run) => {
                can_go_on &= repeats(definition) && extra.lost_session.is_none();
                let waits = RunExtra::of(run).waits;
                // Before it begins, only the automation knows where that will be.
                let place = about.session.as_ref().filter(|_| waits.is_some());
                let place = place.and_then(|session| host.sessions.get(session));
                let session = session(run).or(place);
                at_work = session.map(|session| session.key.clone());
                let what = session.map(|session| session.state);
                let doing = match (waits, what) {
                    (Some(Waits::Turn), Some(State::Asks)) => needs_you(
                        "It comes next in its session, but there, the agent waits for your answer."
                            .into(),
                    ),
                    (Some(Waits::Trouble), Some(State::Failed)) => works(
                        State::Asks,
                        "It can't reach the model at the moment. It tries again by itself.",
                    ),
                    (Some(Waits::Trouble), _) => works(State::Asks, Waits::Trouble.words()),
                    (Some(waits @ (Waits::Turn | Waits::Command)), _) => {
                        works(State::Works, waits.words())
                    }
                    (None, Some(State::Asks)) => {
                        let since = since(session.map(|session| session.changed), now);
                        let comes_again = definition.enabled && repeats(definition);
                        let until = comes_again
                            .then_some(" Until you've answered, it doesn't start again.");
                        needs_you(format!(
                            "It has been waiting for your answer since {since}.{}",
                            until.unwrap_or_default()
                        ))
                    }
                    (None, Some(_)) => {
                        let since = since(created(run), now);
                        works(State::Works, &format!("It has been at work since {since}."))
                    }
                    (None, None) => works(State::Works, "It's about to start."),
                };
                // Whoever has paused it in the meantime sees that, too.
                let (state, note, text) = doing;
                let note = match note {
                    _ if !can_go_on => note,
                    Some(_) => Some("needs you, paused"),
                    None => Some("paused"),
                };
                (state, note, text)
            }
            Standing::AtLimit(of) => {
                way_out = Some(match of {
                    Some(_) => WayOut::GiveLimit,
                    None => WayOut::RaiseLimit,
                });
                let text = match of {
                    Some(name) => format!(
                        "It shares the limit of “{}”, and that's used up for today. With a limit of its \
                         own, it goes on.",
                        safe::title(&name)
                    ),
                    None => format!("{USED_UP} With a higher limit, it goes on."),
                };
                (news, None, Some((State::Asks, text)))
            }
            Standing::Waits => (news, None, None),
            Standing::Paused if is_over(entry, now.timestamp()) => {
                can_go_on = false;
                (news, Some("paused"), Some((State::Quiet, IS_OVER.into())))
            }
            Standing::Paused if let Some(session) = archived(&about, host) => {
                can_go_on = false;
                way_out = Some(WayOut::Unarchive(session));
                let text = format!("{ARCHIVED} It can only go on once that's out of the archive.");
                (news, Some("paused"), Some((State::Quiet, text)))
            }
            Standing::Paused => (news, Some("paused"), None),
        };

        let looked = time(extra.looked_at.as_deref()).filter(|_| about.look.is_some());
        let has_found = |at: Timestamp| {
            let mut runs = entry.runs.iter().filter_map(created);
            runs.any(|created| created >= at)
        };
        let looked = looked.filter(|at| !has_found(*at));
        let model = definition.session.model.as_ref();
        let model = model.map(|model| host::describe(model, host));
        let in_dollars = pays_in_dollars(entry, host);
        let costs = costs(&extra, about.limit, repeats(definition), in_dollars);
        let costs = model.into_iter().chain(costs).collect::<Vec<_>>();
        let next = next.filter(|_| state != State::Asks && !is_single(definition));
        let next = next.map(|it| when::moment(it, now));
        let is_lost = matches!(way_out, Some(WayOut::NewSessions { .. }));
        Self {
            name: safe::title(&definition.title),
            when: describe_when(definition, only_time(entry), now),
            state,
            note,
            allowed: Allowed::of(entry, host),
            place: match is_lost {
                true => Place::nowhere(&about),
                false => Place::new(definition, &about, host, next),
            },
            looked: looked.map(|at| format!("Looked {}: nothing new.", when::moment(at, now))),
            look: about.look.map(|look| safe::command(&look).into_owned()),
            last: last.and_then(|run| {
                let problem = doing.as_ref().map(|(_, text)| text.as_str());
                Last::new(run, problem.unwrap_or_default(), host, now)
            }),
            now: doing,
            left_out: extra.left_out.as_ref().map(describe_left_out),
            costs: costs.join(" · "),
            is_on: definition.enabled && !is_lost,
            can_go_on,
            way_out,
            at_work,
            repeats: repeats(definition),
        }
    }

    /// What there's to say about it once it has gone by itself, or because somebody else has removed it.
    pub fn farewell(&self, automation: &str, host: &Host) -> &'static str {
        let mut runs = host.last_runs.iter();
        match !self.repeats && runs.any(|run| run.automation == automation) {
            true => "It's done.",
            false => "It isn't there any more.",
        }
    }

    /// What's still true about it then.
    pub fn gone(mut self) -> Self {
        let next = self.place.start.strip_prefix("Next: ");
        if let Some((_, place)) = next.and_then(|next| next.split_once(", in ")) {
            self.place.start = format!("In {place}");
        }
        Self {
            state: State::Quiet,
            note: None,
            is_on: true,
            ..self
        }
    }
}

impl About {
    /// The same after its host has refused the folder of the session that it has lost, for example because that's gone,
    /// too.
    pub fn in_another_folder(mut self) -> Self {
        if let Some(WayOut::NewSessions {
            folder, near, once, ..
        }) = &mut self.way_out
        {
            let [before, after] = [folder.as_ref(), None].map(|it| describe_lost(false, it, *once));
            self.now = self
                .now
                .map(|(state, text)| (state, text.replace(&before, &after)));
            *near = folder.take();
        }
        self
    }
}

impl Allowed {
    /// What's only so because the user has said it about all sessions is something for the settings.
    fn of(entry: &AutomationEntry, host: &Host) -> Option<Self> {
        let said = |session: &str| {
            host.sessions.get(session)?;
            let said = host.said_in(session);
            Some(SessionExtra {
                allows_all: said.allows_all,
                for_all_runs: said.for_all_runs,
                ..SessionExtra::default()
            })
        };
        Some(match automations::allowed(entry, said)? {
            Where::InRuns if repeats(&entry.definition) => Self::in_runs(entry, "in its runs"),
            Where::InRuns => Self::in_runs(entry, "in its run"),
            Where::FromNextRun => Self::in_runs(entry, "from the next run on"),
            Where::InThisRun(session) => {
                Self::in_session(session, "in the run that's at work", host)
            }
            Where::InSession(session) => match chooser(host, &session) {
                // An agent that works for another one has set it up there, or the user has.
                Some(other) => {
                    let name = safe::title(&other.definition.title);
                    let name = safe::short(&name, LONGEST_NAME);
                    let place = format!("in the runs of “{name}”, where it goes on");
                    Self::in_runs(other, &place)
                }
                None => Self::in_session(session, "in the session where it goes on", host),
            },
        })
    }

    /// Only about this one.
    fn in_session(session: Uri, place: &str, host: &Host) -> Self {
        Self {
            text: Self::describe(place),
            off: own_choice(host, &session, false, false),
            channel: session,
        }
    }

    fn describe(place: &str) -> String {
        format!("Allow all: nothing asks you {place}.")
    }

    fn in_runs(entry: &AutomationEntry, place: &str) -> Self {
        Self {
            text: Self::describe(place),
            channel: entry.resource.clone(),
            off: Said {
                allows_all: Some(false),
                for_all_runs: true,
            },
        }
    }
}

impl Place {
    /// Its session was deleted, and it says that already. So there's only left what it waits for.
    fn nowhere(about: &DefinitionExtra) -> Self {
        let look = about.look.as_ref();
        let start = look.map(|_| "Only if this prints something new:".to_owned());
        Self {
            start: start.unwrap_or_default(),
            ..Self::default()
        }
    }

    fn new(
        definition: &AutomationDefinition,
        about: &DefinitionExtra,
        host: &Host,
        next: Option<String>,
    ) -> Self {
        let start = next.map_or("In ".into(), |next| format!("Next: {next}, in "));
        let has_look = about.look.is_some();
        let end = has_look.then_some("but only if this prints something new:");
        let Some(session) = &about.session else {
            let uri = definition
                .session
                .working_directories
                .iter()
                .flatten()
                .next();
            let mut sessions = host.sessions.iter();
            let chat = uri.and_then(|uri| sessions.find(|it| it.chat_folder.as_ref() == Some(uri)));
            let folder = uri.and_then(|uri| host.paths.folder(uri));
            let folder = match (chat, folder) {
                (Some(chat), _) => format!("the folder of “{}”", safe::line(&chat.title)),
                (None, Some(folder)) => format!("the folder {}", safe::line(folder.name())),
                (None, None) if repeats(definition) => "a new chat each time".into(),
                (None, None) => "a new chat".into(),
            };
            return Self {
                start: format!("{start}{folder}"),
                session: None,
                end,
            };
        };
        match host.sessions.get(session) {
            Some(entry) => Self {
                start: format!("{start}the session "),
                session: Some((entry.key.clone(), safe::line(&entry.title))),
                end,
            },
            None => Self {
                start: format!("{start}a session that isn't there any more"),
                session: None,
                end,
            },
        }
    }
}

impl Last {
    /// `known` is what the page says already about why it doesn't go on.
    fn new(run: &AutomationRunSummary, known: &str, host: &Host, now: &Zoned) -> Option<Self> {
        let extra = RunExtra::of(run);
        let at = created(run)?;
        let what = match &run.lifecycle {
            AutomationRunLifecycle::Completed(_) if extra.is_quiet => "nothing to report".into(),
            AutomationRunLifecycle::Completed(_) if extra.said.is_empty() => "done".into(),
            AutomationRunLifecycle::Completed(_) => format!("“{}”", safe::line(&extra.said)),
            AutomationRunLifecycle::Cancelled(_) => "it was stopped".into(),
            AutomationRunLifecycle::Failed(it) if it.error.error_type == "limit" => {
                match known.contains(USED_UP) {
                    true => String::new(),
                    false => "it has stopped at its limit".into(),
                }
            }
            AutomationRunLifecycle::Failed(it) => {
                let problem = words::sentence(&said(&safe::line(&it.error.message)));
                match known.contains(&problem) {
                    true => String::new(),
                    false => format!("it has failed. {problem}"),
                }
            }
            _ => return None,
        };
        let due = match &run.origin {
            AutomationRunOrigin::Trigger(it) if it.catch_up == Some(true) => {
                time(it.scheduled_for.as_deref())
            }
            _ => None,
        };
        let late = due.map(|due| {
            let zone = now.time_zone();
            let (due_there, at) = (due.to_zoned(zone.clone()), at.to_zoned(zone.clone()));
            let due = match due_there.date() == at.date() {
                true => due_there.strftime("%-H:%M").to_string(),
                false => when::moment(due, now),
            };
            format!(" instead of {due}")
        });
        let session = run.primary_session.as_ref();
        let session = session.and_then(|session| host.sessions.get(session));
        let at = when::moment(at, now) + &late.unwrap_or_default();
        Some(Self {
            text: match what.is_empty() {
                true => format!("The last run was {at}."),
                false => format!("{}: {what}", words::at_the_start(&at)),
            },
            session: session.map(|session| session.key.clone()),
        })
    }
}

/// What has to change so that each of its runs gets a new session in this folder, and so that it goes on.
///
/// If the user has paused it, or if its only time is over and it hasn't begun with anything then, it just gets that
/// place. What it does next is something for them.
///
/// Without a folder, each of them is a chat.
pub fn go_on_in(
    entry: &AutomationEntry,
    folder: Option<Uri>,
    now: Timestamp,
) -> AutomationDefinitionPatch {
    let mut new = entry.definition.clone();
    set_folder(&mut new, folder);
    let is_due = |run: &AutomationRunSummary| matches!(run.origin, AutomationRunOrigin::Trigger(_));
    let has_stopped = EntryExtra::of(entry).problem.is_some();
    new.enabled |= match repeats(&entry.definition) {
        true => has_stopped,
        // Its only run has switched it off, and that one can go on.
        false => entry.runs.iter().any(is_due) || has_stopped && !is_over(entry, now),
    };
    difference(&entry.definition, new)
}

/// What the user should know before they delete these sessions, if automations go on in there.
pub fn lost_with(sessions: &[(&Host, &str)], now: Timestamp) -> Option<String> {
    /// If there are more, two of them are enough to know what it's about.
    const MOST: usize = 3;
    let entries = sessions.iter().filter_map(|(host, session)| {
        let known = host.automations.as_ref()?;
        Some(going_on_in(&known.entries, session, now))
    });
    let names = entries.flatten().map(|entry| {
        let name = safe::title(&entry.definition.title);
        format!("“{}”", safe::short(&name, LONGEST_NAME))
    });
    let names: Vec<String> = names.collect();
    let (there, in_all) = match sessions {
        [_] => ("in this session", "in this session"),
        _ => ("in one of them", "in them"),
    };
    let all = match &names[..] {
        [] => return None,
        [only] => {
            return Some(format!(
                "The automation {only} goes on {there}, so it stops until it gets another place."
            ));
        }
        [first @ .., last] if names.len() <= MOST => format!("{} and {last}", first.join(", ")),
        [one, two, others @ ..] => format!("{one}, {two} and {} more", others.len()),
    };
    Some(format!(
        "The automations {all} go on {in_all}, so they stop until they get another place."
    ))
}

fn describe_left_out(left_out: &LeftOut) -> String {
    let times = match left_out.count {
        1 => "once more".into(),
        count => format!("{count} more times"),
    };
    let why = match left_out.why {
        LeaveReason::Running => "while it was still at work",
        LeaveReason::Limit => "after it had reached its limit",
        LeaveReason::Late => "while it couldn't run",
    };
    format!("It was due {times} {why}. That was left out.")
}

/// Whether its next run has a model of a company that sends the user a bill, and not one of GitHub Copilot.
pub fn pays_in_dollars(entry: &AutomationEntry, host: &Host) -> bool {
    match &entry.definition.session.model {
        Some(model) => host.source_of(&model.id).is_some(),
        None => EntryExtra::of(entry).source.is_some(),
    }
}

/// What it has cost, and what it may cost. If it only runs once, a day's worth says nothing about that, unless
/// it has reached its limit. `in_dollars` counts as long as it hasn't cost anything.
fn costs(
    extra: &EntryExtra,
    limit: Option<u32>,
    repeats: bool,
    in_dollars: bool,
) -> Option<String> {
    let (day, month) = (extra.cost_of_day.as_ref(), extra.cost_of_month.as_ref());
    let payer = extra.paid_by.as_ref();
    if payer.is_none() && !repeats && !extra.has_used_up(limit) {
        return Some(format!("{} so far", month.or(day)?.words()));
    }
    let in_dollars = month.or(day).map_or(in_dollars, Cost::is_in_dollars);
    let today = match (day, limit.filter(|_| payer.is_none())) {
        (Some(today), Some(limit)) => today.words_of(limit),
        (Some(today), None) => today.words(),
        (None, Some(limit)) => Cost::nothing_of(limit, in_dollars),
        (None, None) if in_dollars => "$0".into(),
        (None, None) => Cost::credits(0).words(),
    };
    let month = month.filter(|month| Some(*month) != day);
    let month = month.map(|month| match month.words().rsplit_once(' ') {
        // The unit is there already.
        Some((number, _)) if month.in_dollars == 0 => format!(" · {number} in 30 days"),
        _ => format!(" · {} in 30 days", month.words()),
    });
    let end = match (payer, limit) {
        (Some(payer), _) => format!(", shares the limit of “{}”", safe::title(payer)),
        (None, Some(_)) => String::new(),
        (None, None) => ", without a limit".into(),
    };
    Some(format!("{today} today{}{end}", month.unwrap_or_default()))
}

/// A field of what the user can change about one here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Name,
    Prompt,
    When,
    Look,
    Limit,
}

/// What's wrong with one of them, for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mistake {
    pub field: Field,
    pub text: String,
}

/// What's in the fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Texts {
    pub name: String,
    pub prompt: String,
    /// Empty if it only runs when somebody wants that.
    pub when: String,
    /// The command that looks first, if there's one.
    pub look: String,
    /// In credits for each day. Empty if there's none.
    pub limit: String,
}

impl Texts {
    pub fn of(entry: &AutomationEntry, now: &Zoned) -> Self {
        let definition = &entry.definition;
        let extra = DefinitionExtra::of(definition);
        Self {
            name: definition.title.clone(),
            prompt: definition.message.text.clone(),
            when: describe_to_change(definition, only_time(entry), now),
            look: extra.look.unwrap_or_default(),
            limit: extra.limit.map_or(String::new(), |limit| limit.to_string()),
        }
    }

    /// Changes everything that isn't as it was `before`. Whatever the user hasn't touched stays as it is
    /// now, because somebody else may have changed it in the meantime.
    pub fn apply(
        &self,
        before: &Self,
        definition: &mut AutomationDefinition,
        now: &Zoned,
    ) -> Result<(), Vec<Mistake>> {
        let changed = |text: &String, before: &String| {
            let text = text.trim();
            (text != before.trim()).then(|| text.to_owned())
        };
        let mut mistakes = Vec::new();
        let mut wrong = |field, text| mistakes.push(Mistake { field, text });
        match changed(&self.name, &before.name) {
            Some(name) if name.is_empty() => {
                wrong(Field::Name, "An automation needs a name.".into());
            }
            Some(name) => definition.title = name,
            None => {}
        }
        match changed(&self.prompt, &before.prompt) {
            Some(prompt) if prompt.is_empty() => {
                let text = "What should the agent do? The prompt is empty.";
                wrong(Field::Prompt, text.into());
            }
            Some(prompt) => definition.message = message(&prompt),
            None => {}
        }
        let limit = changed(&self.limit, &before.limit);
        let details = Details {
            look: changed(&self.look, &before.look),
            limit: limit.map(|limit| match limit.is_empty() {
                true => "none".into(),
                false => limit,
            }),
            ..Details::default()
        };
        // The text for the command line also says how to do without one.
        if details.apply(definition, now).is_err() {
            let text = "That isn't a limit. It has to be a whole number, such as 200.";
            wrong(Field::Limit, text.into());
        }
        match changed(&self.when, &before.when) {
            Some(when) if when.is_empty() => {
                wrong(Field::When, format!("When should it start? {EXAMPLES}"));
            }
            Some(when) => {
                let details = Details {
                    when: Some(when),
                    ..Details::default()
                };
                if let Err(problem) = details.apply(definition, now) {
                    // Those for the command line are too long.
                    let problem = problem.replace(when::EXAMPLES, EXAMPLES);
                    // The same goes for the marks around a time.
                    wrong(Field::When, said(&problem.replace('`', "\"")));
                }
            }
            None => {}
        }
        match mistakes.is_empty() {
            true => Ok(()),
            false => Err(mistakes),
        }
    }

    /// What the user had changed about the one from `before`. Everything else is as it is in `now`, because
    /// somebody else may have changed that since then.
    pub fn over(self, before: &Self, now: &Self) -> Self {
        let field = |own: String, before: &str, now: &str| match own.trim() == before.trim() {
            true => now.to_owned(),
            false => own,
        };
        Self {
            name: field(self.name, &before.name, &now.name),
            prompt: field(self.prompt, &before.prompt, &now.prompt),
            when: field(self.when, &before.when, &now.when),
            look: field(self.look, &before.look, &now.look),
            limit: field(self.limit, &before.limit, &now.limit),
        }
    }

    /// Whether there's another command that looks first. Its host tries that before it saves anything.
    pub fn has_new_look(&self, before: &Self) -> bool {
        let look = self.look.trim();
        !look.is_empty() && look != before.look.trim()
    }

    /// What there's to say about the times in there while the user is still writing them. An error would
    /// come much too soon.
    pub fn hint(&self, before: &Self, entry: &AutomationEntry, now: &Zoned) -> String {
        let when = self.when.trim();
        let is_new = when != before.when.trim();
        let mut definition = entry.definition.clone();
        let next = match is_new {
            true => When::read(when, now).ok().and_then(|when| {
                set_when(&mut definition, &when, false);
                when.next(now.timestamp())
            }),
            false => {
                let only = only_time(entry).filter(|only| *only > now.timestamp());
                time(entry.next_run_at.as_deref()).or(only)
            }
        };
        // `Monday at 7:00` looks a lot like `every Monday at 7:00`.
        let start = match is_single(&definition) {
            true => "Only once",
            false => "Next",
        };
        // Whoever changes one that has stopped wants it to go on. And if the only run is at work, another
        // time is for another one.
        let is_for_another = is_new && !repeats(&entry.definition);
        let obstacle = match standing(entry) {
            Standing::Works(_) if is_for_another => None,
            _ if EntryExtra::of(entry).lost_session.is_some() => Some("its session was deleted"),
            Standing::Stopped(_) => None,
            _ => (!entry.definition.enabled).then_some("it's paused"),
        };
        let Some(next) = next.map(|next| when::moment(next, now)) else {
            return EXAMPLES.into();
        };
        match obstacle {
            None => format!("{start}: {next}."),
            Some(why) => format!("That would be {next}, but {why}."),
        }
    }
}

const EXAMPLES: &str = "For example: every Monday at 9:00, Friday at 17:00, in 20 minutes";

#[cfg(test)]
mod tests {
    use ahp_types::{notifications::PartialSessionSummary, state::AutomationState};
    use sepulkit_link::{
        automations::{AUTOMATIONS, define},
        extension::{select_model, to_meta},
    };
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        link::{Link, Update},
        sessions::Background,
    };

    const WORKS: u32 = 8;
    const ASKS: u32 = 24;
    const FAILED: u32 = 2;
    const NEW: u32 = 1;
    const READ: u32 = 1 | 32;

    fn now() -> Zoned {
        "2026-12-29T18:53:36+01:00[Europe/Berlin]".parse().unwrap()
    }

    /// Its sessions are called `1` and so on, and this is how they are.
    fn host(sessions: &[u32]) -> Host {
        let mut host = Host::new(HostId::here(), Link::to_nowhere());
        let sessions = sessions.iter().enumerate().map(|(index, status)| {
            let summary = json!({
                "resource": format!("ahp-session:/{}", index + 1),
                "title": format!("Session {}", index + 1),
                "status": status, "provider": "sepulkit",
                "createdAt": "2026-12-29T08:00:00Z", "modifiedAt": "2026-12-29T08:04:00Z",
            });
            serde_json::from_value(summary).unwrap()
        });
        host.take(Update::Sessions(sessions.collect()));
        host
    }

    fn run(lifecycle: &str, session: Option<u32>, own: &Value) -> Value {
        let session = session.map(|session| format!("ahp-session:/{session}"));
        json!({
            "resource": "ahp-automation-run:/1", "automation": "ahp-automation:/a",
            "origin": { "kind": "trigger", "triggerId": "time-1",
                        "scheduledFor": "2026-12-29T08:00:00.000Z" },
            "lifecycle": {
                "status": lifecycle,
                "createdAt": "2026-12-29T08:00:00.000Z", "startedAt": "2026-12-29T08:00:01.000Z",
                "completedAt": "2026-12-29T08:04:00.000Z",
                "error": { "errorType": "other", "message": "There's no such folder" },
            },
            "primarySession": session, "sessionCount": 1, "_meta": { "sepulkit": own },
        })
    }

    /// An automation that's due at these times, as the host shows it.
    fn entry(when: &str, runs: &[Value], own: &Value) -> AutomationEntry {
        let mut definition = define("New issues", "Look at them");
        let details = Details {
            when: Some(when.into()),
            ..Details::default()
        };
        details.apply(&mut definition, &now()).unwrap();
        let when = When::read(when, &now()).unwrap();
        let folder = match cfg!(windows) {
            true => "file:///C:/work/website",
            false => "file:///work/website",
        };
        definition.session.working_directories = Some(vec![folder.into()]);
        let next = when.next(now().timestamp()).map(|it| it.to_string());
        serde_json::from_value(json!({
            "resource": "ahp-automation:/a", "definition": definition, "nextRunAt": next,
            "runs": runs, "operations": [], "createdAt": "2026-12-01T08:00:00Z",
            "modifiedAt": "2026-12-01T08:00:00Z", "_meta": { "sepulkit": own },
        }))
        .unwrap()
    }

    fn credits(count: f64) -> Value {
        json!({ "nanos": (count * 1e9) as u64, "unit": "copilot_ai_credit" })
    }

    #[test]
    fn a_calm_one_says_what_comes_next_and_what_was_last() {
        let said = json!({ "turn": "", "said": "Three new issues, and one of them is urgent." });
        let own = json!({ "costOfDay": credits(6.0), "costOfMonth": credits(94.2) });
        let mut entry = entry(
            "every weekday at 9",
            &[run("completed", Some(1), &said)],
            &own,
        );
        let about = About::new(&entry, &host(&[NEW]), &now());
        assert_eq!(about.name, "New issues");
        assert_eq!(about.when, "every weekday at 9:00");
        assert_eq!((about.state, about.note), (State::New, None));
        let next = "Next: tomorrow at 9:00, in the folder website";
        assert_eq!((about.place.start.as_str(), about.place.end), (next, None));
        let last = about.last.unwrap();
        let expected = "Today at 9:00: “Three new issues, and one of them is urgent.”";
        assert_eq!(last.text, expected);
        assert_eq!(last.session.unwrap().session, "ahp-session:/1");
        assert_eq!(about.costs, "6 of 200 credits today · 94 in 30 days");
        assert_eq!(
            (about.now, about.looked, about.left_out),
            (None, None, None)
        );

        // Once somebody has read it, there's no sign any more.
        let about = About::new(&entry, &host(&[READ]), &now());
        assert_eq!(about.state, State::Quiet);
        entry.definition.enabled = false;
        entry.next_run_at = None;
        let about = About::new(&entry, &host(&[]), &now());
        assert_eq!((about.note, about.is_on), (Some("paused"), false));
        assert_eq!(about.place.start, "In the folder website");
        assert_eq!(about.last.unwrap().session, None, "it was deleted");
    }

    #[test]
    fn a_late_run_says_when_it_was_due() {
        let mut late = run(
            "completed",
            Some(1),
            &json!({ "turn": "", "isQuiet": true }),
        );
        late["origin"]["catchUp"] = true.into();
        let texts = ["2026-12-29T06:30:00Z", "2026-12-28T08:00:00Z"].map(|due| {
            late["origin"]["scheduledFor"] = due.into();
            let entry = entry("every day at 9:00", &[late.clone()], &json!({}));
            About::new(&entry, &host(&[READ]), &now())
                .last
                .unwrap()
                .text
        });
        assert_eq!(
            texts,
            [
                "Today at 9:00 instead of 7:30: nothing to report",
                "Today at 9:00 instead of yesterday at 9:00: nothing to report",
            ]
        );
    }

    #[test]
    fn whoever_has_to_do_something_sees_what_and_why() {
        let running = [run("running", Some(1), &json!({ "turn": "" }))];
        let about = |status: u32, own: Value, is_on: bool| {
            let mut entry = entry("every Monday at 7:00", &running, &own);
            entry.definition.enabled = is_on;
            About::new(&entry, &host(&[status]), &now())
        };
        let left_out = json!({ "leftOut": {
            "count": 2, "last": "2026-12-28T06:00:00Z", "why": "running",
        } });
        let asks = about(ASKS, left_out, true);
        assert_eq!((asks.state, asks.note), (State::Asks, Some("needs you")));
        let expected = "It has been waiting for your answer since 9:04. Until you've answered, it \
                        doesn't start again.";
        assert_eq!(asks.now.unwrap().1, expected);
        assert_eq!(asks.place.start, "In the folder website");
        let expected = "It was due 2 more times while it was still at work. That was left out.";
        assert_eq!(asks.left_out.unwrap(), expected);
        assert_eq!(asks.at_work.unwrap().session, "ahp-session:/1");

        let works = about(WORKS, json!({}), true);
        assert_eq!((works.state, works.note), (State::Works, None));
        assert_eq!(works.now.unwrap().1, "It has been at work since 9:00.");
        assert!(!works.can_go_on, "it's on");
        // An answer isn't enough for one that somebody has paused.
        let asks = about(ASKS, json!({}), false);
        assert_eq!(asks.note, Some("needs you, paused"));
        let expected = "It has been waiting for your answer since 9:04.";
        assert_eq!(asks.now.unwrap().1, expected);
        assert_eq!(about(WORKS, json!({}), false).note, Some("paused"));

        let failed = [run("failed", Some(1), &json!({ "turn": "" }))];
        let about = |why: &str| {
            let stopped = entry("every day at 3:00", &failed, &json!({ "problem": why }));
            About::new(&stopped, &host(&[FAILED]), &now())
        };
        let stopped = about("The device that had set it up may not do that any more");
        assert_eq!(
            (stopped.state, stopped.note),
            (State::Failed, Some("stopped"))
        );
        let (state, why) = stopped.now.unwrap();
        assert_eq!(state, State::Failed);
        assert_eq!(
            why,
            "The device that had set it up may not do that any more."
        );
        let last = "Today at 9:00: it has failed. There's no such folder.";
        assert_eq!(stopped.last.unwrap().text, last);
        // It only says the same thing once.
        let when = "The last run was today at 9:00.";
        let stopped =
            about("It has failed 3 times in a row. The last time: There's no such folder.");
        assert_eq!(stopped.last.unwrap().text, when);
        let (_, why) = about("There's no model called \"gpt\"").now.unwrap();
        assert_eq!(why, "There's no model called “gpt”.");

        let own = json!({ "isAtLimit": true, "costOfDay": credits(200.0),
                          "costOfMonth": credits(200.0) });
        let mut halted = run("failed", Some(1), &json!({ "turn": "" }));
        halted["lifecycle"]["error"]["errorType"] = "limit".into();
        let halted = [halted];
        let full = entry("every hour", &halted, &own);
        let full = About::new(&full, &host(&[FAILED]), &now());
        assert!(
            full.now
                .unwrap()
                .1
                .ends_with("With a higher limit, it goes on.")
        );
        assert_eq!(full.last.unwrap().text, when);
        let the_day_after = entry("every hour", &halted, &json!({}));
        let the_day_after = About::new(&the_day_after, &host(&[FAILED]), &now());
        assert_eq!(
            the_day_after.last.unwrap().text,
            "Today at 9:00: it has stopped at its limit"
        );
    }

    /// `limit` is for one that repeats, and `payer` is the automation whose limit it shares.
    #[test]
    fn what_it_costs_always_has_the_same_form() {
        let costs = |day: Option<f64>, month: Option<f64>, limit: Option<u32>, payer: Value| {
            let own = json!({
                "costOfDay": day.map(credits), "costOfMonth": month.map(credits), "paidBy": payer,
            });
            let mut entry = entry("every hour", &[], &own);
            let extra = DefinitionExtra {
                limit,
                ..DefinitionExtra::of(&entry.definition)
            };
            extra.put_into(&mut entry.definition);
            About::new(&entry, &host(&[]), &now()).costs
        };
        let (none, limit) = (Value::Null, Some(1_200));
        for (day, month, limit, payer, expected) in [
            (None, None, limit, &none, "0 of 1,200 credits today"),
            (
                Some(6.0),
                Some(6.0),
                limit,
                &none,
                "6 of 1,200 credits today",
            ),
            (
                None,
                Some(94.2),
                limit,
                &none,
                "0 of 1,200 credits today · 94 in 30 days",
            ),
            (Some(1.02), None, Some(1), &none, "1.02 of 1 credit today"),
            (
                Some(6.0),
                Some(94.2),
                None,
                &none,
                "6 credits today · 94 in 30 days, without a limit",
            ),
            (
                Some(6.0),
                Some(6.0),
                limit,
                &json!("Nightly"),
                "6 credits today, shares the limit of “Nightly”",
            ),
        ] {
            assert_eq!(costs(day, month, limit, payer.clone()), expected);
        }
    }

    /// From the first day on, and not only once there's a bill.
    #[test]
    fn what_a_company_gets_is_in_dollars() {
        let about = json!({
            "instance": "018f0000-0000-7000-8000-000000000000", "version": "1", "process": 1,
            "signIn": { "state": "unknown" }, "trustedFolders": [],
            "sources": [{ "id": "one", "name": "One" }],
        });
        let mut host = host(&[]);
        host.take(Update::About(serde_json::from_value(about).unwrap()));
        let dollars = |cents: u64| {
            let nanos = cents * 1_000_000_000;
            json!({ "nanos": nanos, "inDollars": nanos, "unit": "copilot_ai_credit" })
        };
        for (model, own, expected) in [
            (Some("one/opus"), json!({}), "$0 of $2.00 today"),
            (None, json!({ "source": "one" }), "$0 of $2.00 today"),
            (
                Some("opus"),
                json!({ "source": "one" }),
                "0 of 200 credits today",
            ),
            (
                Some("one/opus"),
                json!({ "costOfDay": dollars(6), "costOfMonth": dollars(94) }),
                "$0.06 of $2.00 today · $0.94 in 30 days",
            ),
            // It has just got another model.
            (
                Some("one/opus"),
                json!({ "costOfMonth": credits(94.0) }),
                "0 of 200 credits today · 94 in 30 days",
            ),
        ] {
            let mut entry = entry("every hour", &[], &own);
            entry.definition.session.model = model.map(|id| select_model(id, None));
            // In front of that, there's the model if it has one of its own.
            let costs = About::new(&entry, &host, &now()).costs;
            assert!(costs.ends_with(expected), "{costs}");
        }
    }

    #[test]
    fn one_that_looks_first_says_what_it_looks_at() {
        let look = |looked: &str, runs: &[Value]| {
            let own = json!({ "lookedAt": looked });
            let mut entry = entry("every 2 minutes, until it has run once", runs, &own);
            let extra = DefinitionExtra {
                session: Some("ahp-session:/1".into()),
                look: Some("gh run view 8142\nrm -rf /\u{202e}x".into()),
                limit: None,
                ..DefinitionExtra::of(&entry.definition)
            };
            extra.put_into(&mut entry.definition);
            About::new(&entry, &host(&[NEW]), &now())
        };
        let about = look("2026-12-29T17:52:00.000Z", &[]);
        assert_eq!(about.when, "every 2 minutes, until it has run once");
        let Place {
            start,
            session,
            end,
        } = about.place;
        assert_eq!(start, "Next: today at 18:54, in the session ");
        assert_eq!(session.unwrap().1, "Session 1");
        assert_eq!(end, Some("but only if this prints something new:"));
        assert_eq!(about.looked.unwrap(), "Looked today at 18:52: nothing new.");
        assert_eq!(
            about.state,
            State::Quiet,
            "that's news about something else"
        );
        let look_of = about.look.unwrap();
        assert!(look_of.contains("\nrm"), "nothing is hidden: {look_of}");
        assert!(!look_of.contains('\u{202e}'), "{look_of:?}");
        // Then it has found something.
        let runs = [run("completed", Some(1), &json!({ "turn": "" }))];
        assert_eq!(look("2026-12-29T08:00:00.000Z", &runs).looked, None);
    }

    /// It has a session, and still nobody is at work on it.
    #[test]
    fn a_run_that_waits_says_for_what() {
        let about = |waits: &str, session: Option<u32>, status: u32| {
            let lifecycle = if session.is_some() {
                "running"
            } else {
                "pending"
            };
            let own = json!({ "turn": "", "waits": waits });
            let runs = [run(lifecycle, session, &own)];
            let mut entry = entry("every Monday at 7:00", &runs, &json!({}));
            let extra = DefinitionExtra {
                session: Some("ahp-session:/1".into()),
                ..DefinitionExtra::of(&entry.definition)
            };
            extra.put_into(&mut entry.definition);
            let about = About::new(&entry, &host(&[status]), &now());
            assert_eq!(about.at_work.unwrap().session, "ahp-session:/1");
            (about.note, about.now.unwrap().1)
        };
        let needs_you = Some("needs you");
        let (note, text) = about("turn", Some(1), WORKS);
        assert_eq!((note, text.as_str()), (None, Waits::Turn.words()));
        let (note, text) = about("turn", Some(1), ASKS);
        assert_eq!(note, needs_you);
        assert!(text.ends_with("the agent waits for your answer."), "{text}");
        let (note, text) = about("trouble", Some(1), FAILED);
        assert_eq!(note, None);
        assert!(text.starts_with("It can't reach the model"), "{text}");
        let (_, text) = about("trouble", None, READ);
        assert_eq!(text, Waits::Trouble.words());
        // Its agent is done for now, and goes on when a command has ended.
        let (note, text) = about("command", Some(1), READ);
        assert_eq!((note, text.as_str()), (None, Waits::Command.words()));
    }

    #[test]
    fn a_single_time_is_only_said_once() {
        let at = |only: &str| json!({ "onlyTime": only });
        let mut entry = entry("tomorrow at 18:00", &[], &at("2026-12-30T17:00:00Z"));
        let about = |entry: &AutomationEntry| About::new(entry, &host(&[WORKS]), &now());
        let calm = about(&entry);
        assert_eq!(calm.when, "tomorrow at 18:00");
        assert_eq!(calm.place.start, "In the folder website");
        // A day's worth says nothing about a single run, until that has used it up.
        assert_eq!(calm.costs, "");
        let used = |cost: f64| {
            let mut own = at("2026-12-30T17:00:00Z");
            own["costOfDay"] = credits(cost);
            about(&self::entry("tomorrow at 18:00", &[], &own)).costs
        };
        assert_eq!(used(6.0), "6 credits so far");
        assert_eq!(used(200.0), "200 of 200 credits today");
        // It's another one that has used up all of it.
        let mut own = at("2026-12-30T17:00:00Z");
        (own["isAtLimit"], own["paidBy"]) = (true.into(), "Nightly".into());
        let shared = about(&self::entry("tomorrow at 18:00", &[], &own));
        let (why, costs) = (shared.now.unwrap().1, shared.costs);
        assert!(why.starts_with("It shares the limit of “Nightly”"), "{why}");
        assert_eq!(costs, "0 credits today, shares the limit of “Nightly”");

        // Also while it's paused. AHP doesn't say then when it would come next.
        (entry.definition.enabled, entry.next_run_at) = (false, None);
        let paused = about(&entry);
        assert_eq!(
            (paused.when.as_str(), paused.can_go_on),
            ("tomorrow at 18:00", true)
        );
        let texts = Texts::of(&entry, &now());
        assert_eq!(texts.when, "30 December at 18:00");
        let expected = "That would be tomorrow at 18:00, but it's paused.";
        assert_eq!(texts.hint(&texts, &entry, &now()), expected);
        // Then there's nothing left that it could go on with.
        entry.meta = json!({ "sepulkit": at("2026-12-28T17:00:00Z") })
            .as_object()
            .cloned();
        let over = about(&entry);
        assert_eq!(
            (over.when.as_str(), over.can_go_on),
            ("yesterday at 18:00", false)
        );
        assert_eq!(over.now.unwrap().1, IS_OVER);
    }

    /// Its only run has switched it off, but nobody has paused it.
    #[test]
    fn what_is_only_for_once_has_nothing_to_go_on_with_while_it_works() {
        let running = [run("running", Some(1), &json!({ "turn": "" }))];
        let can_go_on = |when: &str| {
            let mut entry = entry(when, &running, &json!({}));
            entry.definition.enabled = false;
            About::new(&entry, &host(&[WORKS]), &now()).can_go_on
        };
        assert!(!can_go_on("every 2 minutes, until it has run once"));
        assert!(!can_go_on("tomorrow at 18:00"));
        assert!(can_go_on("every 2 minutes"));
    }

    #[test]
    fn only_what_the_user_has_touched_is_different_afterwards() {
        let mut entry = entry("every weekday at 9:00", &[], &json!({}));
        let before = Texts::of(&entry, &now());
        assert_eq!(before.when, "every weekday at 9:00");
        assert_eq!((before.look.as_str(), before.limit.as_str()), ("", "200"));
        let hint = |texts: &Texts, entry: &AutomationEntry| texts.hint(&before, entry, &now());
        assert_eq!(hint(&before, &entry), "Next: tomorrow at 9:00.");

        let mut texts = before.clone();
        let old = entry.definition.clone();
        texts.apply(&before, &mut entry.definition, &now()).unwrap();
        assert_eq!(entry.definition, old);
        // An agent gives it another name in the meantime.
        entry.definition.title = "Issues".into();
        texts.when = "Monday at 7:00".into();
        assert_eq!(hint(&texts, &entry), "Only once: Monday at 7:00.");
        texts.when = "every Monday at 7:00 ".into();
        texts.limit = String::new();
        assert_eq!(hint(&texts, &entry), "Next: Monday at 7:00.");
        texts.apply(&before, &mut entry.definition, &now()).unwrap();
        let about = About::new(&entry, &host(&[]), &now());
        assert_eq!(about.name, "Issues");
        assert_eq!(about.when, "every Monday at 7:00");
        assert_eq!(about.costs, "0 credits today, without a limit");
        assert_eq!(entry.definition.message, old.message);

        // While somebody writes, there's no reason to complain.
        texts.when = "every Mo".into();
        assert_eq!(hint(&texts, &entry), EXAMPLES);
        entry.definition.enabled = false;
        texts.when = "every hour".into();
        let expected = "That would be today at 19:00, but it's paused.";
        assert_eq!(hint(&texts, &entry), expected);
        // Saving this lets it go on.
        entry.meta = json!({ "sepulkit": { "problem": "It's broken." } })
            .as_object()
            .cloned();
        assert_eq!(hint(&texts, &entry), "Next: today at 19:00.");
        entry.meta = None;
        let problem = |change: fn(&mut Texts)| {
            let mut texts = before.clone();
            change(&mut texts);
            let mut definition = old.clone();
            texts.apply(&before, &mut definition, &now()).unwrap_err()
        };
        assert_eq!(problem(|it| it.name = " ".into())[0].field, Field::Name);
        assert_eq!(problem(|it| it.prompt.clear())[0].field, Field::Prompt);
        let empty = problem(|it| it.when.clear());
        assert!(
            empty[0]
                .text
                .starts_with("When should it start? For example:")
        );
        // Whoever has got two of them wrong sees both at once.
        let both = problem(|it| {
            it.when = "every Mo".into();
            it.limit = "a lot".into();
        });
        let fields: Vec<_> = both.iter().map(|it| it.field).collect();
        assert_eq!(fields, [Field::Limit, Field::When]);
        let expected = format!("“every Mo” isn't a time that Sepulkit understands. {EXAMPLES}");
        assert_eq!(both[1].text, expected);
    }

    /// What could only fail isn't offered.
    #[test]
    fn one_that_is_stuck_says_how_it_goes_on() {
        let way_out = |own: Value| {
            let mut entry = entry("every hour", &[], &own);
            entry.definition.enabled = own["problem"].is_null();
            let extra = DefinitionExtra {
                session: Some("ahp-session:/1".into()),
                ..DefinitionExtra::of(&entry.definition)
            };
            extra.put_into(&mut entry.definition);
            About::new(&entry, &host(&[READ]), &now()).way_out
        };
        assert_eq!(way_out(json!({})), None);
        let broken = json!({ "problem": "It has failed 3 times in a row." });
        assert_eq!(way_out(broken), Some(WayOut::GoOn));
        let archived = "Its session is archived. Once it's out of the archive, this goes on.";
        let session = host(&[READ]).key("ahp-session:/1");
        let expected = Some(WayOut::Unarchive(session));
        assert_eq!(way_out(json!({ "problem": archived })), expected);
        let full = json!({ "isAtLimit": true });
        assert_eq!(way_out(full), Some(WayOut::RaiseLimit));
        let shared = json!({ "isAtLimit": true, "paidBy": "Nightly" });
        assert_eq!(way_out(shared), Some(WayOut::GiveLimit));
    }

    /// What the user has said in one of the sessions of [`host`], and whether that's for all runs of its automation.
    fn say(host: &mut Host, session: u32, allows_all: Option<bool>, for_all_runs: bool) {
        let own = json!({ "allowsAll": allows_all, "forAllRuns": for_all_runs });
        let changes = json!({ "_meta": { "sepulkit": own } });
        host.take(Update::SessionChanged {
            session: format!("ahp-session:/{session}"),
            changes: serde_json::from_value(changes).unwrap(),
        });
    }

    fn say_for_all(host: &mut Host, allows_all: bool) {
        let about = json!({
            "instance": "018f0000-0000-7000-8000-000000000000", "version": "1", "process": 1,
            "signIn": { "state": "unknown" }, "trustedFolders": [], "allowsAll": allows_all,
        });
        host.take(Update::About(serde_json::from_value(about).unwrap()));
    }

    fn change(entry: &mut AutomationEntry, change: impl FnOnce(&mut DefinitionExtra)) {
        let mut extra = DefinitionExtra::of(&entry.definition);
        change(&mut extra);
        extra.put_into(&mut entry.definition);
    }

    /// Its host says what counts in its runs. If it's only so because of all sessions, the settings have that.
    #[test]
    fn whoever_has_allowed_everything_in_its_runs_sees_that() {
        for (when, said, for_all, text) in [
            ("every hour", None, false, None),
            ("every hour", None, true, None),
            ("every hour", Some(false), true, None),
            ("every hour", Some(true), false, Some("its runs")),
            ("tomorrow at 18:00", Some(true), true, Some("its run")),
        ] {
            let mut here = host(&[READ, READ]);
            // An older one doesn't say anything about it, so nobody can take it back there either.
            say(&mut here, 1, Some(true), false);
            say_for_all(&mut here, for_all);
            let own = json!({ "allowsAll": said, "setUpIn": "ahp-session:/1" });
            let entry = entry(when, &[], &own);
            let expected = text.map(|text| Allowed {
                text: format!("Allow all: nothing asks you in {text}."),
                channel: "ahp-automation:/a".into(),
                off: Said {
                    allows_all: Some(false),
                    for_all_runs: true,
                },
            });
            let found = About::new(&entry, &here, &now()).allowed;
            assert_eq!(found, expected, "{when} {said:?} {for_all}");
        }
    }

    /// What counts for the next one doesn't have to count for the one that's at work. The user has to see both, and how
    /// they take it back.
    #[test]
    fn the_run_at_work_may_go_by_something_else_than_the_next_one() {
        let (all, this) = ("ahp-automation:/a", "ahp-session:/1");
        for (next, here, for_all_runs, expected) in [
            (Some(true), Some(true), true, Some(("its runs", all))),
            (Some(true), Some(true), false, Some(("its runs", all))),
            (Some(true), None, false, Some(("from the next run on", all))),
            (
                None,
                Some(true),
                false,
                Some(("the run that's at work", this)),
            ),
            (Some(false), Some(false), true, None),
            (None, None, true, None),
        ] {
            let mut host = host(&[WORKS]);
            say(&mut host, 1, here, for_all_runs);
            let at_work = run("running", Some(1), &json!({ "turn": "" }));
            let own = json!({ "allowsAll": next });
            let mut entry = entry("every hour", &[at_work], &own);
            let allowed = |entry: &AutomationEntry| {
                let allowed = About::new(entry, &host, &now()).allowed;
                allowed.map(|it| (it.text, it.channel))
            };
            let case = format!("{next:?} {here:?} {for_all_runs}");
            let found = allowed(&entry);
            let found = found.as_ref().map(|(text, channel)| (&**text, &**channel));
            let expected = expected.map(|(place, channel)| {
                let place = match place.starts_with("from") {
                    true => place.to_owned(),
                    false => format!("in {place}"),
                };
                (format!("Allow all: nothing asks you {place}."), channel)
            });
            let expected = expected.as_ref().map(|(text, channel)| (&**text, *channel));
            assert_eq!(found, expected, "{case}");
            // Once that one is over, only the next one matters.
            entry.runs[0].lifecycle = AutomationRunLifecycle::Completed(
                serde_json::from_value(run("completed", None, &json!({}))["lifecycle"].take())
                    .unwrap(),
            );
            let later = "Allow all: nothing asks you in its runs.".to_owned();
            let later = (next == Some(true)).then(|| (later, all.to_owned()));
            assert_eq!(allowed(&entry), later, "{case}");
        }
    }

    /// It has begun with what it was for, so that's in the session of this one.
    #[test]
    fn what_counts_in_the_only_run_is_in_its_session() {
        for (said, here) in [(Some(true), None), (None, Some(true))] {
            let mut host = host(&[WORKS]);
            say(&mut host, 1, here, false);
            let own = json!({ "allowsAll": said, "onlySession": "ahp-session:/1" });
            let entry = entry("tomorrow at 18:00", &[], &own);
            let allowed = About::new(&entry, &host, &now()).allowed;
            let expected = here.map(|_| "Allow all: nothing asks you in its run.");
            assert_eq!(allowed.as_ref().map(|it| &*it.text), expected);
            // Taken back there, it also counts for whoever works for it.
            let channel = expected.map(|_| "ahp-automation:/a");
            assert_eq!(allowed.as_ref().map(|it| &*it.channel), channel);
        }
    }

    /// Then it's about more than its runs, so the user has to see that.
    #[test]
    fn what_is_allowed_in_a_session_is_said_about_that() {
        let mut here = host(&[READ, READ]);
        let mut entry = entry("every hour", &[], &json!({ "setUpIn": "ahp-session:/2" }));
        change(&mut entry, |it| it.session = Some("ahp-session:/1".into()));
        let allowed = |entry: &AutomationEntry, host: &Host| {
            let allowed = About::new(entry, host, &now()).allowed;
            allowed.map(|it| (it.text, it.channel, it.off))
        };
        // It doesn't matter there who has set it up.
        say(&mut here, 2, Some(true), false);
        assert_eq!(allowed(&entry, &here), None);
        say(&mut here, 1, Some(true), false);
        let text = "Allow all: nothing asks you in the session where it goes on.";
        let expected = |allows_all| {
            let for_all_runs = false;
            let off = Said {
                allows_all,
                for_all_runs,
            };
            Some((text.to_owned(), "ahp-session:/1".to_owned(), off))
        };
        assert_eq!(allowed(&entry, &here), expected(None));
        // If it's the same in all of them, it has to be said that this one is different.
        say_for_all(&mut here, true);
        assert_eq!(allowed(&entry, &here), expected(Some(false)));
        say_for_all(&mut here, false);

        // That's a run of another one, and its agent wants to look at something again later. If the user takes it back
        // here, that's about all of them.
        for now in [true, false] {
            let own = json!({ "allowsAll": now });
            let mut other = self::entry("every day at 9:00", &[], &own);
            other.definition.title = "Nightly".into();
            entry.resource = "ahp-automation:/later".into();
            add_run(&mut here, 1, true);
            here.take(all(vec![entry.clone(), other]));
            say(&mut here, 1, Some(now), true);
            let text = "Allow all: nothing asks you in the runs of “Nightly”, where it goes on.";
            let off = Said {
                allows_all: Some(false),
                for_all_runs: true,
            };
            let expected = now.then(|| (text.to_owned(), "ahp-automation:/a".to_owned(), off));
            assert_eq!(allowed(&entry, &here), expected);
        }
    }

    /// As long as it's like that in all sessions, there's nothing to say about one. But there may be a no for the runs
    /// of an automation, and that comes before that.
    #[test]
    fn a_choice_that_counts_anyway_does_not_have_to_be_made() {
        for (for_all_runs, of_runs, for_all, is_on, expected) in [
            (false, None, false, true, Some(true)),
            (false, None, false, false, None),
            (false, None, true, true, None),
            (false, None, true, false, Some(false)),
            // In this session, it's only about this run, whatever counts in the others.
            (false, Some(false), true, true, None),
            (true, None, false, true, Some(true)),
            (true, None, false, false, Some(false)),
            (true, Some(true), false, false, Some(false)),
            (true, None, true, true, None),
            (true, Some(false), true, true, Some(true)),
        ] {
            let mut here = host(&[READ]);
            add_run(&mut here, 1, true);
            let own = json!({ "allowsAll": of_runs });
            here.take(all(vec![entry("every hour", &[], &own)]));
            say_for_all(&mut here, for_all);
            let found = own_choice(&here, "ahp-session:/1", is_on, for_all_runs);
            let case = format!("{for_all_runs} {of_runs:?} {for_all} {is_on}");
            assert_eq!(found.allows_all, expected, "{case}");
            assert_eq!(found.for_all_runs, for_all_runs);
        }
    }

    /// What has lost its session, with what else its host says about it.
    fn lost(when: &str, folder: Option<&str>, more: Value) -> AutomationEntry {
        let mut own = json!({ "lostSession": { "folder": folder } });
        let more = more.as_object().unwrap().clone();
        own.as_object_mut().unwrap().extend(more);
        let is_on = own["problem"].is_null();
        let mut entry = entry(when, &[], &own);
        change(&mut entry, |it| it.session = Some("ahp-session:/9".into()));
        entry.definition.session = Default::default();
        entry.definition.enabled = is_on;
        entry
    }

    const WEBSITE: &str = match cfg!(windows) {
        true => "file:///C:/work/website",
        false => "file:///work/website",
    };

    /// It can neither run nor go on before its session is out of the archive. A reminder brings that back itself.
    #[test]
    fn a_paused_one_says_that_its_session_is_archived() {
        const ARCHIVED: u32 = READ | 64;
        for (when, status, is_stuck) in [
            ("every day at 9:00", ARCHIVED, true),
            ("every day at 9:00", READ, false),
            ("every 2 minutes, until it has run once", ARCHIVED, false),
        ] {
            let mut entry = entry(when, &[], &json!({}));
            change(&mut entry, |it| it.session = Some("ahp-session:/1".into()));
            entry.definition.enabled = false;
            let host = host(&[status]);
            assert_eq!(
                host.sessions.get("ahp-session:/1").unwrap().is_archived,
                status == ARCHIVED
            );
            let about = About::new(&entry, &host, &now());
            let way_out = is_stuck.then(|| WayOut::Unarchive(host.key("ahp-session:/1")));
            assert_eq!(
                (about.way_out, about.can_go_on),
                (way_out, !is_stuck),
                "{when}"
            );
            assert_eq!(
                (about.note, about.now.is_some()),
                (Some("paused"), is_stuck)
            );
        }
    }

    /// A host from before 0.7.1 only says it in words, and doesn't know the folder any more.
    #[test]
    fn an_older_host_offers_new_sessions_too() {
        let mut entry = lost("every day at 9:00", None, json!({}));
        let own = json!({ "sepulkit": { "problem": "Its session was deleted." } });
        entry.meta = serde_json::from_value(own).unwrap();
        entry.definition.enabled = false;
        let about = About::new(&entry, &host(&[]), &now());
        let expected = WayOut::NewSessions {
            is_chat: false,
            folder: None,
            near: None,
            once: false,
        };
        assert_eq!((about.way_out, about.can_go_on), (Some(expected), false));
    }

    /// What could only fail isn't offered, and it says what else helps before anybody has to click on it.
    #[test]
    fn one_without_its_session_can_get_new_ones() {
        let deleted = json!({ "problem": "Its session was deleted." });
        let waits = json!({ "onlyTime": "2026-12-30T17:00:00Z" });
        for (when, folder, more, expected) in [
            (
                "every day at 9:00",
                Some(WEBSITE),
                &deleted,
                "It can go on in new sessions in the folder website.",
            ),
            (
                "every day at 9:00",
                None,
                &deleted,
                "It can go on in new sessions, in a folder that you choose.",
            ),
            // It still waits for its time, and would only fail then.
            (
                "tomorrow at 18:00",
                Some(WEBSITE),
                &waits,
                "It can still run in a new session in the folder website.",
            ),
            (
                "tomorrow at 18:00",
                None,
                &waits,
                "It can still run in a new session, in a folder that you choose.",
            ),
        ] {
            let entry = lost(when, folder, more.clone());
            let about = About::new(&entry, &host(&[]), &now());
            let text = format!("Its session was deleted. {expected}");
            assert_eq!(about.now, Some((State::Failed, text)));
            assert_eq!((about.state, about.note), (State::Failed, Some("stopped")));
            assert_eq!(about.when, when);
            let folder = folder.map(|uri| host(&[]).paths.folder(uri).unwrap());
            let once = when != "every day at 9:00";
            let way_out = |folder, near| {
                Some(WayOut::NewSessions {
                    is_chat: false,
                    folder,
                    near,
                    once,
                })
            };
            assert_eq!(about.way_out, way_out(folder.clone(), None));
            assert_eq!((about.is_on, about.can_go_on), (false, false), "{when}");
            assert_eq!(about.place, Place::default(), "it says that already");
            // If that folder is gone, too, only another one helps.
            let elsewhere = about.in_another_folder();
            assert_eq!(elsewhere.way_out, way_out(None, folder));
            let text = elsewhere.now.unwrap().1;
            assert!(text.ends_with(", in a folder that you choose."), "{text}");
            let mut here = host(&[]);
            here.take(all(vec![entry]));
            assert_eq!(count([&here].into_iter()), (1, 1), "{when}");
        }
    }

    /// Nobody has chosen a folder for that one, so nobody has to do it now.
    #[test]
    fn one_from_a_chat_goes_on_in_new_chats() {
        let own = json!({ "problem": DELETED, "lostSession": { "isChat": true } });
        let mut entry = lost("every day at 9:00", None, own);
        let about = About::new(&entry, &host(&[]), &now());
        let text = "Its session was deleted. It can go on in new chats.";
        assert_eq!(about.now.unwrap().1, text);
        let way_out = Some(WayOut::NewSessions {
            is_chat: true,
            folder: None,
            near: None,
            once: false,
        });
        assert_eq!(about.way_out, way_out);
        let changes = go_on_in(&entry, None, now().timestamp());
        assert_eq!(changes.enabled, Some(true));
        entry.definition.meta = changes.meta;
        entry.definition.enabled = true;
        entry.meta = None;
        let about = About::new(&entry, &host(&[]), &now());
        assert_eq!(
            about.place.start,
            "Next: tomorrow at 9:00, in a new chat each time"
        );
    }

    #[test]
    fn nothing_that_matters_is_missing_without_a_session() {
        let about = |entry: &AutomationEntry| About::new(entry, &host(&[WORKS]), &now());
        let can = "Its session was deleted. It can go on in new sessions in the folder website.";
        // It has stopped for another reason before that.
        let failed = json!({ "problem": "It has failed 3 times in a row." });
        let failed = about(&lost("every hour", Some(WEBSITE), failed)).now;
        let expected = format!("It has failed 3 times in a row. {can}");
        assert_eq!(failed.unwrap().1, expected);
        // Whoever has paused it knows that nothing comes of it.
        let mut paused = lost("every hour", Some(WEBSITE), json!({}));
        paused.definition.enabled = false;
        let found = about(&paused);
        assert_eq!((found.state, found.note), (State::Quiet, Some("paused")));
        assert_eq!(found.now, Some((State::Quiet, can.into())));
        assert!(!found.can_go_on && !has_stopped(&paused));
        // First, it needs a session.
        let full = lost("every hour", Some(WEBSITE), json!({ "isAtLimit": true }));
        assert_eq!(about(&full).now.unwrap().1, can);
        // What it waits for is still there.
        let look = "every 2 minutes, until it has run once";
        let mut look = lost(look, Some(WEBSITE), json!({}));
        change(&mut look, |it| it.look = Some("gh run view 8142".into()));
        let found = about(&look);
        assert_eq!(found.place.start, "Only if this prints something new:");
        assert_eq!(found.look.as_deref(), Some("gh run view 8142"));
        // Its last run is still at work in a session of its own.
        let mut works = lost("every hour", Some(WEBSITE), json!({}));
        let runs = json!([run("running", Some(1), &json!({ "turn": "" }))]);
        works.runs = serde_json::from_value(runs).unwrap();
        works.definition.enabled = false;
        let found = about(&works);
        assert_eq!((found.state, found.can_go_on), (State::Works, false));
        assert_eq!(found.at_work.unwrap().session, "ahp-session:/1");

        let texts = |entry: &AutomationEntry| {
            let texts = Texts::of(entry, &now());
            texts.hint(&texts, entry, &now())
        };
        let daily = json!({ "problem": "Its session was deleted." });
        let daily = lost("every day at 9:00", Some(WEBSITE), daily);
        let expected = "That would be tomorrow at 9:00, but its session was deleted.";
        assert_eq!(texts(&daily), expected);
    }

    #[test]
    fn with_another_place_it_goes_on() {
        let changes = |entry: &AutomationEntry| {
            let changes = go_on_in(entry, Some(WEBSITE.into()), now().timestamp());
            let session = changes.session.clone().unwrap();
            assert_eq!(session.working_directories.unwrap(), [WEBSITE]);
            let mut changed = entry.definition.clone();
            changed.meta.clone_from(&changes.meta);
            assert_eq!(DefinitionExtra::of(&changed).session, None);
            assert_eq!((&changes.triggers, &changes.message), (&None, &None));
            changes.enabled
        };
        let deleted = json!({ "problem": "Its session was deleted." });
        let daily = lost("every day at 9:00", None, deleted.clone());
        assert_eq!(changes(&daily), Some(true));
        // If the user has paused it, that's still so.
        let mut paused = lost("every day at 9:00", None, json!({}));
        paused.definition.enabled = false;
        assert_eq!(changes(&paused), None);
        let waits = json!({ "onlyTime": "2026-12-30T17:00:00Z" });
        assert_eq!(changes(&lost("tomorrow at 18:00", None, waits)), None);
        // If its time is over, that's only refused. The user has to give it another one, or run it.
        let over = json!({ "onlyTime": "2026-12-28T17:00:00Z" });
        let mut over = lost("tomorrow at 18:00", None, over);
        over.definition.enabled = false;
        assert_eq!(changes(&over), None);
        // But its prompt may have been waiting there.
        let waited = run("failed", None, &json!({ "turn": "" }));
        over.runs = serde_json::from_value(json!([waited])).unwrap();
        assert_eq!(changes(&over), Some(true));
    }

    #[test]
    fn whoever_deletes_a_session_knows_what_stops_with_it() {
        let mut here = host(&[READ, READ]);
        let words = |host: &Host| lost_with(&[(host, "ahp-session:/1")], now().timestamp());
        assert_eq!(words(&here), None, "nobody knows any automations yet");
        let mut entries = Vec::new();
        for (name, session) in [("Other", Some("ahp-session:/2")), ("New ones", None)] {
            let mut entry = entry("every hour", &[], &json!({}));
            entry.definition.title = name.into();
            change(&mut entry, |it| it.session = session.map(str::to_owned));
            entries.push(entry);
        }
        let is_over = json!({ "onlyTime": "2026-12-28T17:00:00Z" });
        let mut over = entry("tomorrow at 18:00", &[], &is_over);
        change(&mut over, |it| it.session = Some("ahp-session:/1".into()));
        entries.push(over);
        let mut found = Vec::new();
        // The prompt of the first one is still waiting there, although its time is over.
        let waits = run("pending", None, &json!({ "turn": "" }));
        for name in ["Daily", "Weekly", "Build", "Nightly", "Later"] {
            here.take(all(entries.clone()));
            found.push(words(&here));
            let mut entry = match name {
                "Daily" => entry("tomorrow at 18:00", std::slice::from_ref(&waits), &is_over),
                _ => entry("every hour", &[], &json!({})),
            };
            entry.definition.title = name.into();
            change(&mut entry, |it| it.session = Some("ahp-session:/1".into()));
            entries.push(entry);
        }
        here.take(all(entries));
        found.push(words(&here));
        let one = "The automation “Daily” goes on in this session, so it stops until it gets another \
                   place.";
        let more = |names: &str| {
            let end = "go on in this session, so they stop until they get another place.";
            Some(format!("The automations {names} {end}"))
        };
        let expected = [
            None,
            Some(one.to_owned()),
            more("“Daily” and “Weekly”"),
            more("“Daily”, “Weekly” and “Build”"),
            more("“Daily”, “Weekly” and 2 more"),
            more("“Daily”, “Weekly” and 3 more"),
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn what_others_have_changed_stays_when_texts_come_back() {
        let texts = |name: &str, when: &str, look: &str| Texts {
            name: name.into(),
            when: when.into(),
            look: look.into(),
            ..Texts::default()
        };
        let before = texts("News", "every hour", "echo news");
        let own = texts("News", "every hour ", "exit 3");
        let now = texts("News", "every day at 8:00", "echo more");
        let expected = texts("News", "every day at 8:00", "exit 3");
        assert_eq!(own.over(&before, &now), expected);
    }

    #[test]
    fn what_a_command_has_printed_stays_as_it_is() {
        let text = r#""Look" isn't saved. It ended with exit code 3. No "x"."#;
        let expected = r#"“Look” isn't saved. It ended with exit code 3. No "x"."#;
        assert_eq!(said(text), expected);
    }

    fn all(entries: Vec<AutomationEntry>) -> Update {
        let meta = None;
        Update::Automations(Box::new(AutomationState { entries, meta }))
    }

    #[test]
    fn the_list_knows_how_many_there_are() {
        let mut here = host(&[]);
        assert_eq!(count([&here].into_iter()), (0, 0));
        let stopped = json!({ "problem": "It has failed" });
        here.take(all(vec![
            entry("every hour", &[], &json!({})),
            entry("every hour", &[], &stopped),
        ]));
        assert_eq!(count([&here, &here].into_iter()), (4, 2));
    }

    /// The agent of a run may have asked another one for something.
    #[test]
    fn a_prompt_for_a_run_has_the_name_of_its_automation() {
        let work = "01a2c7f0-cc14-70cd-9528-f53e7b63f6b8";
        let mut here = host(&[WORKS]);
        let runs = [run("running", Some(1), &json!({ "turn": work }))];
        here.take(all(vec![entry("every hour", &runs, &json!({}))]));
        let name = |own: Value| {
            let message = json!({
                "text": "Look", "origin": { "kind": "agent" }, "_meta": { "sepulkit": own },
            });
            sender(&serde_json::from_value(message).unwrap(), &here)
        };
        assert_eq!(name(json!({ "sender": "Nightly" })), "Nightly");
        let other = json!({ "sender": "Another session", "work": work });
        assert_eq!(name(other), "New issues");
        assert_eq!(name(json!({})), "An automation");
    }

    /// Until then, its agent can do something for the user.
    #[test]
    fn nobody_is_at_work_on_a_run_that_waits_for_a_command() {
        let is_at_work = |own: &Value| {
            let mut here = host(&[WORKS]);
            let runs = [run("running", Some(1), own)];
            here.take(all(vec![entry("every hour", &runs, &json!({}))]));
            assert!(works_in(&here, "ahp-session:/1"));
            is_at_work_in(&here, "ahp-session:/1")
        };
        assert!(is_at_work(&json!({ "turn": "" })));
        assert!(!is_at_work(&json!({ "turn": "", "waits": "command" })));
    }

    /// The archive would end it.
    #[test]
    fn a_session_in_which_something_goes_on_is_not_at_rest() {
        let mut here = host(&[READ, READ, READ, FAILED | READ, WORKS]);
        let at = "2026-12-29T08:00:00Z";
        let server = json!({ "id": "1", "kind": "server", "command": "x", "startedAt": at });
        let mut old_server = server.clone();
        old_server["ended"] = json!({ "how": "exited" });
        for (session, servers) in [(1, vec![old_server.clone()]), (2, vec![old_server, server])] {
            let changes = PartialSessionSummary {
                meta: to_meta(&json!({ "background": servers })),
                ..PartialSessionSummary::default()
            };
            here.take(Update::SessionChanged {
                session: format!("ahp-session:/{session}"),
                changes: changes.into(),
            });
        }
        // Nobody has reached the model, so this run will try that once more.
        let own = json!({ "turn": "", "waits": "trouble" });
        let runs = [run("running", Some(4), &own)];
        here.take(all(vec![entry("every hour", &runs, &json!({}))]));
        let is_it = |id: &u32| {
            let session = here.sessions.get(&format!("ahp-session:/{id}"));
            is_at_rest(&here, session.unwrap())
        };
        assert_eq!((1..=5).filter(is_it).collect::<Vec<_>>(), [1, 3]);
    }

    #[test]
    fn a_notification_says_what_has_come_of_a_run() {
        let mut here = host(&[NEW, NEW]);
        let runs = [run(
            "completed",
            Some(1),
            &json!({ "turn": "", "said": "Two new issues." }),
        )];
        here.take(all(vec![entry("every hour", &runs, &json!({}))]));
        let words = |host: &Host| last_run(host, "ahp-session:/1").map(|run| run.said);
        assert_eq!(words(&here).as_deref(), Some("Two new issues."));
        assert_eq!(last_run(&here, "ahp-session:/2"), None);
        assert!(!works_in(&here, "ahp-session:/1"));
        // Somebody has gone on with it, so it's about something else now.
        let session = "ahp-session:/1".to_owned();
        let changes = PartialSessionSummary {
            modified_at: Some("2026-12-29T08:30:00Z".into()),
            ..PartialSessionSummary::default()
        };
        let changes = changes.into();
        here.take(Update::SessionChanged { session, changes });
        assert_eq!(words(&here), None);
    }

    /// What runs a single time is gone when it's over. So whoever comes later only hears it from the session.
    #[test]
    fn a_session_says_what_has_come_of_its_run_when_its_automation_is_gone() {
        let mut here = host(&[]);
        add_run(&mut here, 1, true);
        let mut result = |only_run: bool, how: &str, said: &str| {
            let run_result = json!({ "how": how, "said": said });
            let extra = json!({ "onlyRun": only_run, "runResult": run_result });
            let changes = PartialSessionSummary {
                meta: to_meta(&extra),
                ..PartialSessionSummary::default()
            };
            let session = "ahp-session:/1".to_owned();
            let changes = changes.into();
            here.take(Update::SessionChanged { session, changes });
            result(&here, here.sessions.get("ahp-session:/1").unwrap())
        };
        for (how, said, expected) in [
            ("completed", "Two new issues.", "Two new issues."),
            ("completed", "", "Done."),
            ("cancelled", "", "It was stopped."),
            ("atLimit", "", "It has stopped at its limit."),
            (
                "failed",
                "There's no such folder",
                "There's no such folder.",
            ),
            // From a newer host.
            ("postponed", "It comes tomorrow.", "It comes tomorrow."),
        ] {
            assert_eq!(result(true, how, said).as_deref(), Some(expected), "{how}");
        }
        assert_eq!(result(false, "completed", "Two new issues."), None);
    }

    /// Adds the session of a run. Once the user has gone on there, there's more in it than that.
    fn add_run(host: &mut Host, session: u32, is_only_run: bool) {
        let summary = json!({
            "resource": format!("ahp-session:/{session}"), "title": "Issues",
            "status": NEW, "provider": "sepulkit",
            "createdAt": "2026-12-29T08:00:00Z", "modifiedAt": "2026-12-29T08:04:00Z",
            "origin": {
                "kind": "automation", "automation": "ahp-automation:/a",
                "run": "ahp-automation-run:/1",
            },
            "_meta": { "sepulkit": { "onlyRun": is_only_run } },
        });
        host.take(Update::SessionAdded(
            serde_json::from_value(summary).unwrap(),
        ));
    }

    #[test]
    fn the_list_says_what_has_come_of_each_run() {
        let mut here = host(&[]);
        (1..=6).for_each(|session| add_run(&mut here, session, session != 6));
        let said = |text: &str| json!({ "turn": "", "said": text });
        let mut full = run("failed", Some(2), &said("I'm not done."));
        full["lifecycle"]["error"]["errorType"] = "limit".into();
        let runs = [
            run("running", Some(5), &said("")),
            run("cancelled", Some(4), &said("I'll look.")),
            run("failed", Some(3), &said("")),
            full,
            run("completed", Some(1), &said("Two new issues.")),
            run("completed", Some(6), &said("One new issue.")),
        ];
        let session = |host: &Host, id: u32| {
            let session = host.sessions.get(&format!("ahp-session:/{id}"));
            session.unwrap().clone()
        };
        let result = |host: &Host, id| result(host, &session(host, id));
        assert_eq!(result(&here, 1), None, "nobody knows it yet");
        here.take(all(vec![entry("every hour", &runs, &json!({}))]));
        assert_eq!(result(&here, 5), None, "it isn't over");
        assert_eq!(result(&here, 6), None, "the user has gone on there");
        let expected = [
            (4, "It was stopped."),
            (3, "There's no such folder."),
            (2, "It has stopped at its limit."),
            (1, "Two new issues."),
        ];
        for (id, text) in expected {
            assert_eq!(result(&here, id).as_deref(), Some(text));
        }
        let shown = |id| result_or_time(&here, &session(&here, id), &now());
        assert_eq!(
            (shown(5), shown(4)),
            ("Today at 9:04".into(), "It was stopped.".into())
        );

        // In a row, it's the last one that's over.
        let several = |all: &[u32]| {
            let all: Vec<_> = all.iter().map(|id| session(&here, *id).key).collect();
            Runs {
                key: String::new(),
                first: all[0].clone(),
                all,
                below: Vec::new(),
                new: 0,
                background: Background::Nothing,
                is_open: false,
            }
        };
        let last = |all: &[u32]| last_result(&here, &several(all));
        assert_eq!(last(&[5, 3, 1]).as_deref(), Some("There's no such folder."));
        assert_eq!(last(&[5]), None);
    }

    #[test]
    fn a_row_of_runs_has_the_name_of_their_automation() {
        let mut here = host(&[]);
        add_run(&mut here, 1, true);
        let run = run("completed", Some(1), &json!({ "turn": "", "said": "Two." }));
        here.take(all(vec![entry("every hour", &[run], &json!({}))]));
        let session = here.sessions.get("ahp-session:/1").unwrap().clone();
        assert_eq!(name(&here, &session), "New issues");
        // Somebody has removed it. What has come of its last run is still known.
        let gone = json!({ "type": "automation/removed", "resource": "ahp-automation:/a" });
        let gone = json!({ "channel": AUTOMATIONS, "action": gone, "serverSeq": 1 });
        here.take(Update::Changed(serde_json::from_value(gone).unwrap()));
        assert_eq!(name(&here, &session), "Issues");
        assert_eq!(result(&here, &session).as_deref(), Some("Two."));
    }

    /// Somebody has removed it, or it's done.
    fn removed(automation: &str) -> Update {
        let gone = json!({ "type": "automation/removed", "resource": automation });
        let gone = json!({ "channel": AUTOMATIONS, "action": gone, "serverSeq": 1 });
        Update::Changed(serde_json::from_value(gone).unwrap())
    }

    /// Its run goes on to the end, but nobody hears of that any more.
    #[test]
    fn a_run_without_its_automation_is_not_at_work_for_ever() {
        let mut here = host(&[WORKS, NEW]);
        let own = json!({ "turn": "", "said": "Nothing new." });
        let runs = [
            run("running", Some(1), &json!({ "turn": "" })),
            run("completed", Some(2), &own),
        ];
        here.take(all(vec![entry("every hour", &runs, &json!({}))]));
        assert!(works_in(&here, "ahp-session:/1"));
        here.take(removed("ahp-automation:/a"));
        assert!(!works_in(&here, "ahp-session:/1"));
        // This isn't what has come of the last one.
        assert_eq!(last_run(&here, "ahp-session:/2"), None);
    }

    /// The host takes it out of the list as soon as it's done, and the notification comes a moment later.
    #[test]
    fn a_reminder_that_is_gone_has_still_said_something() {
        let mut here = host(&[NEW]);
        let said = json!({ "turn": "", "said": "Call Anna." });
        let runs = [run("completed", Some(1), &said)];
        here.take(all(vec![entry("tomorrow at 18:00", &runs, &json!({}))]));
        let gone = here.automations.as_ref().unwrap().entries[0].clone();
        let about = About::new(&gone, &here, &now());
        let farewell = |about: &About, host: &Host| about.farewell(&gone.resource, host);
        assert_eq!(farewell(&about, &here), "It isn't there any more.");
        here.take(removed(&gone.resource));
        assert_eq!(count([&here].into_iter()), (0, 0));
        let run = last_run(&here, "ahp-session:/1").unwrap();
        assert_eq!(run.said, "Call Anna.");
        assert_eq!(farewell(&about, &here), "It's done.");
        // Somebody has removed this one, and it doesn't come again.
        let repeats = About {
            repeats: true,
            ..about
        };
        assert_eq!(farewell(&repeats, &here), "It isn't there any more.");
        let entry = entry("every day at 9:00", &[], &json!({}));
        let gone = About::new(&entry, &here, &now()).gone();
        assert_eq!(gone.place.start, "In the folder website");
    }
}
