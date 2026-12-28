//! Commands of extensions, which the user writes into the prompt, such as `/todo.add Buy tea`.

use std::path::Path;

use gpui_kit::{App, AppContext, Context, Entity};
use kedge_core::id::PromptId;
use kedge_editor::{Outgoing, Part, Prompt};
use kedge_panels::{
    Extensions,
    commands::{End, Order},
};
use kedge_transcript::{
    drawings::{self, Painters},
    safe,
    want::Want,
};

use super::{Event, Pane};
use crate::host::Skill;

/// The prompt went back into the editor.
pub(super) struct GivenBack;

impl Pane {
    /// Commands come and go with their extensions, and so does what they draw.
    pub fn extend(&mut self, extensions: Entity<Extensions>, cx: &mut Context<Self>) {
        let changes = cx.observe(&extensions, |this, _, cx| {
            this.tell_skills(cx);
            this.tell_painters(cx);
        });
        self._subscriptions.push(changes);
        self.extensions = Some(extensions);
        self.tell_skills(cx);
        self.tell_painters(cx);
    }

    /// The extensions that work with this session. They run in its host, and this app only knows
    /// those of the one on this device.
    fn extensions<'a>(&self, cx: &'a App) -> Option<&'a Extensions> {
        let extensions = self.extensions.as_ref();
        let extensions = extensions.filter(|_| self.key.host.is_here());
        Some(extensions?.read(cx))
    }

    pub(super) fn tell_painters(&self, cx: &mut Context<Self>) {
        let (Some(transcript), Some(all)) = (&self.transcript, &self.extensions) else {
            return;
        };
        // What tools have for the user is there anyway, unless the user wants nothing of extensions.
        let painters = match self.extensions(cx) {
            Some(extensions) => extensions.painters(),
            None => (!all.read(cx).is_safe()).then(Painters::new),
        };
        transcript.update(cx, |transcript, cx| transcript.set_painters(painters, cx));
    }

    /// An extension has to draw a block of code.
    pub(super) fn draw(&self, order: drawings::Order, cx: &mut Context<Self>) {
        let (Some(transcript), Some(extensions)) = (&self.transcript, self.extensions(cx)) else {
            return;
        };
        let Some((language, code)) = order.code() else {
            return;
        };
        let drawn = extensions.draw(self.key.session.clone(), language, code);
        let drawn = cx.background_spawn(drawn);
        let transcript = transcript.downgrade();
        cx.spawn(async move |_, cx| {
            let drawn = drawn.await;
            let _ = transcript.update(cx, |transcript, cx| match drawn {
                Ok(tree) => transcript.drawn(&order, tree, cx),
                Err(problem) => transcript.failed(&Want::Draw(order), problem.to_string(), cx),
            });
        })
        .detach();
    }

    /// Runs a command that the user has chosen somewhere else. A new session has to come into being
    /// first, as with a prompt.
    pub fn run(&mut self, extension: &str, command: &str, cx: &mut Context<Self>) {
        if !self.key.host.is_here() {
            let problem = "So far, commands of extensions only work in sessions on this computer.";
            self.problem = Some(problem.into());
            return cx.notify();
        }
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
            Some(order) => cx.emit(Event::Run(order, None)),
            // The extension is gone.
            None => {}
        }
    }

    /// Whether one from a prompt isn't over yet.
    pub fn runs_command(&self) -> bool {
        !self.orders.is_empty()
    }

    /// A command from this prompt is over.
    pub fn command_ended(&mut self, id: PromptId, end: End, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| match end {
            End::Done => editor.arrived(id, cx),
            End::Failed => editor.put_back(id, cx),
        });
        self.save(cx);
        cx.notify();
    }

    /// What this prompt wants from an extension. `None` if it's for the agent.
    pub(super) fn find_order(
        &mut self,
        outgoing: &Outgoing,
        cx: &mut Context<Self>,
    ) -> Result<Option<Order>, GivenBack> {
        let id = outgoing.id;
        let give_back = |this: &mut Self, reason: &str, cx: &mut Context<Self>| {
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
        // What waits at the host is for the agent, whatever the user makes of it.
        let replaces = outgoing.replaces.as_ref();
        if replaces.is_some_and(|name| !self.outbox.is_only_here(name)) {
            return None;
        }
        let folder = self.folder(cx);
        let folder = folder.as_ref().and_then(|it| it.here(&self.key.host));
        let text = text(&outgoing.prompt, folder);
        let text = text.strip_prefix('/')?;
        let (name, text) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let (extension, name) = name.split_once('.')?;
        let mut commands = self.extensions(cx)?.commands();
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
        let extensions = self.extensions(cx).into_iter();
        let commands = extensions.flat_map(Extensions::commands);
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
