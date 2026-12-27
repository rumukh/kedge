//! What a field for text shows.
//!
//! The user's typing never waits for the extension, so for a moment, the two can have different
//! texts. The one that the extension wants only counts once it has seen everything that the user has
//! written. Otherwise, letters would disappear while somebody types.

/// What the extension wants a field to show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Given {
    last: Option<String>,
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
        (is_new || listens).then(|| given.to_owned())
    }

    /// The user has sent what's in there. Now the extension knows it, so what it wants counts again.
    pub fn sent(&mut self) {
        self.last = None;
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
        given.sent();
        assert_eq!(given.arrive(Some(""), "milk", false, true), Some("".into()));
        // If it says nothing about it, the text stays.
        given.sent();
        assert_eq!(given.arrive(None, "milk", false, true), None);
    }

    #[test]
    fn what_was_missed_while_somebody_typed_still_counts() {
        let mut given = Given::default();
        given.arrive(Some("a"), "a", false, true);
        assert_eq!(given.arrive(Some("b"), "ax", false, false), None);
        assert_eq!(given.arrive(Some("b"), "ax", false, true), Some("b".into()));
    }
}
