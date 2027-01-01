//! What the user can do with extensions. Single commands and the talk both use these.

use std::{fs, path::Path, time::Duration};

use sepulkit_link::{
    client::Event as Happened,
    extensions::{
        self, AboutExtension, ChangeExtension, Changed, ChangedTo, CommandDone, Confirmation,
        EXTENSIONS, Event, ExtensionChange, ExtensionLog, ExtensionSource, ExtensionVersions,
        ExtensionsState, Listed, ListedStatus, ListedVersion, Panel, PanelEvent, PanelState,
        PublishExtension, PublishResult, Question, RunCommand, SetSecret, Suggested, ToolSpec,
        parts::{self, Part},
    },
};
use serde_json::Value;
use similar::TextDiff;
use uuid::Uuid;

use crate::{
    args::PanelAction,
    link::{Link, OrAsk, Result, Talk, is_word},
    work::{ago_since, only_for_users},
};

/// From now on, the mirror knows all extensions.
pub async fn follow(link: &mut Link) -> Result<&ExtensionsState> {
    if link.mirror().extensions.is_none() {
        link.follow(EXTENSIONS).await?;
        link.until(|mirror| mirror.extensions.as_ref().map(drop))
            .await?;
    }
    let extensions = link.mirror().extensions.as_ref();
    extensions.ok_or_else(|| "The host doesn't show its extensions.".into())
}

/// Finds one by its name.
pub async fn find(link: &mut Link, name: &str) -> Result<Listed> {
    find_in(follow(link).await?, name)
}

fn find_in(state: &ExtensionsState, name: &str) -> Result<Listed> {
    if let Some(listed) = state.get(name) {
        return Ok(listed.clone());
    }
    let names = state.extensions.iter().map(|it| it.manifest.name.as_str());
    let names: Vec<&str> = names.collect();
    Err(match names.is_empty() {
        true => format!("There's no extension {name}. There are none yet."),
        false => format!(
            "There's no extension {name}. There is: {}.",
            names.join(", ")
        ),
    })
}

/// `program` is what the user has to write to do something with the same host.
pub fn describe_all(state: &ExtensionsState, program: &str) -> Vec<String> {
    let mut lines: Vec<String> = state.problem.iter().map(|it| format!("! {it}")).collect();
    if state.extensions.is_empty() && lines.is_empty() {
        lines.push(
            "There are no extensions yet. Ask an agent for what you miss in Sepulkit, for example a \
             panel with the state of your checks."
                .into(),
        );
    }
    for listed in &state.extensions {
        lines.push(format!(
            "{:<20} {:>3}  {:<6}  {}",
            listed.manifest.name,
            listed.version,
            status(listed),
            listed.manifest.description
        ));
        lines.extend(troubles(listed, program));
    }
    lines
}

fn status(listed: &Listed) -> &'static str {
    match listed.status {
        ListedStatus::On => "on",
        ListedStatus::Off => "off",
        ListedStatus::Broken => "broken",
        ListedStatus::Other => "unknown",
    }
}

/// What the user should know or do about it.
fn troubles(listed: &Listed, program: &str) -> Vec<String> {
    let name = &listed.manifest.name;
    let setback = listed.setback.as_ref().map(|setback| {
        let what = describe_setback(listed).unwrap_or_default();
        let why = setback.why.lines().next().unwrap_or_default();
        format!("  ! {what} {why}")
    });
    let secrets = listed.missing_secrets.iter().map(|secret| {
        let names = match is_word(name) && is_word(secret) {
            true => format!(" {name} {secret}"),
            false => String::new(),
        };
        format!("  ! It needs {secret}. Enter it with `{program} extension secret{names}`.")
    });
    setback.into_iter().chain(secrets).collect()
}

fn describe_setback(listed: &Listed) -> Option<String> {
    let setback = listed.setback.as_ref()?;
    let broken = setback.version;
    Some(match setback.now {
        Some(now) => format!("Version {broken} didn't work, so version {now} is back."),
        None => format!("Version {broken} doesn't work, and there's no other one."),
    })
}

fn author(author: &extensions::Author) -> String {
    match (&author.title, &author.session) {
        (Some(title), _) => format!("the agent of \"{title}\""),
        (None, Some(_)) => "an agent".into(),
        (None, None) => "you".into(),
    }
}

