//! The models: what clients see of them, and what a client has chosen.

use std::collections::HashMap;

use ahp_types::state::{
    AgentInfo, ConfigPropertySchema, ConfigSchema, ModelSelection, SessionModelInfo,
};
use sepulkit_core::{
    agent::ModelChoice,
    message::Cost,
    model::{ModelInfo, PriceStep, TokenPrices},
};
use sepulkit_link::extension::{
    self, CONTEXT_TIER, DEFAULT_CONTEXT, LONG_CONTEXT, ModelExtra, ModelPrices, THINKING_LEVEL,
    select_model, with_context,
};
use serde_json::Value;

use crate::rpc::Fault;

/// The only agent there is.
pub const PROVIDER: &str = "sepulkit";

/// `long_context` counts if the client doesn't say anything about it.
pub fn choose(
    selection: &ModelSelection,
    known: &[ModelInfo],
    long_context: Option<bool>,
) -> Result<ModelChoice, Fault> {
    let info = known.iter().find(|info| info.id == selection.id);
    let info = info.ok_or_else(|| {
        let message = format!("There's no model called \"{}\".", selection.id);
        Fault::invalid(message)
    })?;
    let config = selection.config.as_ref();
    let setting = |name: &str| config?.get(name).filter(|value| !value.is_null());
    let effort = match setting(THINKING_LEVEL) {
        None => None,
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
    let long_context = match setting(CONTEXT_TIER) {
        None => long_context,
        Some(tier) if tier == DEFAULT_CONTEXT => Some(false),
        Some(tier) if tier == LONG_CONTEXT => Some(true),
        Some(other) => {
            return Err(Fault::invalid(format!(
                "There's no context {other}, only \"{DEFAULT_CONTEXT}\" and \"{LONG_CONTEXT}\"."
            )));
        }
    };
    Ok(ModelChoice::new(info, effort, long_context))
}

pub fn selection(choice: &ModelChoice) -> ModelSelection {
    let selection = select_model(&choice.model, choice.effort.as_deref());
    match choice.has_long_context() {
        true => with_context(selection, tier(choice.long_context)),
        false => selection,
    }
}

fn tier(long_context: Option<bool>) -> &'static str {
    match long_context {
        Some(true) => LONG_CONTEXT,
        _ => DEFAULT_CONTEXT,
    }
}

/// `long_context` is what new sessions get.
pub fn agent<'a>(
    models: impl Iterator<Item = &'a ModelInfo>,
    long_context: Option<bool>,
) -> AgentInfo {
    AgentInfo {
        provider: PROVIDER.into(),
        display_name: "Sepulkit".into(),
        description: "Works on this computer with a shell and the files.".into(),
        models: models.map(|info| show(info, long_context)).collect(),
        protected_resources: None,
        customizations: None,
        capabilities: None,
    }
}

pub fn show(info: &ModelInfo, long_context: Option<bool>) -> SessionModelInfo {
    let mut settings = HashMap::new();
    if !info.efforts.is_empty() {
        let about = "How hard the model thinks before it answers.";
        let levels = info.efforts.iter().map(String::as_str);
        settings.insert(
            THINKING_LEVEL.to_owned(),
            setting("Thinking", about, levels),
        );
    }
    if let Some(context) = context_setting(info) {
        let default = Some(tier(long_context).into());
        let context = ConfigPropertySchema { default, ..context };
        settings.insert(CONTEXT_TIER.to_owned(), context);
    }
    let count = |tokens: u64| i64::try_from(tokens).ok();
    let extra = ModelExtra {
        supports_audio: info.accepts_audio,
        prices: info.token_prices.and_then(in_dollars),
    };
    SessionModelInfo {
        id: info.id.clone(),
        provider: PROVIDER.into(),
        name: info.name.clone(),
        max_context_window: count(info.max_input_tokens.saturating_add(info.max_output_tokens)),
        max_output_tokens: count(info.max_output_tokens),
        max_prompt_tokens: count(info.max_input_tokens),
        supports_vision: Some(info.accepts_images),
        policy_state: None,
        config_schema: (!settings.is_empty()).then(|| ConfigSchema {
            r#type: "object".into(),
            properties: settings,
            required: None,
        }),
        meta: (extra != ModelExtra::default())
            .then(|| extension::to_meta(&extra))
            .flatten(),
        vendor: Some(info.vendor.clone()),
    }
}

