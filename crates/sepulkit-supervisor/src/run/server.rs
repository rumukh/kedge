//! The pipe of the supervisor. Hosts stay connected, and clients come with a question.

use std::time::{Duration, Instant};

use sepulkit_link::pipe::{Listener, Stream};
use tokio::{
    sync::{
        mpsc::{UnboundedSender, unbounded_channel},
        oneshot, watch,
    },
    task::JoinSet,
    time::{sleep, timeout},
};

use super::Event;
use crate::{
    client::{self, Read, Write},
    message::{ToClient, ToSupervisor},
};

/// Whoever connects has to say something within this time.
const LONGEST_SILENCE: Duration = Duration::from_secs(10);

/// What everything looks like, and when that was.
pub type Seen = (Instant, ToClient);

/// Runs until it's dropped, and then all connections are closed as well.
pub async fn serve(
    mut listener: Listener,
    inbox: UnboundedSender<Event>,
    status: watch::Receiver<Seen>,
) {
    let mut connections = JoinSet::new();
    let mut number = 0;
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(stream) => {
                    number += 1;
                    connections.spawn(talk(stream, number, inbox.clone(), status.clone()));
                }
                Err(error) => {
                    tracing::warn!(%error, "couldn't accept a connection");
                    sleep(Duration::from_millis(50)).await;
                }
            },
            Some(_) = connections.join_next() => {}
        }
    }
}

async fn talk(
    stream: Stream,
    number: u64,
    inbox: UnboundedSender<Event>,
    status: watch::Receiver<Seen>,
) {
    let (read, mut write) = tokio::io::split(stream);
    let mut lines = client::lines(read);
    let first = timeout(LONGEST_SILENCE, client::read(&mut lines)).await;
    let Ok(Ok(Some(first))) = first else {
        return;
    };
    let hello = match first {
        ToSupervisor::Hello { .. } => first,
        question => return answer_all(question, &mut lines, &mut write, &inbox, &status).await,
    };
    let (to, mut messages) = unbounded_channel();
    let ToSupervisor::Hello { instance, .. } = hello else {
        return;
    };
    let linked = Event::Linked { number, hello, to };
    if inbox.send(linked).is_err() {
        return;
    }
    let say = async {
        while let Some(message) = messages.recv().await {
            if client::write(&mut write, &message).await.is_err() {
                return;
            }
        }
    };
    let hear = async {
        while let Ok(Some(message)) = client::read(&mut lines).await {
            let said = Event::Said {
                number,
                instance,
                message,
            };
            if inbox.send(said).is_err() {
                return;
            }
        }
    };
    tokio::select! {
        () = say => {}
        () = hear => {}
    }
    let _ = inbox.send(Event::Unlinked { number, instance });
}

async fn answer_all(
    mut question: ToSupervisor,
    lines: &mut sepulkit_link::pipe::Lines<Read>,
    write: &mut Write,
    inbox: &UnboundedSender<Event>,
    status: &watch::Receiver<Seen>,
) {
    loop {
        let answer = match question {
            ToSupervisor::Status => {
                let (seen, mut status) = status.borrow().clone();
                if let ToClient::Status { age, .. } = &mut status {
                    *age = seen.elapsed().as_millis() as u64;
                }
                status
            }
            ToSupervisor::Unknown => ToClient::Refused {
                problem: "This version of Sepulkit doesn't know that.".into(),
            },
            question => {
                let (answer, is_answered) = oneshot::channel();
                let _ = inbox.send(Event::Asked { question, answer });
                match is_answered.await {
                    Ok(answer) => answer,
                    Err(_) => return,
                }
            }
        };
        if client::write(write, &answer).await.is_err() {
            return;
        }
        question = match client::read(lines).await {
            Ok(Some(question)) => question,
            _ => return,
        };
    }
}