/// Everything that the user may want to know about one. `program` is the same as in
/// [`describe_all`].
pub fn describe_one(listed: &Listed, program: &str) -> Vec<String> {
    let manifest = &listed.manifest;
    let name = &manifest.name;
    let mut lines = vec![
        format!(
            "{name}, version {} ({}), from {}, {}",
            listed.version,
            status(listed),
            author(&listed.author),
            ago_since(listed.created),
        ),
        format!("  {}", manifest.description),
    ];
    lines.extend(troubles(listed, program));
    let mut section = |title: &str, entries: Vec<String>| {
        if !entries.is_empty() {
            lines.push(title.to_owned());
            lines.extend(entries.iter().map(|entry| format!("  {entry}")));
        }
    };
    let tools = manifest.tools.iter();
    let tools = tools.map(|tool| describe_tool(name, tool));
    section("Tools for agents:", tools.collect());
    let commands = manifest.commands.iter();
    let commands = commands.map(|it| format!("/{name}.{}: {}", it.name, it.title));
    section("Commands:", commands.collect());
    let panels = manifest.panels.iter();
    let panels = panels.map(|it| format!("{name}.{}: {}", it.name, it.title));
    section("Panels:", panels.collect());
    let hooks = manifest.hooks.iter();
    let hooks = hooks.map(|hook| describe_hook(*hook).to_owned());
    section("In the loop of agents:", hooks.collect());
    section("Draws code in:", manifest.renderers.clone());
    let themes = manifest.themes.iter();
    let themes = themes.map(|it| {
        let kind = if it.dark { "dark" } else { "light" };
        format!("{} ({kind})", it.title)
    });
    section("Themes:", themes.collect());
    let may = match Question::new(None, &manifest.needs, "") {
        None => vec!["read the files in the folders of your sessions, and nothing else".into()],
        Some(question) => {
            let wants = question.wants.iter();
            let wants = wants.map(|want| format!("{} (\"{}\")", want.title, want.why));
            wants.chain(question.means.iter().cloned()).collect()
        }
    };
    section("You've allowed it to:", may);
    lines
}

fn describe_tool(extension: &str, tool: &ToolSpec) -> String {
    let parameters = tool.parameters.iter().map(|it| {
        let mark = if it.optional { "?" } else { "" };
        format!("{}{mark}", it.name)
    });
    let parameters = parameters.collect::<Vec<_>>().join(", ");
    let description = tool.description.replace('\n', " ");
    format!("{extension}.{}({parameters}): {description}", tool.name)
}

fn describe_hook(hook: extensions::HookName) -> &'static str {
    use extensions::HookName;
    match hook {
        HookName::BeforePrompt => "can add something to your prompts",
        HookName::BeforeCall => "can refuse calls, or have you look at them first",
        HookName::AfterCall => "can say something about the result of a call",
        HookName::BeforeEnd => "can keep an agent going that thinks it's done",
    }
}

// --- Versions

fn about(extension: &str, version: Option<u32>) -> AboutExtension {
    AboutExtension {
        channel: EXTENSIONS.into(),
        extension: extension.to_owned(),
        version,
    }
}

/// The newest one first.
pub async fn versions(link: &mut Link, name: &str) -> Result<Vec<ListedVersion>> {
    let versions = link.request(extensions::EXTENSION_VERSIONS, about(name, None));
    let ExtensionVersions { versions } = versions.await?;
    Ok(versions)
}

pub fn describe_versions(versions: &[ListedVersion], current: u32) -> Vec<String> {
    let mut lines = Vec::new();
    for version in versions {
        let mark = if version.number == current { '*' } else { ' ' };
        let change = match version.change.is_empty() {
            true => String::new(),
            false => format!(": {}", version.change),
        };
        lines.push(format!(
            "{mark} {:>3}  {:<11}  {}{change}",
            version.number,
            ago_since(version.created),
            author(&version.author),
        ));
        lines.extend(version.changes.iter().map(|it| format!("         {it}")));
        if let Some(why) = &version.broken {
            let why = extensions::quoted(why.lines().next().unwrap_or_default());
            lines.push(format!("       ! It didn't work: {why}"));
        }
    }
    lines
}

pub async fn source(link: &mut Link, name: &str, version: Option<u32>) -> Result<String> {
    let source = link.request(extensions::EXTENSION_SOURCE, about(name, version));
    let ExtensionSource { source } = source.await?;
    Ok(source)
}

