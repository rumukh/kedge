//! What the user can do. Single commands and the talk both use these.

use std::{
    collections::HashMap,
    env,
    path::Path,
    time::{Duration, Instant, SystemTime},
};

use ahp_types::{
    commands::{ResourceResolveResult, ResourceType},
    common::ROOT_RESOURCE_URI,
    state::{
        ChatState, ChatSummary, Customization, CustomizationLoadState, DirectoryCustomization,
        MessageAttachment, MessageKind, ModelSelection, PendingMessage, PendingMessageKind,
        SessionModelInfo, SessionOrigin, SessionState, SessionStatus, SessionSummary, Turn,
        TurnState,
    },
};
use sepulkit_link::{
    AGENT_MARK, CALL_MARK, SESSION_MARK, WORK_MARK,
    client::Event,
    extension::{
        self, CONTEXT_TIER, Chain, DEFAULT_CONTEXT, FromAgent, GIVE_WORK, GiveWork, HOST,
        ImportClient, ImportExtra, ImportReport, ImportSessions, InBackground, LONG_CONTEXT,
        MessageExtra, ModelExtra, ModelSource, MoveSession, SessionExtra, SignIn, StartSignIn,
        Starter, StillTrusted, THINKING_LEVEL, TrustFolder, UseModel, select_model, with_context,
    },
    files,
    mirror::Mirror,
    names::id_of,
    sources::{self, COPILOT, FIND_MODELS, FindModels, FoundModels},
};
use sepulkit_text::safe;
use serde_json::{Value, json};
use tokio::time::{timeout, timeout_at};
use uuid::Uuid;

use crate::{
    args::Origin,
    link::{LOOKING, Link, Result, Sessions, Talk},
    running,
    screen::Silent,
    transcript::{self, Input, Progress, Question, Screen, question, was_steered},
};

/// The shortest part of an ID that counts.
pub const SHORTEST_PART: usize = 4;

/// So much of the title of another session fits into a line of the list.
const LONGEST_STARTER: usize = 40;

/// Whether an agent has started this program.
pub fn is_agent() -> bool {
    env::var_os(AGENT_MARK).is_some()
}

/// Agents can use this program, too. But they can't decide what they're allowed to do.
pub fn only_for_users() -> Result<()> {
    match is_agent() {
        true => Err("An agent can't do this. The user has to.".into()),
        false => Ok(()),
    }
}

/// The session of the agent that has started this program, if it was one.
pub fn own_session() -> Option<String> {
    let id = env::var(SESSION_MARK).ok().filter(|id| !id.is_empty())?;
    Some(Talk::new(&format!("ahp-session:/{id}")).session)
}

/// The same with its name, which the agent doesn't know. `None` on another device, because that doesn't have it.
pub async fn own_talk(link: &mut Link) -> Result<Option<Talk>> {
    let own = own_session().filter(|_| link.there().is_none());
    let Some(own) = own.map(|own| Talk::new(&own)) else {
        return Ok(None);
    };
    let all = link.list().await?.items;
    let named = all.iter().find(|it| has_id(it, own.id()));
    Ok(Some(named.map_or(own, |it| Talk::new(&it.resource))))
}

/// The run of an automation that this program was started for, if it was.
pub fn own_work() -> Option<Uuid> {
    env::var(WORK_MARK).ok()?.parse().ok()
}

/// The call of an agent that has started this program, if it was one.
pub fn own_call() -> Option<Uuid> {
    env::var(CALL_MARK).ok()?.parse().ok()
}

/// Before an agent gives work to another one, its host has to agree, because this has to end somewhere.
/// Returns who it is, for whoever gets the work. `None` if it's the user.
pub async fn giver(link: &mut Link, is_new: bool) -> Result<Option<FromAgent>> {
    let Some(channel) = own_session() else {
        return Ok(None);
    };
    let wish = GiveWork {
        channel,
        is_new,
        work: own_work(),
        call: own_call(),
        is_elsewhere: link.there().is_some(),
    };
    if link.there().is_none() {
        return link.request(GIVE_WORK, wish).await.map(Some);
    }
    let from: FromAgent = Link::connect(None).await?.request(GIVE_WORK, wish).await?;
    // The other device doesn't know any of these sessions.
    Ok(Some(FromAgent {
        starter: Starter {
            session: None,
            ..from.starter
        },
        chain: Chain {
            level: from.chain.level,
            ..Chain::default()
        },
        source: from.source,
    }))
}

// Sessions.

/// Finds a session by its ID, a unique part of the ID or the title, or `last`.
pub async fn find_session(link: &mut Link, name: &str) -> Result<Talk> {
    let program = link.program();
    if name.trim().is_empty() {
        return Err(format!("Which session? `{program} list` shows all."));
    }
    let mut sessions = link.list().await?;
    if sessions.is_looking && !is_certain(&sessions.items, name) {
        sessions = link.complete_list().await?;
    }
    let Sessions { items, is_looking } = sessions;
    // Only if it takes very long.
    let still = |problem: String| match is_looking {
        true => format!("{problem} {LOOKING}"),
        false => problem,
    };
    if name == "last" {
        let last = latest(&items).ok_or_else(|| still(no_sessions(link)))?;
        return Ok(Talk::new(&last.resource));
    }
    let found = fitting(&items, name);
    match found[..] {
        [summary] => Ok(Talk::new(&summary.resource)),
        [] => Err(still(format!(
            "There's no session \"{name}\"{}. `{program} list` shows all.",
            on(link)
        ))),
        _ => {
            let names = found.iter().take(5).map(|it| describe_session(link, it));
            let names = names.collect::<Vec<_>>().join("\n");
            Err(format!("\"{name}\" fits several sessions:\n{names}"))
        }
    }
}

/// The automation whose runs these sessions are from, if all that this name fits are from the same one. `None`
/// inside if it fits no session at all.
pub async fn automation_of(link: &mut Link, name: &str) -> Result<Option<Option<String>>> {
    let sessions = link.list().await?;
    let mut origins = fitting(&sessions.items, name)
        .into_iter()
        .map(|it| match &it.origin {
            Some(SessionOrigin::Automation(origin)) => Some(origin.automation.clone()),
            _ => None,
        });
    let Some(first) = origins.next() else {
        return Ok(Some(None));
    };
    let is_same = origins.all(|origin| origin == first);
    Ok(first.filter(|_| is_same).map(Some))
}

fn no_sessions(link: &Link) -> String {
    let (program, on) = (link.program(), on(link));
    format!("There are no sessions{on} yet. `{program} new` creates one.")
}

/// For sentences about something that's on the other device, if it's another one.
pub fn on(link: &Link) -> String {
    let name = link.there();
    name.map(|name| format!(" on {name}")).unwrap_or_default()
}

pub fn extra(summary: &SessionSummary) -> SessionExtra {
    extension::from_meta(summary.meta.as_ref()).unwrap_or_default()
}

/// The same for an open session.
pub fn extra_of(link: &Link, talk: &Talk) -> SessionExtra {
    let meta = link.session(talk).ok().and_then(|it| it.meta.as_ref());
    extension::from_meta(meta).unwrap_or_default()
}

/// The same for all sessions, by their URIs.
pub async fn extras(link: &mut Link) -> Result<HashMap<String, SessionExtra>> {
    let all = link.list().await?.items.into_iter();
    let all = all.map(|it| (it.resource.clone(), extra(&it)));
    Ok(all.collect())
}

/// Whether what they say about that in this session is for all runs of its automation.
pub async fn is_for_all_runs(link: &mut Link, talk: &Talk) -> Result<bool> {
    if link.session(talk).is_ok() {
        return Ok(extra_of(link, talk).for_all_runs);
    }
    let mut all = link.list().await?.items.into_iter();
    let found = all.find(|it| it.resource == talk.session);
    Ok(found.is_some_and(|it| extra(&it).for_all_runs))
}

/// Whether nothing asks the user in it.
pub fn allows_all(link: &Link, summary: &SessionSummary) -> bool {
    link.host().allows_all_in(&extra(summary))
}