/// For a million of them.
fn in_dollars(prices: TokenPrices) -> Option<ModelPrices> {
    // A dollar counts as a hundred credits.
    let of_a_million = |cost: Cost| {
        let is_known = cost.in_dollars == cost.nanos;
        is_known.then_some(cost.in_dollars as f64 / 1e5)
    };
    Some(ModelPrices {
        input: of_a_million(prices.input)?,
        output: of_a_million(prices.output)?,
    })
}

/// `None` if there's nothing to choose, because long requests don't cost more.
fn context_setting(info: &ModelInfo) -> Option<ConfigPropertySchema> {
    let step = info.price_step?;
    let choice = |is_long| ModelChoice::new(info, None, Some(is_long));
    let (normal, long) = (choice(false), choice(true));
    if !long.has_long_context() {
        return None;
    }
    let about = "How long a conversation may get before old outputs are cleared.";
    let descriptions = vec![
        format!(
            "Up to {} tokens, all at the normal price.",
            thousands(normal.context_limit())
        ),
        format!(
            "Up to {} tokens. {}",
            thousands(long.context_limit()),
            price_of(&step)
        ),
    ];
    Some(ConfigPropertySchema {
        enum_labels: Some(vec!["Normal".into(), "Long".into()]),
        enum_descriptions: Some(descriptions),
        ..setting("Context", about, [DEFAULT_CONTEXT, LONG_CONTEXT])
    })
}

fn price_of(step: &PriceStep) -> String {
    let times = |factor: f64| (factor * 100.0).round() / 100.0;
    let (above, input, output) = (
        thousands(step.tokens),
        times(step.input),
        times(step.output),
    );
    match input == output {
        true => format!("Above {above}, every token costs {input} times as much."),
        false => format!(
            "Above {above}, input costs {input} times as much and output {output} times as much."
        ),
    }
}

/// Rounded, because nobody needs to know it exactly.
fn thousands(tokens: u64) -> String {
    match (tokens + 500) / 1_000 {
        small @ 0..1_000 => format!("{small},000"),
        large => format!("{},{:03},000", large / 1_000, large % 1_000),
    }
}

