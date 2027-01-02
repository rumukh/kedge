//! New sessions, and what the user can choose for each one: its folder, whether they trust that, its
//! model, and whether it asks them.
//!
//! A new session is a conversation like any other, but its device only hears of it with the first
//! prompt. Until then, what the user has chosen is a part of the draft, see [`Start`].

use std::time::{Duration, Instant};

use ahp_types::state::{ModelSelection, SessionModelInfo};
use sepulkit_desktop::{
    automations::own_choice,
    folder::{ABOUT_CHATS, Folder, Paths, Workplace},
    host::{self, Host},
    key::{HostId, SessionKey},
    note::Note,
    sessions::Entry,
    store::Start,
    words,
    work::NoFolder,
};
use sepulkit_link::extension::{ModelExtra, SessionExtra, select_model, with_context};
use tokio::time::sleep;

use super::Core;
use crate::{
    message::{self, AllowsAll, Choice, Folders, Model, Move, Scope, Show, Way},
    talk::Talk,
};

/// If a device says faster than this what's in a folder, nobody has to read that it's coming.
const PATIENCE: Duration = Duration::from_millis(400);

impl Core {
    // Folders.

    /// Shows the folders to choose from. Only the last question counts.
    pub(super) fn look_into(&mut self, id: HostId, folder: Option<String>) {
        self.looks += 1;
        let Some(host) = self.host(&id) else { return };
        let paths = host.paths.clone();
        let Some(folder) = folder else {
            let recent = host.sessions.folders().into_iter();
            let folders: Vec<_> = recent.map(|folder| show(folder, &paths)).collect();
            let has_chats = host.has_chats() == Some(true);
            // Where nobody has worked yet, the home folder is a good start.
            if folders.is_empty() && !has_chats && host.is_connected() {
                return self.look_into(id, Some("~".into()));
            }
            let folders = Folders::Recent { folders };
            return self.tell(Show::Folders { host: id, folders });
        };
        let home = paths.home.as_ref().filter(|_| folder == "~");
        let folder = home.map_or(folder, |home| home.as_str().to_owned());
        let Some(uri) = paths.uri_to_list(&folder) else {
            let text = "This isn't the path of a folder.".into();
            return self.tell(Show::Problem { text });
        };
        let link = host.link.clone();
        let place = host.on();
        let number = self.looks;
        let late = (id.clone(), folder.clone(), paths.clone());
        self.spawn(sleep(PATIENCE), move |core, ()| {
            if core.looks == number {
                let (host, folder, paths) = late;
                let folders = inside(&folder, None, &paths);
                core.tell(Show::Folders { host, folders });
            }
        });
        let ask = async move { link.folders_in(&uri).await };
        self.spawn(ask, move |core, names| {
            if core.looks == number {
                core.looks += 1;
                let names = names.map_err(|problem| explain(problem, &place));
                let folders = inside(&folder, Some(names), &paths);
                core.tell(Show::Folders { host: id, folders });
            }
        });
    }

    /// The user has chosen a folder, for a new session or for this one. Or they don't want any.
    pub(super) fn work_in(&mut self, id: HostId, folder: &str, session: Option<SessionKey>) {
        let Some(host) = self.host(&id) else { return };
        let is_new = session.as_ref().is_none_or(|it| self.is_new(it));
        if folder.is_empty() {
            let refusal = || host.refusal(Instant::now()).filter(|_| !is_new);
            let problem = host.only_watched().or_else(refusal);
            return match problem.or_else(|| host.chat_obstacle()) {
                Some(text) => self.tell(Show::Problem { text }),
                None => self.has_found(id, session, Workplace::Chat),
            };
        }
        // Somebody has worked in it, so most likely it's still there. The device isn't, but that's no
        // reason to wait before writing the first prompt.
        if is_new && !host.is_connected() && host.only_watched().is_none() {
            let place = Workplace::Folder(Folder::new(folder));
            return self.has_found(id, session, place);
        }
        if let Some(text) = host.refusal(Instant::now()) {
            return self.tell(Show::Problem { text });
        }
        let (paths, link, place) = (host.paths.clone(), host.link.clone(), host.on());
        let Some(uri) = paths.entered(folder) else {
            let text = explain(NoFolder::Nothing, &place);
            return self.tell(Show::Problem { text });
        };
        let find = async move { link.find_folder(&uri).await };
        self.spawn(find, move |core, found| {
            let found = found.and_then(|uri| paths.folder(&uri).ok_or(NoFolder::Nothing));
            match found {
                Ok(folder) => core.has_found(id, session, Workplace::Folder(folder)),
                Err(problem) => {
                    let text = explain(problem, &place);
                    core.tell(Show::Problem { text });
                }
            }
        });
    }