pub fn is_archived(summary: &SessionSummary) -> bool {
    SessionStatus(summary.status).contains(SessionStatus::IsArchived)
}

/// Whether its agent is at work, or waits for an answer.
pub fn is_busy(summary: &SessionSummary) -> bool {
    SessionStatus(summary.status).contains(SessionStatus::InProgress)
}

/// The agent that has started it.
pub fn starter(summary: &SessionSummary) -> Option<Starter> {
    extra(summary).started_by
}

pub fn is_from(summary: &SessionSummary, origin: Origin) -> bool {
    let is_imported = extra(summary).import.is_some();
    is_imported == (origin == Origin::Copilot)
}

/// Whether the user has worked with it in Sepulkit.
pub fn was_used_here(summary: &SessionSummary) -> bool {
    let import = extra(summary).import;
    import.is_none_or(|import| import.continued)
}

/// The session that the user has used last in Sepulkit. Other programs may go on writing to theirs, so
/// those only count if there's nothing else.
fn latest(list: &[SessionSummary]) -> Option<&SessionSummary> {
    let current = || list.iter().filter(|it| !is_archived(it));
    let used = current().find(|it| was_used_here(it));
    used.or_else(|| current().next())
}

/// Whether this name means the same, whatever sessions of other programs there are.
fn is_certain(list: &[SessionSummary], name: &str) -> bool {
    match name {
        "last" => latest(list).is_some_and(was_used_here),
        name => list.iter().any(|it| has_id(it, name.trim())),
    }
}

fn has_id(summary: &SessionSummary, name: &str) -> bool {
    let talk = Talk::new(&summary.resource);
    let is_its_id = || id_of(talk.id()).to_string() == name;
    talk.id() == name || summary.resource == name || is_its_id()
}

/// All sessions that the user could mean.
fn fitting<'a>(list: &'a [SessionSummary], name: &str) -> Vec<&'a SessionSummary> {
    let name = name.trim();
    if let Some(exact) = list.iter().find(|it| has_id(it, name)) {
        return vec![exact];
    }
    let name = name.to_lowercase();
    let id = |it: &SessionSummary| Talk::new(&it.resource).id().to_lowercase();
    let title = |it: &SessionSummary| it.title.trim().to_lowercase();
    let by_id: Vec<_> = list.iter().filter(|it| id(it) == name).collect();
    if !by_id.is_empty() {
        return by_id;
    }
    let by_title: Vec<_> = list.iter().filter(|it| title(it) == name).collect();
    if !by_title.is_empty() {
        return by_title;
    }
    // A word such as "add" could be a part of any ID.
    let is_part = |it: &SessionSummary| name.len() >= SHORTEST_PART && id(it).contains(&name);
    let part = list
        .iter()
        .filter(|it| is_part(it) || title(it).contains(&name));
    part.collect()
}

/// How much of an ID is shown. That's nearly always enough.
pub const SHORT_ID: usize = 8;

/// The start of an ID is the time, so the end tells two of them apart.
pub fn end_of_id(id: &str, length: usize) -> &str {
    let start = id.char_indices().rev().take(length).last();
    &id[start.map_or(id.len(), |(start, _)| start)..]
}

pub fn short_id(id: &str) -> &str {
    end_of_id(id, SHORT_ID)
}

pub fn describe_session(link: &Link, summary: &SessionSummary) -> String {
    let starter = starter(summary).as_ref().map(describe_starter);
    describe_row(link, summary, 0, starter)
}

/// The same for one that's below so many others. `starter` is for one that isn't.
pub fn describe_row(
    link: &Link,
    summary: &SessionSummary,
    level: usize,
    starter: Option<String>,
) -> String {
    let id = Talk::new(&summary.resource).id().to_owned();
    let short = short_id(&id);
    let status = SessionStatus(summary.status);
    let extra = extra(summary);
    let doing = if extra.damaged.is_some() {
        "damaged"
    } else if status.contains(SessionStatus::InputNeeded) {
        "asks you"
    } else if status.contains(SessionStatus::InProgress) {
        "works"
    } else if status.contains(SessionStatus::Error) {
        "failed"
    } else if extra.will_go_on() {
        "waits"
    } else {
        ""
    };
    let folder = summary.working_directories.iter().flatten().next();
    let folder = folder.map(|uri| match is_chat(summary) {
        true => "chat".into(),
        false => link.path(uri),
    });
    let origin = extra.import.as_ref().map(|it| describe_origin(it).into());
    let archived = is_archived(summary).then(|| "archived".into());
    let running = extra.background.iter().filter(|it| it.ended.is_none());
    let running = match running.count() {
        0 => None,
        count => Some(format!("{count} in the background")),
    };
    let allowed = extra.allows_all.map(|allows_all| match allows_all {
        true => "allows everything".into(),
        false => "asks before calls".into(),
    });
    let about = [folder, origin, starter, archived, running, allowed].into_iter();
    let about: Vec<String> = about.flatten().collect();
    format!(
        "{short}  {:<11}  {doing:<8}  {}{}  ({})",
        ago(&summary.modified_at),
        "  ".repeat(level),
        summary.title,
        about.join(", ")
    )
}

pub fn describe_starter(starter: &Starter) -> String {
    match starter.title.trim() {
        "" => "started by another agent".into(),
        title => format!("started by \"{}\"", safe::short(title, LONGEST_STARTER)),
    }
}

/// Which other program a session is from, if it is.
pub fn describe_import_of(summary: &SessionSummary) -> Option<&'static str> {
    extra(summary).import.as_ref().map(describe_origin)
}

fn describe_origin(import: &ImportExtra) -> &'static str {
    match import.client {
        ImportClient::Desktop => "from the Copilot app",
        ImportClient::Cli => "from the Copilot CLI",
        ImportClient::Other => "from Copilot",
    }
}

/// The URI of a folder that the user has named. On another device, it starts in the home folder
/// there.
pub async fn folder(link: &mut Link, folder: Option<&Path>) -> Result<String> {
    if link.there().is_none() {
        let folder = folder.unwrap_or(Path::new("."));
        let missing = |_| format!("There's no folder {}.", folder.display());
        return Ok(files::uri(&files::real_path(folder).map_err(missing)?));
    }
    let on = on(link);
    let Some(folder) = folder else {
        return Err(format!("Which folder{on}? For example `~/project`."));
    };
    let mut name = folder.to_string_lossy().into_owned();
    for (written, uri) in folders_there(link, folder) {
        let params = json!({ "channel": ROOT_RESOURCE_URI, "uri": uri });
        let found = link.find::<ResourceResolveResult>("resourceResolve", params);
        match found.await? {
            Some(found) if found.r#type == ResourceType::Directory => return Ok(found.uri),
            _ => name = written,
        }
    }
    Err(format!("There's no folder {name}{on}."))
}

/// What the user can mean with the name of a folder on another device, each with its URI. The last
/// one is most likely what they've written.
fn folders_there(link: &Link, folder: &Path) -> Vec<(String, String)> {
    let style = link.welcome().path_style.unwrap_or(files::STYLE);
    let home = link.welcome().home.as_deref().unwrap_or("file:///");
    let mut names = vec![folder.to_string_lossy().into_owned()];
    // Many shells replace `~`, but with the home folder on this device.
    let from_home =
        env::home_dir().and_then(|home| Some(folder.strip_prefix(home).ok()?.to_owned()));
    if let Some(rest) = from_home {
        names.push(format!("~/{}", rest.to_string_lossy().replace('\\', "/")));
    }
    let folders = names.into_iter().filter_map(|name| {
        let uri = files::uri_there(&name, style, home)?;
        Some((name, uri))
    });
    folders.collect()
}

/// Without a folder, a session is a chat. Older hosts would take the user's home folder for it.
pub fn needs_chats(link: &Link) -> Result<()> {
    match link.host().has_chats {
        true => Ok(()),
        false => Err(format!(
            "Sepulkit{} is too old for a chat without a folder. Update it first.",
            on(link)
        )),
    }
}

