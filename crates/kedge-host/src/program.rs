//! The real program: GitHub Copilot's models and Kedge's own tools.

use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

use async_trait::async_trait;
use kedge_core::model::ModelErrorKind;
use kedge_extensions::SECRET_FILES;
use kedge_instructions::UserFolders;
use kedge_link::place::Place;
use kedge_models::{
    Provider,
    copilot::{self, Copilot, DeviceCode, Options, SignInSource},
};
use kedge_store::Store;
use kedge_tools::Tools;

use crate::{Account, LINGER, PATIENCE, Parts, Programs, SignedIn, User, start};

pub fn main() -> ExitCode {
    start::main_with_check(check, parts)
}

/// Whatever else is broken, an agent can repair it if it can run commands and change files.
fn check(_: &Place) -> Result<(), String> {
    Tools::with_programs(Vec::new(), &own_programs())?.try_out()
}

fn parts(place: &Place, store: &Store) -> Result<Parts, String> {
    let mut options = Options::new(place.folder.join("copilot"));
    options.runtime = env::var_os("KEDGE_COPILOT_RUNTIME").map(Into::into);
    let copilot = Copilot::with_options(options);
    let models = Provider::new(copilot.clone(), store.blobs());

    let own = own_files(&place.folder);
    let protected = move |files: Vec<PathBuf>| own.iter().cloned().chain(files).collect();
    let user_folders = UserFolders::of_current_user(place.folder.clone());
    let tools = Tools::with_programs(protected(user_folders.files()), &own_programs())?;
    let tools = Arc::new(tools);
    Ok(Parts {
        programs: programs(),
        access: tools.access(),
        models: Arc::new(models.map_err(|error| error.message)?),
        account: Arc::new(CopilotAccount(copilot)),
        first_use: FIRST_USE,
        tools: tools.all().to_vec(),
        shell: tools.shell(),
        copilot: kedge_import::home(),
        user_folders,
        protect: Box::new({
            let tools = tools.clone();
            move |files| tools.protect(protected(files))
        }),
        warm_up: Box::new(move || tools.warm_up()),
        linger: LINGER,
        patience: PATIENCE,
    })
}

/// Everything in the folder with something in it, except the logs and `scratch`, where agents may
/// write.
fn own_files(folder: &Path) -> Vec<PathBuf> {
    // A database keeps what's new in files next to it, and others are written to a new file first.
    let names = [
        "bin",
        "blobs",
        "branches",
        "copilot",
        "device-key",
        "devices.json",
        "devices.new",
        "extension-states",
        "extensions.db",
        "extensions.db-shm",
        "extensions.db-wal",
        "host.json",
        "host.new",
        "import",
        "index.db",
        "index.db-shm",
        "index.db-wal",
        "remote-hosts.json",
        "remote-hosts.new",
        "service.lock",
        "sessions",
        "settings.json",
        "versions",
        "websocket-key",
    ];
    let names = names.into_iter().chain(SECRET_FILES);
    names.map(|name| folder.join(name)).collect()
}

/// The folders of programs for agents: `rg`, and `kedge` in the same version as this host.
fn own_programs() -> Vec<PathBuf> {
    let own = env::current_exe().ok();
    let own = own.as_deref().and_then(Path::parent);
    own.map_or_else(Vec::new, |own| vec![own.join("tools"), own.to_owned()])
}

/// The two programs for extensions are next to this one.
fn programs() -> Programs {
    let here = env::current_exe().unwrap_or_default();
    let find = |variable: &str, name: &str| {
        let program = here.with_file_name(format!("{name}{}", env::consts::EXE_SUFFIX));
        env::var_os(variable).map_or(program, PathBuf::from)
    };
    let engine = find("KEDGE_ENGINE", "kedge-engine");
    let mut builder = find("KEDGE_BUILDER", "kedge-builder");
    // While somebody works on Kedge, it's in the folder of its own workspace.
    if cfg!(debug_assertions)
        && !builder.exists()
        && let (Some(name), Some(target)) = (builder.file_name(), here.parent())
        && let Some(root) = target.ancestors().nth(2)
    {
        let own = root.join("crates/kedge-builder/target/debug").join(name);
        if own.exists() {
            builder = own;
        }
    }
    Programs { engine, builder }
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

    async fn sign_out(&self) -> Result<(), String> {
        self.0.sign_out().await.map_err(|error| error.message)
    }
}

fn signed_in(account: copilot::Account) -> SignedIn {
    SignedIn {
        account: Some(account.login),
        through: match account.source {
            SignInSource::Kedge => None,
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

    use kedge_link::place::{DATA, PROGRAMS};

    use super::*;

    /// Otherwise an extension that may read the home folder could read what's new in a database.
    #[test]
    fn everything_that_the_store_writes_is_protected() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path(), Duration::from_secs(1)).unwrap();
        let _extensions = store.extensions().unwrap();
        let own = own_files(folder.path());
        let files = fs::read_dir(folder.path()).unwrap();
        let files: Vec<_> = files.map(|entry| entry.unwrap().path()).collect();
        // There's nothing in `lock`.
        let is_open = |path: &PathBuf| {
            !own.contains(path) && !["lock", "scratch"].iter().any(|name| path.ends_with(name))
        };
        let open: Vec<_> = files.iter().filter(|path| is_open(path)).collect();
        assert!(open.is_empty(), "{open:?}");
        for database in ["extensions.db-wal", "index.db-wal"] {
            assert!(files.contains(&folder.path().join(database)), "{database}");
        }
    }

    /// Otherwise something would stay behind when Kedge is removed.
    #[test]
    fn everything_in_the_folder_has_a_name_that_is_known() {
        for file in own_files(Path::new("kedge")) {
            let name = file.file_name().unwrap().to_str().unwrap();
            let name = name.split('.').next().unwrap();
            let is_known = PROGRAMS.contains(&name) || DATA.contains(&name);
            assert!(is_known, "{name}");
        }
    }
}
