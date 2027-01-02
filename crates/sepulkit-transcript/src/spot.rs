//! Everything in a row that somebody can do something with, for the mouse and for the keyboard.

use crate::{
    call::Detail,
    document::{Content, Older, Way},
    gallery::Kind,
    markdown,
    rich::Rich,
    undo::State,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Spot {
    /// Opens or closes what the row stands for.
    Toggle,
    /// The link that starts at this place in the text of the row.
    Link(usize),
    Approve,
    /// The same, and for everything that comes after it.
    ApproveAll,
    Deny,
    /// Loads again what a question is about.
    Load,
    /// Takes something back, or puts it back again.
    Undo,
    /// The same, although not all of it is from the agent for certain. It's another one, so nobody does that by pressing
    /// the same key twice.
    UndoAnyway,
    /// Doesn't do it then.
    Leave,
    Resume,
    SignIn,
    Stop,
    LoadOlder,
    /// Shows an image large, by its number in the row.
    Image(usize),
    /// Plays a recording or pauses it, by its number among all that the row stands for.
    Recording(usize),
    /// A row of a list that an extension has drawn, by its number in the view.
    Entry(usize),
    /// The same for a button or a field.
    Control(usize),
}

/// In the order in which the keyboard reaches them.
pub fn spots(content: &Content) -> Vec<Spot> {
    if let Content::View(view) = content {
        return view.spots();
    }
    let mut spots = links(content);
    match content {
        Content::Older(Older::Failed(_)) => spots.push(Spot::LoadOlder),
        Content::Prompt(prompt) => {
            spots.extend((0..prompt.images.len()).map(Spot::Image));
            spots.extend((0..prompt.recordings.len()).map(Spot::Recording));
            spots.extend(prompt.fold.is_some().then_some(Spot::Toggle));
        }
        Content::Block {
            images, recordings, ..
        } => {
            spots.extend((0..images.len()).map(Spot::Image));
            spots.extend((0..recordings.len()).map(Spot::Recording));
        }
        Content::Recordings { recordings, hidden } => {
            spots.extend((*hidden > 0).then_some(Spot::Toggle));
            spots.extend((*hidden..hidden + recordings.len()).map(Spot::Recording));
        }
        Content::Images(gallery) => {
            let last = gallery.images.len().saturating_sub(1);
            spots.extend(
                match gallery.kind {
                    Kind::Large => 0..last + 1,
                    // Nobody wants to press Tab a hundred times. From the newest one, there's a way to all
                    // others.
                    Kind::Strip => last..last + 1,
                }
                .map(Spot::Image),
            );
        }
        Content::Line(line) if line.is_open.is_some() => spots = vec![Spot::Toggle],
        Content::Detail(Detail::Fold(_) | Detail::Toggle { .. }) => spots.push(Spot::Toggle),
        Content::Detail(Detail::Undo(offer)) => match offer.state {
            State::Asks(_) => spots.extend([Spot::Leave, Spot::UndoAnyway]),
            State::UnderWay => {}
            State::Ready | State::Done(_) | State::Stopped(_) => {
                spots.extend(offer.button.is_some().then_some(Spot::Undo));
            }
        },
        Content::Drawn(drawn) if drawn.shows_code.is_some() => spots.push(Spot::Toggle),
        Content::Choice(choice) => {
            spots.extend(choice.can_load().then_some(Spot::Load));
            if choice.is_open() {
                // Whoever only presses Enter hasn't allowed anything.
                spots.extend([Spot::Deny, Spot::Approve]);
                spots.extend(choice.offers_all.then_some(Spot::ApproveAll));
            }
        }
        Content::Failure(failure) if !failure.is_resuming => match failure.way {
            Way::Resume => spots.push(Spot::Resume),
            Way::SignIn => spots.extend([Spot::SignIn, Spot::Resume]),
            Way::Over | Way::Prompt | Way::Elsewhere => {}
        },
        Content::Working(working) if working.has_stop && !working.is_stopping => {
            spots.push(Spot::Stop);
        }
        _ => {}
    }
    spots
}

/// Whether this can be done there. With the mouse, that's more than with the keyboard: every image that's
/// visible.
pub fn has(content: &Content, spot: Spot) -> bool {
    match (spot, content.images()) {
        (Spot::Image(at), Some((_, images))) => at < images.len(),
        _ => spots(content).contains(&spot),
    }
}

fn links(content: &Content) -> Vec<Spot> {
    if content.is_only_images() {
        return Vec::new();
    }
    let in_text = |start: usize, text: &Rich| -> Vec<Spot> {
        let links = text.links().iter();
        links
            .map(|link| Spot::Link(start + link.shown.start))
            .collect()
    };
    if let Content::Block { block, .. } = content
        && let markdown::Kind::Table(table) = &block.kind
    {
        let cells = table.cells();
        return cells
            .flat_map(|cell| in_text(cell.start, cell.text))
            .collect();
    }
    content.text().map_or(Vec::new(), |text| in_text(0, text))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{document::Document, sample::Chat};

    /// A content that couldn't be loaded can be tried again, also if somebody else has to answer.
    #[test]
    fn loading_again_changes_nothing() {
        let mut chat = Chat::default();
        chat.prompt("Go");
        let id = chat.plan("write");
        chat.act(json!({
            "type": "chat/toolCallReady",
            "turnId": chat.turn(),
            "toolCallId": id,
            "invocationMessage": "Write a.md",
            "toolInput": { "uri": "x:/1", "sizeHint": 90_000 },
            "confirmationTitle": "Why",
        }));
        let mut document = Document::new(&chat.state);
        let all = |document: &Document| -> Vec<Spot> {
            let rows = document.rows().iter();
            rows.flat_map(|row| spots(&row.content)).collect()
        };
        document.set_view_only(true);
        assert_eq!(all(&document), []);
        let wanted = document.take_wanted();
        document.loaded(&wanted[0], Err("Lost".into()));
        assert_eq!(all(&document), [Spot::Load]);
        document.set_view_only(false);
        let expected = [Spot::Load, Spot::Deny, Spot::Approve, Spot::Stop];
        assert_eq!(all(&document), expected);
    }

    #[test]
    fn everything_that_can_be_done_is_there() {
        let mut chat = Chat::default();
        chat.prompt(&"line\n".repeat(30));
        chat.say("See [a](https://a.b) and https://c.d.\n\n|a|b|\n|-|-|\n|x|[y](z.rs)|");
        chat.fail("signInNeeded", "Please sign in.");
        chat.prompt("Go");
        chat.command("x", "", 0, 100);
        let id = chat.plan("shell");
        chat.ask(&id, "Run x", json!({ "command": "x" }), "Why");
        let document = Document::new(&chat.state);
        let all: Vec<Vec<Spot>> = document
            .rows()
            .iter()
            .map(|row| spots(&row.content))
            .filter(|spots| !spots.is_empty())
            .collect();
        let expected = [
            vec![Spot::Toggle],
            vec![Spot::Link(4), Spot::Link(10)],
            vec![Spot::Link(6)],
            vec![Spot::Toggle],
            vec![Spot::Deny, Spot::Approve],
            vec![Spot::Stop],
        ];
        assert_eq!(all, expected);
    }

    /// The keyboard gets to it last, because it's about the most.
    #[test]
    fn everything_can_only_be_allowed_where_an_app_offers_that() {
        let mut chat = Chat::default();
        chat.prompt("Go");
        let id = chat.plan("shell");
        chat.ask(&id, "Run x", json!({ "command": "x" }), "Why");
        let mut document = Document::new(&chat.state);
        document.set_shows_stop(false);
        let all = |document: &Document| -> Vec<Spot> {
            let rows = document.rows().iter();
            rows.flat_map(|row| spots(&row.content)).collect()
        };
        assert_eq!(all(&document), [Spot::Deny, Spot::Approve]);
        document.set_offers_all(true);
        let expected = [Spot::Deny, Spot::Approve, Spot::ApproveAll];
        assert_eq!(all(&document), expected);
        document.set_view_only(true);
        assert_eq!(all(&document), []);
    }
}