    fn has_found(&mut self, id: HostId, session: Option<SessionKey>, place: Workplace) {
        match session {
            Some(session) if !self.is_new(&session) => self.move_to(&session, &place),
            session => {
                let session = session.unwrap_or_else(|| SessionKey::fresh(&id));
                let path = match &place {
                    Workplace::Folder(folder) => folder.as_str().to_owned(),
                    Workplace::Chat => String::new(),
                };
                self.start_in(&session, place);
                self.tell(Show::Begun {
                    session,
                    folder: path,
                });
            }
        }
    }

    /// The agent of a session that's there already works here from now on.
    fn move_to(&mut self, session: &SessionKey, place: &Workplace) {
        if let Some(talk) = self.talk(session) {
            talk.moved_to = match place {
                Workplace::Folder(folder) => Some(folder.clone()),
                Workplace::Chat => None,
            };
        }
        let Some(host) = self.host(&session.host) else {
            return;
        };
        let uri = match place {
            Workplace::Chat => None,
            Workplace::Folder(folder) => match folder.uri() {
                Some(uri) => Some(uri),
                None => return,
            },
        };
        let (link, session) = (host.link.clone(), session.session.clone());
        self.try_to(async move { link.move_session(&session, uri).await });
    }

    // New sessions.

    pub(super) fn is_new(&self, session: &SessionKey) -> bool {
        let mut desks = self.desks.iter();
        desks.any(|desk| desk.session == *session && desk.start.is_some())
    }

    fn start_in(&mut self, session: &SessionKey, place: Workplace) {
        let desk = self.desk(session);
        // The first prompt is already on its way to the last one.
        if desk.start.is_none() || desk.outbox.is_empty() {
            let old = desk.start.take().unwrap_or_default();
            desk.start = Some(Start {
                model: old.model,
                ..Start::at(place)
            });
            self.start_changed(session);
        }
    }

    fn start_changed(&mut self, session: &SessionKey) {
        self.save_desk(session);
        self.list_news.note();
        if let Some(talk) = self.talk(session) {
            talk.about.note();
        }
    }

    /// The user goes on with a new session. If there's nothing in it yet, only Kotlin knows it after
    /// a restart.
    pub(super) fn start_again(&mut self, session: &SessionKey, folder: String) {
        let host = self.host(&session.host);
        let is_there = host.is_none_or(|host| host.sessions.get(&session.session).is_some());
        if !is_there && !self.is_new(session) {
            let place = match folder.is_empty() {
                true => Workplace::Chat,
                false => Workplace::Folder(Folder::new(folder)),
            };
            self.start_in(session, place);
        }
    }

    /// Nobody needs a new session in which there's nothing.
    pub(super) fn forget_if_empty(&mut self, session: &SessionKey) {
        let is_it = |desk: &crate::desk::Desk| desk.session == *session && desk.is_empty();
        if self.is_new(session) && self.desks.iter().any(is_it) {
            self.desks.retain(|desk| !is_it(desk));
            self.talks.retain(|talk| talk.key != *session);
        }
    }

