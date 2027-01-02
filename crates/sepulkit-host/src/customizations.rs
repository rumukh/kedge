//! The instructions and skills of a session, the way AHP clients see them: as folders with rules
//! or skills in them.

use std::path::{Path, PathBuf};

use ahp_types::state::{
    ChildCustomization, Customization, CustomizationDegradedState, CustomizationLoadState,
    CustomizationLoadedState, CustomizationType, DirectoryCustomization, RuleCustomization,
    SkillCustomization,
};
use sepulkit_instructions::{Reason, Skill, SystemPrompt};
use sepulkit_link::files;
use serde_json::Map;

const SKILL: &str = "SKILL.md";

/// Everything that's in the system prompt, and what's missing there although the user might expect
/// it.
pub fn show(prompt: &SystemPrompt) -> Vec<Customization> {
    let mut folders = Folders(Vec::new());
    for file in &prompt.instructions {
        folders.add_rule(file, true);
    }
    for skill in &prompt.skills {
        folders.add_skill(skill);
    }
    for left_out in &prompt.left_out {
        let (path, is_rule) = (&left_out.path, is_rule(&left_out.path));
        match &left_out.reason {
            Reason::NotTrusted | Reason::NotChosen if is_rule => folders.add_rule(path, false),
            Reason::NotTrusted | Reason::NotChosen => folders.of_skills(path).enabled = false,
            Reason::Problem(problem) => {
                let folder = match is_rule {
                    true => folders.of_rules(path),
                    false => folders.of_skills(path),
                };
                complain(folder, path, problem);
            }
            // The same is there anyway.
            Reason::Replaced(_) => {}
        }
    }
    let folders = folders.0.into_iter();
    folders.map(Customization::Directory).collect()
}

struct Folders(Vec<DirectoryCustomization>);

impl Folders {
    fn add_rule(&mut self, file: &Path, enabled: bool) {
        let uri = files::uri(file);
        let rule = RuleCustomization {
            id: uri.clone(),
            uri,
            name: name(file),
            icons: None,
            range: None,
            meta: None,
            enabled: Some(enabled),
            description: None,
            always_apply: Some(true),
            globs: None,
            extra: Map::new(),
        };
        let folder = self.of_rules(file);
        folder.enabled &= enabled;
        add(folder, ChildCustomization::Rule(rule));
    }

    fn add_skill(&mut self, skill: &Skill) {
        let uri = files::uri(&skill.file);
        let shown = SkillCustomization {
            id: uri.clone(),
            uri,
            name: skill.name.clone(),
            icons: None,
            range: None,
            meta: None,
            enabled: None,
            description: Some(skill.description.clone()),
            disable_model_invocation: Some(skill.is_hidden),
            disable_user_invocation: None,
            extra: Map::new(),
        };
        let folder = self.of_skills(&skill.file);
        add(folder, ChildCustomization::Skill(shown));
    }

    /// The folder that this file is in.
    fn of_rules(&mut self, file: &Path) -> &mut DirectoryCustomization {
        let folder = file.parent().unwrap_or(file).to_owned();
        self.find(folder, CustomizationType::Rule)
    }

    /// The folder with all skills that this file belongs to, or this folder itself.
    fn of_skills(&mut self, path: &Path) -> &mut DirectoryCustomization {
        let is_file = path.file_name().is_some_and(|name| name == SKILL);
        let folder = match is_file {
            true => path.ancestors().nth(2).unwrap_or(path),
            false => path,
        };
        self.find(folder.to_owned(), CustomizationType::Skill)
    }

    fn find(
        &mut self,
        folder: PathBuf,
        contents: CustomizationType,
    ) -> &mut DirectoryCustomization {
        let uri = files::uri(&folder);
        let kind = match contents {
            CustomizationType::Rule => "rules",
            _ => "skills",
        };
        let id = format!("{kind}:{uri}");
        let known = self.0.iter().position(|it| it.id == id);
        let index = known.unwrap_or_else(|| {
            self.0.push(DirectoryCustomization {
                id,
                uri,
                name: folder.display().to_string(),
                icons: None,
                range: None,
                meta: None,
                client_id: None,
                load: Some(CustomizationLoadState::Loaded(CustomizationLoadedState {
                    extra: Map::new(),
                })),
                children: None,
                enabled: true,
                contents,
                writable: false,
            });
            self.0.len() - 1
        });
        &mut self.0[index]
    }
}

fn add(folder: &mut DirectoryCustomization, child: ChildCustomization) {
    folder.children.get_or_insert_default().push(child);
}

fn complain(folder: &mut DirectoryCustomization, path: &Path, problem: &str) {
    let problem = format!("{}: {problem}", path.display());
    let message = match folder.load.take() {
        Some(CustomizationLoadState::Degraded(known)) => format!("{}\n{problem}", known.message),
        _ => problem,
    };
    let extra = Map::new();
    let state = CustomizationDegradedState { message, extra };
    folder.load = Some(CustomizationLoadState::Degraded(state));
}

fn is_rule(path: &Path) -> bool {
    let is_markdown = path.extension().is_some_and(|it| it == "md");
    is_markdown && path.file_name().is_some_and(|name| name != SKILL)
}

fn name(file: &Path) -> String {
    let name = file.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use sepulkit_instructions::LeftOut;
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn clients_see_what_counts_and_what_is_missing() {
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        let path =
            |text: &str| Path::new(root).join(text.replace('/', std::path::MAIN_SEPARATOR_STR));
        let left_out = |text: &str, reason| LeftOut {
            path: path(text),
            reason,
        };
        let problem = |text: &str| Reason::Problem(text.into());
        let prompt = SystemPrompt {
            text: "".into(),
            trust: Default::default(),
            instructions: vec![path("user/AGENTS.md"), path("user/copilot-instructions.md")],
            skills: vec![Skill {
                name: "bake".into(),
                description: "Bakes bread.".into(),
                file: path("user/skills/bake/SKILL.md"),
                is_hidden: true,
            }],
            left_out: vec![
                left_out("user/skills/fry/SKILL.md", problem("It's empty.")),
                left_out("user/skills", problem("There are too many.")),
                left_out("work/AGENTS.md", Reason::NotTrusted),
                left_out("work/.agents/skills", Reason::NotChosen),
                left_out("more/AGENTS.md", Reason::Replaced(path("user/AGENTS.md"))),
            ],
            is_locked: false,
        };

        let shown = json!(show(&prompt));

        let rows = shown.as_array().unwrap().iter().map(|folder| {
            let children = folder["children"].as_array().into_iter().flatten();
            let children: Vec<&Value> = children.map(|it| &it["name"]).collect();
            json!([
                folder["contents"],
                folder["enabled"],
                folder["load"]["kind"],
                children
            ])
        });
        let expected = [
            json!([
                "rule",
                true,
                "loaded",
                ["AGENTS.md", "copilot-instructions.md"]
            ]),
            json!(["skill", true, "degraded", ["bake"]]),
            json!(["rule", false, "loaded", ["AGENTS.md"]]),
            json!(["skill", false, "loaded", []]),
        ];
        assert_eq!(rows.collect::<Vec<_>>(), expected);
        let (fry, skills) = (path("user/skills/fry/SKILL.md"), path("user/skills"));
        let message = format!(
            "{}: It's empty.\n{}: There are too many.",
            fry.display(),
            skills.display()
        );
        assert_eq!(shown[1]["load"]["message"], message);
    }
}
