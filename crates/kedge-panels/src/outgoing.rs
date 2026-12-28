//! What the user has done in a panel, on its way to the extension.
//!
//! Everything arrives in the order in which it happened: whoever writes something and clicks on
//! "Add" wants to add what they've written. While the change of a field is on its way, only the
//! newest text of that field waits. So there's never a queue of letters, however long the extension
//! takes.

use std::collections::VecDeque;

use kedge_link::extensions::{Confirmation, Event};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sending {
    pub event: Event,
    /// What the user has said yes to.
    pub confirmed: Option<Confirmation>,
}

impl From<Event> for Sending {
    fn from(event: Event) -> Self {
        Self {
            event,
            confirmed: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct Outgoing {
    waiting: VecDeque<Sending>,
    /// What's on its way, by the numbers from [`Self::next`].
    going: Vec<(u64, Event)>,
    /// Nothing else goes out before this one has arrived.
    first: Option<u64>,
    count: u64,
}

impl Outgoing {
    pub fn add(&mut self, sending: Sending) {
        if let Event::Change { id, value } = &sending.event
            && let Some(Event::Change {
                id: last,
                value: old,
            }) = self.waiting.back_mut().map(|last| &mut last.event)
            && last == id
        {
            old.clone_from(value);
            return;
        }
        self.waiting.push_back(sending);
    }

    /// The next one that can go out, with a number for [`Self::arrived`].
    pub fn next(&mut self) -> Option<(u64, Sending)> {
        if self.first.is_some() {
            return None;
        }
        let sending = self.waiting.pop_front()?;
        self.count += 1;
        if matches!(sending.event, Event::Change { .. }) {
            self.first = Some(self.count);
        }
        self.going.push((self.count, sending.event.clone()));
        Some((self.count, sending))
    }

    /// It takes long, so the others don't wait for it any longer.
    pub fn is_slow(&mut self, number: u64) {
        if self.first == Some(number) {
            self.first = None;
        }
    }

    /// The extension is done with it, or it never will be.
    pub fn arrived(&mut self, number: u64) -> Option<Event> {
        self.is_slow(number);
        let place = self.going.iter().position(|(it, _)| *it == number)?;
        Some(self.going.remove(place).1)
    }

    /// Everything that the extension isn't done with.
    fn all(&self) -> impl Iterator<Item = &Event> {
        let waiting = self.waiting.iter().map(|sending| &sending.event);
        self.going.iter().map(|(_, event)| event).chain(waiting)
    }

    pub fn is_empty(&self) -> bool {
        self.all().next().is_none()
    }

    pub fn has(&self, event: &Event) -> bool {
        self.all().any(|it| it == event)
    }

    /// Whether the extension has seen everything that the user has done with this field.
    pub fn is_settled(&self, field: &str) -> bool {
        let is_change = |event: &Event| matches!(event, Event::Change { id, .. } if id == field);
        !self.all().any(is_change)
    }
}

#[cfg(test)]
mod tests {
    use kedge_link::extensions::Changed;

    use super::*;

    fn change(id: &str, text: &str) -> Event {
        Event::Change {
            id: id.into(),
            value: Changed::Text(text.into()),
        }
    }

    fn click(id: &str) -> Event {
        Event::Click { id: id.into() }
    }

    fn next(outgoing: &mut Outgoing) -> Option<(u64, Event)> {
        let (number, sending) = outgoing.next()?;
        Some((number, sending.event))
    }

    #[test]
    fn a_click_comes_after_what_was_written_before_it() {
        let mut outgoing = Outgoing::default();
        outgoing.add(change("draft", "m").into());
        assert_eq!(next(&mut outgoing), Some((1, change("draft", "m"))));
        outgoing.add(change("draft", "mi").into());
        outgoing.add(change("draft", "milk").into());
        outgoing.add(click("add").into());
        assert_eq!(next(&mut outgoing), None);
        assert!(!outgoing.is_settled("draft") && outgoing.is_settled("other"));

        assert_eq!(outgoing.arrived(1), Some(change("draft", "m")));
        // Nobody needs what was there for a moment only.
        assert_eq!(next(&mut outgoing), Some((2, change("draft", "milk"))));
        assert_eq!(next(&mut outgoing), None);
        outgoing.arrived(2);
        assert!(outgoing.is_settled("draft") && outgoing.has(&click("add")));
        assert_eq!(next(&mut outgoing), Some((3, click("add"))));
        assert!(outgoing.has(&click("add")));
        outgoing.arrived(3);
        assert!(!outgoing.has(&click("add")));
    }

    #[test]
    fn what_happens_after_a_click_is_another_change() {
        let mut outgoing = Outgoing::default();
        let events = [change("draft", "a"), click("add"), change("draft", "b")];
        for event in events.clone() {
            outgoing.add(event.into());
        }
        let mut all = Vec::new();
        while let Some((number, event)) = next(&mut outgoing) {
            all.push(event);
            outgoing.arrived(number);
        }
        assert_eq!(all, events);
    }

    #[test]
    fn nobody_waits_long_for_a_slow_extension() {
        let mut outgoing = Outgoing::default();
        outgoing.add(change("search", "a").into());
        outgoing.add(click("stop").into());
        outgoing.next();
        assert_eq!(next(&mut outgoing), None);
        outgoing.is_slow(1);
        assert_eq!(next(&mut outgoing), Some((2, click("stop"))));
        // The extension may still say something about it.
        assert!(!outgoing.is_settled("search"));
        // Clicks can take as long as they want.
        outgoing.add(click("again").into());
        assert_eq!(next(&mut outgoing), Some((3, click("again"))));
        outgoing.arrived(1);
        assert!(outgoing.is_settled("search"));
    }
}
