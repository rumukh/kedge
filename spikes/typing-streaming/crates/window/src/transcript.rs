//! The session transcript: a long virtual list that follows its end while a reply streams in.

use std::collections::HashMap;

use gpui_kit::{
    component::{
        diff::{Diff, DiffFile, DiffState},
        message_scroller::{MessageScroller, MessageScrollerState},
        text::{TextView, TextViewState},
    },
    prelude::*,
    *,
};

use crate::content::{Piece, Row};

/// Rows whose parsed content is kept although they are out of view.
const KEPT_ROWS: usize = 128;
const DIFF_LINE_HEIGHT: f32 = 21.;
/// Longer diffs scroll inside their row, as is usual in a transcript.
const DIFF_LINES_SHOWN: usize = 24;

pub struct Transcript {
    rows: Vec<Row>,
    scroller: Entity<MessageScrollerState>,
    views: HashMap<usize, RowView>,
    /// The row that is still growing.
    streaming: Option<usize>,
    tokens: u64,
    renders: u64,
}

struct RowView {
    content: RowContent,
    used_in: u64,
    /// Redraws the transcript when the row's own state changes. It is needed because the
    /// transcript is a cached view.
    _redraw: Subscription,
}

enum RowContent {
    Text(Entity<TextViewState>),
    Diff(Entity<DiffState>, Pixels),
}

impl Transcript {
    pub fn new(rows: Vec<Row>, cx: &mut Context<Self>) -> Self {
        let scroller = cx
            .new(|cx| MessageScrollerState::new(rows.len(), cx).with_uniform_item_height(px(220.)));
        cx.observe(&scroller, |_, _, cx| cx.notify()).detach();
        Self {
            rows,
            scroller,
            views: HashMap::new(),
            streaming: None,
            tokens: 0,
            renders: 0,
        }
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Tokens received so far.
    pub fn tokens(&self) -> u64 {
        self.tokens
    }

    /// Adds a batch of streamed content.
    pub fn receive(&mut self, tokens: u64, pieces: Vec<Piece>, cx: &mut Context<Self>) {
        self.tokens += tokens;
        for piece in pieces {
            match piece {
                Piece::Text(text) => self.append_text(&text, cx),
                Piece::EndOfMessage => self.streaming = None,
                Piece::Diff(patch) => self.push_row(Row::Diff(patch.into()), cx),
            }
        }
        cx.notify();
    }

    fn append_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let ix = match self.streaming {
            Some(ix) => ix,
            None => {
                self.push_row(Row::Markdown(SharedString::default()), cx);
                let ix = self.rows.len() - 1;
                self.streaming = Some(ix);
                ix
            }
        };
        self.prepare_row(ix, cx);
        if let Some(RowView {
            content: RowContent::Text(state),
            ..
        }) = self.views.get(&ix)
        {
            state.update(cx, |state, cx| state.push_str(text, cx));
        }
        if let Row::Markdown(whole) = &mut self.rows[ix] {
            *whole = format!("{whole}{text}").into();
        }
    }

    fn push_row(&mut self, row: Row, cx: &mut Context<Self>) {
        self.rows.push(row);
        self.scroller.update(cx, |scroller, cx| {
            scroller.append(1, cx);
        });
    }

    fn prepare_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        let used_in = self.renders;
        if let Some(view) = self.views.get_mut(&ix) {
            view.used_in = used_in;
            return;
        }
        let (content, redraw) = match &self.rows[ix] {
            Row::Markdown(text) => {
                let state = cx.new(|cx| TextViewState::markdown(text, cx));
                let redraw = cx.observe(&state, |_, _, cx| cx.notify());
                (RowContent::Text(state), redraw)
            }
            Row::Diff(patch) => {
                let lines = patch.lines().count().min(DIFF_LINES_SHOWN);
                let files = DiffFile::parse(patch).unwrap_or_default();
                let state = cx.new(|cx| DiffState::new(files, cx));
                let redraw = cx.observe(&state, |_, _, cx| cx.notify());
                let height = px(48. + lines as f32 * DIFF_LINE_HEIGHT);
                (RowContent::Diff(state, height), redraw)
            }
        };
        self.views.insert(
            ix,
            RowView {
                content,
                used_in,
                _redraw: redraw,
            },
        );
    }

    fn render_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        self.prepare_row(ix, cx);
        match &self.views[&ix].content {
            RowContent::Text(state) => TextView::new(state).into_any_element(),
            RowContent::Diff(state, height) => div()
                .w_full()
                .h(*height)
                .child(Diff::new(state))
                .into_any_element(),
        }
    }

    fn forget_unused_rows(&mut self) {
        if self.views.len() > KEPT_ROWS {
            let (streaming, oldest) = (self.streaming, self.renders.saturating_sub(2));
            self.views
                .retain(|ix, view| Some(*ix) == streaming || view.used_in >= oldest);
        }
    }
}

impl Render for Transcript {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.forget_unused_rows();
        let transcript = cx.entity();
        MessageScroller::new("transcript", self.scroller.clone(), move |ix, _, cx| {
            transcript.update(cx, |transcript, cx| transcript.render_row(ix, cx))
        })
        .size_full()
    }
}
