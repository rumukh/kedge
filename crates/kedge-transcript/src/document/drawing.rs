//! What extensions have drawn, as rows in a frame, and which blocks of code they can draw.

use std::sync::Arc;

use super::row::{Content, Drawn, Frame, Gap, Key, Place, Row};
use crate::{
    call::problem,
    drawings::{Drawings, Painter, Shown, Subject},
    markdown::{Block, Kind, Markdown, Nest},
    parts::MISSING,
};

/// The places of the rows that don't come from the extension.
pub const HEAD: u64 = u64::MAX;
const BODY: u64 = u64::MAX - 1;

/// A drawing in its frame. `block` is the key of the block of code that it stands for. For what a
/// tool has for the user, it's the one of any row of its call.
pub fn rows(block: Key, head: Drawn, shown: &Shown) -> Vec<Row> {
    let number = block.block().unwrap_or_default();
    let row = |place, gap, content| Row {
        key: Key {
            place: Place::Drawn(number, place),
            ..block
        },
        gap,
        level: 0,
        frame: Frame::Extension { is_last: false },
        subject: None,
        is_wanted: false,
        content,
    };
    let mut rows = vec![row(HEAD, Gap::Small, Arc::new(Content::Drawn(head)))];
    match shown {
        Shown::Unknown => rows.push(row(BODY, Gap::Small, MISSING.clone())),
        Shown::Sheet(sheet) => {
            let pieces = sheet.pieces();
            rows.extend(pieces.map(|(place, gap, content)| row(place, gap, content)));
            rows[1].gap = Gap::Small;
        }
        Shown::Nothing => {}
        Shown::Failed(why) => {
            let content = Content::Detail(problem(&format!("This can't be shown: {why}")));
            rows.push(row(BODY, Gap::Small, content.into()));
        }
    }
    if let Some(last) = rows.last_mut() {
        last.frame = Frame::Extension { is_last: true };
    }
    rows
}

/// Notes in each of these rows what they're about. Any of them can be the only one that somebody
/// sees.
pub fn mark(rows: &mut [Row], subject: &Arc<Subject>, is_wanted: bool) {
    for row in rows {
        row.subject = Some(subject.clone());
        row.is_wanted = is_wanted;
    }
}

/// Whether a block goes on with the code of the one before it.
fn goes_on(block: &Block) -> bool {
    matches!(&block.kind, Kind::Code(code) if !code.is_first)
}

/// How many of these blocks are pieces of the code that starts with the first one.
pub fn count_pieces(blocks: &[Arc<Block>]) -> usize {
    let more = blocks.iter().skip(1).take_while(|block| goes_on(block));
    1 + more.count()
}

/// The first block whose rows have to be made again if this one is different. As soon as some code
/// is complete, an extension can draw all of it. Before that, its start stays as it is, or long code
/// would take more and more time while it's written.
pub fn first_to_show(text: &Markdown, block: usize) -> usize {
    let blocks = text.blocks();
    let before = blocks.iter().take(block + 1).rev();
    let back = before.take_while(|block| goes_on(block)).count();
    let start = block.saturating_sub(back);
    let is_done = |start: usize| start + count_pieces(&blocks[start..]) <= text.done();
    match block < blocks.len() && back > 0 && is_done(start) {
        true => start,
        false => block,
    }
}

/// A block of code that an extension can draw.
pub struct Drawable<'a> {
    pub subject: Subject,
    pub painter: &'a Painter,
    /// How many blocks it has.
    pub count: usize,
}

impl<'a> Drawable<'a> {
    /// `None` if none starts here, or if it isn't complete.
    pub fn find(text: &Markdown, index: usize, drawings: &'a Drawings) -> Option<Self> {
        let blocks = &text.blocks()[index..];
        let first = blocks.first()?;
        let Kind::Code(code) = &first.kind else {
            return None;
        };
        if !code.is_first {
            return None;
        }
        let language = code.fence.language();
        let painter = drawings.painter(&language)?;
        // In a quote or right behind the sign of a list, a drawing wouldn't look as if it belonged
        // there.
        if !first.markers.is_empty() || first.nest.contains(&Nest::Quote) {
            return None;
        }
        let count = count_pieces(blocks);
        if index + count > text.done() {
            return None;
        }
        let mut code = String::new();
        for block in &blocks[..count] {
            let Kind::Code(piece) = &block.kind else {
                continue;
            };
            if !piece.is_first && !piece.continues {
                code.push('\n');
            }
            code.push_str(&piece.text.written(0..piece.text.text().len()));
        }
        Some(Self {
            subject: Subject::Code { language, code },
            painter,
            count,
        })
    }
}
