//! The background process that runs the agents. See the library for how it works.

use std::{process::ExitCode, sync::Arc};

use async_trait::async_trait;
use kedge_core::model::{
    ModelError, ModelErrorKind, ModelInfo, ModelProvider, ModelRequest, ReplyStream,
};
use kedge_host::{Account, Parts, ShowCode};

fn main() -> ExitCode {
    kedge_host::main(|_| {
        Ok(Parts {
            models: Arc::new(NotYet),
            account: Arc::new(NotYet),
            tools: Vec::new(),
        })
    })
}

/// Stands in for the parts that are still being built.
struct NotYet;

const NOT_YET: &str = "This version of Kedge can't use any models yet.";

#[async_trait]
impl ModelProvider for NotYet {
    async fn models(&self) -> Result<Vec<ModelInfo>, ModelError> {
        Err(not_yet())
    }

    async fn reply(&self, _: ModelRequest) -> Result<ReplyStream, ModelError> {
        Err(not_yet())
    }
}

fn not_yet() -> ModelError {
    ModelError {
        kind: ModelErrorKind::Rejected,
        message: NOT_YET.into(),
        retry_after: None,
    }
}

#[async_trait]
impl Account for NotYet {
    async fn find(&self) -> Result<Option<Option<String>>, String> {
        Ok(None)
    }

    async fn sign_in(&self, _: ShowCode) -> Result<Option<String>, String> {
        Err(NOT_YET.into())
    }

    async fn sign_out(&self) -> Result<(), String> {
        Ok(())
    }
}
