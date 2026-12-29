//! What the user can do with a whole session.

use std::time::Instant;

use sepulkit_desktop::{key::SessionKey, link::Link};
use sepulkit_link::client::Failure;

use super::Core;
use crate::message::Show;

impl Core {
    /// Changes something about a session, if its device can do that now. Hours later, nobody would
    /// expect it any more.
    fn manage<F>(&self, session: &SessionKey, change: impl FnOnce(Link) -> F)
    where
        F: Future<Output = Result<(), Failure>> + Send + 'static,
    {
        let Some(host) = self.host(&session.host) else {
            return;
        };
        match host.refusal(Instant::now()) {
            Some(text) => self.tell(Show::Problem { text }),
            None => self.try_to(change(host.link.clone())),
        }
    }

    pub(super) fn retitle(&self, session: &SessionKey, title: &str) {
        let (name, title) = (session.session.clone(), title.trim().to_owned());
        if !title.is_empty() {
            self.manage(
                session,
                |link| async move { link.rename(&name, &title).await },
            );
        }
    }

    pub(super) fn archive(&self, session: &SessionKey, is_archived: bool) {
        let name = session.session.clone();
        self.manage(session, |link| async move {
            link.archive(&name, is_archived).await
        });
    }

    pub(super) fn mark_read(&mut self, session: &SessionKey, is_read: bool) {
        if let Some(talk) = self.talk(session) {
            talk.stays_new = !is_read;
        }
        let name = session.session.clone();
        self.manage(session, |link| async move {
            link.mark_read(&name, is_read).await
        });
    }

    /// Nobody can bring it back after this.
    pub(super) fn delete(&mut self, session: &SessionKey) {
        let desk = self.desks.iter().find(|desk| desk.session == *session);
        // A new one may only be here so far.
        let may_exist = desk.is_none_or(|it| it.start.is_none() || it.outbox.may_be_there());
        let host = self.host(&session.host);
        let refusal = host.and_then(|host| host.refusal(Instant::now()));
        if let Some(text) = refusal.filter(|_| may_exist) {
            return self.tell(Show::Problem { text });
        }
        let gone = self.desks.extract_if(.., |desk| desk.session == *session);
        let gone: Vec<_> = gone.collect();
        let mut ends = Vec::new();
        for mut desk in gone {
            self.store.remove_draft(&desk.session, &desk.chat);
            ends.push(desk.outbox.close());
        }
        let talks = self.talks.extract_if(.., |talk| talk.key == *session);
        let talks: Vec<_> = talks.collect();
        if let Some(host) = self.host_mut(&session.host) {
            for talk in talks {
                host.close(&talk.chat);
                host.close(&talk.key.session);
            }
        }
        self.list_news.note();
        if may_exist {
            let name = session.session.clone();
            self.manage(session, |link| async move {
                // The host may just be creating it for the first prompt. That has to come first.
                for end in ends {
                    end.await;
                }
                link.delete(&name).await
            });
        }
    }
}
