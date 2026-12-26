//! The models: what clients see of them, and what a client has chosen.

use std::collections::HashMap;

use ahp_types::state::{
    AgentInfo, ConfigPropertySchema, ConfigSchema, ModelSelection, SessionModelInfo,
};
use kedge_core::{agent::ModelChoice, model::ModelInfo};
use serde_json::{Map, Value};

use crate::rpc::Fault;

/// The only agent there is.
pub const PROVIDER: &str = "kedge";

/// The setting for how hard a model thinks, in [`ModelSelection::config`].
const THINKING: &str = "thinkingLevel";

pub fn choose(selection: &ModelSelection, known: &[ModelInfo]) -> Result<ModelChoice, Fault> {
    let info = known.iter().find(|info| info.id == selection.id);
    let info = info.ok_or_else(|| {
        let message = format!("There's no model called \"{}\".", selection.id);
        Fault::invalid(message)
    })?;
    let config = selection.config.as_ref();
    let effort = match config.and_then(|config| config.get(THINKING)) {
        None | Some(Value::Null) => None,
        Some(Value::String(effort)) if info.efforts.contains(effort) => Some(effort.clone()),
        Some(other) => {
            let message = match info.efforts[..] {
                [] => format!("{} has no thinking levels.", info.name),
                _ => format!(
                    "{} has no thinking level {other}. It has: {}.",
                    info.name,
                    info.efforts.join(", ")
                ),
            };
            return Err(Fault::invalid(message));
        }
    };
    Ok(ModelChoice::new(info, effort))
}

pub fn selection(model: &str, effort: Option<&str>) -> ModelSelection {
    ModelSelection {
        id: model.to_owned(),
        config: effort.map(|effort| HashMap::from([(THINKING.to_owned(), effort.into())])),
        extra: Map::new(),
    }
}

pub fn agent(models: &[ModelInfo]) -> AgentInfo {
    AgentInfo {
        provider: PROVIDER.into(),
        display_name: "Kedge".into(),
        description: "Works on this computer with a shell and the files.".into(),
        models: models.iter().map(show).collect(),
        protected_resources: None,
        customizations: None,
        capabilities: None,
    }
}

fn show(info: &ModelInfo) -> SessionModelInfo {
    let thinking = || ConfigPropertySchema {
        r#type: "string".into(),
        title: "Thinking".into(),
        description: Some("How hard the model thinks before it answers.".into()),
        default: None,
        r#enum: Some(info.efforts.iter().cloned().map(Value::from).collect()),
        enum_labels: None,
        enum_descriptions: None,
        read_only: None,
        items: None,
        min_items: None,
        max_items: None,
        properties: None,
        required: None,
        additional_properties: None,
    };
    let schema = || ConfigSchema {
        r#type: "object".into(),
        properties: HashMap::from([(THINKING.to_owned(), thinking())]),
        required: None,
    };
    let count = |tokens: u64| i64::try_from(tokens).ok();
    SessionModelInfo {
        id: info.id.clone(),
        provider: PROVIDER.into(),
        name: info.name.clone(),
        max_context_window: count(info.max_input_tokens.saturating_add(info.max_output_tokens)),
        max_output_tokens: count(info.max_output_tokens),
        max_prompt_tokens: count(info.max_input_tokens),
        supports_vision: Some(info.accepts_images),
        policy_state: None,
        config_schema: (!info.efforts.is_empty()).then(schema),
        meta: None,
        vendor: Some(info.vendor.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_has_to_exist() {
        let info = ModelInfo {
            id: "m".into(),
            name: "M".into(),
            vendor: "v".into(),
            max_input_tokens: 10,
            max_output_tokens: 2,
            efforts: vec!["low".into(), "high".into()],
            accepts_images: true,
        };
        let known = [info.clone()];

        let choice = choose(&selection("m", Some("high")), &known).unwrap();
        assert_eq!(choice, ModelChoice::new(&info, Some("high".into())));
        let choice = choose(&selection("m", None), &known).unwrap();
        assert_eq!(choice.effort, None);
        assert!(choose(&selection("m", Some("max")), &known).is_err());
        assert!(choose(&selection("other", None), &known).is_err());
    }
}
