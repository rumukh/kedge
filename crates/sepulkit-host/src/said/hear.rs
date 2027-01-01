//! What counts as said.
//!
//! That's what people remember: prompts, the texts of answers, and what the user has answered to a question
//! or said when they didn't allow a call. What an agent thinks and what its calls return would be a hundred
//! times as much, and mostly leads to the wrong session.

use std::{collections::BTreeMap, mem};

use ahp_types::state::MessageKind;
use sepulkit_core::{
    agent::{CallEnded, Entry, PartId, Record, texts_of},
    id::{ExecutionId, RequestId, SessionId},
    message::{AssistantMessage, AssistantPart, ToolCall},
    time::Timestamp,
};
use sepulkit_import::{answered, is_question};
use sepulkit_store::said::{SaidText, Speaker};
use serde::{Deserialize, Serialize};

use crate::{content::with_names, prompts, show};

/// In bytes. Nobody writes more than that. If somebody pastes a whole file into a prompt, its start is
/// enough.
const LONGEST: usize = 64 * 1024;

/// One for each chat of a session. Somebody who wants to go on later has to save them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ears {
    main: Ear,
    /// For the chats of sub-agents.
    branches: BTreeMap<SessionId, Ear>,
}

impl Ears {
    pub fn of(&mut self, branch: Option<SessionId>) -> &mut Ear {
        match branch {
            Some(branch) => self.branches.entry(branch).or_default(),
            None => &mut self.main,
        }
    }

    pub fn knows(&self, branch: SessionId) -> bool {
        self.branches.contains_key(&branch)
    }

    /// What all of them have heard since the last time.
    pub fn take(&mut self) -> Vec<SaidText> {
        let mut all = mem::take(&mut self.main.heard);
        for (branch, ear) in &mut self.branches {
            let heard = mem::take(&mut ear.heard).into_iter();
            all.extend(heard.map(|text| SaidText {
                branch: Some(*branch),
                ..text
            }));
        }
        all
    }
}

/// Listens to the records of a chat.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ear {
    /// What clients call the turn.
    turn: String,
    /// What Copilot has asked the user, without an answer so far.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    asked: Vec<(ExecutionId, ToolCall)>,
    /// Never saved.
    #[serde(skip)]
    heard: Vec<SaidText>,
    /// See [`Ear::for_prompts`].
    #[serde(skip)]
    only_prompts: bool,
}

impl Ear {
    /// Hears everything that somebody has told the agent, word for word as it got that. What the agent says by
    /// itself doesn't count. Turns have the IDs that it knows.
    pub fn for_prompts() -> Self {
        Self {
            only_prompts: true,
            ..Self::default()
        }
    }

    /// What it has heard since the last time.
    pub fn take(&mut self) -> Vec<SaidText> {
        mem::take(&mut self.heard)
    }

    pub fn hear(&mut self, entry: &Entry) {
        let at = entry.at;
        match &entry.record {
            Record::TurnStarted {
                turn,
                message,
                extra,
                ..
            } => {
                self.turn = match self.only_prompts {
                    true => turn.to_string(),
                    false => prompts::name(*turn, extra),
                };
                self.asked.clear();
                let shown = prompts::show(message, extra, None);
                let who = match shown.origin.kind {
                    MessageKind::User => Speaker::User,
                    // It's from Sepulkit itself.
                    MessageKind::SystemNotification => return,
                    _ => Speaker::Other,
                };
                let text = match self.only_prompts {
                    // The model got more than that, such as the content of a file.
                    true => with_names(&message.parts),
                    false => shown.text,
                };
                self.note(at, who, None, &text);
            }
            Record::Replied {
                request,
                reply,
                calls,
                ..
            } => {
                self.hear_reply(at, *request, reply);
                let asked = reply.parts.iter().filter_map(|part| match part {
                    AssistantPart::ToolCall(call) => Some(call),
                    AssistantPart::Text(_) | AssistantPart::Thinking(_) => None,
                });
                let asked = calls.iter().zip(asked);
                let questions = asked.filter(|(_, call)| is_question(call));
                let questions = questions.map(|(id, call)| (*id, call.clone()));
                self.asked.extend(questions);
            }
            Record::CutShort { request, reply, .. } => self.hear_reply(at, *request, reply),
            Record::CallEnded(ended) => self.hear_end(at, ended),
            _ => {}
        }
    }

    fn hear_reply(&mut self, at: Timestamp, request: RequestId, reply: &AssistantMessage) {
        if self.only_prompts {
            return;
        }
        for (index, text) in texts_of(reply) {
            let part = PartId { request, index };
            self.note(at, Speaker::Agent, Some(part.to_string()), &text);
        }
    }

    /// The questions of Copilot that have no answer so far.
    pub fn open_questions(&self) -> Vec<ExecutionId> {
        self.asked.iter().map(|(call, _)| *call).collect()
    }

