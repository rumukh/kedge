//! The real program: GitHub Copilot's models and Kedge's own tools.

use std::{env, path::PathBuf, process::ExitCode, sync::Arc};

use async_trait::async_trait;
use kedge_core::model::ModelErrorKind;
use kedge_instructions::UserFolders;
use kedge_link::place::Place;
use kedge_models::{
    Provider,
    copilot::{self, Copilot, DeviceCode, Options, SignInSource},
};
use kedge_store::Store;
use kedge_tools::Tools;

use crate::{Account, LINGER, Parts, SignedIn, User, start};

pub fn main() -> ExitCode {
    start::main_with(parts)
}

fn parts(place: &Place, store: &Store) -> Result<Parts, String> {
    let mut options = Options::new(place.folder.join("copilot"));
    options.runtime = env::var_os("KEDGE_COPILOT_RUNTIME").map(Into::into);
    let copilot = Copilot::with_options(options);
    let models = Provider::new(copilot.clone(), store.blobs());

    // Everything in the folder except `scratch`, where agents may write.
    let own = [
        "blobs",
        "branches",
        "copilot",
        "device-key",
        "devices.json",
        "host.json",
        "import",
        "index.db",
        "remote-hosts.json",
        "service.lock",
        "sessions",
        "settings.json",
        "websocket-key",
    ];
    let own = own.map(|name| place.folder.join(name));
    let protected = move |files: Vec<PathBuf>| own.iter().cloned().chain(files).collect();
    let user_folders = UserFolders::of_current_user(place.folder.clone());
    let tools = Arc::new(Tools::new(protected(user_folders.files()))?);
    Ok(Parts {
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
    })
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