/// Whether the session is about no project.
fn is_chat(summary: &SessionSummary) -> bool {
    summary.project.is_none()
        && summary
            .working_directories
            .iter()
            .flatten()
            .next()
            .is_some()
}

/// With an ID, this can be repeated and still creates only one session. Without a folder, it's a chat.
pub async fn create(link: &mut Link, folder: Option<&str>, id: Option<&str>) -> Result<Talk> {
    if folder.is_none() {
        needs_chats(link)?;
    }
    let id = id.map_or_else(|| Uuid::now_v7().to_string(), str::to_owned);
    let talk = Talk::new(&id);
    let from = giver(link, true).await?;
    if link.create(&talk, folder, from).await? {
        return Ok(talk);
    }
    // The same command again is fine, but the agent mustn't work somewhere else than it says.
    let list = link.list().await?.items;
    let known = list.iter().find(|it| it.resource == talk.session);
    let known = known.filter(|it| folder.is_some() || !is_chat(it));
    let known = known.and_then(|it| it.working_directories.as_ref()?.first());
    match known.filter(|known| Some(known.as_str()) != folder) {
        None => Ok(talk),
        Some(other) => {
            let other = link.path(other);
            Err(format!(
                "The session {id} exists already, and it works in {other}."
            ))
        }
    }
}

pub async fn rename(link: &mut Link, talk: &Talk, title: &str) -> Result<()> {
    let action = json!({ "type": "session/titleChanged", "title": title });
    link.act(&talk.session, action).await.map(drop)
}

pub async fn archive(link: &mut Link, talk: &Talk, is_archived: bool) -> Result<()> {
    let action = json!({ "type": "session/isArchivedChanged", "isArchived": is_archived });
    link.act(&talk.session, action).await.map(drop)
}

/// Returns the folder without links. Without one, it's a chat from then on.
pub async fn move_to(
    link: &mut Link,
    talk: &Talk,
    folder: Option<&Path>,
) -> Result<Option<String>> {
    // The user may trust the new folder more than the old one.
    only_for_users()?;
    let folder = match folder {
        Some(folder) => Some(self::folder(link, Some(folder)).await?),
        None => {
            needs_chats(link)?;
            None
        }
    };
    let path = folder.as_ref().map(|folder| link.path(folder));
    let params = MoveSession {
        channel: talk.session.clone(),
        folder,
    };
    link.request::<Value>(extension::MOVE_SESSION, params)
        .await?;
    Ok(path)
}

/// What to say after that.
pub fn describe_move(folder: Option<&str>) -> String {
    match folder {
        Some(folder) => format!("The agent works in {folder} now."),
        None => "It's a chat without a project now.".into(),
    }
}

/// The other chats of an open session. They can only be read.
pub fn agents<'a>(link: &'a Link, talk: &Talk) -> Result<&'a [ChatSummary]> {
    let chats = &link.session(talk)?.chats;
    Ok(chats.get(1..).unwrap_or_default())
}

pub fn describe_agents(agents: &[ChatSummary]) -> Vec<String> {
    let agents = agents.iter().enumerate();
    agents
        .map(|(index, agent)| {
            let changed = ago(&agent.modified_at);
            format!("{:>3}. {changed:<11}  {}", index + 1, agent.title)
        })
        .collect()
}

/// Finds one by its number in the list, the end of its ID or a unique part of its title.
pub fn find_agent(link: &Link, talk: &Talk, name: &str) -> Result<Talk> {
    let agents = agents(link, talk)?;
    let number = name.parse::<usize>().ok();
    let by_number = number.and_then(|number| agents.get(number.checked_sub(1)?));
    let has_id = |agent: &&ChatSummary| name.len() >= SHORT_ID && agent.resource.ends_with(name);
    let by_number = by_number.or_else(|| agents.iter().find(has_id));
    let lower = name.to_lowercase();
    let found = agents
        .iter()
        .filter(|it| it.title.to_lowercase().contains(&lower));
    let found: Vec<_> = match by_number {
        Some(agent) => vec![agent],
        None => found.collect(),
    };
    match found[..] {
        [agent] => Ok(Talk {
            session: talk.session.clone(),
            chat: agent.resource.clone(),
        }),
        [] => Err(format!("This session has no sub-agent \"{name}\".")),
        _ => Err(format!(
            "\"{name}\" fits several sub-agents. Give the number of one."
        )),
    }
}

/// Finds a turn of an open chat by its ID or the end of it, however old it is.
pub async fn find_turn(link: &mut Link, talk: &Talk, name: &str) -> Result<Turn> {
    let is_it = |id: &str| id == name || name.len() >= SHORTEST_PART && id.ends_with(name);
    loop {
        let chat = link.chat(talk)?;
        if let Some(turn) = chat.turns.iter().rev().find(|turn| is_it(&turn.id)) {
            return Ok(turn.clone());
        }
        if chat.active_turn.as_ref().is_some_and(|it| is_it(&it.id)) {
            return Err("The agent is still working on this turn. `sepulkit show` has it.".into());
        }
        if !link.load_more(talk).await? {
            return Err(format!("There's no turn \"{name}\" in this session."));
        }
    }
}

// Other programs.

/// Imports everything, and says how it goes. Returns when it's done.
pub async fn import(link: &mut Link, screen: &mut dyn Screen) -> Result<ImportReport> {
    /// How often it says how many are left.
    const PAUSE: Duration = Duration::from_secs(5);
    let params = ImportSessions {
        channel: HOST.into(),
        all: true,
    };
    let client = link.client();
    let mut report = tokio::spawn(async move { client.request(extension::IMPORT, params).await });
    let mut said: Option<(Instant, u32)> = None;
    loop {
        if let Some(left) = link.host().importing
            && said.is_none_or(|(at, before)| at.elapsed() > PAUSE && before != left)
        {
            screen.note(&format!("Importing. {left} sessions are left."));
            said = Some((Instant::now(), left));
        }
        tokio::select! {
            biased;
            report = &mut report => {
                let report = report.map_err(|error| error.to_string())?;
                return report.map_err(|failure| failure.to_string());
            }
            event = link.next() => drop(event?),
        }
    }
}

/// Such as "1 session" or "2 sessions".
pub fn count(count: u32, one: &str, more: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        count => format!("{count} {more}"),
    }
}

pub fn describe_report(report: &ImportReport, list: &[SessionSummary]) -> Vec<String> {
    let mut lines = Vec::new();
    if report.sessions > 0 {
        lines.push(format!(
            "{} of Copilot. {} now, {} something new.",
            count(report.sessions, "session", "sessions"),
            count(report.new, "was imported", "were imported"),
            count(report.updated, "had", "had"),
        ));
    }
    lines.extend(report.problems.iter().map(|it| {
        let session = it.session.as_ref();
        let summary = session.and_then(|uri| list.iter().find(|it| it.resource == *uri));
        match summary {
            Some(summary) => format!("! {}: {}", summary.title, it.problem),
            None => format!("! {}", it.problem),
        }
    }));
    lines
}

// Prompts.

pub struct Prompt {
    pub id: String,
    pub text: String,
    pub attachments: Vec<MessageAttachment>,
    /// See [`read_model`].
    pub model: Option<String>,
    /// Before the queued ones, and before the agent starts anything else.
    pub steers: bool,
}

