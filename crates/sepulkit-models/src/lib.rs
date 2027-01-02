//! Models for the agent, from GitHub Copilot and from others, and the three model APIs.
//!
//! - [`Provider`] sends requests and reads the replies. It speaks the three APIs, but knows
//!   nothing about a sign-in.
//! - [`Access`] says which models there are and how to call them. There's [`Copilot`](copilot::Copilot), and
//!   [`Keyed`] for a [`Company`] where the user has a key.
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
mod company;
pub mod copilot;
mod error;
mod estimate;
mod family;
mod http;
mod keyed;
mod prices;
mod provider;
mod sse;

pub use access::{Access, Endpoint, Model};
pub use api::Api;
pub use company::{ANTHROPIC, Company, Key, OPENROUTER, refused_key};
pub use http::Limits;
pub use keyed::{Keyed, Options as KeyedOptions};
pub use provider::Provider;
