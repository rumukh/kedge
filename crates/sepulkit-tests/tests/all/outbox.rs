//! How prompts of an app get to the host, without any window.

use std::future::ready;

use sepulkit_core::id::PromptId;
use sepulkit_desktop::{
    folder::{Folder, Workplace},
    link::Engine,
    outbox::{Destination, Ended, NewSession, Outbox, Wish},
    work::When,
};
use sepulkit_editor::Outgoing;
use sepulkit_tests::script::{prompt, say};
use serde_json::json;
use uuid::Uuid;

use crate::rig::{Rig, Talk, in_time, text};

#[test]
fn an_app_without_a_window_sends_each_prompt_once() {
    let rig = Rig::with_host();
    let engine = Engine::start().unwrap();
    engine.handle().block_on(async {
        let talk = Talk::named(&Uuid::now_v7().to_string());
        let (link, _updates) = engine.connector().connect(rig.options(), None);
        let to = || Destination {
            link: link.clone(),
            place: None,
            session: talk.session.clone(),
            chat: talk.chat.clone(),
            start: Some(NewSession {
                place: Workplace::Folder(Folder::from_path(&rig.project())),
                is_trusted: true,
            }),
            turns: 10,
        };
        let mut outbox = Outbox::default();
        for text in ["One", "Two"] {
            let outgoing = Outgoing {
                id: PromptId::new(),
                replaces: None,
                prompt: prompt(text, &[say(text)]).as_str().into(),
            };
            let wish = Wish {
                when: Some(When::Later),
                ..Wish::default()
            };
            outbox.add(outgoing, wish, None);
        }
        let saved = json!(outbox.pack()).to_string();
        let first = outbox.deliver(None, true).unwrap();
        let arrived = first.run(to(), ready(()), |_| ());
        assert!(in_time("the first prompt", arrived).await.is_some());

        // The app ends before it hears about that. So the next one sends all of it again.
        let mut outbox = Outbox::default();
        outbox.restore(serde_json::from_str(&saved).unwrap());
        while let Some(delivery) = outbox.deliver(None, true) {
            let arrived = in_time("a prompt", delivery.run(to(), ready(()), |_| ())).await;
            let ended = outbox.ended(arrived.unwrap());
            assert!(matches!(ended, Some(Ended::Arrived(_))));
        }
        assert!(outbox.is_empty());

        let mut client = rig.client().await;
        client.open(&talk, None).await;
        let both = client.until("both replies", |it| {
            let turns = &it.chat(&talk).turns;
            (turns.len() == 2).then(|| turns.iter().map(text).collect())
        });
        let replies: Vec<String> = both.await;
        assert_eq!(replies, ["One", "Two"]);
        assert_eq!(rig.requests().len(), 2);
    });
}
