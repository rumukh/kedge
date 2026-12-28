//! Commands of extensions, which the user writes into the prompt, such as `/todo.add Buy tea`.

use std::path::Path;

use gpui_kit::{App, Context, Entity};
use kedge_core::id::PromptId;
use kedge_editor::{Outgoing, Part, Prompt};
use kedge_panels::{Extensions, commands::Order};
use kedge_transcript::safe;

use super::{Event, Pane};
use crate::host::Skill;

/// The prompt went back into the editor.
pub(super) struct GivenBack;

impl Pane {
    /// Commands come and go with their extensions.
    pub fn extend(&mut self, extensions: Entity<Extensions>, cx: &mut Context<Self>) {
        let changes = cx.observe(&extensions, |this, _, cx| this.tell_skills(cx));
        self._subscriptions.push(changes);
        self.extensions = Some(extensions);
        self.tell_skills(cx);
    }

    /// Runs a command that the user has chosen somewhere else. A new session has to come into being
    /// first, as with a prompt.
    pub fn run(&mut self, extension: &str, command: &str, cx: &mut Context<Self>) {
        let start = self.start.as_ref();
        if let Some(obstacle) = start.and_then(|start| start.read(cx).obstacle(cx)) {
            self.problem = Some(obstacle.into());
            return cx.notify();
        }
        let text = format!("/{extension}.{command}");
        let outgoing = Outgoing {
            id: PromptId::new(),
            replaces: None,
            prompt: Prompt {
                parts: vec![Part::Text(text)],
            },
        };
        match self.read_order(&outgoing, cx) {
            Some(_) if self.start.is_some() => self.send(outgoing, cx),
            Some(order) => cx.emit(Event::Run(order)),
            // The extension is gone.
            None => {}
        }
    }

    /// What this prompt wants from an extension. `None` if it's for the agent.
    pub(super) fn find_order(
        &mut self,
        outgoing: &Outgoing,
        cx: &mut Context<Self>,
    ) -> Result<Option<Order>, GivenBack> {
        let id = outgoing.id;
        let give_back = |this: &mut Self, reason: &str, cx: &mut Context<Self>| {
            this.orders.retain(|order| *order != id);
            this.editor
                .update(cx, |editor, cx| editor.failed(id, reason, cx));
            this.save_soon(cx);
            cx.notify();
            Err(GivenBack)
        };
        if self.orders.contains(&id) {
            let reason = "Kedge was closed while this was on its way. Send it again if it isn't \
                          done yet.";
            return give_back(self, reason, cx);
        }
        let Some(order) = self.read_order(outgoing, cx) else {
            return Ok(None);
        };
        if outgoing.prompt.images().next().is_some() {
            return give_back(self, "Extensions can't take images.", cx);
        }
        self.orders.push(id);
        Ok(Some(order))
    }

    fn read_order(&self, outgoing: &Outgoing, cx: &App) -> Option<Order> {
        if outgoing.replaces.is_some() {
            return None;
        }
        let text = text(&outgoing.prompt, self.folder(cx).as_deref());
        let text = text.strip_prefix('/')?;
        let (name, text) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let (extension, name) = name.split_once('.')?;
        let mut commands = self.extensions.as_ref()?.read(cx).commands();
        let (_, command) = commands.find(|(from, it)| *from == extension && it.name == name)?;
        Some(Order {
            session: self.key.session.clone(),
            extension: extension.to_owned(),
            command: command.name.clone(),
            title: command.title.clone(),
            text: text.trim().to_owned(),
        })
    }

    /// In the same form as skills, because the user writes both in the same way.
    pub(super) fn commands_of_extensions(&self, cx: &App) -> Vec<Skill> {
        let extensions = self.extensions.iter();
        let commands = extensions.flat_map(|it| it.read(cx).commands());
        let commands = commands.map(|(extension, command)| Skill {
            name: format!("{extension}.{}", command.name),
            description: safe::line(&command.title),
        });
        commands.collect()
    }
}

/// The prompt as an extension gets it. Files are paths, from the folder of the session if they're
/// in there.
fn text(prompt: &Prompt, folder: Option<&Path>) -> String {
    let parts = prompt.parts.iter().map(|part| match part {
        Part::Text(text) => text.clone(),
        Part::Pasted(text) => text.to_string(),
        Part::Session(session) => session.title.clone(),
        Part::File(file) => {
            let path = Path::new(&file.path);
            let inside = folder.and_then(|folder| path.strip_prefix(folder).ok());
            match inside {
                Some(inside) => inside.to_string_lossy().replace('\\', "/"),
                None => file.path.clone(),
            }
        }
        Part::Image(_) => String::new(),
    });
    parts.collect()
}
