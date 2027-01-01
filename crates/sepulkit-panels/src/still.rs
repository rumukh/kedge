//! A panel that only stands there, for a picture of it.

use std::{collections::BTreeMap, future::pending, sync::Arc};

use ahp_types::common::Uri;
use futures_util::future::BoxFuture;
use gpui_kit::{component::ActiveTheme as _, prelude::*, *};
use sepulkit_link::{client::Failure, extensions::parts::Part};
use sepulkit_transcript::parts::Sheet;
use serde_json::Value;

use crate::{
    door::{Door, Host},
    panel::Panel,
    reader::Shown,
};

pub struct Still(Entity<Panel>);

impl Still {
    pub fn new(part: Part, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let door = Door::new(Nobody);
        let panel = cx.new(|cx| Panel::new(Uri::default(), "", BTreeMap::new(), door, cx));
        let shown = Shown {
            sheet: Some(Arc::new(Sheet::live(part, None))),
            ..Shown::default()
        };
        panel.update(cx, |panel, cx| {
            panel.show(Arc::new(shown), true, window, cx);
        });
        Self(panel)
    }

    /// How high it would have to be to show everything. That's known once it has been drawn.
    pub fn height(&self, cx: &App) -> Pixels {
        self.0.read(cx).height(cx)
    }
}

impl Render for Still {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(cx.theme().background)
            .child(self.0.clone())
    }
}

/// A host that never answers.
struct Nobody;

impl Host for Nobody {
    fn request(&self, _: &'static str, _: Value) -> BoxFuture<'static, Result<Value, Failure>> {
        Box::pin(pending())
    }

    fn request_now(&self, _: &'static str, _: Value) -> BoxFuture<'static, Result<Value, Failure>> {
        Box::pin(pending())
    }

    fn subscribe(&self, _: Uri) -> BoxFuture<'static, Result<(), Failure>> {
        Box::pin(pending())
    }

    fn unsubscribe(&self, _: &str) {}
}