    /// Sessions that were new are there now, so they're like all others.
    pub(super) fn settle(&mut self, id: &HostId) {
        let Some(host) = self.hosts.iter().find(|host| host.id == *id) else {
            return;
        };
        let new = self.desks.iter_mut();
        let new = new.filter(|desk| desk.session.host == *id && desk.start.is_some());
        let mut changed = Vec::new();
        for desk in new {
            let session = &desk.session.session;
            let is_there = host.sessions.get(session).is_some() || host.session(session).is_some();
            if is_there {
                desk.start = None;
                changed.push((desk.session.clone(), true));
                continue;
            }
            // Once the host knows that the folder is trusted, only the host counts. Otherwise, this
            // would give trust again that the user has taken back somewhere else.
            let Some(start) = &mut desk.start else {
                continue;
            };
            let folder = start.folder.as_ref().filter(|_| start.has_trusted);
            if folder.is_some_and(|folder| host.trusts(folder)) {
                start.has_trusted = false;
                changed.push((desk.session.clone(), false));
            }
        }
        for (session, is_there) in changed {
            self.start_changed(&session);
            if is_there && self.talk(&session).is_some_and(|talk| talk.is_open) {
                self.follow(&session);
            }
        }
    }

    // What the user chooses.

    pub(super) fn trust(&mut self, session: &SessionKey, is_trusted: bool) {
        let Some(host) = self.host(&session.host) else {
            return;
        };
        let (link, is_connected) = (host.link.clone(), host.is_connected());
        let entry = host.sessions.get(&session.session);
        let known = entry.and_then(|entry| entry.folder.clone());
        if !self.is_new(session) {
            match known.filter(|_| is_trusted) {
                Some(folder) => {
                    self.try_to(async move { link.trust(&folder, true).await.map(drop) });
                }
                None => self.hide_trust(session),
            }
            return;
        }
        let Some(start) = &mut self.desk(session).start else {
            return;
        };
        // It counts at once. The first prompt makes sure that the host knows it before the agent
        // starts.
        (start.has_trusted, start.has_declined) = (is_trusted, !is_trusted);
        let folder = start.folder.clone().filter(|_| is_trusted && is_connected);
        self.start_changed(session);
        if let Some(folder) = folder {
            self.try_to(async move { link.trust_before_prompt(&folder).await });
        }
    }

    /// The user wants to be asked every time.
    fn hide_trust(&mut self, session: &SessionKey) {
        let Some(host) = self.hosts.iter().find(|host| host.id == session.host) else {
            return;
        };
        let mut talks = self.talks.iter_mut();
        let Some(talk) = talks.find(|talk| talk.key == *session) else {
            return;
        };
        let notes = notes(host, talk);
        let trust = notes
            .iter()
            .filter(|note| matches!(note, Note::Untrusted { .. }));
        talk.hidden
            .extend(trust.map(|note| note.text(host.place())));
        talk.about.note();
    }

    /// Everything is allowed here, and the user doesn't want that any more.
    pub(super) fn ask_again(&self, session: &SessionKey) {
        let Some(host) = self.host(&session.host) else {
            return;
        };
        if let Some(text) = host.refusal(Instant::now()) {
            return self.tell(Show::Problem { text });
        }
        let (link, session) = (host.link.clone(), session.session.clone());
        let for_all_runs = scope(host, &session) == Scope::AllRuns;
        let said = own_choice(host, &session, false, for_all_runs);
        self.try_to(async move { link.allow_all(&session, false, said).await });
    }

    pub(super) fn use_model(&mut self, session: &SessionKey, choice: &Choice) {
        let mut model = select_model(&choice.model, choice.level.as_deref());
        if let Some(context) = &choice.context {
            model = with_context(model, context);
        }
        if self.is_new(session) {
            let desk = self.desk(session);
            if let Some(start) = desk.start.as_mut().filter(|_| desk.outbox.is_empty()) {
                start.model = Some(model);
                self.start_changed(session);
            }
            return;
        }
        let Some(host) = self.host(&session.host) else {
            return;
        };
        if let Some(text) = host.refusal(Instant::now()) {
            return self.tell(Show::Problem { text });
        }
        let (link, chat) = (host.link.clone(), session.chat());
        self.try_to(async move { link.use_model(&chat, model).await });
    }

    pub(super) fn tell_models(&self, id: &HostId) {
        if let Some(host) = self.host(id) {
            let models = host.models.iter();
            let models = models.map(|model| describe_model(model, host)).collect();
            self.tell(Show::Models {
                host: id.clone(),
                models,
            });
        }
    }
}

fn show(folder: Folder, paths: &Paths) -> message::Folder {
    message::Folder {
        name: folder.name().to_owned(),
        shown: paths.show(&folder),
        path: folder.as_str().to_owned(),
    }
}

