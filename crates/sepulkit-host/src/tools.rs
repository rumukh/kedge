//! What agents can use.

use std::{collections::HashMap, sync::Arc};

use sepulkit_core::{
    agent::{Limits, Setup, Trust},
    tool::{Tool, ToolSpec},
};
use sepulkit_extensions::{Ext, Extensions};

pub struct Tools {
    by_name: HashMap<String, Arc<dyn Tool>>,
    specs: Arc<[ToolSpec]>,
    /// See [`Tool::earlier`].
    earlier: Arc<[ToolSpec]>,
}

impl Tools {
    /// The one for extensions comes last.
    pub fn new(mut tools: Vec<Arc<dyn Tool>>, extensions: Extensions) -> Self {
        tools.push(Arc::new(Ext::new(extensions)));
        let specs = tools.iter().map(|tool| tool.spec().clone()).collect();
        let earlier = tools.iter().flat_map(|tool| tool.earlier().to_vec());
        let earlier = earlier.collect();
        let named = tools
            .into_iter()
            .map(|tool| (tool.spec().name.clone(), tool));
        Self {
            by_name: named.collect(),
            specs,
            earlier,
        }
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.by_name.get(name).cloned()
    }

    /// What an agent works with.
    pub fn setup(&self, system: Arc<str>, trust: Trust, limits: Limits) -> Setup {
        Setup {
            system,
            trust,
            tools: self.specs.clone(),
            earlier: self.earlier.clone(),
            limits,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        env, fs,
        path::{Path, PathBuf},
        time::Duration,
    };

    use sepulkit_core::{
        agent::{Action, Agent, Entry, Input, ModelChoice, Record, Saved},
        id::SessionId,
        time::Timestamp,
    };
    use sepulkit_store::Store;
    use tokio::runtime::Handle;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::{Programs, extensions, hub::Hub, prompts::from_extension};

    /// Stands for the name of the shell, which isn't the same on each system.
    const SHELL: &str = "{shell}";

    /// The tools of a real host, and the name of the shell here.
    fn real_tools(folder: &Path) -> (Tools, &'static str) {
        let own = sepulkit_tools::Tools::new(Vec::new()).unwrap();
        let parts = extensions::Parts {
            programs: Programs {
                engine: PathBuf::new(),
                builder: PathBuf::new(),
                app: None,
            },
            access: own.access(),
            are_off: true,
            linger: Duration::ZERO,
        };
        let store = Store::open(folder, Duration::from_secs(1)).unwrap();
        let hub = Arc::new(Hub::new(0, CancellationToken::new()));
        let extensions =
            extensions::Extensions::new(&store, folder, hub, Handle::current(), parts).unwrap();
        (Tools::new(own.all().to_vec(), extensions.all), own.shell())
    }

    /// The tools in the next request of a conversation that has started with others.
    fn next_request(started_with: &[ToolSpec], now: Setup) -> Arc<[ToolSpec]> {
        let session = SessionId::new();
        let model = ModelChoice::unknown("m");
        let time = Timestamp(1_000_000);
        let before = Setup {
            tools: started_with.into(),
            earlier: Arc::default(),
            ..now.clone()
        };
        let (mut agent, step) = Agent::new(session, model, before, 1, time);
        let mut entries = step.records;
        for input in [
            Input::Release,
            Input::Prompt(from_extension("test", "Hello")),
        ] {
            entries.extend(agent.handle(time, input).records);
        }
        let is_start = |entry: &Entry| matches!(entry.record, Record::StretchStarted(_));
        let start = entries.iter().position(is_start).unwrap();
        let saved = Saved {
            entries: entries.split_off(start),
            ..Saved::default()
        };

        // The answer never came, because then the update came. So the new host asks once more.
        let (mut agent, _) = Agent::restore(session, saved, now, 2, time).unwrap();
        let actions = agent.handle(time, Input::Release).output.actions;
        let asked = actions.into_iter().find_map(|action| match action {
            Action::Ask { request, .. } => Some(request.tools),
            _ => None,
        });
        asked.expect("somebody asks the model")
    }

    /// If only one word of a tool's description is different after an update, each conversation has to start a fresh
    /// stretch. Then the model reads all of it again at the full price, and what's only in there is lost. That has
    /// happened with 0.9.0.
    ///
    /// `tests/tools/*.json` is what earlier versions have said about their tools. There's a new one whenever that
    /// changes, with the number of the next release. **Never change those of released versions.**
    #[tokio::test]
    async fn conversations_go_on_after_an_update() {
        let how_to_write = |version: &str| {
            format!("SEPULKIT_WRITE_VERSION={version} cargo test -p sepulkit-host --lib tools::")
        };
        let folder = tempfile::tempdir().unwrap();
        let (tools, shell) = real_tools(folder.path());
        let versions = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tools");
        if let Ok(version) = env::var("SEPULKIT_WRITE_VERSION") {
            let text = serde_json::to_string_pretty(&tools.specs).unwrap() + "\n";
            let file = versions.join(format!("{version}.json"));
            fs::write(file, text.replace(shell, SHELL)).unwrap();
        }

        let mut is_written = false;
        for file in fs::read_dir(&versions).unwrap() {
            let file = file.unwrap().path();
            let version = file.file_stem().unwrap().to_str().unwrap();
            let text = fs::read_to_string(&file).unwrap().replace(SHELL, shell);
            let known: Vec<ToolSpec> = serde_json::from_str(&text).unwrap();
            is_written |= known == *tools.specs;

            let setup = tools.setup("Hi.".into(), Trust::new(), Limits::default());
            if *next_request(&known, setup) == *known {
                continue;
            }
            let all = [&*tools.specs, &*tools.earlier].concat();
            let unknown = known.iter().filter(|tool| !all.contains(tool));
            let unknown: Vec<&str> = unknown.map(|tool| &*tool.name).collect();
            let why = match unknown[..] {
                [] => "There are other tools now, or they're in another order.".to_owned(),
                _ => format!(
                    "These describe themselves in a new way: {}.",
                    unknown.join(", ")
                ),
            };
            panic!(
                "With an update from {version}, the model would read each conversation from its beginning, which \
                 costs a lot. {why}\n\
                 - If all of the old description still holds, return it from `Tool::earlier`, as `Read` does.\n\
                 - Only if {version} isn't released yet: write its file again. {}\n\
                 - If models have to know what's new, it's worth its price. Then delete the file, and say so in the \
                 notes of the release.",
                how_to_write(version)
            );
        }
        assert!(
            is_written,
            "No file in {} says about the tools what they say now. So nobody would notice it if a later version \
             changes that. Write one, with the number of the next release instead of NEXT: {}",
            versions.display(),
            how_to_write("NEXT")
        );
    }
}
