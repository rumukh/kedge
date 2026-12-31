//! What the user can do with a whole session, and with what they've written for one that's gone.

use std::time::Instant;

use ahp_types::common::Uri;
use futures_util::future::join_all;
use sepulkit_desktop::{
    automations::is_at_rest,
    key::{HostId, SessionKey},
    link::Link,
};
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

    /// The same for several sessions of a device. All of it begins at once, and if it doesn't work, the user
    /// only hears that once.
    fn manage_all<F>(&self, id: &HostId, sessions: Vec<Uri>, change: impl Fn(Link, Uri) -> F)
    where
        F: Future<Output = Result<(), Failure>> + Send + 'static,
    {
        let Some(host) = self.host(id) else { return };
        if let Some(text) = host.refusal(Instant::now()) {
            return self.tell(Show::Problem { text });
        }
        let link = || host.link.clone();
        let all = join_all(sessions.into_iter().map(|session| change(link(), session)));
        self.try_to(async move { all.await.into_iter().collect() });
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

    pub(super) fn archive_all(&self, id: &HostId, mut sessions: Vec<Uri>, is_archived: bool) {
        if let Some(host) = self.host(id).filter(|_| is_archived) {
            let is_at_rest = |session: &Uri| {
                let entry = host.sessions.get(session);
                entry.is_some_and(|entry| is_at_rest(host, entry))
            };
            sessions.retain(is_at_rest);
        }
        self.manage_all(id, sessions, |link, session| async move {
            link.archive(&session, is_archived).await
        });
    }

    pub(super) fn read_all(&mut self, id: &HostId, mut sessions: Vec<Uri>) {
        let Some(host) = self.host(id) else { return };
        let is_new = |session: &Uri| host.sessions.get(session).is_some_and(|it| !it.is_read);
        sessions.retain(is_new);
        for talk in self.talks.iter_mut().filter(|talk| talk.key.host == *id) {
            talk.stays_new &= !sessions.contains(&talk.key.session);
        }
        self.manage_all(id, sessions, |link, session| async move {
            link.mark_read(&session, true).await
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

    /// Whether somebody has deleted it, maybe on another device.
    fn is_deleted(&self, session: &SessionKey) -> bool {
        let sessions = self.host(&session.host).map(|host| &host.sessions);
        let is_gone =
            sessions.is_some_and(|it| it.is_complete && it.get(&session.session).is_none());
        is_gone && !self.is_new(session)
    }

    /// The user has written something for a session that doesn't exist any more, and wants to send it
    /// to this one.
    pub(super) fn move_draft(&mut self, from: &SessionKey, to: &SessionKey) {
        let index = self.desks.iter().position(|desk| desk.session == *from);
        let Some(index) = index.filter(|_| from != to) else {
            return;
        };
        let mut old = self.desks.remove(index);
        let text = self.desk(to).put_back(&old.take_all());
        self.tell(Show::Returned {
            session: to.clone(),
            text,
        });
        self.tell_attached(to, None);
        // The store makes sure that the new one is on the disk before the old one is gone.
        self.draft_changed(to);
        self.store.remove_draft(&old.session, &old.chat);
    }

    /// The user doesn't want to send this any more. They haven't said anything about the session that it was
    /// for, so that stays.
    fn throw_away(&mut self, session: &SessionKey) {
        let index = self.desks.iter().position(|desk| desk.session == *session);
        let desk = index.map(|index| self.desks.remove(index));
        // It can have got there while they were thinking about it.
        let is_late = desk
            .as_ref()
            .is_none_or(|desk| desk.is_empty() || desk.outbox.may_be_there());
        if let Some(mut desk) = desk {
            desk.outbox.give_back();
            self.store.remove_draft(&desk.session, &desk.chat);
        }
        self.list_news.note();
        if let Some(talk) = self.talk(session) {
            talk.about.note();
        }
        let sessions = self.host(&session.host).map(|host| &host.sessions);
        let is_there = sessions.is_some_and(|all| all.get(&session.session).is_some());
        if is_late && is_there {
            self.tell(Show::Problem {
                text: "The agent may have got it by now, so the session is still there.".into(),
            });
        }
    }

    /// Nobody can bring it back after this.
    pub(super) fn delete(&mut self, session: &SessionKey, is_unsent: bool) {
        if is_unsent && !self.is_new(session) {
            return self.throw_away(session);
        }
        let desk = self.desks.iter().find(|desk| desk.session == *session);
        // A new one may only be here so far.
        let mut may_exist = desk.is_none_or(|it| it.start.is_none() || it.outbox.may_be_there())
            && !self.is_deleted(session);
        let host = self.host(&session.host);
        let refusal = host.and_then(|host| host.refusal(Instant::now()));
        if let Some(text) = refusal.filter(|_| may_exist) {
            if !is_unsent {
                return self.tell(Show::Problem { text });
            }
            // After a restart, nobody knows how far a prompt got. If it got there, its session will be in the
            // list. What matters is that it doesn't go out any more.
            may_exist = false;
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
        self.shelf.remove(session);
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
