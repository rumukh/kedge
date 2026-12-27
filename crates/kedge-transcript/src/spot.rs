//! Everything in a row that somebody can do something with, for the mouse and for the keyboard.

use crate::{
    call::{Detail, Known},
    document::{Content, Older, Way},
    markdown::Kind,
    rich::Rich,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Spot {
    /// Opens or closes what the row stands for.
    Toggle,
    /// The link that starts at this place in the text of the row.
    Link(usize),
    Approve,
    Deny,
    /// Loads again what a question is about.
    Load,
    Resume,
    SignIn,
    Stop,
    LoadOlder,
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
        Content::Prompt(prompt) if prompt.fold.is_some() => spots.push(Spot::Toggle),
        Content::Line(line) if line.is_open.is_some() => spots = vec![Spot::Toggle],
        Content::Detail(Detail::Fold(_) | Detail::Toggle { .. }) => spots.push(Spot::Toggle),
        // Whoever only presses Enter hasn't allowed anything.
        Content::Choice(choice) if choice.is_open() => {
            spots.extend((choice.known == Known::Failed).then_some(Spot::Load));
            spots.extend([Spot::Deny, Spot::Approve]);
        }
        Content::Failure(failure) if !failure.is_resuming => match failure.way {
            Way::Resume => spots.push(Spot::Resume),
            Way::SignIn => spots.extend([Spot::SignIn, Spot::Resume]),
            Way::Over | Way::Prompt => {}
        },
        Content::Working(working) if working.has_stop && !working.is_stopping => {
            spots.push(Spot::Stop);
        }
        _ => {}
    }
    spots
}

fn links(content: &Content) -> Vec<Spot> {
    let in_text = |start: usize, text: &Rich| -> Vec<Spot> {
        let links = text.links().iter();
        links
            .map(|link| Spot::Link(start + link.shown.start))
            .collect()
    };
    if let Content::Block { block, .. } = content
        && let Kind::Table(table) = &block.kind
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
}