/// What a version has changed in the source, compared with the one that it has replaced.
pub async fn diff(link: &mut Link, name: &str, version: Option<u32>) -> Result<String> {
    let number = match version {
        Some(version) => version,
        None => find(link, name).await?.newest,
    };
    let new = source(link, name, Some(number)).await?;
    let versions = versions(link, name).await?;
    let before = versions.iter().find(|it| it.number == number);
    let before = before.and_then(|it| it.follows);
    let old = match before {
        None => String::new(),
        Some(before) => source(link, name, Some(before)).await?,
    };
    // Very different versions can take long, and then a diff that isn't the shortest one will do.
    let mut config = TextDiff::configure();
    let config = config.timeout(Duration::from_secs(1));
    let diff = config.diff_lines(&old, &new);
    let mut diff = diff.unified_diff();
    let before = match before {
        None => "nothing".to_owned(),
        Some(before) => format!("{name}, version {before}"),
    };
    let after = format!("{name}, version {number}");
    Ok(diff.context_radius(3).header(&before, &after).to_string())
}

pub async fn log(link: &mut Link, name: &str) -> Result<Vec<String>> {
    find(link, name).await?;
    let log = link.request(extensions::EXTENSION_LOG, about(name, None));
    let ExtensionLog { lines } = log.await?;
    Ok(lines)
}

// --- Changes

/// Returns what counts now, in words.
pub async fn change(link: &mut Link, name: &str, change: ExtensionChange) -> Result<String> {
    only_for_users()?;
    let params = ChangeExtension {
        id: Uuid::now_v7(),
        channel: EXTENSIONS.into(),
        extension: name.to_owned(),
        change,
        seen: None,
    };
    let changed: ChangedTo = link.request(extensions::CHANGE_EXTENSION, params).await?;
    let version = changed.version.unwrap_or_default();
    Ok(match change {
        ExtensionChange::Undo | ExtensionChange::Version(_) | ExtensionChange::TurnOn => {
            format!("{name} is on, with version {version}.")
        }
        ExtensionChange::TurnOff => format!("{name} is off. What it has saved stays."),
        ExtensionChange::Remove => format!("{name} is gone, with everything it had saved."),
    })
}

/// What it takes to publish something. Each time that the user has to decide something, this
/// goes on where it was.
pub struct Publishing {
    params: PublishExtension,
}

impl Publishing {
    pub fn new(file: &Path, change: String) -> Result<Self> {
        only_for_users()?;
        let source = fs::read_to_string(file)
            .map_err(|error| format!("Can't read {}: {error}.", file.display()))?;
        let name = file.file_name().unwrap_or_default();
        Ok(Self {
            params: PublishExtension {
                id: Uuid::nil(),
                channel: EXTENSIONS.into(),
                source,
                file: Some(name.to_string_lossy().into_owned()),
                change,
                replaces: None,
                approved: None,
            },
        })
    }

    pub async fn go_on(&mut self, link: &mut Link) -> Result<PublishResult> {
        self.params.id = Uuid::now_v7();
        link.request(extensions::PUBLISH_EXTENSION, &self.params)
            .await
    }

    /// The user has said yes to what [`Publishing::go_on`] has returned.
    pub fn accept(&mut self, result: &PublishResult) {
        match result {
            PublishResult::Question(question) => {
                self.params.approved = Some(question.fingerprint.clone());
            }
            PublishResult::Conflict { newest, .. } => self.params.replaces = Some(*newest),
            PublishResult::Published { .. } | PublishResult::Problems { .. } => {}
        }
    }
}

/// What the user has to know before they replace the newest version. `None` if it's their own.
pub async fn describe_conflict(link: &mut Link, name: &str, newest: u32) -> Result<Option<String>> {
    let versions = versions(link, name).await?;
    let theirs = versions.iter().find(|it| it.number == newest);
    if theirs.is_some_and(|it| it.author.session.is_none()) {
        return Ok(None);
    }
    let theirs = theirs.map(|it| author(&it.author)).unwrap_or_default();
    let program = link.program();
    let shown = if is_word(name) { name } else { "" };
    Ok(Some(format!(
        "There's already an extension {name}. Version {newest} is from {theirs}. `{program} \
         extension back {shown}` would bring it back."
    )))
}

/// The server or the program that gets this secret of an extension.
/// Who gets a secret, and whether it's plain text on the device that keeps it.
pub async fn receiver_of(link: &mut Link, name: &str, secret: &str) -> Result<(String, bool)> {
    let state = follow(link).await?;
    let listed = find_in(state, name)?;
    let mut needs = listed.manifest.needs.secrets.iter();
    let need = needs.find(|need| need.name == secret);
    let need = need.ok_or_else(|| format!("{name} doesn't need a secret called {secret}."))?;
    Ok((need.receiver().to_owned(), state.has_plain_secrets))
}