/// Returns what the user should know about it.
pub async fn send(link: &mut Link, talk: &Talk, prompt: &Prompt) -> Result<Option<&'static str>> {
    let kind = match is_agent() {
        true => MessageKind::Agent,
        false => MessageKind::User,
    };
    let mut message = json!({ "text": prompt.text, "origin": { "kind": kind } });
    if !prompt.attachments.is_empty() {
        message["attachments"] = json!(prompt.attachments);
    }
    if let Some(model) = &prompt.model {
        wait_for_models(link, &mut Silent).await?;
        message["model"] = json!(read_model(link, model).await?);
    }
    // This counts, so it comes last.
    if let Some(from) = giver(link, false).await? {
        // Another device doesn't know any runs from here.
        let sender = MessageExtra {
            sender: from.starter.title,
            work: own_work().filter(|_| link.there().is_none()),
            asked_in: from.chain.asked_in(),
        };
        message["_meta"] = json!(extension::to_meta(&sender));
    }
    let action = match prompt.steers {
        true => json!({
            "type": "chat/pendingMessageSet",
            "kind": PendingMessageKind::Steering,
            "id": prompt.id,
            "message": message,
        }),
        // If the agent is busy, the host queues it.
        false => json!({
            "type": "chat/turnStarted",
            "turnId": prompt.id,
            "startedAt": jiff::Timestamp::now().to_string(),
            "message": message,
        }),
    };
    link.act(&talk.chat, action).await?;
    let chat = link.chat(talk)?;
    let is_waiting = waiting(chat).iter().any(|it| it.id == prompt.id);
    Ok(match prompt.steers {
        _ if !is_waiting || chat.active_turn.is_none() => None,
        // Only the user can say that somebody else's work may stop.
        true if is_agent() => Some(
            "The agent gets this before it starts anything else. If it's at work for somebody else, that \
             comes first.",
        ),
        true => Some("The agent gets this before it starts anything else."),
        false => Some("The agent gets this when it's done."),
    })
}

/// The prompts that wait, in the order in which the agent gets them.
pub fn waiting(chat: &ChatState) -> Vec<&PendingMessage> {
    let mut waiting: Vec<_> = chat.queued_messages.iter().flatten().collect();
    waiting.sort_by_key(|it| it.kind != Some(PendingMessageKind::Steering));
    waiting
}

/// Finds a waiting prompt by its number in the list, its ID or a unique part of that.
pub fn find_waiting<'a>(chat: &'a ChatState, name: &str) -> Result<&'a PendingMessage> {
    let waiting = waiting(chat);
    let number = name
        .parse::<usize>()
        .ok()
        .and_then(|number| number.checked_sub(1));
    if let Some(found) = number.and_then(|number| waiting.get(number)) {
        return Ok(found);
    }
    if name.is_empty() {
        return Err("Which one? Give its number in the list.".into());
    }
    let found = waiting.into_iter().filter(|it| it.id.contains(name));
    let found: Vec<_> = found.collect();
    match found[..] {
        [found] => Ok(found),
        [] => Err(format!("No waiting prompt is called \"{name}\".")),
        _ => Err(format!("\"{name}\" fits several waiting prompts.")),
    }
}

pub fn describe_waiting(chat: &ChatState) -> Vec<String> {
    let waiting = waiting(chat).into_iter().enumerate();
    waiting
        .map(|(index, prompt)| {
            let line = prompt.message.text.lines().next().unwrap_or_default();
            let steers = match prompt.kind {
                Some(PendingMessageKind::Steering) => " (steers)",
                _ => "",
            };
            format!("{}. {line}{steers}", index + 1)
        })
        .collect()
}

pub async fn start_waiting(link: &mut Link, talk: &Talk, name: &str) -> Result<String> {
    let waiting = find_waiting(link.chat(talk)?, name)?;
    let action = json!({
        "type": "chat/turnStarted",
        "turnId": waiting.id,
        "queuedMessageId": waiting.id,
        "startedAt": jiff::Timestamp::now().to_string(),
        "message": waiting.message,
    });
    let id = waiting.id.clone();
    link.act(&talk.chat, action).await?;
    Ok(id)
}

pub async fn remove_waiting(link: &mut Link, talk: &Talk, name: &str) -> Result<()> {
    let waiting = find_waiting(link.chat(talk)?, name)?;
    let action = json!({
        "type": "chat/pendingMessageRemoved",
        "kind": waiting.kind.unwrap_or(PendingMessageKind::Queued),
        "id": waiting.id,
    });
    link.act(&talk.chat, action).await.map(drop)
}

pub async fn order_waiting(link: &mut Link, talk: &Talk, names: &[String]) -> Result<()> {
    let chat = link.chat(talk)?;
    let order = names
        .iter()
        .map(|name| Ok(find_waiting(chat, name)?.id.clone()));
    let order = order.collect::<Result<Vec<String>>>()?;
    let action = json!({ "type": "chat/queuedMessagesReordered", "order": order });
    link.act(&talk.chat, action).await.map(drop)
}

pub async fn stop(link: &mut Link, talk: &Talk) -> Result<()> {
    let turn = link.chat(talk)?.active_turn.as_ref();
    let turn = turn.ok_or("The agent isn't working.")?.id.clone();
    let action = json!({ "type": "chat/turnCancelled", "turnId": turn, "duration": 0 });
    link.act(&talk.chat, action).await.map(drop)
}

pub async fn resume(link: &mut Link, talk: &Talk) -> Result<String> {
    let chat = link.chat(talk)?;
    if chat.active_turn.is_some() {
        return Err("The agent is still working.".into());
    }
    let failed = chat
        .turns
        .last()
        .filter(|turn| turn.state == TurnState::Error);
    let turn = failed.ok_or("The last turn didn't fail.")?.id.clone();
    let action = json!({ "type": "chat/turnResume", "turnId": turn });
    link.act(&talk.chat, action).await?;
    Ok(turn)
}

// Questions.

/// A yes, or a no and maybe a reason.
pub type Answer = std::result::Result<(), Option<String>>;

/// Returns false if somebody else was faster.
pub async fn answer(
    link: &mut Link,
    talk: &Talk,
    question: &Question,
    answer: &Answer,
) -> Result<bool> {
    if answer.is_ok() {
        only_for_users()?;
        let problem = match question.input {
            Input::Known(_) => None,
            Input::Coming => Some("What it would do is still loading. Try again in a moment."),
            Input::Hidden => {
                Some("Nobody can approve this, because the host can't show what it would do.")
            }
        };
        if let Some(problem) = problem {
            return Err(problem.into());
        }
    }
    let mut action = json!({
        "type": "chat/toolCallConfirmed",
        "turnId": question.turn,
        "toolCallId": question.call,
        "approved": answer.is_ok(),
    });
    match answer {
        Ok(()) => action["confirmed"] = "user-action".into(),
        Err(reason) => {
            action["reason"] = "denied".into();
            if let Some(reason) = reason {
                action["reasonMessage"] = reason.as_str().into();
            }
        }
    }
    let done = link.act(&talk.chat, action).await;
    match done {
        Ok(_) => Ok(true),
        Err(_) if !is_open(link, talk, question) => Ok(false),
        Err(problem) => Err(problem),
    }
}

/// Whether the agent still waits for this answer.
pub fn is_open(link: &Link, talk: &Talk, question: &Question) -> bool {
    let now = link.chat(talk).ok().and_then(transcript::question);
    now.is_some_and(|now| now.call == question.call)
}

// Waiting for the agent.

pub enum End {
    /// The turn has come to its end.
    Turn(Box<Turn>),
    /// The agent wants to do something that the user has to approve.
    Question(Question),
    /// The prompt still waits, but the agent isn't working.
    Waiting,
    /// There was nothing to wait for.
    Idle,
}

/// When one turn has ended, the next one starts at once. In between, nothing seems to go on.
const MOMENT: Duration = Duration::from_millis(500);

/// The turn that takes over from a steered one follows at once, unless the computer is very busy.
const LONGEST_HANDOVER: Duration = Duration::from_secs(10);

/// The turn after this one. `None` if there's none.
async fn next_turn(link: &mut Link, talk: &Talk, turn: &str) -> Result<Option<String>> {
    let until = tokio::time::Instant::now() + LONGEST_HANDOVER;
    loop {
        // After a lost connection, the client may only have the latest turns.
        if link.find_turn(talk, turn).await?.is_none() {
            return Ok(None);
        }
        let chat = link.chat(talk)?;
        let ended = chat.turns.iter().map(|turn| &turn.id);
        let active = chat.active_turn.iter().map(|turn| &turn.id);
        let mut later = ended.chain(active).skip_while(|id| *id != turn).skip(1);
        if let Some(next) = later.next() {
            return Ok(Some(next.clone()));
        }
        match timeout_at(until, link.next()).await {
            Ok(event) => drop(event?),
            Err(_) => return Ok(None),
        }
    }
}

