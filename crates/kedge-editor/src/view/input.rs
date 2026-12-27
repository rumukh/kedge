//! What the system's text input asks and says: typed characters, input methods, dead keys and the
//! emoji panel. It counts in UTF-16.

use std::ops::Range;

use gpui_kit::{
    Bounds, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window, point, px, size,
};

use super::Editor;
use crate::layout::Caret;

impl Editor {
    fn from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let text = self.field.document().text();
        let start = text.at_utf16(range.start);
        start..text.at_utf16(range.end).max(start)
    }

    fn to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let text = self.field.document().text();
        text.utf16_at(range.start)..text.utf16_at(range.end)
    }

    fn select_utf16(&mut self, range: Option<Range<usize>>) {
        if let Some(range) = range {
            let range = self.from_utf16(&range);
            self.field.select_range(range);
        }
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.from_utf16(&range);
        *adjusted_range = Some(self.to_utf16(&range));
        Some(self.field.document().text().as_str()[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let document = self.field.document();
        let selection = document.selection();
        Some(UTF16Selection {
            range: self.to_utf16(&document.selected()),
            reversed: selection.head < selection.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let range = self.field.document().composing()?;
        Some(self.to_utf16(&range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.field.finish_composition();
        self.follow_up(cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_utf16(range);
        self.field.type_text(text);
        self.follow_up(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        cursor: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_utf16(range);
        let bytes = |utf16: usize| {
            let mut left = utf16;
            let inside = text.chars().take_while(|character| {
                let fits = left >= character.len_utf16();
                left = left.saturating_sub(character.len_utf16());
                fits
            });
            inside.map(char::len_utf8).sum()
        };
        let cursor = cursor.map(|cursor| bytes(cursor.start)..bytes(cursor.end));
        self.field.compose(text, cursor);
        self.follow_up(cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let position = self.from_utf16(&range).start;
        let view = self.view?;
        let row_height = self.field.shaper().row_height();
        let caret = Caret {
            position,
            is_before: false,
        };
        let (location, y) = self.field.locate(caret);
        // A list of an input method belongs next to the text, not somewhere outside of it.
        let y = (row_height * y).clamp(px(0.), view.size.height - row_height);
        Some(Bounds {
            origin: view.origin + point(px(location.x), y),
            size: size(px(1.), row_height),
        })
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let (x, y) = self.point(position)?;
        let hit = self.field.hit(x, y);
        let text = self.field.document().text();
        Some(text.utf16_at(hit.caret.position))
    }
}
