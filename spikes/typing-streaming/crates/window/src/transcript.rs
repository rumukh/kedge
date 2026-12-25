//! The session transcript: a long virtual list that follows its end while a reply streams in.

use std::{cell::Cell, collections::HashMap, rc::Rc, str::FromStr};

use anyhow::bail;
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

/// Which finished pictures are reused in the next frame.
///
/// It is one or the other: when a cached view has changed, GPUI redraws everything inside it and
/// ignores the caches of the views it contains.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reuse {
    Nothing,
    /// The whole transcript, as long as nothing in it changes. Typing is cheap, but each streamed
    /// update lays out every visible row again.
    Transcript,
    /// Each row that hasn't changed or moved.
    #[default]
    Rows,
}

impl FromStr for Reuse {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> anyhow::Result<Self> {
        Ok(match text {
            "nothing" => Self::Nothing,
            "transcript" => Self::Transcript,
            "rows" => Self::Rows,
            _ => bail!("expected nothing, transcript or rows, got {text}"),
        })
    }
}

/// Emitted when a row has new content to draw. The row redraws itself; this is for whoever has to
/// get the frame onto the screen.
pub struct ContentChanged;

impl EventEmitter<ContentChanged> for Transcript {}

pub struct Transcript {
    rows: Vec<Row>,
    scroller: Entity<MessageScrollerState>,
    views: HashMap<usize, KeptRow>,
    reuse: Reuse,
    /// The row that is still growing.
    streaming: Option<Growing>,
    /// Longest text of a growing row before the next block starts a new one. 0 never splits.
    split_after: usize,
    tokens: u64,
    renders: u64,
    row_renders: Rc<Cell<u64>>,
}

struct Growing {
    row: usize,
    length: usize,
    /// Inside a fenced code block, where an empty line doesn't end the block.
    in_code: bool,
}

struct KeptRow {
    view: Entity<RowView>,
    used_in: u64,
}

impl Transcript {
    pub fn new(
        rows: Vec<Row>,
        reuse: Reuse,
        split_after: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let scroller = cx
            .new(|cx| MessageScrollerState::new(rows.len(), cx).with_uniform_item_height(px(220.)));
        cx.observe(&scroller, |_, _, cx| cx.notify()).detach();
        cx.observe_window_bounds(window, |this, _, cx| this.width_changed(cx))
            .detach();
        Self {
            rows,
            scroller,
            views: HashMap::new(),
            reuse,
            streaming: None,
            split_after,
            tokens: 0,
            renders: 0,
            row_renders: Rc::default(),
        }
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Tokens received so far.
    pub fn tokens(&self) -> u64 {
        self.tokens
    }

    /// How often a single row was laid out instead of reusing its last picture.
    pub fn row_renders(&self) -> u64 {
        self.row_renders.get()
    }

    /// Call this when the space for the transcript has become wider or narrower.
    pub fn width_changed(&mut self, cx: &mut Context<Self>) {
        for row in self.views.values() {
            row.view.read(cx).height.set(None);
        }
        cx.notify();
    }

    /// Adds a batch of streamed content.
    ///
    /// Doesn't redraw by itself: new text shows once its row has parsed it in the background, and
    /// the row reports that.
    pub fn receive(&mut self, tokens: u64, pieces: Vec<Piece>, cx: &mut Context<Self>) {
        self.tokens += tokens;
        for piece in pieces {
            match piece {
                Piece::Text(text) => self.append(&text, cx),
                Piece::EndOfMessage => self.streaming = None,
                Piece::Diff(patch) => self.push_row(Row::Diff(patch.into()), cx),
            }
        }
    }

    /// Adds text to the growing message. A long message continues in a new row after a finished
    /// block, because a row is laid out as a whole with every update while it grows.
    fn append(&mut self, text: &str, cx: &mut Context<Self>) {
        let mut rest = text;
        while !rest.is_empty() {
            let growing = self.streaming.get_or_insert(Growing {
                row: self.rows.len(),
                length: 0,
                in_code: false,
            });
            let (part, is_full) = growing.take_part(&mut rest, self.split_after);
            let row = growing.row;
            if row == self.rows.len() {
                self.push_row(Row::Markdown(SharedString::default()), cx);
            }
            if let RowContent::Text(state) = &self.row_view(row, cx).read(cx).content {
                let state = state.clone();
                state.update(cx, |state, cx| state.push_str(part, cx));
            }
            if let Row::Markdown(whole) = &mut self.rows[row] {
                *whole = format!("{whole}{part}").into();
            }
            if is_full {
                self.streaming = None;
            }
        }
    }
    fn push_row(&mut self, row: Row, cx: &mut Context<Self>) {
        self.rows.push(row);
        self.scroller.update(cx, |scroller, cx| {
            scroller.append(1, cx);
        });
    }

    fn row_view(&mut self, ix: usize, cx: &mut Context<Self>) -> Entity<RowView> {
        let (row, renders) = (&self.rows[ix], &self.row_renders);
        let kept = self.views.entry(ix).or_insert_with(|| {
            let view = cx.new(|cx| RowView::new(row, renders.clone(), cx));
            cx.observe(&view, |_, _, cx| cx.emit(ContentChanged))
                .detach();
            KeptRow { view, used_in: 0 }
        });
        kept.used_in = self.renders;
        kept.view.clone()
    }

    fn render_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let view = self.row_view(ix, cx);
        match view.read(cx).height.get() {
            Some(height) if self.reuse == Reuse::Rows => {
                let style = StyleRefinement::default().w_full().h(height);
                view.cached(style).into_any_element()
            }
            _ => view.into_any_element(),
        }
    }