    pub fn hear_end(&mut self, at: Timestamp, ended: &CallEnded) {
        let part = Some(ended.call.to_string());
        if let Some(said) = ended.objection() {
            self.note(at, Speaker::User, part.clone(), said);
        }
        let asked = self.asked.iter().position(|(call, _)| *call == ended.call);
        let Some((_, call)) = asked.map(|asked| self.asked.remove(asked)) else {
            return;
        };
        if let Some((question, answer)) = answered(&call, &show::texts(&ended.parts)) {
            self.note(at, Speaker::Agent, part.clone(), &question);
            self.note(at, Speaker::User, part, &answer);
        }
    }

    fn note(&mut self, at: Timestamp, who: Speaker, part: Option<String>, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        let (text, longest) = match self.only_prompts {
            true => (text, text.len()),
            false => (text.trim(), LONGEST),
        };
        self.heard.push(SaidText {
            at,
            who,
            branch: None,
            turn: self.turn.clone(),
            part,
            text: text[..text.floor_char_boundary(longest)].to_owned(),
        });
    }
}

#[cfg(test)]
mod tests {
    use sepulkit_core::{
        agent::{CallEnd, LeftOut},
        id::PromptId,
        message::{Author, Part, StopReason, UserMessage},
    };
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::*;

    fn entry(at: u64, record: Record) -> Entry {
        Entry {
            at: Timestamp(at),
            record,
        }
    }

    fn prompt(number: u128, author: Author, parts: &[&str], extra: Value) -> Entry {
        let parts = parts.iter().map(|text| Part::Text((*text).into()));
        entry(
            1,
            Record::TurnStarted {
                turn: PromptId(Uuid::from_u128(number)),
                message: UserMessage {
                    author,
                    parts: parts.collect(),
                },
                model: "m".into(),
                effort: None,
                extra,
                work: None,
            },
        )
    }

    fn reply(parts: Vec<AssistantPart>, calls: &[u128]) -> Entry {
        let calls = calls.iter().map(|call| ExecutionId(Uuid::from_u128(*call)));
        entry(
            2,
            Record::Replied {
                request: RequestId(Uuid::from_u128(7)),
                reply: AssistantMessage {
                    model: "m".into(),
                    parts,
                    native: None,
                    stop: StopReason::EndTurn,
                    usage: None,
                },
                calls: calls.collect(),
                thinking: BTreeMap::new(),
                pictures: BTreeMap::new(),
            },
        )
    }

    fn end(call: u128, end: CallEnd, text: &str) -> Entry {
        entry(
            3,
            Record::CallEnded(CallEnded {
                call: ExecutionId(Uuid::from_u128(call)),
                end,
                is_error: false,
                parts: vec![Part::Text(text.into())],
                details: Value::Null,
                pictures: Vec::new(),
                state: None,
                by: None,
                background: None,
                instructions: Vec::new(),
                left_out: LeftOut::default(),
            }),
        )
    }

    fn call(name: &str, arguments: Value) -> AssistantPart {
        AssistantPart::ToolCall(ToolCall {
            id: "1".into(),
            name: name.into(),
            arguments: arguments.to_string(),
        })
    }

    fn hear(ear: &mut Ear, entry: &Entry) -> Vec<(Speaker, Option<String>, String)> {
        ear.hear(entry);
        let heard = mem::take(&mut ear.heard).into_iter();
        heard.map(|it| (it.who, it.part, it.text)).collect()
    }

    #[test]
    fn a_prompt_is_from_whoever_has_written_it() {
        let hear = |author, parts: &[&str], extra| {
            let heard = hear(&mut Ear::default(), &prompt(1, author, parts, extra));
            heard.into_iter().next().map(|(who, _, text)| (who, text))
        };
        let user = Author::User;
        let said = |who, text: &str| Some((who, text.to_owned()));
        assert_eq!(
            hear(user, &["Use a pearl.", "Attached: a.txt"], Value::Null),
            said(Speaker::User, "Use a pearl.\nAttached: a.txt")
        );
        assert_eq!(hear(user, &[" \n"], Value::Null), None);
        // Its session is told who that is, and nobody else has to find that.
        let from_agent =
            json!({ "only_first": true, "message": { "origin": { "kind": "agent" } } });
        assert_eq!(
            hear(
                user,
                &["Use a pearl.", "(This is from an agent.)"],
                from_agent
            ),
            said(Speaker::Other, "Use a pearl.")
        );
        for kind in ["agent", "automation", "extension"] {
            let from = json!({ "from": { "kind": kind, "name": "Somebody" } });
            assert_eq!(hear(user, &["Go."], from), said(Speaker::Other, "Go."));
        }
        assert_eq!(hear(Author::Sepulkit, &["Go on."], Value::Null), None);
        let long = "é".repeat(LONGEST);
        let (_, text) = hear(user, &[&long], Value::Null).unwrap();
        assert_eq!(text.len(), LONGEST);
    }