/// Without a value, the host forgets it.
pub async fn set_secret(
    link: &mut Link,
    name: &str,
    secret: &str,
    receiver: String,
    value: Option<String>,
) -> Result<()> {
    only_for_users()?;
    let params = SetSecret {
        id: Uuid::now_v7(),
        channel: EXTENSIONS.into(),
        extension: name.to_owned(),
        secret: secret.to_owned(),
        server: Some(receiver),
        value,
    };
    let set = link.request::<Value>(extensions::SET_SECRET, params);
    set.await.map(drop)
}

// --- Panels and commands

/// The two parts of a name such as `todo.add`.
pub fn split(name: &str) -> Result<(&str, &str)> {
    name.split_once('.')
        .filter(|(extension, inner)| !extension.is_empty() && !inner.is_empty())
        .ok_or_else(|| format!("\"{name}\" isn't complete. Write it like todo.list."))
}

fn panel_uri(talk: &Talk, name: &str) -> Result<String> {
    let (extension, panel) = split(name)?;
    let session = talk.id();
    let panel = Panel {
        extension,
        panel,
        session,
    };
    Ok(panel.uri())
}

/// Shows a panel from now on. Returns once it has everything that it loads.
pub async fn open_panel(link: &mut Link, talk: &Talk, name: &str) -> Result<PanelState> {
    let uri = panel_uri(talk, name)?;
    link.follow(&uri).await?;
    let state = link.until(|mirror| {
        let state = mirror.panels.get(&uri)?;
        (state.tree.is_some() || state.problem.is_some()).then(|| state.clone())
    });
    let state = state.await?;
    let listed = find(link, &state.extension).await?;
    let mut panels = listed.manifest.panels.iter();
    let loads = panels.any(|panel| panel.name == state.panel && panel.refresh.is_some());
    if !loads || state.problem.is_some() {
        return Ok(state);
    }
    let params = PanelEvent {
        id: Uuid::now_v7(),
        channel: uri.clone(),
        event: Event::Refresh,
        confirmed: None,
    };
    let loaded = link.request::<Value>(extensions::PANEL_EVENT, params).await;
    let mut state = link.mirror().panels.get(&uri).cloned().unwrap_or(state);
    if let Err(problem) = loaded {
        state.problem.get_or_insert(problem.to_string());
    }
    Ok(state)
}

pub fn close_panel(link: &mut Link, talk: &Talk, name: &str) {
    if let Ok(uri) = panel_uri(talk, name) {
        link.leave(&uri);
    }
}

pub fn read_part(state: &PanelState) -> Option<Part> {
    Part::read(state.tree.as_ref()?.get()).ok()
}

pub fn describe_panel(state: &PanelState) -> Vec<String> {
    let mut lines = vec![format!("--- {} ({}) ---", state.title, state.extension)];
    if let Some(part) = read_part(state) {
        lines.extend(parts::as_text(&part).lines().map(str::to_owned));
    }
    lines.extend(state.problem.iter().map(|problem| format!("! {problem}")));
    lines
}

/// The question of a panel or a command such as `todo.clear`. The user has to see whose words these
/// are.
pub fn asked_by(name: &str, asked: &Confirmation) -> String {
    let extension = name.split('.').next().unwrap_or(name);
    format!("{extension} asks: {}", extensions::quoted(&asked.question))
}

/// Does what the user would do with a mouse and a keyboard. Returns the panel after that.
///
/// `confirmed` is what they have said yes to.
pub async fn use_panel(
    link: &mut Link,
    talk: &Talk,
    name: &str,
    event: Event,
    confirmed: Option<Confirmation>,
) -> Result<OrAsk<PanelState>> {
    only_for_users()?;
    let uri = panel_uri(talk, name)?;
    let shown = link.mirror().panels.get(&uri).and_then(read_part);
    if let Some(shown) = shown {
        shown.check(&event)?;
    }
    let params = PanelEvent {
        id: Uuid::now_v7(),
        channel: uri.clone(),
        event,
        confirmed,
    };
    let done = link.request_or_ask::<Value>(extensions::PANEL_EVENT, params);
    let done = done.await?;
    // Everything that follows from it has arrived before the answer.
    let state = link.mirror().panels.get(&uri).cloned();
    Ok(done.map(|_| state.unwrap_or_default()))
}

