//! `sepulkit ask`: one question to a model, with files but without a session.

use ahp_types::{errors::json_rpc_error_codes::METHOD_NOT_FOUND, state::MessageKind};
use sepulkit_link::{
    ask::{ASK, Answered, Ask, AskedBy},
    client::Failure,
    extension::{self, HOST, UsageExtra},
};
use serde_json::{from_value, json};

use crate::{
    attach,
    link::{Link, Result},
    once::{line, print_json, read_prompt},
    screen::{Silent, note},
    work::{self, is_agent, own_call, own_session, own_work},
};

/// `model` is like the one of `sepulkit new`, and `files` are like in [`attach::read`].
pub async fn run(
    on: Option<&str>,
    model: Option<&str>,
    files: &[String],
    question: &[String],
    json: bool,
) -> Result<()> {
    let attachments = attach::read(files).await?;
    let question = read_prompt(question).await?;
    let mut link = Link::connect(on).await?;
    let kind = match is_agent() {
        true => MessageKind::Agent,
        false => MessageKind::User,
    };
    let mut message = json!({ "text": question, "origin": { "kind": kind } });
    if !attachments.is_empty() {
        message["attachments"] = json!(attachments);
    }
    if let Some(model) = model {
        work::wait_for_models(&mut link, &mut Silent).await?;
        message["model"] = json!(work::read_model(&mut link, model).await?);
    }
    // Another device doesn't know any session from here.
    let from = own_session()
        .filter(|_| on.is_none())
        .map(|session| AskedBy {
            session,
            call: own_call(),
            work: own_work(),
        });
    let ask = Ask {
        channel: HOST.into(),
        message: from_value(message).map_err(|error| error.to_string())?,
        from,
    };
    // Each time costs something, so it's never sent again by itself.
    let answer = link.try_now::<Answered>(ASK, ask).await?;
    let answer = answer.map_err(|failure| match failure {
        Failure::Away | Failure::Lost => {
            "The connection to the host was lost, so there's no answer.".to_owned()
        }
        failure if failure.code() == Some(METHOD_NOT_FOUND) => link.too_old(),
        failure => failure.to_string(),
    })?;
    show(&answer, json);
    Ok(())
}

/// Only the answer is on the standard output.
fn show(answer: &Answered, json: bool) {
    let usage = answer.usage.as_ref();
    let extra = usage.and_then(|usage| extension::from_meta::<UsageExtra>(usage.meta.as_ref()));
    let cost = extra.map(|extra| extra.cost);
    if json {
        let mut shown = json!(answer);
        shown["cost"] = json!(cost.as_ref().map(|cost| {
            let mut shown = json!({ "amount": cost.nanos as f64 / 1e9, "unit": cost.unit });
            if cost.in_dollars > 0 {
                shown["dollars"] = json!(cost.in_dollars as f64 / 1e11);
            }
            shown
        }));
        return print_json(&shown);
    }
    line(&answer.text);
    let cost = cost.map(|cost| format!(", {}", cost.words()));
    note(&format!(
        "{}{}",
        answer.model_name,
        cost.unwrap_or_default()
    ));
}
