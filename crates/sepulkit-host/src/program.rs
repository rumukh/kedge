//! The real program: GitHub Copilot's models and Sepulkit's own tools.

use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

use async_trait::async_trait;
use sepulkit_core::{agent::Limits, blob::Blobs, model::ModelErrorKind};
use sepulkit_extensions::{KEY_FILES, SECRET_FILES};
use sepulkit_instructions::UserFolders;
use sepulkit_link::{
    place::{CHANGES, CHATS, DATA, Own, PRICES, PROGRAMS, Place, STRANGERS},
    sources::KeyPage,
    web::{Found, FoundPage},
};
use sepulkit_models::{
    ANTHROPIC, Company, Key, Keyed, KeyedOptions, OPENROUTER, Provider,
    copilot::{self, Copilot, DeviceCode, Options, SignInSource},
};
use sepulkit_store::Store;
use sepulkit_supervisor::run::own_folder;
use sepulkit_tools::{Hidden, Tools};

use crate::{
    Account, FORGET, KEEP_CONTENT, LINGER, LOOK_AT_CLOCK, OVERTIME, Offer, PATIENCE, Parts,
    Programs, SILENCE, Search, SignedIn, User, settings::for_strangers, start,
};

pub fn main() -> ExitCode {
    start::main_with_check(check, parts)
}

/// Whatever else is broken, an agent can repair it if it can run commands and change files.
fn check(_: &Place) -> Result<(), String> {
    Tools::with_programs(Vec::new(), &own_programs(), None, None, Hidden::default())?.try_out()
}

fn parts(place: &Place, store: &Store, hidden: &Hidden) -> Result<Parts, String> {
    let mut options = Options::new(place.folder.join("copilot"));
    options.runtime = env::var_os("SEPULKIT_COPILOT_RUNTIME").map(Into::into);
    let copilot = Copilot::with_options(options);
    let models = Provider::new(copilot.clone(), store.blobs());
    let search = copilot::Search::new(copilot.clone());

    let own = own_files(&place.folder);
    let protected = move |files: Vec<PathBuf>| own.iter().cloned().chain(files).collect();
    let user_folders = UserFolders::of_current_user(place.folder.clone());
    let own_settings = protected(user_folders.files());
    let (saved, strangers) = (Some(place.saved()), Some(for_strangers(place)));
    let hides = hidden.clone();
    let tools = Tools::with_programs(own_settings, &own_programs(), saved, strangers, hides)?;
    tools.guard_keys(key_files(place));
    // Before any session opens. The store is open, so there's no other host.
    for note in tools.finish_changes(place.folder.join(CHANGES)) {
        tracing::warn!("the last host died while it changed files: {note}");
    }
    let tools = Arc::new(tools);
    Ok(Parts {
        programs: programs(),
        access: tools.access(),
        commands: tools.commands(),
        clock: Box::new(jiff::Timestamp::now),
        look_at_clock: LOOK_AT_CLOCK,
        models: Arc::new(models.map_err(|error| error.message)?),
        sources: Vec::new(),
        offers: offers(place, &store.blobs(), None),
        account: Arc::new(CopilotAccount(copilot)),
        search: Arc::new(CopilotSearch(search.map_err(|error| error.message)?)),
        first_use: FIRST_USE,
        tools: tools.all().to_vec(),
        ongoing: tools.ongoing().clone(),
        locks: tools.locks().clone(),
        shell: tools.shell(),
        copilot: sepulkit_import::home(),
        user_folders,
        protect: Box::new({
            let tools = tools.clone();
            move |files| tools.protect(protected(files))
        }),
        clean: Box::new({
            let tools = tools.clone();
            move || tools.clean()
        }),
        warm_up: Box::new(move || tools.warm_up()),
        limits: Limits::default(),
        linger: LINGER,
        patience: PATIENCE,
        forget: FORGET,
        silence: SILENCE,
        overtime: OVERTIME,
        keep_content: KEEP_CONTENT,
    })
}

/// Whose models the user can have with a key. Tests have a server of their own, which gets everything.
pub fn offers(place: &Place, blobs: &Arc<dyn Blobs>, server: Option<&str>) -> Vec<Offer> {
    let offer = |(company, about): (&'static Company, &str)| {
        let (prices, blobs) = (place.folder.join(PRICES), blobs.clone());
        let server = server.map(ToOwned::to_owned);
        Offer {
            id: company.id.into(),
            name: company.name.into(),
            about: about.into(),
            keys: KeyPage {
                address: company.keys.into(),
                advice: company.advice.into(),
            },
            server: server.clone().unwrap_or_else(|| company.address.into()),
            open: Box::new(move |key| {
                let options = KeyedOptions {
                    prices: prices.clone(),
                    server: server.clone(),
                };
                let models = Keyed::new(company, Key::new(key, company)?, options);
                let models = models.and_then(|access| Provider::new(access, blobs.clone()));
                Ok(Arc::new(models.map_err(|error| error.message)?))
            }),
        }
    };
    [
        (&ANTHROPIC, "Claude"),
        (&OPENROUTER, "nearly all models, from many companies"),
    ]
    .map(offer)
    .into()
}