/// The work of a turn can go on in others. These are the ones that belong to it.
struct Work {
    turns: Vec<String>,
    /// Those that only follow from the first one. The others were started by somebody else.
    own: Vec<String>,
    /// What they have left in the background, and what the agent waits for there.
    jobs: Vec<String>,
}

impl Work {
    fn new(turn: Option<&str>) -> Self {
        let turns: Vec<String> = turn.map(str::to_owned).into_iter().collect();
        Self {
            own: turns.clone(),
            turns,
            jobs: Vec::new(),
        }
    }

    /// Looks at what's in the background. Returns whether the agent hears of one of them right now: it
    /// has ended, or nobody should wait for it any longer.
    fn look(&mut self, background: &[InBackground]) -> bool {
        let is_as_before = |id: &String| {
            let mut all = background.iter();
            all.any(|it| it.id == *id && !it.silent)
        };
        let has_news = !self.jobs.iter().all(is_as_before);
        let is_ours = |it: &&InBackground| {
            let turn = it.turn.as_ref();
            it.awaited && turn.is_some_and(|turn| self.turns.contains(turn))
        };
        let jobs = background.iter().filter(is_ours);
        self.jobs = jobs.map(|it| it.id.clone()).collect();
        has_news
    }
}

fn ended<'a>(chat: &'a ChatState, turn: Option<&str>) -> Option<&'a Turn> {
    let turn = turn?;
    chat.turns.iter().rev().find(|it| it.id == turn)
}

/// The turn that runs, or the last one. `None` if that's still this one. And whether nobody has asked
/// for it.
fn latest_turn(chat: &ChatState, known: &str) -> Option<(String, bool)> {
    let active = chat.active_turn.as_ref().map(|it| (&it.id, &it.message));
    let last = || chat.turns.last().map(|it| (&it.id, &it.message));
    let (id, prompt) = active.or_else(last).filter(|(id, _)| *id != known)?;
    let is_from_sepulkit = prompt.origin.kind == MessageKind::SystemNotification;
    Some((id.clone(), is_from_sepulkit))
}

/// Shows what the agent does until this turn has ended, or until there's nothing more to do. If
/// the user steers the agent, the work of the turn goes on in the next one. And if the turn has left
/// something in the background that the agent waits for, it goes on when that has ended.
pub async fn wait(
    link: &mut Link,
    talk: &Talk,
    turn: Option<&str>,
    approve_all: bool,
    progress: &mut Progress,
    screen: &mut dyn Screen,
) -> Result<End> {
    let mut work = Work::new(turn);
    let mut followed = turn.map(str::to_owned);
    // What the user knows of that the agent waits for.
    let mut told = Vec::new();
    // Since when nothing goes on. That's only certain if the host has just said so. What we know
    // may be from one that has died in the middle of a sentence, and the next one needs a while.
    let mut calm_since: Option<Instant> = None;
    loop {
        link.load_question(talk);
        let turn = followed.as_deref();
        let background = running::of(link, talk);
        let has_news = work.look(&background);
        let chat = link.chat(talk)?;
        progress.follow(chat, screen);
        let next = match ended(chat, turn) {
            Some(ended) if was_steered(ended) => {
                let id = ended.id.clone();
                let next = next_turn(link, talk, &id).await?;
                next.map(|next| (next, false))
            }
            Some(ended) if has_news => latest_turn(chat, &ended.id),
            _ => None,
        };
        if let Some((next, is_own)) = next {
            progress.go_on_with(&next);
            work.turns.push(next.clone());
            work.own.extend(is_own.then(|| next.clone()));
            followed = Some(next);
            continue;
        }
        let chat = link.chat(talk)?;
        let ended = ended(chat, turn);
        let has_ended = ended.is_some();
        if let Some(ended) = ended.filter(|_| work.jobs.is_empty()) {
            return Ok(End::Turn(Box::new(ended.clone())));
        }
        if let Some(question) = question(chat).filter(|it| it.input != Input::Coming) {
            // The user has only allowed what this prompt leads to.
            let is_own = work.own.is_empty() || work.own.contains(&question.turn);
            let is_allowed = approve_all && is_own;
            if !is_allowed {
                return Ok(End::Question(question));
            }
            answer(link, talk, &question, &Ok(())).await?;
            continue;
        }

        let active = chat.active_turn.as_ref().map(|turn| turn.id.as_str());
        let is_waiting = turn.is_some_and(|id| waiting(chat).iter().any(|it| it.id == id));
        // It's only over when the agent waits for nothing in the background any more.
        let will_go_on = has_ended || turn.is_none() && background.iter().any(|it| it.awaited);
        let goes_on =
            will_go_on || active.is_some() && (turn.is_none() || active == turn || is_waiting);
        if will_go_on && active.is_none() {
            let commands = running::waits_for(&background);
            if !commands.is_empty() && commands != told {
                let all = commands.join(", ");
                screen.note(&format!("The agent goes on when this has ended: {all}"));
                told = commands;
            }
        }
        let news = if goes_on {
            calm_since = None;
            Some(link.next().await?)
        } else if let Some(since) = calm_since {
            let rest = MOMENT.checked_sub(since.elapsed());
            match rest.map(|rest| timeout(rest, link.next())) {
                Some(next) => next.await.ok().transpose()?,
                None => None,
            }
        } else {
            link.look_again(talk).await?;
            calm_since = Some(Instant::now());
            continue;
        };
        if let Some(event) = news {
            if matches!(event, Some(Event::Lost { .. })) {
                calm_since = None;
            }
            let note = match event {
                Some(Event::Unavailable { channel, problem }) if channel == talk.chat => {
                    Some(format!("! {problem}"))
                }
                Some(event) => {
                    // A script only has to know when it's over, and then this ends anyway.
                    let is_soon_over = matches!(event, Event::Lost { .. } | Event::NoHost(_));
                    let is_vague = link.there().is_none() && !link.is_patient && is_soon_over;
                    link.describe_connection(&event).filter(|_| !is_vague)
                }
                None => None,
            };
            if let Some(note) = note {
                progress.other_output_was_shown();
                screen.note(&note);
            }
            continue;
        }
        match turn {
            None => {
                let last = link.chat(talk)?.turns.last().cloned();
                return Ok(last.map_or(End::Idle, |last| End::Turn(Box::new(last))));
            }
            Some(_) if is_waiting => return Ok(End::Waiting),
            // It's from long ago. If it's there, the next round shows it.
            Some(id) => {
                if link.find_turn(talk, id).await?.is_none() {
                    return Err(format!("There's no prompt {id}."));
                }
            }
        }
    }
}

// Models.

/// Right after the first start, it takes a while until the host knows any models.
pub async fn wait_for_models(link: &mut Link, screen: &mut dyn Screen) -> Result<()> {
    let why = link.host().preparing.clone();
    if let Some(why) = why.filter(|_| link.models().is_empty()) {
        screen.note(&why);
        let is_over = |mirror: &Mirror| mirror.host.as_ref()?.preparing.is_none().then_some(());
        link.until(is_over).await?;
    }
    match link.models().is_empty() {
        true => Err(format!(
            "Sepulkit doesn't know any models yet. `{} status` may say why.",
            link.program()
        )),
        false => Ok(()),
    }
}

/// How people call the two values of [`CONTEXT_TIER`].
const CONTEXTS: [(&str, &str); 2] = [("normal", DEFAULT_CONTEXT), ("long", LONG_CONTEXT)];

/// The ID of the source that a model is from. `None` if that's Copilot.
pub fn source_of<'a>(sources: &'a [ModelSource], model: &str) -> Option<&'a str> {
    sources::source_of(sources, model).map(|it| &*it.id)
}

