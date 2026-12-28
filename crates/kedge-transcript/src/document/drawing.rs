//! What extensions have drawn, as rows in a frame, and which blocks of code they can draw.

use std::sync::Arc;

use super::row::{Content, Drawn, Frame, Gap, Key, Place, Row};
use crate::{
    call::problem,
    drawings::{Draw, Drawings, Painter, Shown, Subject},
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
        wants: None,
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

/// Whether a block goes on with the code of the one before it.
fn goes_on(block: &Block) -> bool {
    matches!(&block.kind, Kind::Code(code) if !code.is_first)
}

/// How many of these blocks are pieces of the code that starts with the first one.
pub fn count_pieces(blocks: &[Arc<Block>]) -> usize {
    let more = blocks.iter().skip(1).take_while(|block| goes_on(block));
    1 + more.count()
}

/// Goes back to where the code starts that this block is a piece of. An extension draws all of it.
pub fn start_of_code(text: &Markdown, mut block: usize) -> usize {
    while block > 0 && text.blocks().get(block).is_some_and(|it| goes_on(it)) {
        block -= 1;
    }
    block
}

/// A block of code that an extension can draw.
pub struct Drawable<'a> {
    pub subject: Arc<Subject>,
    pub painter: &'a Painter,
    /// How many blocks it has.
    pub count: usize,
}

impl<'a> Drawable<'a> {
    /// `None` if there isn't one here, or if it isn't complete.
    pub fn find(text: &Markdown, index: usize, drawings: &'a Drawings) -> Option<Self> {
        let blocks = &text.blocks()[index..];
        let first = blocks.first()?;
        let Kind::Code(code) = &first.kind else {
            return None;
        };
        let language = code.fence.language();
        let painter = drawings.painter(&language)?;
        // In a quote or right behind the sign of a list, a drawing wouldn't look as if it belonged
        // there.
        let is_beside = !first.markers.is_empty() || first.nest.contains(&Nest::Quote);
        let count = count_pieces(blocks);
        if !code.is_first || is_beside || index + count > text.done() {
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
        let subject = Arc::new(Subject::Code(Draw { language, code }));
        Some(Self {
            subject,
            painter,
            count,
        })
    }
}
