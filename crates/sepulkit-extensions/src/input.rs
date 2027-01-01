//! What an agent sends to a tool of an extension.
//!
//! Models make mistakes with arguments, so each of them gets its own sentence, and all come at once.

use sepulkit_extension_messages::{Parameter, ParameterType};
use serde_json::{Map, Number, Value};

/// Checks arguments against the parameters of a tool. Returns what the tool gets.
pub fn check(parameters: &[Parameter], arguments: &Value) -> Result<Value, String> {
    let mut problems = Vec::new();
    let checked = object(parameters, arguments, "", &mut problems);
    match problems.is_empty() {
        true => Ok(checked),
        false => Err(problems.join("\n")),
    }
}

fn object(
    parameters: &[Parameter],
    value: &Value,
    path: &str,
    problems: &mut Vec<String>,
) -> Value {
    let Value::Object(fields) = value else {
        let what = match path {
            "" => "The arguments have".to_owned(),
            path => format!("`{path}` has"),
        };
        problems.push(format!("{what} to be a JSON object, not {}.", short(value)));
        return Value::Null;
    };
    let inside = |name: &str| match path {
        "" => name.to_owned(),
        path => format!("{path}.{name}"),
    };
    let mut checked = Map::new();
    for parameter in parameters {
        let name = &parameter.name;
        match fields.get(name) {
            // Many models write this for something they leave out.
            None | Some(Value::Null) if parameter.optional => {}
            None => problems.push(format!("`{}` is missing.", inside(name))),
            Some(value) => {
                let value = one(parameter, value, &inside(name), problems);
                checked.insert(name.clone(), value);
            }
        }
    }
    for name in fields.keys() {
        if !parameters.iter().any(|parameter| parameter.name == *name) {
            let known: Vec<_> = parameters.iter().map(|it| it.name.as_str()).collect();
            problems.push(match known.is_empty() {
                true => format!("There's no `{}`. It takes nothing.", inside(name)),
                false => format!(
                    "There's no `{}`. There is: {}.",
                    inside(name),
                    known.join(", ")
                ),
            });
        }
    }
    Value::Object(checked)
}

fn one(parameter: &Parameter, value: &Value, path: &str, problems: &mut Vec<String>) -> Value {
    let mut wrong = |what: &str| {
        problems.push(format!("`{path}` has to be {what}, not {}.", short(value)));
        Value::Null
    };
    match parameter.r#type {
        ParameterType::String => match value.as_str() {
            None => wrong("a string"),
            Some(text) if !parameter.r#enum.is_empty() => {
                match parameter.r#enum.iter().any(|choice| choice == text) {
                    true => value.clone(),
                    false => wrong(&format!("one of: {}", parameter.r#enum.join(", "))),
                }
            }
            Some(_) => value.clone(),
        },
        ParameterType::Boolean => match value.is_boolean() {
            true => value.clone(),
            false => wrong("true or false"),
        },
        ParameterType::Number | ParameterType::Integer => {
            let is_whole = parameter.r#type == ParameterType::Integer;
            let what = if is_whole {
                "a whole number"
            } else {
                "a number"
            };
            let Some(number) = value.as_f64() else {
                return wrong(what);
            };
            if is_whole && number.fract() != 0.0 {
                return wrong(what);
            }
            match (parameter.minimum, parameter.maximum) {
                (Some(least), _) if number < least => wrong(&format!("at least {least}")),
                (_, Some(most)) if number > most => wrong(&format!("at most {most}")),
                // Some models write whole numbers as `10.0`.
                _ if is_whole && value.is_f64() => Value::Number(Number::from(number as i64)),
                _ => value.clone(),
            }
        }
        ParameterType::Array => {
            let (Some(values), Some(items)) = (value.as_array(), &parameter.items) else {
                return wrong("an array");
            };
            let values = values.iter().enumerate();
            values
                .map(|(index, value)| one(items, value, &format!("{path}[{index}]"), problems))
                .collect()
        }
        ParameterType::Object if parameter.properties.is_empty() => match value {
            Value::Object(_) => value.clone(),
            // All of this is JSON in a text already, so some models do that here, too.
            Value::String(text) => match serde_json::from_str(text) {
                Ok(Value::Object(fields)) => Value::Object(fields),
                _ => wrong("a JSON object"),
            },
            _ => wrong("a JSON object"),
        },
        ParameterType::Object => object(&parameter.properties, value, path, problems),
    }
}

