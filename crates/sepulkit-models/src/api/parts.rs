use sepulkit_core::{
    message::{AssistantPart, ToolCall},
    model::ReplyEvent,
};

/// Besides its name and its arguments, a call has about 40 tokens with Claude, and less with others.
const AROUND_CALL: u64 = 50;

/// Collects the parts of a reply and says what to show on the way.
///
/// The shown pieces add up to the parts: all text between two other things is one part, and so is
/// all thinking. Only [mended arguments](Parts::mend_arguments) are different from their pieces.
#[derive(Default)]
pub(super) struct Parts {
    parts: Vec<AssistantPart>,
    new_paragraph: bool,
    /// How many there were, and how long the last one was.
    mark: (usize, usize),
}

impl Parts {
    /// Remembers this place, because everything until here is finished.
    pub fn mark(&mut self) {
        self.mark = self.place();
    }

    /// Whether nothing has come after that.
    pub fn is_at_mark(&self) -> bool {
        self.mark == self.place()
    }

    fn place(&self) -> (usize, usize) {
        let length = match self.parts.last() {
            Some(AssistantPart::Text(text) | AssistantPart::Thinking(text)) => text.len(),
            _ => 0,
        };
        (self.parts.len(), length)
    }

    /// Leaves out everything that has come after that.
    pub fn back_to_mark(&mut self) {
        let (count, length) = self.mark;
        self.parts.truncate(count);
        let last = self.parts.last_mut();
        if let Some(AssistantPart::Text(text) | AssistantPart::Thinking(text)) = last {
            text.truncate(length);
        }
    }

    /// Roughly how many tokens the model has written. Its thoughts don't count, because nobody can see how
    /// long they really are.
    pub fn tokens(&self, bytes_for_each: f64) -> u64 {
        let of = |bytes: usize| (bytes as f64 / bytes_for_each) as u64;
        let parts = self.parts.iter().map(|part| match part {
            AssistantPart::Text(text) => of(text.len()),
            AssistantPart::ToolCall(call) => {
                AROUND_CALL + of(call.name.len() + call.arguments.len())
            }
            AssistantPart::Thinking(_) => 0,
        });
        parts.sum()
    }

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

    /// All of them have been shown already, but something was missing in between.
    pub fn mend_arguments(&mut self, call: usize, all: String) {
        if let Some(AssistantPart::ToolCall(call)) = self.parts.get_mut(call) {
            call.arguments = all;
        }
    }

    pub fn arguments_of(&self, call: usize) -> &str {
        match self.parts.get(call) {
            Some(AssistantPart::ToolCall(call)) => &call.arguments,
            _ => "",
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
