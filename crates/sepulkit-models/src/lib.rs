//! Models for the agent: GitHub Copilot's sign-in, its model list and the three model APIs.
//!
//! The parts are separate, so that later providers can reuse them:
//!
//! - [`Provider`] sends requests and reads the replies. It speaks the three APIs, but knows
//!   nothing about Copilot.
//! - [`Access`] says which models there are and how to call them.
//!   [`Copilot`](copilot::Copilot) is the only one so far.
//!
//! ```no_run
//! # use std::{path::PathBuf, sync::Arc};
//! # use sepulkit_core::{blob::Blobs, model::ModelProvider};
//! # async fn example(folder: PathBuf, blobs: Arc<dyn Blobs>) -> Result<(), Box<dyn std::error::Error>> {
//! use sepulkit_models::{Provider, copilot::Copilot};
//!
//! let copilot = Copilot::new(folder);
//! let models = Provider::new(copilot.clone(), blobs)?;
//! for model in models.models().await? {
//!     println!("{}", model.name);
//! }
//! # Ok(())
//! # }
//! ```

mod access;
mod api;
pub mod copilot;
mod error;
mod estimate;
mod http;
mod provider;
mod sse;

pub use access::{Access, Endpoint, Model};
pub use api::Api;
pub use http::Limits;
pub use provider::Provider;