/// What's in a folder. `names` is missing as long as nobody knows it.
fn inside(folder: &str, names: Option<Result<Vec<String>, String>>, paths: &Paths) -> Folders {
    let is_coming = names.is_none();
    let (mut names, problem) = match names {
        None => (Vec::new(), None),
        Some(Ok(names)) => (names, None),
        Some(Err(problem)) => (Vec::new(), Some(problem)),
    };
    // Hardly anybody looks for these.
    names.sort_by_key(|name| name.starts_with(['.', '$']));
    let folders = names.into_iter().map(|name| {
        let path = paths.enter(folder, &name);
        message::Folder {
            shown: paths.show(&Folder::new(path.as_str())),
            name,
            path,
        }
    });
    let is_above_all = paths.is_above_all(folder);
    let mut this = show(Folder::new(folder), paths);
    if is_above_all {
        (this.name, this.shown) = ("Drives".into(), String::new());
    }
    Folders::Inside {
        folder: this,
        can_work: !is_above_all && problem.is_none(),
        above: paths.above(folder),
        folders: folders.collect(),
        is_coming,
        problem,
    }
}

/// `on` says on which device, if it isn't this one.
fn explain(problem: NoFolder, on: &str) -> String {
    match problem {
        NoFolder::Nothing => format!("There's no such folder{on}."),
        NoFolder::File => "This is a file and not a folder.".into(),
        NoFolder::Unknown(problem) => problem,
    }
}

pub(super) fn describe_model(model: &SessionModelInfo, host: &Host) -> Model {
    let tokens = model.max_prompt_tokens.or(model.max_context_window);
    let tokens = tokens.and_then(|tokens| u64::try_from(tokens).ok());
    let levels = host::levels(model).into_iter().map(str::to_owned);
    let contexts = host::contexts(model).into_iter();
    Model {
        id: model.id.clone(),
        name: host.name_of(model),
        size: tokens.map_or_else(String::new, |it| format!("{} tokens", words::tokens(it))),
        levels: levels.collect(),
        contexts: contexts
            .map(|context| message::Context {
                tier: context.tier,
                label: context.label,
                about: context.about,
                is_default: context.is_default,
            })
            .collect(),
        price: ModelExtra::of(model).prices.map(|prices| prices.words()),
        source: host.source_of(&model.id).map(|source| source.id.clone()),
    }
}

pub(super) fn describe_choice(choice: &ModelSelection, host: &Host) -> Choice {
    let contexts = host.model(&choice.id).map(host::contexts);
    let contexts = contexts.unwrap_or_default();
    Choice {
        model: choice.id.clone(),
        level: host::level(choice).map(str::to_owned),
        context: host::context(choice, &contexts).map(|context| context.tier.clone()),
    }
}

pub(super) fn allows_all(host: &Host, session: &SessionExtra) -> AllowsAll {
    match (host.allows_all_in(session), host.allows_all()) {
        (false, _) => AllowsAll::No,
        (true, false) => AllowsAll::Here,
        (true, true) => AllowsAll::Everywhere,
    }
}

pub(super) fn scope(host: &Host, session: &str) -> Scope {
    let is_run = |entry: &Entry| entry.automation.is_some();
    match host.said_in(session).for_all_runs {
        true => Scope::AllRuns,
        false if host.sessions.get(session).is_some_and(is_run) => Scope::Run,
        false => Scope::Session,
    }
}

pub(super) fn text(note: &Note, place: Option<&str>, allows_all: AllowsAll) -> String {
    if let Note::NeedsKey { source, problem } = note {
        let place = place.unwrap_or("the computer");
        return format!(
            "{problem} A new one is entered on {place}: in the settings of Sepulkit, or with `sepulkit source add \
             {source}`."
        );
    }
    match allows_all {
        AllowsAll::No => note.text(place),
        AllowsAll::Here => note.text_without_questions(place, false),
        AllowsAll::Everywhere => note.text_without_questions(place, true),
    }
}