    fn forget_unused_rows(&mut self) {
        if self.views.len() > KEPT_ROWS {
            let streaming = self.streaming.as_ref().map(|growing| growing.row);
            let oldest = self.renders.saturating_sub(2);
            self.views
                .retain(|ix, row| Some(*ix) == streaming || row.used_in >= oldest);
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

impl Growing {
    /// Takes the part of `rest` that belongs to this row, and says whether the row ends there.
    fn take_part<'a>(&mut self, rest: &mut &'a str, split_after: usize) -> (&'a str, bool) {
        let mut end = rest.len();
        let mut is_full = false;
        let mut at = 0;
        while let Some(found) = rest[at..].find(['\n', '`']) {
            at += found;
            if rest[at..].starts_with("```") {
                self.in_code = !self.in_code;
                at += 3;
            } else if rest[at..].starts_with("\n\n") {
                at += 2;
                if split_after > 0 && !self.in_code && self.length + at >= split_after {
                    (end, is_full) = (at, true);
                    break;
                }
            } else {
                at += 1;
            }
        }
        let part = &rest[..end];
        *rest = &rest[end..];
        self.length += part.len();
        (part, is_full)
    }
}

/// One row. It is a view of its own so that GPUI can reuse its picture.
struct RowView {
    content: RowContent,
    /// The height from the last layout, until something changes it. GPUI only reuses views whose
    /// size is known in advance.
    height: Rc<Cell<Option<Pixels>>>,
    renders: Rc<Cell<u64>>,
}

enum RowContent {
    Text(Entity<TextViewState>),
    Diff(Entity<DiffState>, Pixels),
}

impl RowView {
    fn new(row: &Row, renders: Rc<Cell<u64>>, cx: &mut Context<Self>) -> Self {
        let content = match row {
            Row::Markdown(text) => {
                let state = cx.new(|cx| TextViewState::markdown(text, cx));
                cx.observe(&state, |this: &mut Self, _, cx| this.changed(cx))
                    .detach();
                RowContent::Text(state)
            }
            Row::Diff(patch) => {
                let lines = patch.lines().count().min(DIFF_LINES_SHOWN);
                let files = DiffFile::parse(patch).unwrap_or_default();
                let state = cx.new(|cx| DiffState::new(files, cx));
                cx.observe(&state, |this, _, cx| this.changed(cx)).detach();
                RowContent::Diff(state, px(48. + lines as f32 * DIFF_LINE_HEIGHT))
            }
        };
        Self {
            content,
            height: Rc::default(),
            renders,
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.height.set(None);
        cx.notify();
    }
}

impl Render for RowView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let height = self.height.clone();
        div()
            .relative()
            .w_full()
            .child(match &self.content {
                RowContent::Text(state) => TextView::new(state).into_any_element(),
                RowContent::Diff(state, height) => div()
                    .w_full()
                    .h(*height)
                    .child(Diff::new(state))
                    .into_any_element(),
            })
            .child(
                canvas(
                    move |bounds, _, _| height.set(Some(bounds.size.height)),
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::Growing;

    fn split(text: &str, split_after: usize) -> Vec<String> {
        let mut rows = vec![String::new()];
        let mut rest = text;
        let mut growing = Growing {
            row: 0,
            length: 0,
            in_code: false,
        };
        while !rest.is_empty() {
            let (part, is_full) = growing.take_part(&mut rest, split_after);
            rows.last_mut().unwrap().push_str(part);
            if is_full {
                rows.push(String::new());
                (growing.length, growing.in_code) = (0, false);
            }
        }
        rows
    }

    #[test]
    fn a_long_message_is_split_after_blocks_but_not_inside_code() {
        let text = "First.\n\nSecond.\n\n```rust\nlet a = 1;\n\nlet b = 2;\n```\n\nLast.";
        assert_eq!(
            split(text, 10),
            [
                "First.\n\nSecond.\n\n",
                "```rust\nlet a = 1;\n\nlet b = 2;\n```\n\n",
                "Last."
            ]
        );
        assert_eq!(split(text, 0), [text]);
    }
}
