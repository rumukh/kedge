//! Which models there are, and how to call them.

use std::sync::Arc;

use async_trait::async_trait;
use reqwest::{
    Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use sepulkit_core::{
    message::Cost,
    model::{ModelError, ModelErrorKind, ModelInfo},
};

use crate::{api::Api, company::Company, error::error};

/// Where models and the credentials for them come from.
#[async_trait]
pub trait Access: Send + Sync {
    /// Every model that can be called.
    async fn models(&self) -> Result<Vec<Arc<Model>>, ModelError>;

    /// One of them. Has to be fast, because every request asks for it.
    async fn model(&self, id: &str) -> Result<Arc<Model>, ModelError>;

    /// The server has refused the credential of `refused`. Returns the same model with the
    /// current one, which may be the one that was refused.
    async fn renew(&self, refused: &Arc<Model>) -> Result<Arc<Model>, ModelError>;
}

/// A model and how to call it.
#[derive(Clone, Debug)]
pub struct Model {
    pub info: ModelInfo,
    /// What its server calls it. Its [ID](ModelInfo::id) can have more in it, such as where it's from.
    pub name_there: String,
    /// Whose thoughts it can read, beside its own. They're sealed, so no other company can, and sometimes
    /// not even another model of the same one. `None` stands for Copilot.
    ///
    /// It's stored with every reply, so for the same model, it must never change.
    pub origin: Option<String>,
    /// Who takes money for it, with a key that the user has there. `None` if it's part of something else, such
    /// as the user's plan at GitHub.
    pub company: Option<&'static Company>,
    pub endpoint: Endpoint,
    /// In which role it gets the system prompt over [`Api::Responses`]. OpenAI wants `developer`. Some others
    /// don't know that one, and the model never sees what it says.
    pub system_role: &'static str,
    /// A Claude model that decides by itself how much to think. The effort only guides it.
    pub adaptive_thinking: bool,
    /// What counts if a request says no effort.
    pub default_effort: Option<String>,
    /// Whether the model understands that the effort changes within a conversation. If it doesn't,
    /// a new effort counts for the whole request, and the server's cache is of no use for it.
    pub can_change_effort: bool,
    /// Whether a GPT can be told how to use its cache. Others refuse a request that tries to.
    pub has_cache_options: bool,
    /// Whether the model still gets its thoughts when a new prompt follows. If it doesn't, a reply that
    /// has to [make way](sepulkit_core::model::MakeWay) can't end after a thought alone, because
    /// nothing would be left of it.
    pub keeps_thoughts: bool,
    /// What a token of a request costs if there's nothing [about a cache](ModelInfo::cache_prices), and
    /// what one of a reply costs. `None` if nobody knows.
    pub input_price: Option<Cost>,
    pub output_price: Option<Cost>,
    /// What a token costs that the server has to put into its cache, but only
    /// [for a short time](ModelInfo::short_cache_minutes).
    pub short_cache_price: Option<Cost>,
}

impl Model {
    /// What its replies are marked with, see
    /// [`NativeReply::api`](sepulkit_core::message::NativeReply::api). It gets those back exactly as they
    /// came that have the same mark.
    pub(crate) fn mark(&self) -> String {
        let api = self.endpoint.api.name();
        match &self.origin {
            None => api.into(),
            Some(origin) => format!("{api}@{origin}"),
        }
    }

    /// Whether its server refuses a thought if anything in front of it has changed, and with that, the whole
    /// request. That's so with Claude's newest models. Copilot's server leaves out such a thought by itself.
    pub(crate) fn binds_thoughts(&self) -> bool {
        self.company.is_some() && self.keeps_thoughts && self.endpoint.api == Api::Messages
    }

    /// See [`Company::sends_on`].
    pub(crate) fn is_sent_on(&self) -> bool {
        self.company.is_some_and(|company| company.sends_on)
    }
}

/// Where a model is and what has to be sent with every request, including the credential.
///
/// Printing it never shows the credential.
#[derive(Clone, Debug)]
pub struct Endpoint {
    pub(crate) api: Api,
    pub(crate) url: Url,
    /// All marked as sensitive, so that their values are never printed.
    pub(crate) headers: HeaderMap,
    pub(crate) secrets: Secrets,
}

/// Credentials. Printing them shows nothing.
#[derive(Clone)]
pub(crate) struct Secrets(Vec<Arc<str>>);

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<hidden>")
    }
}

impl Secrets {
    pub fn new(all: impl IntoIterator<Item = String>) -> Self {
        let all = all.into_iter().filter(|secret| !secret.is_empty());
        Self(all.map(Arc::from).collect())
    }

    /// Removes them from a text.
    pub fn hide(&self, text: &str) -> String {
        let hide = |text: String, secret: &Arc<str>| text.replace(&**secret, "<hidden>");
        self.0.iter().fold(text.to_owned(), hide)
    }
}

impl Endpoint {
    /// `base` is the address without the path of the API. It has to use HTTPS, unless it's on
    /// this machine.
    ///
    /// `secrets` are the credentials among the headers. They get removed from everything that a
    /// server says before anyone can see it.
    pub fn new(
        api: Api,
        base: &str,
        headers: impl IntoIterator<Item = (String, String)>,
        secrets: Vec<String>,
    ) -> Result<Self, ModelError> {
        let unusable = |what: &str| {
            error(
                ModelErrorKind::Protocol,
                format!("The model's address is unusable: {what}."),
            )
        };
        let url = Url::parse(&format!("{}{}", base.trim_end_matches('/'), api.path()))
            .map_err(|_| unusable("it can't be read"))?;
        let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
        if url.scheme() != "https" && !local {
            return Err(unusable("it doesn't use HTTPS"));
        }
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            let (Ok(name), Ok(mut value)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(&value),
            ) else {
                return Err(unusable("one of its headers is broken"));
            };
            value.set_sensitive(true);
            map.insert(name, value);
        }
        Ok(Self {
            api,
            url,
            headers: map,
            secrets: Secrets::new(secrets),
        })
    }

    pub fn api(&self) -> Api {
        self.api
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(base: &str) -> Result<Endpoint, ModelError> {
        Endpoint::new(
            Api::Messages,
            base,
            [("Authorization".into(), "Bearer gho_madeup".into())],
            vec!["gho_madeup".into()],
        )
    }

    #[test]
    fn a_credential_is_never_printed() {
        let endpoint = endpoint("https://models.example/v2/").unwrap();

        assert_eq!(
            endpoint.url.as_str(),
            "https://models.example/v2/v1/messages"
        );
        assert!(!format!("{endpoint:?}").contains("madeup"));
        assert_eq!(
            endpoint.secrets.hide("401: gho_madeup isn't valid"),
            "401: <hidden> isn't valid"
        );
    }

    #[test]
    fn a_credential_is_only_sent_encrypted() {
        assert!(endpoint("http://models.example").is_err());
        assert!(endpoint("http://127.0.0.1.example").is_err());
        assert!(endpoint("http://127.0.0.1:8080").is_ok());
    }
}