    #[test]
    fn only_what_is_said_in_a_reply_counts() {
        let mut ear = Ear::default();
        hear(
            &mut ear,
            &prompt(1, Author::User, &["Go."], json!({ "id": "mine" })),
        );
        let parts = vec![
            AssistantPart::Thinking("Hm.".into()),
            AssistantPart::Text("First ".into()),
            AssistantPart::Text("this.".into()),
            call("shell", json!({ "command": "ls" })),
            AssistantPart::Text("Then that.".into()),
        ];
        ear.hear(&reply(parts, &[5]));
        ear.hear(&end(
            5,
            CallEnd::Finished,
            "User responded: nobody has asked",
        ));
        let request = Uuid::from_u128(7);
        let heard: Vec<_> = ear
            .heard
            .iter()
            .map(|it| (&*it.turn, it.part.clone(), &*it.text))
            .collect();
        let expected = [
            ("mine", Some(format!("{request}.1")), "First this."),
            ("mine", Some(format!("{request}.3")), "Then that."),
        ];
        assert_eq!(heard, expected);
    }

    #[test]
    fn what_the_user_says_to_a_call_counts() {
        let mut ear = Ear::default();
        let objection = end(
            4,
            CallEnd::Denied,
            "Not run: the user didn't allow it. They say: Move it.",
        );
        let id = |call: u128| Some(Uuid::from_u128(call).to_string());
        assert_eq!(
            hear(&mut ear, &objection),
            [(Speaker::User, id(4), "Move it.".into())]
        );
        let silent = end(4, CallEnd::Denied, "Not run: the user didn't allow it.");
        assert_eq!(hear(&mut ear, &silent), []);

        let question = json!({ "question": "Which one?", "choices": ["Pearl", "Shell"] });
        let asked = reply(vec![call("ask_user", question)], &[6]);
        assert_eq!(hear(&mut ear, &asked), []);
        // It can take days until they answer.
        let saved = serde_json::to_string(&ear).unwrap();
        let mut ear: Ear = serde_json::from_str(&saved).unwrap();
        assert_eq!(ear.open_questions(), [ExecutionId(Uuid::from_u128(6))]);
        let answer = end(6, CallEnd::Finished, "User selected: Pearl");
        let expected = [
            (Speaker::Agent, id(6), "Which one?\n- Pearl\n- Shell".into()),
            (Speaker::User, id(6), "Pearl".into()),
        ];
        assert_eq!(hear(&mut ear, &answer), expected);
        assert_eq!(ear.open_questions(), []);
    }

    /// Clients show less than an agent gets, and the search doesn't need all of it either. But whatever its
    /// conversation has no room for, an agent wants to see as it was.
    #[test]
    fn prompts_can_be_heard_word_for_word() {
        let mut ear = Ear::for_prompts();
        let extra = json!({ "id": "mine", "message": { "attachments": [] } });
        let file = format!("    {}", "é".repeat(LONGEST));
        let go = prompt(1, Author::User, &["Look at this.", &file], extra);
        let parts = vec![
            AssistantPart::Text("What should I do with it?".into()),
            call("ask_user", json!({ "question": "Which one?" })),
        ];
        let answer = end(6, CallEnd::Finished, "User responded: Pearl");
        for entry in [&go, &reply(parts, &[6]), &answer] {
            ear.hear(entry);
        }
        let heard = ear.take();
        let heard = heard.iter().map(|it| (it.who, &*it.text));
        let expected = [
            (Speaker::User, &*format!("Look at this.\n{file}")),
            (Speaker::Agent, "Which one?"),
            (Speaker::User, "Pearl"),
        ];
        assert!(heard.eq(expected));
        assert_eq!(ear.turn, Uuid::from_u128(1).to_string());
    }

    #[test]
    fn each_chat_has_its_own_turns() {
        let branch = SessionId(Uuid::from_u128(9));
        let mut ears = Ears::default();
        ears.of(None)
            .hear(&prompt(1, Author::User, &["a"], Value::Null));
        ears.of(Some(branch))
            .hear(&prompt(2, Author::User, &["b"], Value::Null));
        let text = AssistantPart::Text("c".into());
        ears.of(None).hear(&reply(vec![text], &[]));
        let heard: Vec<_> = ears
            .take()
            .into_iter()
            .map(|it| (it.branch, it.turn, it.text))
            .collect();
        let turn = |number| Uuid::from_u128(number).to_string();
        let expected = [
            (None, turn(1), "a".to_owned()),
            (None, turn(1), "c".to_owned()),
            (Some(branch), turn(2), "b".to_owned()),
        ];
        assert_eq!(heard, expected);
        assert!(ears.knows(branch) && ears.take().is_empty());
        let saved = serde_json::to_string(&ears).unwrap();
        assert_eq!(serde_json::from_str::<Ears>(&saved).unwrap(), ears);
    }
}
