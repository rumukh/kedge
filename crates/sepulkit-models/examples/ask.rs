//! Sends one prompt to a model and prints the reply. Without a prompt, lists the models.
//!
//! ```sh
//! cargo run -p sepulkit-models --example ask
//! cargo run -p sepulkit-models --example ask -- claude-haiku-5.5 "Why is the sky blue?"
//! ```
//!
//! It uses the Copilot sign-in of this computer. If there's none, see the example `account`.

mod folder;

use std::{
    env,
    error::Error,
    io::{self, Write},
    sync::Arc,
};

use bytes::Bytes;
use futures_util::StreamExt;
use sepulkit_core::{
    blob::{BlobId, Blobs},
    message::{Author, Message, Part, StopReason, UserMessage},
    model::{Expected, MakeWay, ModelProvider, ModelRequest, ReplyEvent},
};
use sepulkit_models::{Provider, copilot::Copilot};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let models = Provider::new(Copilot::new(folder::folder()?), Arc::new(NoImages))?;
    let mut arguments = env::args().skip(1);
    let Some(model) = arguments.next() else {
        for model in models.models().await? {
            println!("{}: {} by {}", model.id, model.name, model.vendor);
        }
        return Ok(());
    };
    let prompt = UserMessage {
        author: Author::User,
        parts: vec![Part::Text(arguments.collect::<Vec<_>>().join(" "))],
    };
    let request = ModelRequest {
        model,
        effort: None,
        asked: Vec::new(),
        system: "Answer briefly.".into(),
        tools: Arc::new([]),
        history: vec![Arc::new(Message::User(prompt))],
        started_with: 0,
        cache_key: "example".into(),
        max_output_tokens: None,
        once: false,
        short_cache: false,
        expected: Expected::default(),
    };
    let mut reply = models.reply(request, MakeWay::default()).await?;
    while let Some(event) = reply.next().await {
        match event? {
            ReplyEvent::Text(piece) => {
                print!("{piece}");
                io::stdout().flush()?;
            }
            ReplyEvent::Finished(reply) => {
                // Why a model refuses is only in the whole reply.
                if reply.stop == StopReason::Refusal {
                    print!("\n\n{:?}", reply.parts);
                }
                println!("\n\n{:?}, {:?}", reply.stop, reply.usage);
            }
            _ => {}
        }
    }
    Ok(())
}

struct NoImages;

impl Blobs for NoImages {
    fn read(&self, _: &BlobId) -> io::Result<Bytes> {
        Err(io::ErrorKind::NotFound.into())
    }

    fn write(&self, _: &[u8]) -> io::Result<BlobId> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
