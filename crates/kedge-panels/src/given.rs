//! What a field for text shows.
//!
//! The user's typing never waits for the extension, so for a moment, the two can have different
//! texts. The one that the extension wants only counts once it has seen everything that the user has
//! written. Otherwise, letters would disappear while somebody types.

/// What the extension wants a field to show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Given {
    last: Option<String>,
    /// The extension couldn't take what the user has written. That stays in the field, and only
    /// something new from the extension replaces it.
    pub is_refused: bool,
    /// What the user has sent, if the extension doesn't listen before that.
    sent: Option<String>,
}

impl Given {
    /// Takes what the extension says now. Returns the text that the field should show, if that's
    /// another one.
    ///
    /// `is_settled` says that the extension knows what's in the field, and `listens` that it wants to
    /// know. If it doesn't, it can't have meant to take something back that the user has written.
    pub fn arrive(
        &mut self,
        given: Option<&str>,
        shown: &str,
        listens: bool,
        is_settled: bool,
    ) -> Option<String> {
        if !is_settled {
            return None;
        }
        let is_new = self.last.as_deref() != given;
        self.last = given.map(str::to_owned);
        let given = given.filter(|given| *given != shown)?;
        let counts = is_new || (listens && !self.is_refused);
        counts.then(|| {
            self.is_refused = false;
            given.to_owned()
        })
    }

    /// The user has sent what's in there. Now the extension knows it, so what it wants counts again.
    pub fn sent(&mut self, text: &str) {
        self.last = None;
        self.sent = Some(text.to_owned());
    }

    /// Whether this text is nowhere else than in the field.
    pub fn is_only_here(&self, text: &str, listens: bool) -> bool {
        let is_known = [&self.last, &self.sent]
            .into_iter()
            .any(|known| known.as_deref() == Some(text));
        !text.is_empty() && !is_known && (!listens || self.is_refused)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_follows_the_extension_once_that_knows_everything() {
        let mut given = Given::default();
        let mut arrive =
            |text, shown, is_settled| given.arrive(Some(text), shown, true, is_settled);
        assert_eq!(arrive("", "", true), None);
        // The user has written more in the meantime.
        assert_eq!(arrive("m", "mil", false), None);
        assert_eq!(arrive("mil", "mil", true), None);
        // It was sent, so the field is empty again.
        assert_eq!(arrive("", "mil", true), Some("".into()));
        // The extension only wants digits.
        assert_eq!(arrive("1", "1", true), None);
        assert_eq!(arrive("1", "1a", true), Some("1".into()));
    }

    #[test]
    fn without_a_handler_the_text_belongs_to_the_user() {
        let mut given = Given::default();
        let mut arrive = |text, shown| given.arrive(text, shown, false, true);
        assert_eq!(arrive(Some("start"), ""), Some("start".into()));
        assert_eq!(arrive(Some("start"), "start and more"), None);
        assert_eq!(
            arrive(Some("other"), "start and more"),
            Some("other".into())
        );
        assert_eq!(arrive(None, "anything"), None);
    }

    #[test]
    fn what_was_sent_makes_room_for_what_the_extension_wants() {
        let mut given = Given::default();
        given.arrive(Some(""), "", false, true);
        assert_eq!(given.arrive(Some(""), "milk", false, true), None);
        given.sent("milk");
        assert_eq!(given.arrive(Some(""), "milk", false, true), Some("".into()));
        // If it says nothing about it, the text stays.
        given.sent("milk");
        assert_eq!(given.arrive(None, "milk", false, true), None);
    }

    #[test]
    fn nobody_else_has_a_text_that_was_not_sent_yet() {
        let mut given = Given::default();
        given.arrive(Some("start"), "start", false, true);
        assert!(!given.is_only_here("start", false) && !given.is_only_here("", false));
        assert!(given.is_only_here("milk", false));
        // The extension has heard every letter.
        assert!(!given.is_only_here("milk", true));
        given.is_refused = true;
        assert!(given.is_only_here("milk", true));
        given.sent("milk");
        assert!(!given.is_only_here("milk", false));
        assert!(given.is_only_here("milk and", false));
    }

    #[test]
    fn a_text_that_was_refused_stays_until_the_extension_has_something_new() {
        let mut given = Given::default();
        given.arrive(Some("a"), "a", true, true);
        assert_eq!(given.arrive(Some("a"), "a long text", true, false), None);
        given.is_refused = true;
        assert_eq!(given.arrive(Some("a"), "a long text", true, true), None);
        assert_eq!(
            given.arrive(Some(""), "a long text", true, true),
            Some("".into())
        );
        // From then on, everything is as usual.
        assert_eq!(given.arrive(Some(""), "x", true, true), Some("".into()));
    }

    #[test]
    fn what_was_missed_while_somebody_typed_still_counts() {
        let mut given = Given::default();
        given.arrive(Some("a"), "a", false, true);
        assert_eq!(given.arrive(Some("b"), "ax", false, false), None);
        assert_eq!(given.arrive(Some("b"), "ax", false, true), Some("b".into()));
    }
}