fn short(value: &Value) -> String {
    let text = value.to_string();
    match text.char_indices().nth(60) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text,
    }
}

/// The parameters in the way that TypeScript writes them, without their descriptions.
pub fn signature(parameters: &[Parameter]) -> String {
    let parameters = parameters.iter().map(|parameter| {
        let mark = if parameter.optional { "?" } else { "" };
        format!("{}{mark}: {}", parameter.name, type_of(parameter))
    });
    parameters.collect::<Vec<_>>().join(", ")
}

fn type_of(parameter: &Parameter) -> String {
    match parameter.r#type {
        ParameterType::String if !parameter.r#enum.is_empty() => {
            let choices = parameter
                .r#enum
                .iter()
                .map(|choice| format!("\"{choice}\""));
            choices.collect::<Vec<_>>().join(" | ")
        }
        ParameterType::String => "string".into(),
        ParameterType::Number => "number".into(),
        ParameterType::Integer => "integer".into(),
        ParameterType::Boolean => "boolean".into(),
        ParameterType::Array => match &parameter.items {
            Some(items) if !items.r#enum.is_empty() => format!("({})[]", type_of(items)),
            Some(items) => format!("{}[]", type_of(items)),
            None => "unknown[]".into(),
        },
        ParameterType::Object if parameter.properties.is_empty() => "object".into(),
        ParameterType::Object => format!("{{ {} }}", signature(&parameter.properties)),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn parameters() -> Vec<Parameter> {
        serde_json::from_value(json!([
            { "name": "title", "type": "string" },
            { "name": "how", "type": "string", "enum": ["all", "failed"], "optional": true },
            { "name": "count", "type": "integer", "minimum": 1, "maximum": 9, "optional": true },
            { "name": "tags", "type": "array", "optional": true, "items": {
                "type": "object", "properties": [{ "name": "name", "type": "string" }] } },
        ]))
        .unwrap()
    }

    #[test]
    fn small_differences_between_models_do_not_matter() {
        let arguments =
            json!({ "title": "a", "how": null, "count": 3.0, "tags": [{ "name": "b" }] });
        let expected = json!({ "title": "a", "count": 3, "tags": [{ "name": "b" }] });
        assert_eq!(check(&parameters(), &arguments).unwrap(), expected);
        assert_eq!(check(&[], &json!({})).unwrap(), json!({}));
    }

    #[test]
    fn every_mistake_is_named() {
        let arguments = json!({
            "titel": "a", "how": "some", "count": 1.5, "tags": [{ "name": 1 }, "b"],
        });
        let problems = check(&parameters(), &arguments).unwrap_err();
        assert_eq!(
            problems,
            "`title` is missing.\n\
             `how` has to be one of: all, failed, not \"some\".\n\
             `count` has to be a whole number, not 1.5.\n\
             `tags[0].name` has to be a string, not 1.\n\
             `tags[1]` has to be a JSON object, not \"b\".\n\
             There's no `titel`. There is: title, how, count, tags."
        );
        let count = |count: Value| check(&parameters(), &json!({ "title": "", "count": count }));
        assert!(count(json!(0)).unwrap_err().contains("at least 1, not 0"));
        assert!(count(json!("3")).unwrap_err().contains("a whole number"));
        let problem = check(&[], &json!({ "a": 1 })).unwrap_err();
        assert_eq!(problem, "There's no `a`. It takes nothing.");
    }

    #[test]
    fn an_object_can_have_anything_in_it() {
        let free: Vec<Parameter> =
            serde_json::from_value(json!([{ "name": "with", "type": "object" }])).unwrap();
        assert_eq!(signature(&free), "with: object");
        let fields = json!({ "a": [1, { "b": null }] });
        let right = json!({ "with": fields });
        assert_eq!(check(&free, &right).unwrap(), right);
        let in_a_text = json!({ "with": fields.to_string() });
        assert_eq!(check(&free, &in_a_text).unwrap(), right);
        for wrong in [json!("a"), json!("[1]"), json!([1]), json!(null)] {
            let problem = check(&free, &json!({ "with": wrong })).unwrap_err();
            assert!(problem.starts_with("`with` has to be a JSON object, not"));
        }
    }

    #[test]
    fn a_signature_says_it_all_in_one_line() {
        assert_eq!(
            signature(&parameters()),
            "title: string, how?: \"all\" | \"failed\", count?: integer, tags?: { name: string }[]"
        );
    }
}