/// All models with these words in their ID or their name, also those that not every client gets because there are
/// so many.
pub async fn all_models(link: &mut Link, words: &str) -> Result<Vec<SessionModelInfo>> {
    let sources = &link.host().sources;
    let has_more = |source: &ModelSource| {
        let models = link.models().iter();
        let known = models.filter(|it| source_of(sources, &it.id) == Some(&source.id));
        known.count() < source.models as usize
    };
    if !sources.iter().any(has_more) {
        return Ok(link.models().to_vec());
    }
    let params = FindModels {
        channel: HOST.into(),
        text: words.into(),
        most: u32::MAX,
    };
    let found: FoundModels = link.request(FIND_MODELS, params).await?;
    Ok(found.models)
}

/// See [`fitting`](sources::fitting).
fn fitting_models<'a>(
    models: &'a [SessionModelInfo],
    sources: &[ModelSource],
    name: &str,
) -> Vec<&'a SessionModelInfo> {
    let sources: Vec<_> = sources.iter().map(|it| it.id.as_str()).collect();
    sources::fitting(models, |it| (&it.id, &it.name), &sources, name)
}

/// The same if it's only one.
fn find_model<'a>(
    models: &'a [SessionModelInfo],
    sources: &[ModelSource],
    name: &str,
) -> Option<&'a SessionModelInfo> {
    match fitting_models(models, sources, name)[..] {
        [only] => Some(only),
        _ => None,
    }
}

/// Finds the model with this name, see [`find_model`]. What comes after a colon is how hard it thinks, or how long
/// the conversation may get.
pub async fn read_model(link: &mut Link, text: &str) -> Result<ModelSelection> {
    /// So many of those that fit are in an error.
    const MOST: usize = 10;
    // A name can have a colon itself, but not at its start.
    let start = text.split(':').next().unwrap_or_default();
    let models = all_models(link, &start.replacen('/', "/ ", 1)).await?;
    let sources = &link.host().sources;
    let find = |name: &str| find_model(&models, sources, name);
    let (mut name, mut level, mut context) = (text, None, None);
    loop {
        if let Some(model) = find(name) {
            let model = select_model(&model.id, level);
            return Ok(match context {
                Some(context) => with_context(model, context),
                None => model,
            });
        }
        let Some((rest, setting)) = name.rsplit_once(':') else {
            break;
        };
        name = rest;
        match CONTEXTS.iter().find(|(name, _)| *name == setting) {
            Some((_, value)) => context = Some(*value),
            None if level.is_none() => level = Some(setting),
            None => break,
        }
    }
    let program = link.program();
    let fitting = fitting_models(&models, sources, start);
    let others = fitting.len().saturating_sub(MOST);
    Err(match fitting.len() {
        // One model fits, but what comes after its name doesn't.
        0 | 1 => format!("\"{text}\" fits no model. `{program} model` shows them."),
        _ => {
            let shown = fitting.iter().take(MOST);
            let shown: Vec<_> = shown.map(|it| it.id.as_str()).collect();
            let more = match others {
                0 => String::new(),
                _ => format!(" and {others} others"),
            };
            format!(
                "\"{text}\" fits several models: {}{more}.",
                shown.join(", ")
            )
        }
    })
}

/// From the next question to the model on. Without a session, it's for all new ones.
pub async fn use_model(link: &mut Link, talk: Option<&Talk>, text: &str) -> Result<()> {
    let params = UseModel {
        channel: talk.map_or(HOST, |talk| &talk.chat).into(),
        model: read_model(link, text).await?,
        by_agent: is_agent(),
    };
    let used = link.request::<Value>(extension::USE_MODEL, params).await;
    used.map(drop)
}

/// A star marks what's chosen. Most models can see but not hear, so this only says which ones are different.
///
/// If there are several sources, each has a title. `models` can have all of theirs, or only those that every client
/// gets.
pub fn describe_models(
    link: &Link,
    models: &[SessionModelInfo],
    current: Option<&ModelSelection>,
) -> Vec<String> {
    let sources = &link.host().sources;
    if sources.is_empty() {
        return lines_of(models.iter(), current);
    }
    let of = |source: Option<&str>| {
        let its = |it: &&SessionModelInfo| source_of(sources, &it.id) == source;
        models.iter().filter(its).collect::<Vec<_>>()
    };
    let own = of(None);
    let mut lines = Vec::new();
    if !own.is_empty() {
        lines.push(COPILOT.into());
        lines.extend(lines_of(own.into_iter(), current));
    }
    for source in sources {
        let models = of(Some(&source.id));
        let others = (source.models as usize).saturating_sub(models.len());
        let has_prices = models.iter().any(|it| ModelExtra::of(it).prices.is_some());
        lines.push(match has_prices {
            true => format!("{}, with the prices of a million tokens", source.name),
            false => source.name.clone(),
        });
        lines.extend(lines_of(models.into_iter(), current));
        if others > 0 {
            let program = link.program();
            lines.push(format!(
                "  and {others} others. `{program} models --all` shows them."
            ));
        }
    }
    lines
}

fn lines_of<'a>(
    models: impl Iterator<Item = &'a SessionModelInfo>,
    current: Option<&ModelSelection>,
) -> Vec<String> {
    models
        .map(|model| {
            let current = current.filter(|current| current.id == model.id);
            let settings = [THINKING_LEVEL, CONTEXT_TIER].map(|setting| {
                let schema = model.config_schema.as_ref()?;
                let values = schema.properties.get(setting)?.r#enum.as_ref()?;
                let chosen = current.and_then(|current| current.config.as_ref()?.get(setting));
                let values = values.iter().filter_map(|value| {
                    let mark = if chosen == Some(value) { "*" } else { "" };
                    let value = value.as_str()?;
                    let name = CONTEXTS.iter().find(|(_, known)| *known == value);
                    let name = name.map_or(value, |(name, _)| *name);
                    Some(format!("{mark}{name}"))
                });
                Some(format!("  ({})", values.collect::<Vec<_>>().join(", ")))
            });
            let mark = if current.is_some() { '*' } else { ' ' };
            let settings: String = settings.into_iter().flatten().collect();
            let extra = ModelExtra::of(model);
            let hears = match extra.supports_audio {
                true => "  can hear recordings",
                false => "",
            };
            let price = extra.prices.map(|prices| format!("  {}", prices.short()));
            let price = price.unwrap_or_default();
            let sees = match model.supports_vision {
                Some(false) => "  can't see images",
                _ => "",
            };
            format!(
                "{mark} {:<28} {}{price}{settings}{hears}{sees}",
                model.id, model.name
            )
        })
        .collect()
}

/// Without a session, it's the one for new sessions.
pub fn current_model(link: &Link, talk: Option<&Talk>) -> Option<ModelSelection> {
    let Some(talk) = talk else {
        return link.host().model.clone();
    };
    let meta = link.session(talk).ok()?.meta.as_ref();
    extension::from_meta::<SessionExtra>(meta)?.model
}

// The host.

/// The path of a folder that the user trusts or doesn't. It may be gone by now.
pub async fn folder_to_trust(
    link: &mut Link,
    folder: Option<&Path>,
    trusted: bool,
) -> Result<String> {
    if link.there().is_none() {
        let folder = std::path::absolute(folder.unwrap_or(Path::new(".")));
        let folder = folder.map_err(|error| error.to_string())?;
        return Ok(folder.to_string_lossy().into_owned());
    }
    let found = self::folder(link, folder).await;
    if let (Err(_), Some(folder), false) = (&found, folder, trusted) {
        let guesses = folders_there(link, folder).into_iter();
        let mut guesses: Vec<String> = guesses.map(|(_, uri)| link.path(&uri)).collect();
        // With another one, the user would believe that they've taken the trust back.
        let known = &link.host().trusted_folders;
        let right = guesses.iter().position(|guess| known.contains(guess));
        if let Some(right) = right.or(guesses.len().checked_sub(1)) {
            return Ok(guesses.swap_remove(right));
        }
    }
    Ok(link.path(&found?))
}