/// What's different if the conversation goes on with another model, by the source of that one.
pub(super) fn moves(host: &Host, session: &SessionExtra) -> Vec<Move> {
    let Some(from) = &session.model else {
        return Vec::new();
    };
    let sources = host.about.iter().flat_map(|about| &about.sources);
    let sources = [None].into_iter().chain(sources.map(Some));
    let moves = sources.filter_map(|source| {
        let price = session.cost_of_new_level.as_ref();
        Some(Move {
            source: source.map(|source| source.id.clone()),
            about: host.about_moving(&from.id, source, price)?,
        })
    });
    moves.collect()
}

/// What they should know before going on with one that's there.
pub(super) fn notes(host: &Host, talk: &Talk) -> Vec<Note> {
    let session = &talk.key.session;
    let mut notes = Note::all(host, session, &talk.chat);
    if let Some(folder) = &talk.moved_to {
        Note::ask_for_trust(&mut notes, folder, host, session);
    }
    notes
}

/// What the user has to say before the first prompt of a new session can go out.
pub(super) fn before_start(host: &Host, start: &Start) -> Option<message::Note> {
    if start.is_chat {
        let obstacle = host.chat_obstacle();
        return Some(message::Note {
            is_obstacle: obstacle.is_some(),
            text: obstacle.unwrap_or_else(|| ABOUT_CHATS.to_owned()),
            way: Way::None,
        });
    }
    let folder = start.folder.as_ref()?;
    if start.has_trusted || start.has_declined || host.trusts(folder) {
        return None;
    }
    let (text, way) = match &host.about {
        Some(_) => {
            let question = Note::untrusted(host, folder);
            let allows_all = allows_all(host, &SessionExtra::default());
            (text(&question, host.place(), allows_all), Way::Trust)
        }
        None => {
            let place = host.place().unwrap_or("the device");
            let text =
                format!("Wait until {place} is there. It knows whether you trust this folder.");
            (text, Way::None)
        }
    };
    Some(message::Note {
        text,
        is_obstacle: true,
        way,
    })
}

/// What the user can do about a note.
pub(super) fn way(note: &Note) -> Way {
    match note {
        Note::Coming(_) => Way::None,
        Note::Untrusted { .. } => Way::Trust,
        // Keys are only entered on computers.
        Note::NoModel(_) | Note::NeedsKey { .. } => Way::Model,
        Note::NoFolder(_) => Way::Folder,
        Note::Old(_) | Note::NotImported(_) => Way::Again,
        Note::Incomplete(_) | Note::Instructions(_) | Note::Failed(_) => Way::Hide,
    }
}

#[cfg(test)]
mod tests {
    use ahp_types::commands::PathStyle;

    use super::*;

    #[test]
    fn a_finger_can_go_from_folder_to_folder() {
        let windows = Paths {
            style: PathStyle::Windows,
            home: Some(Folder::new(r"C:\Users\me")),
        };
        let names = |names: &[&str]| Some(Ok(names.iter().map(|it| (*it).to_owned()).collect()));
        let look = |folder: &str, list| match inside(folder, list, &windows) {
            Folders::Inside {
                folder,
                can_work,
                above,
                folders,
                ..
            } => (folder, can_work, above, folders),
            Folders::Recent { .. } => unreachable!("that's another question"),
        };
        let (here, can_work, above, folders) =
            look(r"C:\Users\me", names(&[".cache", "music", "work"]));
        assert_eq!((&*here.name, &*here.shown, can_work), ("me", "~", true));
        assert_eq!(above.as_deref(), Some(r"C:\Users\"));
        let all: Vec<_> = folders.iter().map(|it| (&*it.name, &*it.path)).collect();
        assert_eq!(
            all,
            [
                ("music", r"C:\Users\me\music\"),
                ("work", r"C:\Users\me\work\"),
                (".cache", r"C:\Users\me\.cache\"),
            ]
        );
        assert_eq!(folders[1].shown, r"~\work");

        let (_, _, above, _) = look(r"C:\", names(&[]));
        assert_eq!(above.as_deref(), Some(r"\"));
        let (drives, can_work, above, folders) = look(r"\", names(&["C:", "D:"]));
        assert_eq!((&*drives.name, can_work, above), ("Drives", false, None));
        assert_eq!(folders[1].path, r"D:\");
    }
}
