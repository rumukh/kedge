//! Keys for models of other companies, from the field where the user enters one up to the company itself.

use std::{ffi::OsStr, time::Duration};

use gpui_kit::{
    App, ElementId,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use sepulkit_desktop::{host, view::pane::Pane};
use sepulkit_tests::script::{COMPANIES, say};

use crate::{
    companies::{Companies, KEY, NEXT_KEY, OTHERS, assert_has_no_key, assert_no_file_has_a_key},
    driver::{Driver, Part, Test, play as play_with},
    rig::Rig,
    tests::{send, start, tell_the_rig, until_told},
};

pub const ALL: &[Test] = &[
    ("a_key_only_goes_to_its_company", || {
        let companies = Companies::new(&[KEY, NEXT_KEY]);
        let rig = Rig::new();
        // Their logs get everything that anybody can ask for.
        let (log, all) = ("SEPULKIT_LOG", "trace");
        rig.start_host_with(&[(COMPANIES, companies.address.as_str()), (log, all)]);
        let part = Part::start_with(&rig, "keys/enter", &[(log, OsStr::new(all))]);
        rig.wait_for_file("used");
        companies.refuse(KEY);
        rig.tell("refused");
        part.finish();

        let asked = companies.asked();
        let mut keys: Vec<_> = asked.iter().filter_map(|it| it.key.as_deref()).collect();
        keys.dedup();
        assert_eq!(keys, [WRONG_KEY, KEY, NEXT_KEY]);
        // That's where everything is that the host, the window and the tests have written.
        assert_no_file_has_a_key(rig.marks());
    }),
    ("a_search_finds_models_that_are_not_in_the_list", || {
        let companies = Companies::new(&[ROUTER_KEY]);
        let rig = Rig::new();
        rig.start_host_with(&[(COMPANIES, companies.address.as_str())]);
        Part::start(&rig, "keys/find").finish();
        let last = companies.asked().pop().unwrap();
        assert!(last.rest.contains("qwen/qwen4-max"), "{}", last.rest);
    }),
];

pub fn play(part: &str) {
    match part {
        "keys/enter" => play_with(enter),
        "keys/find" => play_with(find),
        _ => panic!("nobody knows the part {part}"),
    }
}

const WRONG_KEY: &str = "sk-ant-api03-wrong";
const ROUTER_KEY: &str = "sk-or-v1-madeup";

/// Waits until the page with the key says something that starts like this.
async fn until_news(app: &mut Driver, start: &str) {
    app.until_drawn(|window, _| {
        let news = window.try_find("news");
        let news = news.and_then(|it| it.label().map(str::to_owned));
        let is_it = news.as_ref().is_some_and(|it| it.starts_with(start));
        is_it
            .then_some(())
            .ok_or_else(|| format!("{news:?} isn't {start:?}"))
    })
    .await;
}

async fn until_field(app: &mut Driver, label: &str) {
    app.until_drawn(|window, _| {
        let field = window.try_find_by_label(label);
        let has_keys = field.and_then(|field| field.focused());
        (has_keys == Some(true))
            .then_some(())
            .ok_or_else(|| format!("{label:?}: {has_keys:?}"))
    })
    .await;
}

/// What's on the button below the prompt.
fn model(pane: &Pane, cx: &App) -> String {
    let choice = pane.model(cx);
    choice.map_or_else(String::new, |it| host::describe(&it, pane.host(cx)))
}

async fn choose(app: &mut Driver, search: &str, name: &str) {
    app.press("ctrl-m");
    app.until_there(("choice", 0_usize)).await;
    app.write(search);
    app.until_drawn(|window, _| {
        let found = window.elements().into_iter();
        let is_row =
            |id: &ElementId| matches!(id, ElementId::NamedInteger(name, _) if name == "choice");
        let found = found.filter(|it| it.path().last().is_some_and(is_row));
        match found.count() {
            1 => Ok(()),
            count => Err(format!("{count} models")),
        }
    })
    .await;
    app.picture(&format!("keys-found-{search}").replace(['/', ' '], "-"));
    app.press("enter");
    app.until_pane(name, |pane, cx| model(pane, cx) == name)
        .await;
}

async fn enter(app: &mut Driver) {
    start(app).await;
    send(app, "Hi", &[say("hi from Copilot")]).await;
    app.until_turns(1).await;
    app.press("ctrl-,");
    app.until_there("add-source").await;
    app.click("add-source");
    app.until_there("choose-anthropic").await;
    app.wait(Duration::from_millis(500)).await;
    app.picture("keys-1-which");
    app.click("choose-anthropic");
    let field = "Your key for Anthropic";
    until_field(app, field).await;
    app.write(WRONG_KEY);
    app.picture("keys-2-entered");
    app.press("enter");
    until_news(app, "Anthropic doesn't accept").await;
    until_field(app, field).await;
    app.picture("keys-3-wrong");

    app.write(KEY);
    let shown = app.window(|window, cx| {
        window.render_frame(cx);
        format!("{:?}", window.elements())
    });
    assert!(shown.contains(field), "{shown}");
    assert_has_no_key("the window", &shown);
    app.press("enter");
    until_news(app, "It works: Claude Haiku 5.5 has called a tool").await;
    app.picture("keys-4-works");
    app.click("done");
    app.until_there("remove-anthropic").await;
    app.until_gone("done").await;
    app.picture("keys-5-settings");
    app.press("escape");
    app.until_dialog(false).await;

    choose(app, "anthropic/claude-opus", "Claude Opus 5.6 · Anthropic").await;
    send(app, "Hello", &[say("hi from Anthropic")]).await;
    app.until_turns(2).await;
    app.picture("keys-6-used");
    tell_the_rig("used");
    until_told(app, "refused").await;
    send(app, "Again", &[say("nobody hears this")]).await;
    // It's above the prompt, and not only in the conversation.
    app.until_there(("key", 0_usize)).await;
    app.picture("keys-7-refused");
    app.click(("key", 0_usize));
    until_field(app, field).await;
    app.write(NEXT_KEY);
    app.picture("keys-8-another");
    app.click("save-key");
    until_news(app, "It works").await;
    app.press("enter");
    app.until_dialog(false).await;
    app.until_gone(("key", 0_usize)).await;
    send(app, "Once more", &[say("hi with another key")]).await;
    app.until_chat("the last answer", |chat| {
        let last = chat.turns.last().map(|turn| format!("{turn:?}"));
        last.is_some_and(|last| last.contains("hi with another key"))
    })
    .await;
}

async fn find(app: &mut Driver) {
    app.until_pane("page for the first session", |pane, _| pane.is_new())
        .await;
    app.press("ctrl-,");
    app.until_there("add-source").await;
    app.click("add-source");
    app.until_there("choose-openrouter").await;
    app.wait(Duration::from_millis(500)).await;
    app.click("choose-openrouter");
    until_field(app, "Your key for OpenRouter").await;
    app.write(ROUTER_KEY);
    app.press("enter");
    until_news(app, "It works").await;
    app.click("done");
    app.until_there("remove-openrouter").await;
    app.press("escape");
    app.until_dialog(false).await;
    app.until_it("its models", |frame, cx| {
        let host = frame.hosts().read(cx).here();
        // Only the first one is in the list.
        host.unlisted() == OTHERS + 4
    })
    .await;

    start(app).await;
    let name = "Qwen4 Max · OpenRouter";
    choose(app, "qwen4 max", name).await;
    send(app, "Hi", &[say("hi from Qwen")]).await;
    app.until_turns(1).await;
    // From now on, everybody has it in their list.
    app.until_it("the model in the list", |frame, cx| {
        let host = frame.hosts().read(cx).here();
        host.models.iter().any(|it| it.name == "Qwen4 Max")
    })
    .await;
    app.until_pane(name, |pane, cx| model(pane, cx) == name)
        .await;
}