pub async fn trust(link: &mut Link, folder: &str, trusted: bool) -> Result<Option<StillTrusted>> {
    if trusted {
        only_for_users()?;
    }
    let params = TrustFolder {
        channel: HOST.into(),
        folder: folder.to_owned(),
        trusted,
    };
    match trusted {
        // Like "Allow all", it only counts now.
        true => link.request_now(extension::TRUST_FOLDER, params).await,
        false => link.request(extension::TRUST_FOLDER, params).await,
    }
}

/// What the user should know before the agent works in this folder. `None` if it's trusted.
pub fn describe_trust(link: &Link, talk: &Talk) -> Option<String> {
    let session = link.session(talk).ok()?;
    let extra = extension::from_meta::<SessionExtra>(session.meta.as_ref())?;
    if extra.trusted != Some(false) || extra.folder_missing {
        return None;
    }
    let ignored = instruction_folders(session).any(|folder| !folder.enabled);
    if link.host().allows_all_in(&extra) {
        let text = "You don't trust this folder yet, so the agent ignores the instructions and skills \
                    in there.";
        return ignored.then(|| text.into());
    }
    let ignored = match ignored {
        true => " It also ignores the instructions and skills in there.",
        false => "",
    };
    Some(match extra.locked {
        true => format!(
            "You don't trust this folder yet, so its commands are locked in: they can only change this \
             folder, can't open your other files, and have no internet connection of their own until you \
             agree. That protects you from mistakes and from most harmful programs, but not from every \
             one.{ignored}"
        ),
        false => format!(
            "You don't trust this folder yet, so the agent asks before it changes anything or runs a \
             command.{ignored}"
        ),
    })
}

/// Where an open session comes from, if that's another program.
pub fn import_of(link: &Link, talk: &Talk) -> Option<ImportExtra> {
    let meta = link.session(talk).ok()?.meta.as_ref();
    extension::from_meta::<SessionExtra>(meta)?.import
}

/// The same in words, and what's missing in it.
pub fn describe_import(link: &Link, talk: &Talk) -> Option<String> {
    let import = import_of(link, talk)?;
    let origin = describe_origin(&import);
    let problem = import.problem.map(|problem| format!(" {problem}"));
    Some(format!("It's {origin}.{}", problem.unwrap_or_default()))
}

/// What the agent of an open session can't go on without, because it's gone. `model` and `folder`
/// are the commands that choose another one.
pub fn describe_missing(link: &Link, talk: &Talk, model: &str, folder: &str) -> Vec<String> {
    let meta = link.session(talk).ok().and_then(|it| it.meta.as_ref());
    let extra: SessionExtra = extension::from_meta(meta).unwrap_or_default();
    let name = extra.model.map(|model| model.id).unwrap_or_default();
    let model = format!("! Its model {name} isn't there any more. {model} chooses another one.");
    let folder = format!("! Its folder doesn't exist any more. {folder} chooses another one.");
    let lines = [(extra.model_missing, model), (extra.folder_missing, folder)];
    let lines = lines.into_iter().filter(|(is_missing, _)| *is_missing);
    lines.map(|(_, line)| line).collect()
}

/// What's wrong with the instructions and skills that the agent should have.
pub fn describe_problems(link: &Link, talk: &Talk) -> Vec<String> {
    let session = link.session(talk).into_iter();
    let folders = session.flat_map(instruction_folders);
    let problems = folders.filter_map(|folder| match &folder.load {
        Some(CustomizationLoadState::Degraded(state)) => Some(&state.message),
        Some(CustomizationLoadState::Error(state)) => Some(&state.message),
        _ => None,
    });
    let lines = problems.flat_map(|message| message.lines());
    lines.map(|line| format!("! {line}")).collect()
}

fn instruction_folders(session: &SessionState) -> impl Iterator<Item = &DirectoryCustomization> {
    let all = session.customizations.iter().flatten();
    all.filter_map(|it| match it {
        Customization::Directory(folder) => Some(folder),
        _ => None,
    })
}

/// Shows the code, and waits until the user has entered it. Returns false if the host needs to
/// know whether the token may be saved as plain text. Then call this again with the answer.
pub async fn sign_in(
    link: &mut Link,
    screen: &mut dyn Screen,
    plain_text: Option<bool>,
) -> Result<bool> {
    only_for_users()?;
    let params = StartSignIn {
        channel: HOST.into(),
        plain_text,
    };
    let mut has_begun = link.host().sign_in == SignIn::NoKeyring;
    link.request::<Value>(extension::SIGN_IN, params).await?;
    if let Some(why) = &link.host().preparing {
        screen.note(why);
    }
    let mut shown = None;
    loop {
        let state = link.host().sign_in.clone();
        match &state {
            SignIn::SignedIn { .. } => {
                screen.note(&describe_sign_in(link));
                return Ok(true);
            }
            SignIn::SignedOut {
                problem: Some(problem),
            } => return Err(problem.clone()),
            SignIn::SignedOut { problem: None } if has_begun => {
                return Err("Somebody has cancelled it.".into());
            }
            SignIn::NoKeyring if plain_text.is_none() => return Ok(false),
            SignIn::Waiting { address, code } if shown.as_ref() != Some(&state) => {
                screen.note(&format!("Open {address} and enter the code {code}."));
                has_begun = true;
                shown = Some(state);
            }
            _ => {}
        }
        link.next().await?;
    }
}

pub const NO_SIGN_IN: &str = "Sepulkit has no sign-in of its own.";

/// Returns who's signed in now. It may be somebody whom another program has signed in.
pub async fn sign_out(link: &mut Link) -> Result<String> {
    only_for_users()?;
    link.ask_host(extension::SIGN_OUT).await?;
    Ok(match link.host().sign_in {
        // That's certain, and the rest doesn't matter here.
        SignIn::Unknown => NO_SIGN_IN.into(),
        _ => describe_sign_in(link),
    })
}

pub fn describe_sign_in(link: &Link) -> String {
    let host = link.host();
    let others: Vec<_> = host.sources.iter().map(|it| it.name.as_str()).collect();
    match &host.sign_in {
        SignIn::Unknown | SignIn::SignedOut { problem: None } if !others.is_empty() => {
            let others = others.join(" and ");
            format!("You work with models from {others}, and you aren't signed in to GitHub.")
        }
        _ => describe_account(link),
    }
}

/// The same only for GitHub.
pub fn describe_account(link: &Link) -> String {
    match &link.host().sign_in {
        SignIn::Unknown => "The host is still finding out whether you're signed in.".into(),
        SignIn::SignedOut { problem: None } => {
            let program = link.program();
            format!("You aren't signed in. `{program} sign-in` does it.")
        }
        SignIn::SignedOut {
            problem: Some(problem),
        } => format!("You aren't signed in. {problem}"),
        SignIn::Waiting { address, code } => {
            format!("Waiting for you to enter the code {code} at {address}.")
        }
        SignIn::NoKeyring => "Waiting for you to say where the token may be saved.".into(),
        SignIn::SignedIn { account, through } => {
            let account = account.as_ref().map(|account| format!(" as {account}"));
            let through = through.as_ref().map(|other| format!(" through {other}"));
            let (account, through) = (account.unwrap_or_default(), through.unwrap_or_default());
            format!("You're signed in{account}{through}.")
        }
    }
}

/// A moment, the way the clock on the wall shows it.
pub fn clock(at: SystemTime) -> String {
    let now = jiff::Zoned::now();
    let Ok(at) = jiff::Timestamp::try_from(at) else {
        return String::new();
    };
    let at = at.to_zoned(now.time_zone().clone());
    let format = match at.date() == now.date() {
        true => "%H:%M",
        false => "%Y-%m-%d %H:%M",
    };
    at.strftime(format).to_string()
}

/// The same for a time in milliseconds since 1970.
pub fn ago_since(millis: u64) -> String {
    let millis = i64::try_from(millis).unwrap_or(i64::MAX);
    let time = jiff::Timestamp::from_millisecond(millis).unwrap_or(jiff::Timestamp::MAX);
    ago(&time.to_string())
}