/// The files with keys and passwords of the user. No agent reads one of them without a question.
pub fn key_files(place: &Place) -> Vec<PathBuf> {
    let names = [SECRET_FILES, KEY_FILES].into_iter().flatten();
    names.map(|name| place.folder.join(name)).collect()
}

/// Everything in the folder, except the logs and where agents may write.
fn own_files(folder: &Path) -> Vec<PathBuf> {
    let all = PROGRAMS.iter().chain(&DATA);
    let all = all.filter(|own| !matches!(own, Own::Folder("logs" | "scratch" | CHATS | STRANGERS)));
    all.flat_map(Own::names)
        .map(|name| folder.join(name))
        .collect()
}

/// The folders of programs for agents: `rg`, and `sepulkit` in the same version as this host.
fn own_programs() -> Vec<PathBuf> {
    let own = own_folder();
    own.map_or_else(|_| Vec::new(), |own| vec![own.join("tools"), own])
}

/// The programs for extensions are in the folder of this version, too.
fn programs() -> Programs {
    let here = own_folder().unwrap_or_default();
    let find = |variable: &str, name: &str| {
        let program = here.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        env::var_os(variable).map_or(program, PathBuf::from)
    };
    let engine = find("SEPULKIT_ENGINE", "sepulkit-engine");
    let mut builder = find("SEPULKIT_BUILDER", "sepulkit-builder");
    // While somebody works on Sepulkit, it's in the folder of its own workspace.
    if cfg!(debug_assertions)
        && !builder.exists()
        && let Some(name) = builder.file_name()
        && let Some(root) = here.ancestors().nth(2)
    {
        let own = root.join("crates/sepulkit-builder/target/debug").join(name);
        if own.exists() {
            builder = own;
        }
    }
    let app = Some(find("SEPULKIT_APP", "sepulkit-desktop"));
    Programs {
        engine,
        builder,
        app,
    }
}

const FIRST_USE: &str = "Getting the models. The first time, this downloads GitHub's Copilot \
                         runtime, about 160 MB.";

struct CopilotAccount(Copilot);

#[async_trait]
impl Account for CopilotAccount {
    async fn find(&self) -> Result<Option<SignedIn>, String> {
        match self.0.account().await {
            Ok(account) => Ok(Some(signed_in(account))),
            Err(error) if error.kind == ModelErrorKind::SignInNeeded => Ok(None),
            Err(error) => Err(error.message),
        }
    }

    async fn sign_in(&self, user: &mut dyn User) -> Result<SignedIn, String> {
        let account = self.0.sign_in(&mut Person(user)).await;
        account.map(signed_in).map_err(|error| error.message)
    }

    async fn sign_out(&self) -> Result<bool, String> {
        self.0.sign_out().await.map_err(|error| error.message)
    }
}

struct CopilotSearch(copilot::Search);

#[async_trait]
impl Search for CopilotSearch {
    async fn find(&self, question: &str) -> Result<Found, String> {
        let found = self.0.find(question).await.map_err(|error| error.message)?;
        let page = |page: copilot::FoundPage| FoundPage {
            title: page.title,
            address: page.address,
            changed: page.changed,
            seen: page.seen,
            text: page.text,
        };
        Ok(Found {
            pages: found.pages.into_iter().map(page).collect(),
            other: found.other,
        })
    }
}

fn signed_in(account: copilot::Account) -> SignedIn {
    SignedIn {
        account: Some(account.login),
        through: match account.source {
            SignInSource::Sepulkit => None,
            SignInSource::Copilot => Some("GitHub Copilot's own programs".into()),
            SignInSource::GitHubCli => Some("the GitHub CLI".into()),
            SignInSource::Other(name) => Some(name),
        },
    }
}

struct Person<'a>(&'a mut dyn User);

#[async_trait]
impl copilot::SignIn for Person<'_> {
    async fn show(&mut self, code: DeviceCode) {
        self.0.show(code.url, code.code).await;
    }

    async fn allow_plain_text(&mut self) -> bool {
        self.0.allow_plain_text().await
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, time::Duration};

    use super::*;

    /// Otherwise an extension that may read the home folder could read what's new in a database.
    #[test]
    fn everything_that_the_store_writes_is_protected() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path(), Duration::from_secs(1)).unwrap();
        let _extensions = store.extensions().unwrap();
        store.said().marks().unwrap();
        let own = own_files(folder.path());
        let files = fs::read_dir(folder.path()).unwrap();
        let files: Vec<_> = files.map(|entry| entry.unwrap().path()).collect();
        let is_open = |path: &PathBuf| !own.contains(path) && !path.ends_with("scratch");
        let open: Vec<_> = files.iter().filter(|path| is_open(path)).collect();
        assert!(open.is_empty(), "{open:?}");
        for database in ["extensions.db-wal", "index.db-wal", "said.db-wal"] {
            assert!(files.contains(&folder.path().join(database)), "{database}");
        }
        for name in [SECRET_FILES, KEY_FILES].into_iter().flatten() {
            assert!(own.contains(&folder.path().join(name)), "{name}");
        }
    }
}