/// Runs a command such as `todo.clear`. The same goes for the question as in [`use_panel`].
pub async fn run_command(
    link: &mut Link,
    talk: &Talk,
    name: &str,
    text: &str,
    confirmed: Option<Confirmation>,
) -> Result<OrAsk<Option<String>>> {
    only_for_users()?;
    let (extension, command) = split(name)?;
    let listed = find(link, extension).await?;
    let mut commands = listed.manifest.commands.iter();
    if !commands.any(|spec| spec.name == command) {
        let commands = listed.manifest.commands.iter();
        let names: Vec<String> = commands
            .map(|it| format!("{extension}.{}", it.name))
            .collect();
        return Err(match names.is_empty() {
            true => format!("{extension} has no commands."),
            false => format!("There's no command {name}. There is: {}.", names.join(", ")),
        });
    }
    let params = RunCommand {
        id: Uuid::now_v7(),
        channel: talk.session.clone(),
        extension: extension.to_owned(),
        command: command.to_owned(),
        text: text.to_owned(),
        confirmed,
    };
    let done = link.request_or_ask(extensions::RUN_COMMAND, params).await?;
    Ok(done.map(|CommandDone { text }| text))
}

/// What the user wants to do in a panel, one after the other. Nothing if they only want to look at
/// it. `shown` is what's in there.
pub fn events_of(action: &PanelAction, shown: &PanelState) -> Result<Vec<Event>> {
    let shown = read_part(shown).unwrap_or(Part::Spacer);
    if let Some(id) = &action.click {
        return Ok(shown.click(id, false));
    }
    if let Some(id) = &action.right_click {
        return Ok(shown.click(id, true));
    }
    if let Some(key) = &action.key {
        return Ok(shown.press(key));
    }
    Ok(change_of(action)?.into_iter().collect())
}

/// The same for fields and lists.
fn change_of(action: &PanelAction) -> Result<Option<Event>> {
    let PanelAction {
        check,
        uncheck,
        set,
        submit,
        select,
        ..
    } = action;
    let pair = |text: &str| {
        let (id, value) = text
            .split_once('=')
            .ok_or_else(|| format!("\"{text}\" needs an ID, a `=` and then the text."))?;
        Ok::<_, String>((id.to_owned(), value.to_owned()))
    };
    let tick = |id: &String, value| Event::Change {
        id: id.clone(),
        value: Changed::Checked(value),
    };
    Ok(if let Some(id) = check {
        Some(tick(id, true))
    } else if let Some(id) = uncheck {
        Some(tick(id, false))
    } else if let Some(text) = set {
        let (id, text) = pair(text)?;
        let value = Changed::Text(text);
        Some(Event::Change { id, value })
    } else if let Some(text) = submit {
        let (id, value) = pair(text)?;
        Some(Event::Submit { id, value })
    } else if let Some(text) = select {
        let (id, key) = pair(text)?;
        Some(Event::Select { id, key })
    } else {
        None
    })
}

// --- News

/// What the user of this session should hear about extensions. `before` is what they knew.
pub fn news(before: &ExtensionsState, event: &Happened, talk: &Talk) -> Vec<String> {
    let Happened::Changed(change) = event else {
        return Vec::new();
    };
    if let Some(suggested) = Suggested::from_action(&change.action) {
        let name = &suggested.extension;
        let panel = suggested
            .panel
            .filter(|_| suggested.session == talk.session);
        let panel = panel.map(|panel| format!("/panel {name}.{panel} shows what the agent means."));
        return panel.into_iter().collect();
    }
    let Some(now) = ExtensionsState::from_action(&change.action) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    for listed in &now.extensions {
        let name = &listed.manifest.name;
        let old = before.get(name);
        let is_new_setback = old.is_none_or(|old| old.setback != listed.setback);
        if listed.setback.is_some() && is_new_setback {
            let what = describe_setback(listed).unwrap_or_default();
            lines.push(format!("! The extension {name}: {what}"));
        } else if listed.status == ListedStatus::On
            && old.is_none_or(|old| old.version != listed.version || old.status != listed.status)
        {
            let version = listed.version;
            lines.push(format!(
                "The extension {name} is live, with version {version}."
            ));
        } else if listed.status == ListedStatus::Off
            && old.is_some_and(|old| old.status == ListedStatus::On)
        {
            lines.push(format!("The extension {name} is off."));
        }
    }
    lines
}