pub fn ago(time: &str) -> String {
    ago_from(time, jiff::Timestamp::now())
}

/// How long before `now` the time was, as words. Only `now` depends on the clock.
fn ago_from(time: &str, now: jiff::Timestamp) -> String {
    let Ok(time) = time.parse::<jiff::Timestamp>() else {
        return String::new();
    };
    let seconds = now.as_second() - time.as_second();
    match seconds {
        ..60 => "now".into(),
        60..3_600 => format!("{} min ago", seconds / 60),
        3_600..86_400 => format!("{} h ago", seconds / 3_600),
        86_400..2_592_000 => match seconds / 86_400 {
            1 => "1 day ago".into(),
            days => format!("{days} days ago"),
        },
        _ => time.strftime("%Y-%m-%d").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, title: &str) -> SessionSummary {
        serde_json::from_value(json!({
            "resource": format!("ahp-session:/{id}"),
            "title": title,
            "status": 1,
            "provider": "sepulkit",
            "createdAt": "2026-01-01T00:00:00.000Z",
            "modifiedAt": "2026-01-01T00:00:00.000Z",
        }))
        .unwrap()
    }

    #[test]
    fn a_name_leads_to_what_the_user_means() {
        let list = [
            session("0198c2de-0000-7000-8000-00000000add1", "Fix the build"),
            session("0198c2de-0000-7000-8000-00000000beef", "Add a test"),
            session("0198c2de-0000-7000-8000-00000000cafe", "Fix"),
        ];
        let find = |name: &str| {
            let found = fitting(&list, name).into_iter();
            found.map(|it| it.title.as_str()).collect::<Vec<_>>()
        };
        assert_eq!(find("beef"), ["Add a test"]);
        assert_eq!(find("0198C2DE-0000-7000-8000-00000000BEEF"), ["Add a test"]);
        // Not the one with "add" in its ID.
        assert_eq!(find("add"), ["Add a test"]);
        // All of the title is better than a part of another one.
        assert_eq!(find("fix"), ["Fix"]);
        assert_eq!(find("0198c2de").len(), 3);
        assert_eq!(find("nothing"), [""; 0]);

        let list = [session("Alpha", "1"), session("alpha", "2")];
        let find = |name: &str| fitting(&list, name).len();
        assert_eq!(fitting(&list, "alpha")[0].title, "2");
        assert_eq!(fitting(&list, "Alpha")[0].title, "1");
        // That's all an agent knows of its own session.
        let id = id_of("Alpha").to_string();
        assert_eq!(fitting(&list, &id)[0].title, "1");
        assert_eq!([find("alpha"), find("ALPHA")], [1, 2]);
    }

    #[test]
    fn the_list_says_what_a_model_costs() {
        let models = [json!({ "input": 0.28, "output": 1.1 }), Value::Null].map(|prices| {
            let model = json!({
                "id": "one/a", "provider": "sepulkit", "name": "A",
                "_meta": { "sepulkit": { "prices": prices } },
            });
            serde_json::from_value::<SessionModelInfo>(model).unwrap()
        });
        let lines = lines_of(models.iter(), None);
        let lines: Vec<_> = lines.iter().map(|line| line.trim()).collect();
        let id = "one/a                        A";
        assert_eq!(lines, [&format!("{id}  $0.28 in, $1.10 out"), id]);
    }

    #[test]
    fn another_source_changes_no_names() {
        let model = |id: &str| -> SessionModelInfo {
            let model = json!({ "id": id, "provider": "sepulkit", "name": id.to_uppercase() });
            serde_json::from_value(model).unwrap()
        };
        let source = |id: &str| ModelSource {
            id: id.into(),
            name: id.into(),
            problem: None,
            needs_key: false,
            models: 0,
            keys: None,
        };
        let sources = [source("one"), source("two")];
        let own = ["claude-opus", "gpt", "gpt-luna"].map(model);
        let others = [
            "one/claude-opus",
            "one/claude-haiku",
            "two/claude-haiku",
            "two/meta/llama",
        ];
        let others = others.map(model);
        let all = [&own[..], &others].concat();
        let find = |models: &[SessionModelInfo], name: &str| {
            let found = find_model(models, &sources, name);
            found.map_or("none or several".into(), |it| it.id.clone())
        };
        for (name, alone, with_others) in [
            ("claude-opus", "claude-opus", "claude-opus"),
            ("OPUS", "claude-opus", "claude-opus"),
            ("gpt", "gpt", "gpt"),
            ("GP", "none or several", "none or several"),
            ("one/opus", "none or several", "one/claude-opus"),
            ("two/haiku", "none or several", "two/claude-haiku"),
            // Nobody else has that one.
            ("llama", "none or several", "two/meta/llama"),
            ("haiku", "none or several", "none or several"),
            ("one/gpt", "none or several", "none or several"),
        ] {
            assert_eq!(find(&own, name), alone, "{name}");
            assert_eq!(find(&all, name), with_others, "{name}");
        }
        assert_eq!(find(&others, "opus"), "one/claude-opus", "without Copilot");
    }

    #[test]
    fn the_last_session_is_one_that_was_used_in_sepulkit() {
        let imported = |id: &str, continued| {
            let import = ImportExtra {
                from: "copilot".into(),
                client: ImportClient::Cli,
                continued,
                is_coming: false,
                problem: None,
            };
            let extra = SessionExtra {
                import: Some(import),
                ..SessionExtra::default()
            };
            SessionSummary {
                meta: extension::to_meta(&extra),
                ..session(id, "")
            }
        };
        let archived = SessionSummary {
            status: (SessionStatus::Idle | SessionStatus::IsArchived).bits(),
            ..session("archived", "")
        };
        let list = [
            archived,
            imported("new", false),
            imported("continued", true),
            session("own", ""),
        ];
        let last = |list: &[SessionSummary]| latest(list).map(|it| it.resource.clone());
        assert_eq!(last(&list).unwrap(), "ahp-session:/continued");
        assert_eq!(last(&list[..2]).unwrap(), "ahp-session:/new");
        assert_eq!(last(&list[..1]), None);
    }

    #[test]
    fn ago_gives_every_form() {
        let now: jiff::Timestamp = "2026-06-10T12:00:00Z".parse().unwrap();
        let before = |secs: i64| {
            jiff::Timestamp::from_second(now.as_second() - secs)
                .unwrap()
                .to_string()
        };
        let ago = |secs: i64| ago_from(&before(secs), now);

        // Just now, and a time in the future, too.
        assert_eq!(ago(0), "now");
        assert_eq!(ago(59), "now");
        assert_eq!(ago(-3_600), "now");
        // Minutes, from one minute on.
        assert_eq!(ago(60), "1 min ago");
        assert_eq!(ago(119), "1 min ago");
        assert_eq!(ago(3_599), "59 min ago");
        // Hours.
        assert_eq!(ago(3_600), "1 h ago");
        assert_eq!(ago(86_399), "23 h ago");
        // Days, singular and plural.
        assert_eq!(ago(86_400), "1 day ago");
        assert_eq!(ago(2 * 86_400 - 1), "1 day ago");
        assert_eq!(ago(2 * 86_400), "2 days ago");
        assert_eq!(ago(29 * 86_400), "29 days ago");
        // Up to 30 days, counted in days. From then on, the date.
        assert_eq!(ago(30 * 86_400 - 1), "29 days ago");
        assert_eq!(ago(30 * 86_400), "2026-05-11");
        assert_eq!(ago(31 * 86_400), "2026-05-10");
        // Anything that isn't a time gives nothing.
        assert_eq!(ago_from("yesterday", now), "");
    }

    #[test]
    fn any_id_can_be_shortened() {
        assert_eq!(short_id("0198c2de-0000-7000-8000-00000000beef"), "0000beef");
        assert_eq!(short_id("größer-als-ä"), "er-als-ä");
        assert_eq!(short_id("ä"), "ä");
    }
}
