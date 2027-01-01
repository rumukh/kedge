//! Going to what a search in all conversations has found.

use sepulkit_text::find::Words;

use super::*;
use crate::document::Mention;

impl User<'_> {
    /// `part` is `None` for the prompt.
    fn go_to(&mut self, (turn, part): &(String, Option<String>), words: &str) {
        let mention = Mention {
            turn: turn.clone(),
            part: part.clone(),
            words: Words::new(words).unwrap(),
        };
        self.update(|transcript, cx| transcript.go_to_mention(mention, cx));
    }

    /// What's marked and visible, from top to bottom, and the line with the first of them.
    fn marked(&mut self) -> (Vec<String>, String) {
        let transcript = self.transcript.clone();
        self.cx.update(|_, cx| {
            let transcript = transcript.read(cx);
            let (mut marked, mut line) = (Vec::new(), String::new());
            let Some(mentioned) = &transcript.mentioned else {
                return (marked, line);
            };
            for row in &transcript.document.rows()[transcript.visible()] {
                let texts = crate::select::texts(&row.content);
                for at in mentioned.marks(row).iter() {
                    let place = transcript.shared.texts.line_of(row.key, at.start);
                    let bounds = transcript.bounds;
                    let is_visible = place
                        .is_some_and(|it| bounds.top() <= it.start && it.end <= bounds.bottom());
                    if !is_visible {
                        continue;
                    }
                    let (start, text) =
                        texts.iter().rfind(|(start, _)| start <= &at.start).unwrap();
                    let (at, text) = (at.start - start..at.end - start, text.text());
                    if marked.is_empty() {
                        let start = text[..at.start].rfind('\n').map_or(0, |end| end + 1);
                        line = text[start..].lines().next().unwrap_or_default().to_owned();
                    }
                    marked.push(text[at].to_owned());
                }
            }
            (marked, line)
        })
    }

    fn count_rows(&mut self) -> usize {
        let transcript = self.transcript.clone();
        self.cx
            .update(|_, cx| transcript.read(cx).document.rows().len())
    }
}

/// Five turns, each with a pearl in the middle of its answer. Returns the places of the answers.
fn pearls(chat: &mut Chat) -> Vec<(String, Option<String>)> {
    let turn = |number: usize| {
        chat.prompt(&format!("Question {number}"));
        let text = |name: &str| {
            (0..20)
                .map(|line| format!("{name} {line}.\n\n"))
                .collect::<String>()
        };
        let pearl =
            format!("The pearl of turn {number} is in this shell, and the pearl is white.\n\n");
        let answer = [text("Nothing"), pearl, text("Something")].concat();
        let part = chat.say(&answer);
        // It's the same words, but in another part.
        chat.say("A shell with a pearl.");
        chat.end(1_000);
        (chat.turn().to_owned(), Some(part))
    };
    (0..5).map(turn).collect()
}

#[test]
fn a_mention_is_visible_and_marked() {
    let mut cx = TestAppContext::single();
    let mut places = Vec::new();
    let user = &mut User::new(&mut cx, |chat| places = pearls(chat));
    user.go_to(&places[1], "shell PEARL");
    let (marked, line) = user.marked();
    assert_eq!(marked, ["pearl", "shell", "pearl"]);
    assert!(line.starts_with("The pearl of turn 1 "), "{line}");
    assert!(!user.is_following());
    // It stays like that while they read what's around it.
    user.scroll(50.0);
    assert_eq!(user.marked().0.len(), 3);

    // Whoever goes on with something else has seen it.
    let place = user.place("The pearl of turn 1");
    user.click(place);
    assert_eq!(user.marked().0, [""; 0]);

    // It can be the prompt, too.
    let prompt = (places[3].0.clone(), None);
    user.go_to(&prompt, "question");
    assert_eq!(
        user.marked(),
        (vec!["Question".into()], "Question 3".into())
    );
    user.update(|transcript, cx| transcript.go_to_end(cx));
    assert_eq!(user.marked().0, [""; 0]);
}

#[test]
fn a_mention_gets_loaded_first() {
    let mut cx = TestAppContext::single();
    let mut places = Vec::new();
    let user = &mut User::new(&mut cx, |chat| {
        places = pearls(chat);
        chat.forget_older(1);
    });
    assert_eq!(user.wants(), []);
    user.go_to(&places[1], "pearl");
    assert_eq!(user.load_older(1), 3);
    let (marked, line) = user.marked();
    assert_eq!(marked.len(), 2);
    assert!(line.starts_with("The pearl of turn 1 "), "{line}");

    // Whoever goes somewhere else in the meantime stays there.
    user.update(|transcript, cx| transcript.go_to_end(cx));
    user.change(|chat| chat.forget_older(1));
    user.go_to(&places[0], "pearl");
    assert_eq!(user.wants().len(), 1);
    user.update(|transcript, cx| transcript.go_to_end(cx));
    user.change(|chat| chat.load_older(4));
    assert!(user.is_following() && user.marked().0.is_empty());

    // Somebody has taken back this turn.
    user.go_to(&("gone".into(), None), "pearl");
    assert!(user.is_following() && user.marked().0.is_empty());
}

#[test]
fn what_hides_a_mention_gets_opened() {
    let mut cx = TestAppContext::single();
    let (mut call, mut prompt) = (None, None);
    let user = &mut User::new(&mut cx, |chat| {
        let lines = (0..80).map(|line| format!("Line {line}.\n"));
        chat.prompt(&lines.collect::<String>());
        prompt = Some((chat.turn().to_owned(), None));
        for number in 0..6 {
            let id = chat.command(
                &format!("cat {number}"),
                &format!("pearl {number}\n"),
                0,
                100,
            );
            if number == 3 {
                call = Some((chat.turn().to_owned(), Some(id)));
            }
        }
        long(chat, "Nothing", 30);
        chat.end(1_000);
    });
    let closed = user.count_rows();
    user.go_to(&call.unwrap(), "pearl");
    assert_eq!(user.marked(), (vec!["pearl".into()], "pearl 3".into()));
    let open = user.count_rows();
    assert!(open > closed);
    user.go_to(&prompt.clone().unwrap(), "\"line 77\"");
    assert_eq!(user.marked(), (vec!["Line 77".into()], "Line 77.".into()));
    assert!(user.count_rows() > open);
    // Nobody can read this there, so at least it's the right part.
    user.go_to(&prompt.unwrap(), "nowhere");
    assert_eq!(user.marked(), (vec![], String::new()));
    assert!(user.find("Line 0.").is_some());
}

/// Whoever wants to know where else it is only has to press one key.
#[test]
fn a_search_goes_on_from_a_mention() {
    let mut cx = TestAppContext::single();
    let mut places = Vec::new();
    let user = &mut User::new(&mut cx, |chat| places = pearls(chat));
    user.go_to(&places[2], "pearl");
    let mut found = None;
    user.update(|transcript, cx| found = transcript.find_selected(cx));
    assert_eq!(found.unwrap(), "pearl");
    let progress = |user: &mut User| {
        let transcript = user.transcript.clone();
        let found = user.cx.update(|_, cx| transcript.read(cx).found().cloned());
        found.map(|found| (found.number, found.count)).unwrap()
    };
    // Each turn has three of them.
    assert_eq!(progress(user), (7, 15));
    assert_eq!(user.marked().0, [""; 0]);
    user.update(|transcript, cx| transcript.find_next(true, cx));
    assert_eq!(progress(user), (8, 15));
}
