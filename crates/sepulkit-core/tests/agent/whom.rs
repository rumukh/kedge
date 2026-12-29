//! Who was asked within a conversation, and with which effort.
//!
//! Many servers find nothing in their cache if the effort is suddenly another one at the start of a
//! request. So whoever sends it has to know what the server has got before.

use super::*;

fn choose(model: &str, effort: &str) -> Input {
    Input::UseModel(ModelChoice {
        effort: Some(effort.into()),
        ..super::model(model)
    })
}

fn ask(rig: &mut Rig, number: u128, words: &str) {
    rig.send(say(number, words, Delivery::Queue)).unwrap();
}

impl Rig {
    /// As if an earlier version had saved all this.
    pub fn forget_whom(&mut self) {
        let is_whom = |line: &str| line.contains("\"asked\":{\"model\"");
        self.log.retain(|line| !is_whom(line));
    }
}

/// The first message, the model and the effort of each entry.
fn whom(request: &ModelRequest) -> Vec<(usize, String)> {
    let asked = request.asked.iter().map(|asked| {
        let effort = asked.effort.as_deref().unwrap_or("none");
        (asked.from, format!("{} {effort}", asked.model))
    });
    asked.collect()
}

fn entries<const N: usize>(of: [(usize, &str); N]) -> Vec<(usize, String)> {
    of.map(|(from, name)| (from, name.to_owned())).into()
}

#[test]
fn a_change_counts_from_the_next_request_on() {
    let mut rig = Rig::new();
    rig.send(choose("a", "low")).unwrap();
    ask(&mut rig, 1, "Find the bug.");
    let (request, sent) = rig.ask();
    assert_eq!(whom(&sent), []);
    rig.answer(request, vec![text("Found.")], StopReason::EndTurn);

    // Not even if the choice changes, but not for a request.
    rig.send(choose("a", "high")).unwrap();
    rig.send(choose("a", "low")).unwrap();
    ask(&mut rig, 2, "Fix it.");
    let (request, sent) = rig.ask();
    assert_eq!(whom(&sent), []);
    // This request is already on its way.
    rig.send(choose("a", "high")).unwrap();
    rig.answer(request, vec![text("Fixed.")], StopReason::EndTurn);

    ask(&mut rig, 3, "And the tests?");
    let (_, sent) = rig.ask();
    let expected = entries([(0, "a low"), (4, "a high")]);
    assert_eq!(whom(&sent), expected);
    assert_eq!(readable(&sent)[4], "User: And the tests?");
    // It's the same after a restart.
    rig.crash();
    let (request, sent) = rig.ask();
    assert_eq!(whom(&sent), expected);
    rig.answer(request, vec![text("They pass.")], StopReason::EndTurn);

    rig.send(choose("a", "low")).unwrap();
    ask(&mut rig, 4, "Thanks.");
    let (request, sent) = rig.ask();
    let expected = entries([(0, "a low"), (4, "a high"), (6, "a low")]);
    assert_eq!(whom(&sent), expected);
    assert_eq!(sent.effort.as_deref(), Some("low"));
    rig.answer(request, vec![text("Bye.")], StopReason::EndTurn);

    // No server knows a fresh stretch.
    rig.setup.tools = rig.setup.tools[..2].iter().cloned().collect();
    rig.agent.set_setup(rig.setup.clone());
    ask(&mut rig, 5, "One more thing.");
    let (_, sent) = rig.ask();
    assert_eq!(whom(&sent), []);
}

/// Nobody knows with which effort its replies were written, but probably with the first one now.
#[test]
fn an_earlier_version_hasnt_noted_who_was_asked() {
    let mut rig = Rig::new();
    rig.send(choose("a", "low")).unwrap();
    ask(&mut rig, 1, "Find the bug.");
    let (request, _) = rig.ask();
    rig.answer(request, vec![text("Found.")], StopReason::EndTurn);
    rig.forget_whom();
    rig.crash();

    ask(&mut rig, 2, "Fix it.");
    let (request, sent) = rig.ask();
    assert_eq!(whom(&sent), []);
    rig.answer(request, vec![text("Fixed.")], StopReason::EndTurn);
    rig.send(choose("a", "high")).unwrap();
    ask(&mut rig, 3, "And the tests?");
    let (_, sent) = rig.ask();
    assert_eq!(whom(&sent), entries([(0, "a low"), (4, "a high")]));
}

/// The user sees that the effort is wrong, and doesn't wait for the reply. But the server has read
/// everything by then.
#[test]
fn a_request_counts_although_the_user_has_stopped_it() {
    for (arrived, next) in [
        (None, 3),
        (Some(ReplyEvent::Thinking("Well".into())), 3),
        (Some(ReplyEvent::Text("It's".into())), 4),
    ] {
        let mut rig = Rig::new();
        rig.send(choose("a", "high")).unwrap();
        ask(&mut rig, 1, "Find the bug.");
        let (request, _) = rig.ask();
        rig.answer(request, vec![text("Found.")], StopReason::EndTurn);

        rig.send(choose("b", "low")).unwrap();
        ask(&mut rig, 2, "Fix it.");
        let (request, _) = rig.ask();
        if let Some(event) = arrived {
            rig.send(Input::Reply { request, event }).unwrap();
        }
        rig.send(Input::Stop { turn: id(2) }).unwrap();
        rig.send(choose("b", "high")).unwrap();
        ask(&mut rig, 3, "Please fix it.");
        let (_, sent) = rig.ask();
        let expected = entries([(0, "a high"), (2, "b low"), (next, "b high")]);
        assert_eq!(whom(&sent), expected);
        assert!(readable(&sent)[next].contains("The user stopped you here."));
    }
}

/// Then the same messages go out once more, and nothing comes after the change.
#[test]
fn a_request_counts_although_it_has_failed() {
    let mut rig = Rig::new();
    rig.send(choose("a", "low")).unwrap();
    ask(&mut rig, 1, "Find the bug.");
    let (request, _) = rig.ask();
    let error = error(ModelErrorKind::SignInNeeded, None);
    rig.send(Input::ReplyFailed { request, error }).unwrap();
    rig.send(choose("a", "high")).unwrap();
    rig.send(Input::Resume { turn: id(1) }).unwrap();
    let (_, sent) = rig.ask();
    assert_eq!(whom(&sent), entries([(0, "a low"), (1, "a high")]));
    assert_eq!(sent.history.len(), 1);
}

/// If it doesn't, the next request reads everything anyway, whatever else changes.
#[test]
fn a_server_has_what_it_has_answered_until_it_forgets_it() {
    let mut rig = Rig::new();
    let has = |rig: &Rig| rig.agent.is_cached(rig.now);
    rig.send(choose("a", "low")).unwrap();
    ask(&mut rig, 1, "Find the bug.");
    let (request, _) = rig.ask();
    assert!(!has(&rig), "it may still fail");
    rig.answer(request, vec![text("Found.")], StopReason::EndTurn);
    assert!(has(&rig));
    for (model, effort) in [("a", "high"), ("b", "low")] {
        rig.send(choose(model, effort)).unwrap();
        assert!(!has(&rig), "{model} {effort}");
    }
    rig.send(choose("a", "low")).unwrap();
    rig.crash();
    assert!(has(&rig));

    rig.wait(Duration::from_secs(59 * 60));
    assert!(has(&rig));
    rig.wait(Duration::from_secs(60));
    assert!(!has(&rig));
}