fn setting<'a>(
    title: &str,
    about: &str,
    values: impl IntoIterator<Item = &'a str>,
) -> ConfigPropertySchema {
    ConfigPropertySchema {
        r#type: "string".into(),
        title: title.into(),
        description: Some(about.into()),
        default: None,
        r#enum: Some(values.into_iter().map(Value::from).collect()),
        enum_labels: None,
        enum_descriptions: None,
        read_only: None,
        items: None,
        min_items: None,
        max_items: None,
        properties: None,
        required: None,
        additional_properties: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> ModelInfo {
        ModelInfo {
            id: "m".into(),
            name: "M".into(),
            vendor: "v".into(),
            max_input_tokens: 872_000,
            max_output_tokens: 128_000,
            max_request_bytes: None,
            efforts: vec!["low".into(), "high".into()],
            accepts_images: true,
            accepts_audio: false,
            price_step: Some(PriceStep {
                tokens: 272_000,
                input: 2.0,
                output: 1.5,
            }),
            cache_minutes: None,
            cache_minutes_from_start: None,
            cache_renews: false,
            short_cache_minutes: None,
            new_effort_price: None,
            cache_prices: None,
            token_prices: None,
        }
    }

    #[test]
    fn a_choice_has_to_exist() {
        let info = info();
        let known = [info.clone()];
        let choose = |selection: ModelSelection| choose(&selection, &known, None);

        let choice = choose(select_model("m", Some("high"))).unwrap();
        assert_eq!(choice, ModelChoice::new(&info, Some("high".into()), None));
        let choice = choose(select_model("m", None)).unwrap();
        assert_eq!(choice.effort, None);
        assert!(choose(select_model("m", Some("max"))).is_err());
        assert!(choose(select_model("other", None)).is_err());
        assert!(choose(with_context(select_model("m", None), "endless")).is_err());
    }

    #[test]
    fn clients_hear_which_models_can_hear() {
        for hears in [true, false] {
            let info = ModelInfo {
                accepts_audio: hears,
                ..info()
            };
            let extra: Option<ModelExtra> = extension::from_meta(show(&info, None).meta.as_ref());
            assert_eq!(extra.unwrap_or_default().supports_audio, hears);
        }
    }

    #[test]
    fn clients_hear_what_a_million_tokens_cost() {
        let free = Cost::dollars(0.0);
        for (input, output, expected) in [
            (
                Cost::dollars(0.000_003),
                Cost::dollars(0.000_015),
                Some((3.0, 15.0)),
            ),
            (Cost::dollars(0.000_000_075), free, Some((0.075, 0.0))),
            (free, free, Some((0.0, 0.0))),
            // That would look as if it cost nothing.
            (Cost::credits(300_000), Cost::credits(1_500_000), None),
        ] {
            let info = ModelInfo {
                token_prices: Some(TokenPrices { input, output }),
                ..info()
            };
            let prices = ModelExtra::of(&show(&info, None)).prices;
            assert_eq!(prices.map(|it| (it.input, it.output)), expected);
        }
        assert_eq!(ModelExtra::of(&show(&info(), None)).prices, None);
    }

    #[test]
    fn whoever_says_nothing_about_the_context_changes_nothing() {
        let known = [info()];
        for before in [None, Some(false), Some(true)] {
            let choose = |selection| choose(&selection, &known, before).unwrap().long_context;
            assert_eq!(choose(select_model("m", Some("low"))), before);
            for (tier, is_long) in [(DEFAULT_CONTEXT, false), (LONG_CONTEXT, true)] {
                let selection = with_context(select_model("m", None), tier);
                assert_eq!(choose(selection), Some(is_long));
            }
        }
    }

    #[test]
    fn only_models_that_cost_more_have_a_choice() {
        let context = |info: &ModelInfo, long_context| {
            let shown = show(info, long_context).config_schema.unwrap();
            shown.properties.get(CONTEXT_TIER).cloned()
        };
        let context_of = |info: &ModelInfo| {
            let choice = ModelChoice::new(info, None, Some(true));
            sepulkit_link::extension::context_of(&selection(&choice)).map(str::to_owned)
        };
        let gpt = info();
        let shown = context(&gpt, Some(true)).unwrap();
        assert_eq!(shown.default, Some(LONG_CONTEXT.into()));
        assert_eq!(
            shown.enum_descriptions.unwrap(),
            [
                "Up to 245,000 tokens, all at the normal price.",
                "Up to 698,000 tokens. Above 272,000, input costs 2 times as much and output 1.5 \
                 times as much."
            ]
        );
        assert_eq!(context_of(&gpt), Some(LONG_CONTEXT.into()));

        let claude = ModelInfo {
            price_step: None,
            ..info()
        };
        assert_eq!(context(&claude, None), None);
        assert_eq!(context_of(&claude), None);
        // The normal price is enough for all that it takes.
        let small = ModelInfo {
            max_input_tokens: 290_000,
            ..info()
        };
        assert_eq!(context(&small, None), None);
        assert_eq!(context_of(&small), None);
    }

    #[test]
    fn numbers_are_easy_to_read() {
        assert_eq!(thousands(244_800), "245,000");
        assert_eq!(thousands(1_048_000), "1,048,000");
        let step = PriceStep {
            tokens: 100_000,
            input: 5.0,
            output: 5.0,
        };
        let expected = "Above 100,000, every token costs 5 times as much.";
        assert_eq!(price_of(&step), expected);
    }
}
