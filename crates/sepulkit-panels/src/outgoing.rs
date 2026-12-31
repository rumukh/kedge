//! What the user has done in a panel, on its way to the extension.
//!
//! Everything arrives in the order in which it happened: whoever writes something and clicks on
//! "Add" wants to add what they've written. While the change of a field is on its way, only the
//! newest text of that field waits. So there's never a queue of letters, however long the extension
//! takes.

use std::collections::{HashMap, VecDeque};

use sepulkit_link::extensions::{Confirmation, Event};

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
    /// The number of the last change of each control that has gone out. If the extension takes long,
    /// several can be on their way at once, and an answer to an older one says nothing about what the
    /// user sees.
    newest: HashMap<String, u64>,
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
    pub fn take(&mut self) -> Option<(u64, Sending)> {
        if self.first.is_some() {
            return None;
        }
        let sending = self.waiting.pop_front()?;
        self.count += 1;
        if let Event::Change { id, .. } = &sending.event {
            self.first = Some(self.count);
            self.newest.insert(id.clone(), self.count);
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

    /// What has this number, as long as the extension isn't done with it.
    pub fn going(&self, number: u64) -> Option<&Event> {
        let going = self.going.iter().find(|(it, _)| *it == number);
        going.map(|(_, event)| event)
    }

    /// Whether this was the last change of a control that has gone out.
    pub fn is_newest(&self, id: &str, number: u64) -> bool {
        self.newest.get(id) == Some(&number)
    }

    /// Whether the extension gets a newer change of this control before anything else.
    fn is_old(&self, id: &str, number: u64) -> bool {
        let next = self.waiting.front().map(|next| &next.event);
        !self.is_newest(id, number)
            || matches!(next, Some(Event::Change { id: next, .. }) if next == id)
    }

    /// Nobody knows whether this change has arrived, so it goes out again before everything else.
    /// The same value can come twice without doing any harm.
    pub fn again(&mut self, number: u64, event: Event) {
        let is_old = matches!(&event, Event::Change { id, .. } if self.is_old(id, number));
        if !is_old {
            self.waiting.push_front(event.into());
        }
    }

    /// The extension couldn't take this change. If a newer one comes next, that's all right. If not,
    /// a click after it would work with something else than the user sees, so nothing comes of it.
    /// `None` in the first case, and otherwise whether there was a click.
    pub fn was_refused(&mut self, id: &str, number: u64) -> Option<bool> {
        if self.is_old(id, number) {
            return None;
        }
        let before = self.waiting.len();
        let mut has_newer = false;
        self.waiting.retain(|sending| {
            let change = match &sending.event {
                Event::Change { id, .. } => Some(id.as_str()),
                _ => None,
            };
            has_newer |= change == Some(id);
            has_newer || change.is_some()
        });
        Some(self.waiting.len() < before)
    }

    /// Whether something hasn't even gone out yet.
    pub fn has_waiting(&self) -> bool {
        !self.waiting.is_empty()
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

    pub fn count(&self, is_meant: impl Fn(&Event) -> bool) -> usize {
        self.all().filter(|event| is_meant(event)).count()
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
    use sepulkit_link::extensions::Changed;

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
        let (number, sending) = outgoing.take()?;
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
    fn a_change_that_got_lost_goes_out_again_unless_there_is_a_newer_one() {
        let mut outgoing = Outgoing::default();
        outgoing.add(change("draft", "milk").into());
        let (number, event) = next(&mut outgoing).unwrap();
        outgoing.add(click("add").into());
        outgoing.arrived(number);
        outgoing.again(number, event.clone());
        assert_eq!(next(&mut outgoing), Some((2, event.clone())));
        assert_eq!(next(&mut outgoing), None);

        let mut outgoing = Outgoing::default();
        outgoing.add(event.clone().into());
        let (number, event) = next(&mut outgoing).unwrap();
        outgoing.add(change("draft", "milk and").into());
        outgoing.arrived(number);
        outgoing.again(number, event);
        assert_eq!(next(&mut outgoing), Some((2, change("draft", "milk and"))));
    }

    /// An extension that takes long can have several changes of the same field.
    #[test]
    fn only_the_newest_of_several_changes_counts() {
        let two = || {
            let mut outgoing = Outgoing::default();
            outgoing.add(change("draft", "m").into());
            let (first, m) = next(&mut outgoing).unwrap();
            outgoing.is_slow(first);
            outgoing.add(change("draft", "milk").into());
            let (second, milk) = next(&mut outgoing).unwrap();
            outgoing.add(click("add").into());
            (outgoing, (first, m), (second, milk))
        };
        // The host was restarted, and nobody knows what has arrived.
        let (mut outgoing, (first, m), (second, milk)) = two();
        outgoing.arrived(first);
        outgoing.again(first, m.clone());
        outgoing.arrived(second);
        outgoing.again(second, milk.clone());
        assert_eq!(next(&mut outgoing), Some((3, milk)));

        // The other way round, the first one is just as old.
        let (mut outgoing, (first, m), (second, _)) = two();
        outgoing.arrived(second);
        assert_eq!(next(&mut outgoing), Some((3, click("add"))));
        outgoing.arrived(first);
        outgoing.again(first, m);
        assert_eq!(next(&mut outgoing), None);

        // The click is about the second one, and that's still on its way.
        let (mut outgoing, (first, _), (second, _)) = two();
        outgoing.arrived(first);
        assert_eq!(outgoing.was_refused("draft", first), None);
        assert!(outgoing.has(&click("add")));
        outgoing.arrived(second);
        assert_eq!(outgoing.was_refused("draft", second), Some(true));
        assert!(outgoing.is_empty());
    }

    #[test]
    fn nothing_is_done_with_a_text_that_was_refused() {
        let mut outgoing = Outgoing::default();
        outgoing.add(change("draft", "m").into());
        let (number, _) = next(&mut outgoing).unwrap();
        let after = [
            change("draft", "milk"),
            click("add"),
            change("other", "x"),
            click("go"),
        ];
        for event in after {
            outgoing.add(event.into());
        }
        outgoing.arrived(number);
        // Maybe the extension takes the whole word.
        assert_eq!(outgoing.was_refused("draft", number), None);
        let (number, event) = next(&mut outgoing).unwrap();
        assert_eq!(event, change("draft", "milk"));
        outgoing.arrived(number);
        // What the user has done after they've repaired it isn't about this text any more.
        outgoing.add(change("draft", "mil").into());
        outgoing.add(click("add").into());
        assert_eq!(outgoing.was_refused("draft", number), Some(true));
        // It still has to know the rest that the user sees.
        let mut rest = Vec::new();
        while let Some((number, event)) = next(&mut outgoing) {
            outgoing.arrived(number);
            rest.push(event);
        }
        assert_eq!(
            rest,
            [change("other", "x"), change("draft", "mil"), click("add")]
        );
    }

    #[test]
    fn nobody_waits_long_for_a_slow_extension() {
        let mut outgoing = Outgoing::default();
        outgoing.add(change("search", "a").into());
        outgoing.add(click("stop").into());
        outgoing.take();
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
