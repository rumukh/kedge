use sepulkit_core::{
    message::{AssistantPart, ToolCall},
    model::ReplyEvent,
};

/// Collects the parts of a reply and says what to show on the way.
///
/// The shown pieces add up to the parts: all text between two other things is one part, and so is
/// all thinking.
#[derive(Default)]
pub(super) struct Parts {
    parts: Vec<AssistantPart>,
    new_paragraph: bool,
}

impl Parts {
    /// The next piece starts a new paragraph if it goes on with the same part.
    pub fn new_paragraph(&mut self) {
        self.new_paragraph = true;
    }

    pub fn text(&mut self, piece: &str, shown: &mut Vec<ReplyEvent>) {
        if piece.is_empty() {
            return;
        }
        let mut piece = piece.to_owned();
        if let Some(AssistantPart::Text(text)) = self.parts.last_mut() {
            continue_with(text, &mut piece, self.new_paragraph);
        } else {
            self.parts.push(AssistantPart::Text(piece.clone()));
        }
        self.new_paragraph = false;
        shown.push(ReplyEvent::Text(piece));
    }

    pub fn thinking(&mut self, piece: &str, shown: &mut Vec<ReplyEvent>) {
        if piece.is_empty() {
            return;
        }
        let mut piece = piece.to_owned();
        if let Some(AssistantPart::Thinking(text)) = self.parts.last_mut() {
            continue_with(text, &mut piece, self.new_paragraph);
        } else {
            self.parts.push(AssistantPart::Thinking(piece.clone()));
        }
        self.new_paragraph = false;
        shown.push(ReplyEvent::Thinking(piece));
    }

    /// A new call. Returns its number for [`Parts::arguments`].
    pub fn call(&mut self, id: String, name: String, shown: &mut Vec<ReplyEvent>) -> usize {
        shown.push(ReplyEvent::ToolCallStarted {
            id: id.clone(),
            name: name.clone(),
        });
        self.parts.push(AssistantPart::ToolCall(ToolCall {
            id,
            name,
            arguments: String::new(),
        }));
        self.parts.len() - 1
    }

    pub fn arguments(&mut self, call: usize, piece: &str, shown: &mut Vec<ReplyEvent>) {
        if let Some(AssistantPart::ToolCall(call)) = self.parts.get_mut(call)
            && !piece.is_empty()
        {
            call.arguments.push_str(piece);
            shown.push(ReplyEvent::ToolCallArguments {
                id: call.id.clone(),
                json: piece.to_owned(),
            });
        }
    }

    /// Compares the arguments with the complete ones, and adds what hasn't arrived.
    pub fn missing_arguments(&mut self, call: usize, all: &str, shown: &mut Vec<ReplyEvent>) {
        let known = match self.parts.get(call) {
            Some(AssistantPart::ToolCall(call)) => call.arguments.len(),
            _ => return,
        };
        if let Some(missing) = all.get(known..) {
            self.arguments(call, missing, shown);
        }
    }

    pub fn has_calls(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, AssistantPart::ToolCall(_)))
    }

    pub fn finish(mut self, shown: &mut Vec<ReplyEvent>) -> Vec<AssistantPart> {
        for part in 0..self.parts.len() {
            // Some servers write nothing if a tool has no arguments.
            if let AssistantPart::ToolCall(call) = &self.parts[part]
                && call.arguments.is_empty()
            {
                self.arguments(part, "{}", shown);
            }
        }
        self.parts
    }
}
fn continue_with(text: &mut String, piece: &mut String, new_paragraph: bool) {
    if new_paragraph {
        piece.insert_str(0, "\n\n");
    }
    text.push_str(piece);
}
