//! A text with its chips, its Markdown, the selection and the undo history.
//!
//! Everything that changes the text goes through [`Document::apply`], so that these always fit
//! together.

use std::{
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use sepulkit_core::id::PromptId;

use crate::{
    boundaries::{
        backspace, ceil_character, floor_character, next_character, next_word, previous_character,
        previous_word, word_at,
    },
    content::Selection,
    fragment::{Chip, Fragment, Picture},
    history::{Change, History, Kind, Places, is_step_of_its_own},
    lists::{self, Lead},
    markdown::{self, Markdown, Style},
    text::{CHIP, LineChange, Text},
};

#[cfg(test)]
mod tests;

/// How long it can take to notice something and to read it.
pub const READING: Duration = Duration::from_secs(5);

#[derive(Debug, Default)]
pub struct Document {
    id: DocumentId,
    text: Text,
    /// In the order of the text.
    chips: Vec<Placed>,
    markdown: Markdown,
    selection: Selection,
    composition: Option<Composition>,
    history: History,
    /// The changes of the current step.
    step: Vec<Change>,
    damage: Vec<Damage>,
    revision: u64,
    marks: Vec<(Mark, Range<usize>)>,
    news: Option<News>,
}

/// Something has joined the text or left it by itself, and the user may not know.
#[derive(Clone, Copy, Debug)]
struct News {
    since: Instant,
    /// The text as it was then.
    revision: u64,
    /// Whether there was nothing else. Then it's clear what's sent until the user types something.
    is_alone: bool,
}

/// Different for every document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocumentId(u64);

impl Default for DocumentId {
    fn default() -> Self {
        Self(next_number())
    }
}

/// A part of the text that something will take the place of later. It moves along when the text
/// before it changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Mark(u64);

/// Never gives the same one again.
pub(crate) fn next_number() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug)]
pub struct Placed {
    pub at: usize,
    pub chip: Chip,
}

/// What an input method shows before the user has decided.
#[derive(Debug)]
struct Composition {
    range: Range<usize>,
    /// What was selected when it started.
    replaced: Fragment,
    before: Places,
}

/// What the lines on the screen have to catch up with, in this order.
#[derive(Clone, Debug)]
pub struct Damage {
    pub lines: LineChange,
    /// The lines that may look different, counted after the change.
    pub restyled: Range<usize>,
}

impl Document {
    pub fn new(content: &Fragment, selection: Selection) -> Self {
        let mut document = Self::default();
        document.apply(0..0, content);
        document.selection = Selection {
            anchor: document.floor(selection.anchor),
            head: document.floor(selection.head),
        };
        document
    }

    pub fn id(&self) -> DocumentId {
        self.id
    }

    pub fn text(&self) -> &Text {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    #[cfg(test)]
    pub fn chips(&self) -> &[Placed] {
        &self.chips
    }

    pub fn chip_at(&self, position: usize) -> Option<&Chip> {
        let index = self.chips.binary_search_by_key(&position, |chip| chip.at);
        index.ok().map(|index| &self.chips[index].chip)
    }

    /// What a line is, and how it looks.
    pub fn style(&self, line: usize) -> &markdown::Line {
        self.markdown.line(line)
    }

    /// Goes up with every change of the text.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn take_damage(&mut self) -> Vec<Damage> {
        std::mem::take(&mut self.damage)
    }

    pub fn fragment(&self, range: Range<usize>) -> Fragment {
        let index = |at: usize| self.chips.partition_point(|chip| chip.at < at);
        let chips = &self.chips[index(range.start)..index(range.end)];
        let chips = chips.iter().map(|placed| placed.chip.clone()).collect();
        Fragment::from_parts(&self.text.as_str()[range], chips)
    }

    pub fn content(&self) -> Fragment {
        self.fragment(0..self.text.len())
    }

    fn floor(&self, position: usize) -> usize {
        floor_character(self.text.as_str(), position)
    }
}

/// The selection.
impl Document {
    pub fn selection(&self) -> Selection {
        self.selection
    }

    /// Where the selection is in a saved text. Images that aren't ready are missing there.
    pub fn saved_selection(&self) -> Selection {
        let saved = |position: usize| {
            let chips = self.chips.iter().take_while(|placed| placed.at < position);
            let missing = chips.filter(|placed| placed.chip.is_missing()).count();
            position - missing * CHIP.len_utf8()
        };
        let Selection { anchor, head } = self.selection;
        Selection {
            anchor: saved(anchor),
            head: saved(head),
        }
    }

    /// Where the cursor is.
    pub fn head(&self) -> usize {
        self.selection.head
    }

    pub fn selected(&self) -> Range<usize> {
        let Selection { anchor, head } = self.selection;
        anchor.min(head)..anchor.max(head)
    }

    pub fn has_selection(&self) -> bool {
        self.selection.anchor != self.selection.head
    }

    pub fn select(&mut self, anchor: usize, head: usize) {
        self.finish_composition();
        let selection = Selection {
            anchor: self.floor(anchor),
            head: self.floor(head),
        };
        if selection != self.selection {
            self.selection = selection;
            self.history.seal();
        }
    }

    #[cfg(test)]
    pub fn move_to(&mut self, position: usize) {
        self.select(position, position);
    }

    pub fn select_all(&mut self) {
        self.select(0, self.text.len());
    }

    pub fn word_at(&self, position: usize) -> Range<usize> {
        word_at(self.text.as_str(), position)
    }

    /// The line with its end.
    pub fn line_around(&self, position: usize) -> Range<usize> {
        let range = self.text.line_range(self.text.line_at(position));
        range.start..(range.end + 1).min(self.text.len())
    }
}

/// Changes.
impl Document {
    /// Replaces a part of the text and returns it. Doesn't touch the selection and the history.
    fn apply(&mut self, range: Range<usize>, new: &Fragment) -> Fragment {
        if self.is_empty() {
            // What was here is long gone, so whatever comes now isn't meant for it.
            self.news.take_if(|news| news.since.elapsed() > READING);
        }
        let removed = self.fragment(range.clone());
        let lines = self.text.replace(range.clone(), new.text());
        let restyled = self
            .markdown
            .update(&self.text, range.clone(), new.len(), lines);

        let index = |chips: &[Placed], at: usize| chips.partition_point(|chip| chip.at < at);
        let (first, last) = (
            index(&self.chips, range.start),
            index(&self.chips, range.end),
        );
        for chip in &mut self.chips[last..] {
            chip.at = chip.at - range.len() + new.len();
        }
        let inserted = new.text().match_indices(CHIP).zip(new.chips());
        let inserted = inserted.map(|((at, _), chip)| Placed {
            at: range.start + at,
            chip: chip.clone(),
        });
        self.chips.splice(first..last, inserted);

        for (_, mark) in &mut self.marks {
            *mark = moved_mark(mark, &range, new.len());
        }
        self.damage.push(Damage { lines, restyled });
        self.revision += 1;
        if self.is_empty() {
            self.news = None;
        }
        removed
    }

    /// Replaces a part of the text as part of the current step.
    fn replace(&mut self, range: Range<usize>, new: Fragment) {
        if range.is_empty() && new.is_empty() {
            return;
        }
        let at = range.start;
        let removed = self.apply(range, &new);
        self.step.push(Change {
            at,
            removed,
            inserted: new,
        });
    }

    /// Makes many replacements at once. One by one, each of them would look at everything around it
    /// again. They are in the order of the text and don't overlap. The selection stays with its
    /// text.
    fn replace_all(&mut self, mut edits: Vec<(Range<usize>, Fragment)>) {
        // Undo shouldn't take back what nobody has seen.
        edits.retain(|(range, new)| self.text.as_str()[range.clone()] != *new.text());
        let (Some((first, _)), Some((last, _))) = (edits.first(), edits.last()) else {
            return;
        };
        let whole = first.start..last.end;
        let mut new = Fragment::default();
        let mut at = whole.start;
        let mut marks = self.marks.clone();
        let mut selection = self.selection;
        for (range, text) in &edits {
            new.push(self.fragment(at..range.start));
            new.push(text.clone());
            at = range.end;
        }
        for (range, text) in edits.iter().rev() {
            for (_, mark) in &mut marks {
                *mark = moved_mark(mark, range, text.len());
            }
            let moved = |position: usize| {
                if position < range.start || position == range.start && !range.is_empty() {
                    position
                } else {
                    position.saturating_sub(range.len()).max(range.start) + text.len()
                }
            };
            selection = Selection {
                anchor: moved(selection.anchor),
                head: moved(selection.head),
            };
        }
        self.replace(whole, new);
        self.marks = marks;
        self.selection = selection;
    }

    /// Everything that `work` does is taken back by one undo.
    fn step(&mut self, kind: Kind, work: impl FnOnce(&mut Self)) {
        self.finish_composition();
        let before = self.places();
        work(self);
        // A letter typed before a loose accent becomes one character with it.
        let text = self.text.as_str();
        self.selection = Selection {
            anchor: ceil_character(text, self.selection.anchor),
            head: ceil_character(text, self.selection.head),
        };
        let changes = std::mem::take(&mut self.step);
        self.history.record(kind, changes, before, self.places());
    }

    fn places(&self) -> Places {
        Places {
            selection: self.selection,
            marks: self.marks.clone(),
        }
    }

    fn put_marks(&mut self, marks: Vec<(Mark, Range<usize>)>) {
        for (mark, place) in marks {
            // It may have been filled since.
            if let Some((_, own)) = self.marks.iter_mut().find(|(own, _)| *own == mark) {
                *own = place;
            }
        }
    }

    fn put_cursor(&mut self, position: usize) {
        self.selection = Selection {
            anchor: position,
            head: position,
        };
    }

    /// Replaces the selection with something the user types.
    pub fn type_text(&mut self, text: &str) {
        let text = Fragment::from_text(text);
        if text.is_empty() && !self.has_selection() {
            return;
        }
        self.step(Kind::Typing, |this| this.replace_selection(text));
    }

    /// Replaces the selection with something that undo takes back on its own.
    pub fn insert(&mut self, new: Fragment) {
        self.step(Kind::Other, |this| this.replace_selection(new));
    }

    /// The same with any range, for example the `@` and what follows it.
    pub fn insert_at(&mut self, range: Range<usize>, new: Fragment) {
        self.step(Kind::Other, |this| {
            let end = range.start + new.len();
            this.replace(range, new);
            this.put_cursor(end);
        });
    }

    fn replace_selection(&mut self, new: Fragment) {
        let range = self.selected();
        let end = range.start + new.len();
        self.replace(range, new);
        self.put_cursor(end);
    }

    /// Remembers where the selection is, for something that arrives later.
    pub fn mark(&mut self) -> Mark {
        let mark = Mark(next_number());
        self.marks.push((mark, self.selected()));
        mark
    }

    /// Where a mark is now.
    pub fn marked(&self, mark: Mark) -> Option<Range<usize>> {
        let (_, range) = self.marks.iter().find(|(known, _)| *known == mark)?;
        Some(range.clone())
    }

    pub fn has_marks(&self) -> bool {
        !self.marks.is_empty()
    }

    /// Whether the text has changed by itself since this was last asked, and somebody who is typing
    /// may not have noticed. Ask this when the user looks at the text, or before it's sent.
    pub fn take_news(&mut self) -> bool {
        let news = self.news.take();
        news.is_some_and(|news| !news.is_alone || news.revision != self.revision)
    }

    /// Call this if the user may be writing here without knowing it, or if something is missing.
    pub fn note_news(&mut self) {
        self.set_news(self.is_empty());
    }

    fn set_news(&mut self, is_alone: bool) {
        self.news = Some(News {
            since: Instant::now(),
            revision: self.revision,
            is_alone,
        });
    }

    /// For a change that doesn't come from the user.
    pub fn change_by_itself<R>(&mut self, change: impl FnOnce(&mut Self) -> R) -> R {
        let before = self.revision;
        let news = self.news.filter(|news| news.revision == before);
        let is_alone = self.is_empty() && !self.has_marks() || news.is_some_and(|it| it.is_alone);
        let result = change(self);
        if self.revision != before && !self.is_empty() {
            self.set_news(is_alone);
        }
        result
    }

    /// Puts what has arrived to where the mark is. What the user has typed in the meantime follows
    /// after it, and the cursor stays where it is.
    pub fn fill(&mut self, mark: Mark, new: Fragment) {
        let Some(index) = self.marks.iter().position(|(known, _)| *known == mark) else {
            return;
        };
        let (_, range) = self.marks.swap_remove(index);
        if new.is_empty() {
            // Nothing has arrived, so what was selected stays.
            return;
        }
        self.step(Kind::Other, |this| {
            let Range { start, end } = range;
            let new_end = start + new.len();
            let moved = |position: usize| {
                if position >= end {
                    position - end + new_end
                } else {
                    position.min(start)
                }
            };
            let selection = Selection {
                anchor: moved(this.selection.anchor),
                head: moved(this.selection.head),
            };
            let is_selected = this.selected() == range;
            this.replace(range, new);
            this.selection = selection;
            if is_selected {
                this.put_cursor(new_end);
            }
            for (later, place) in &mut this.marks {
                if *later > mark && *place == (start..start) {
                    *place = new_end..new_end;
                }
            }
        });
    }

    /// Puts something above everything else, or right below what was put there before, and returns
    /// where it ends. The cursor stays with its text. Undo doesn't take it back, and goes on with
    /// what the user has done.
    pub fn put_on_top(&mut self, at: usize, mut new: Fragment) -> usize {
        if new.is_empty() {
            return at;
        }
        self.finish_composition();
        let missing = |text: &str| {
            let there = text.len() - text.trim_end_matches('\n').len();
            Fragment::from_text(&"\n\n"[there.min(2)..])
        };
        if at > 0 {
            new.push_front(missing(&self.text.as_str()[..at]));
        }
        // Something can also come below it that isn't there yet, for example with undo.
        if at < self.text.len() || self.has_marks() || !self.history.is_empty() {
            new.push(missing(new.text()));
        }
        let len = new.len();
        self.apply(at..at, &new);
        self.history.move_down(len);
        let moved = |position: usize| position + if position >= at { len } else { 0 };
        self.selection = Selection {
            anchor: moved(self.selection.anchor),
            head: moved(self.selection.head),
        };
        // What still has to be pasted here belongs to the text below.
        for (_, place) in &mut self.marks {
            if *place == (at..at) {
                *place = at + len..at + len;
            }
        }
        at + len
    }

    /// Puts another document above this one, with everything that still has to be pasted into it.
    pub fn put_above(&mut self, other: Self) {
        self.put_on_top(0, other.content());
        self.marks.extend(other.marks);
    }

    /// Empties the text, because it was sent. Undo brings it back.
    pub fn send(&mut self, id: PromptId) {
        self.set(Fragment::default());
        self.history.mark_sent(id);
    }

    /// Sending has failed, so for undo it never happened. If nothing has come after it, the text
    /// comes back as well. Returns false if somebody else has to take care of that.
    pub fn take_back(&mut self, id: PromptId) -> bool {
        let Some(step) = self.history.find_sent(id) else {
            return false;
        };
        if self.history.is_last(step) && !self.has_marks() {
            self.undo();
            // The next letter shouldn't replace anything.
            self.put_cursor(self.text.len());
        }
        self.history.forget_sent(step)
    }

    /// Replaces everything.
    pub fn set(&mut self, content: Fragment) {
        self.step(Kind::Other, |this| {
            let len = content.len();
            this.replace(0..this.text.len(), content);
            this.put_cursor(len);
        });
    }

    pub fn has_picture(&self, picture: &Picture) -> bool {
        self.chips.iter().any(|placed| placed.chip.is(picture))
    }

    /// Changes what the chips stand for, also in what undo and redo can bring back. Where `change`
    /// gives none, only the text of the chip is left.
    pub fn change_chips(&mut self, change: impl Fn(&Chip) -> Option<Chip>) {
        self.finish_composition();
        // At first, each chip stays a chip. That way, all places in the history are still right.
        let with_chip = |chip: &Chip| change(chip).unwrap_or_else(|| chip.as_pasted());
        self.history.change_chips(with_chip);
        let mut texts = Vec::new();
        for Placed { at, chip } in &mut self.chips {
            if change(chip).is_none() {
                let text = Fragment::from_text(chip.as_text());
                texts.push((*at..*at + CHIP.len_utf8(), text));
            }
            *chip = with_chip(chip);
        }
        if !texts.is_empty() {
            self.step(Kind::Other, |this| this.replace_all(texts));
        }
    }

    /// Whether there are images in it that nobody has read yet.
    pub fn is_loading(&self) -> bool {
        self.chips.iter().any(|placed| placed.chip.is_loading())
    }

    /// Takes out chips of images that can't be read. Returns whether there were any.
    pub fn drop_unreadable(&mut self) -> bool {
        let chips = self.chips.iter().filter(|placed| placed.chip.is_lost());
        let places: Vec<usize> = chips.map(|placed| placed.at).collect();
        if places.is_empty() {
            return false;
        }
        self.step(Kind::Other, |this| {
            for at in places.into_iter().rev() {
                let end = at + CHIP.len_utf8();
                let moved = |position: usize| {
                    if position >= end {
                        position - (end - at)
                    } else {
                        position
                    }
                };
                let Selection { anchor, head } = this.selection;
                this.replace(at..end, Fragment::default());
                this.selection = Selection {
                    anchor: moved(anchor),
                    head: moved(head),
                };
            }
        });
        true
    }

    fn delete(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        self.step(Kind::Deleting, |this| {
            let start = range.start;
            this.replace(range, Fragment::default());
            this.put_cursor(start);
        });
    }

    /// Deletes the selection. Undo brings it back on its own.
    pub fn delete_selection(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        self.history.seal();
        self.delete(self.selected());
        self.history.seal();
        true
    }

    pub fn delete_back(&mut self) {
        if self.has_selection() {
            self.delete_selection();
            return;
        }
        let head = self.head();
        let line = self.text.line_range(self.text.line_at(head));
        let lead = Lead::of(&self.text.as_str()[line.clone()]);
        // A marker that came by itself also goes as a whole.
        let start = if line.end == head && lead.len() == line.len() && lead.next().is_some() {
            let kept = match lead.item {
                Some(_) => lead.outer.len(),
                None => lead.without_last_quote().len(),
            };
            line.start + kept
        } else {
            backspace(self.text.as_str(), head)
        };
        self.delete(start..head);
    }

    pub fn delete_forward(&mut self) {
        if !self.delete_selection() {
            let head = self.head();
            self.delete(head..next_character(self.text.as_str(), head));
        }
    }

    pub fn delete_word_back(&mut self) {
        if !self.delete_selection() {
            let head = self.head();
            self.delete(previous_word(self.text.as_str(), head)..head);
        }
    }

    pub fn delete_word_forward(&mut self) {
        if !self.delete_selection() {
            let head = self.head();
            self.delete(head..next_word(self.text.as_str(), head));
        }
    }

    pub fn undo(&mut self) -> bool {
        self.finish_composition();
        let Some(step) = self.history.undo() else {
            return false;
        };
        let (changes, places) = (step.changes.clone(), step.before.clone());
        for change in changes.iter().rev() {
            self.apply(
                change.at..change.at + change.inserted.len(),
                &change.removed,
            );
        }
        self.selection = places.selection;
        self.put_marks(places.marks);
        true
    }

    pub fn redo(&mut self) -> bool {
        self.finish_composition();
        let Some(step) = self.history.redo() else {
            return false;
        };
        let (changes, places) = (step.changes.clone(), step.after.clone());
        for change in &changes {
            self.apply(
                change.at..change.at + change.removed.len(),
                &change.inserted,
            );
        }
        self.selection = places.selection;
        self.put_marks(places.marks);
        true
    }
}

/// Input methods.
impl Document {
    /// What the input method shows at the moment, if anything.
    pub fn composing(&self) -> Option<Range<usize>> {
        self.composition
            .as_ref()
            .map(|composition| composition.range.clone())
    }

    /// Shows a new preview instead of the last one. `cursor` counts bytes in it.
    pub fn compose(&mut self, text: &str, cursor: Option<Range<usize>>) {
        let text = Fragment::from_text(text);
        let composition = self.composition.take();
        let Composition {
            range,
            replaced,
            before,
        } = composition.unwrap_or_else(|| Composition {
            range: self.selected(),
            replaced: self.fragment(self.selected()),
            before: self.places(),
        });
        let start = range.start;
        let end = start + text.len();
        self.apply(range, &text);
        let cursor = cursor.unwrap_or(text.len()..text.len());
        self.selection = Selection {
            anchor: self.floor(start + cursor.start.min(text.len())),
            head: self.floor(start + cursor.end.min(text.len())),
        };
        self.composition = Some(Composition {
            range: start..end,
            replaced,
            before,
        });
        if text.is_empty() {
            self.finish_composition();
        }
    }

    /// Replaces the preview with what the user has decided for.
    pub fn commit(&mut self, text: &str) {
        self.compose(text, None);
        self.finish_composition();
    }

    /// Keeps the preview as it is. Nothing the user has typed disappears, whatever interrupts it.
    pub fn finish_composition(&mut self) {
        let Some(composition) = self.composition.take() else {
            return;
        };
        let Composition {
            range,
            replaced,
            before,
        } = composition;
        let change = Change {
            at: range.start,
            inserted: self.fragment(range),
            removed: replaced,
        };
        if change.inserted.is_empty() && change.removed.is_empty() {
            return;
        }
        let is_apart = is_step_of_its_own(change.inserted.text());
        if is_apart {
            self.history.seal();
        }
        self.history
            .record(Kind::Typing, vec![change], before, self.places());
        if is_apart {
            self.history.seal();
        }
    }
}

/// Lists, quotes, code blocks and formatting.
impl Document {
    /// Starts a new line. Lists and quotes go on, and an empty item ends them.
    pub fn new_line(&mut self) {
        self.step(Kind::Other, |this| {
            this.replace_selection(Fragment::default());
            this.new_line_here();
        });
    }

    fn new_line_here(&mut self) {
        let head = self.head();
        let index = self.text.line_at(head);
        let range = self.text.line_range(index);
        let line = &self.text.as_str()[range.clone()];
        let column = head - range.start;
        let style = self.markdown.line(index);

        if style.kind.is_code() {
            // Markers of lists above the code become spaces.
            let prefix = line[..style.prefix.min(column)].chars();
            let prefix = prefix.map(|c| if matches!(c, '\t' | '>') { c } else { ' ' });
            let mut new = format!("\n{}", prefix.collect::<String>());
            let len = new.len();
            if style.kind == markdown::Kind::OpenFence && column == line.len() {
                let signs = line[style.prefix..].chars();
                let signs = signs.take_while(|c| matches!(c, '`' | '~'));
                new += &format!("{new}{}", signs.collect::<String>());
            }
            self.replace(head..head, Fragment::from_text(&new));
            self.put_cursor(head + len);
            return;
        }

        let lead = Lead::of(line);
        let Some(next) = lead.next().filter(|_| column >= lead.len()) else {
            self.replace(head..head, Fragment::from_text("\n"));
            self.put_cursor(head + 1);
            return;
        };
        if line[lead.len()..].trim().is_empty() {
            self.leave(index);
            return;
        }
        let number = lead.item.and_then(|item| item.number());
        let spaces = line[column..].len() - line[column..].trim_start_matches(' ').len();
        self.replace(
            head..head + spaces,
            Fragment::from_text(&format!("\n{next}")),
        );
        self.put_cursor(head + 1 + next.len());
        if let Some(number) = number {
            self.shift_numbers(index + 1, number + 1, 1);
        }
    }

    /// Ends the innermost list or quote of a line that has nothing else in it.
    fn leave(&mut self, index: usize) {
        let range = self.text.line_range(index);
        let line = self.text.line(index);
        let lead = Lead::of(line);
        let mut number = None;
        let new = match lead.item {
            Some(_) => match self.parent(index) {
                // It becomes the next item of the list above.
                Some(parent) => {
                    let parent = Lead::of(self.text.line(parent));
                    number = parent.item.and_then(|item| item.number());
                    parent.next().unwrap_or_default()
                }
                None if lead.is_quote() => lead.outer.to_owned(),
                None => String::new(),
            },
            None => lead.without_last_quote().to_owned(),
        };
        let end = range.start + new.len();
        self.replace(range, Fragment::from_text(&new));
        self.put_cursor(end);
        if let Some(number) = number {
            self.shift_numbers(index, number + 1, 1);
        }
    }

    /// The line with the item that an indented item belongs to.
    fn parent(&self, index: usize) -> Option<usize> {
        let lead = Lead::of(self.text.line(index));
        let own = lists::width(lead.outer);
        if own == 0 {
            return None;
        }
        (0..index).rev().find_map(|above| {
            let line = self.text.line(above);
            if line.trim().is_empty() {
                return None;
            }
            let lead = Lead::of(line);
            match lead.item {
                Some(_) if lists::width(lead.outer) < own => Some(Some(above)),
                None if lists::width(lead.outer) == 0 => Some(None),
                _ => None,
            }
        })?
    }

    /// Below `index`, an item was added or removed. If the numbers there went on from `number`,
    /// they still do.
    fn shift_numbers(&mut self, index: usize, number: i64, by: i64) {
        let outer = Lead::of(self.text.line(index)).outer.to_owned();
        let mut expected = number;
        let mut edits = Vec::new();
        for below in index + 1..self.text.line_count() {
            let line = self.text.line(below);
            let lead = Lead::of(line);
            if line.trim().is_empty() || lists::width(lead.outer) > lists::width(&outer) {
                continue;
            }
            let digits = lead.item.and_then(|item| item.digits());
            let digits = digits.filter(|digits| digits.parse() == Ok(expected));
            let Some(digits) = digits.filter(|_| lead.outer == outer) else {
                break;
            };
            let start = self.text.line_start(below) + outer.len();
            let new = Fragment::from_text(&lists::counted_on(digits, by));
            edits.push((start..start + digits.len(), new));
            expected += 1;
        }
        self.replace_all(edits);
    }

    /// Whether Tab should indent instead of leaving the editor.
    pub fn can_indent(&self) -> bool {
        let selected = self.selected();
        let index = self.text.line_at(selected.start);
        let has_lines = self.text.as_str()[selected].contains('\n');
        has_lines || self.is_code(index) || Lead::of(self.text.line(index)).item.is_some()
    }

    pub fn indent(&mut self) {
        self.step(Kind::Other, |this| {
            let index = this.text.line_at(this.head());
            if this.is_code(index) && !this.has_selection() {
                this.replace_selection(Fragment::from_text("    "));
                return;
            }
            this.each_selected_line(|this, index| {
                let line = this.text.line(index);
                let lead = Lead::of(line);
                // An item goes below the content of the one above it.
                let own = lists::width(lead.outer);
                let above = (0..index)
                    .rev()
                    .map(|above| Lead::of(this.text.line(above)));
                let width = lead.item.map_or(4, |item| {
                    let mut above = above.filter_map(|lead| {
                        let item = lead.item?;
                        (lists::width(lead.outer) <= own).then_some(item.width())
                    });
                    above.next().unwrap_or(item.width())
                });
                let quote = lead.outer.rfind("> ").map_or(0, |at| at + 2);
                let at = this.text.line_start(index) + quote;
                (at..at, " ".repeat(width))
            });
        });
    }

    pub fn outdent(&mut self) {
        self.step(Kind::Other, |this| {
            this.each_selected_line(|this, index| {
                let line = this.text.line(index);
                let lead = Lead::of(line);
                let quote = lead.outer.rfind("> ").map_or(0, |at| at + 2);
                let own = &lead.outer[quote..];
                let target = match (lead.item, this.parent(index)) {
                    (Some(_), Some(parent)) => {
                        let parent = Lead::of(this.text.line(parent)).outer;
                        lists::width(parent).saturating_sub(lists::width(&lead.outer[..quote]))
                    }
                    (Some(_), None) => 0,
                    _ => lists::width(own).saturating_sub(4),
                };
                let mut kept = own.len();
                while lists::width(&own[..kept]) > target {
                    kept -= 1;
                }
                let start = this.text.line_start(index) + quote;
                (start + kept..start + own.len(), String::new())
            });
        });
    }

    /// Makes one replacement at the start of each selected line.
    fn each_selected_line(&mut self, edit: impl Fn(&Self, usize) -> (Range<usize>, String)) {
        let selected = self.selected();
        let first = self.text.line_at(selected.start);
        let last = self.last_line(&selected);
        let edits = (first..=last)
            .filter(|&index| !self.text.line(index).trim().is_empty() || first == last)
            .map(|index| {
                let (range, new) = edit(self, index);
                (range, Fragment::from_text(&new))
            });
        self.replace_all(edits.collect());
    }

    /// Makes the selection bold and so on, or takes that away again.
    pub fn toggle(&mut self, style: Style) {
        self.step(Kind::Other, |this| {
            let selected = this.selected();
            if selected.is_empty() {
                this.toggle_here(style);
            } else if style == Style::CODE && this.text.as_str()[selected.clone()].contains('\n') {
                if !this.cuts_code(&selected) {
                    this.fence(selected);
                }
            } else {
                this.toggle_selection(style);
            }
        });
    }

    fn toggle_here(&mut self, style: Style) {
        let head = self.head();
        if self.is_code(self.text.line_at(head)) {
            return;
        }
        let signs = signs(style);
        if let Some(region) = self
            .styled(style, head)
            .filter(|region| region.start < head)
        {
            let len = self.signs_at(style, region.start);
            if head + len == region.end {
                // The text inside is finished, so go on after it.
                self.put_cursor(region.end);
            } else {
                self.replace(region.end - len..region.end, Fragment::default());
                self.replace(region.start..region.start + len, Fragment::default());
                self.put_cursor(head.max(region.start + len) - len);
            }
            return;
        }
        if self.is_between_signs(style, head) {
            // Nothing was typed in between.
            let len = signs.len();
            self.replace(head - len..head + len, Fragment::default());
            self.put_cursor(head - len);
            return;
        }
        let word = self.word_at(head);
        let is_word = self.text.as_str()[word.clone()].contains(char::is_alphanumeric);
        let around = if is_word && word.start < head && head < word.end {
            word
        } else {
            head..head
        };
        self.replace(around.end..around.end, Fragment::from_text(signs));
        self.replace(around.start..around.start, Fragment::from_text(signs));
        self.put_cursor(head + signs.len());
    }

    fn is_code(&self, line: usize) -> bool {
        self.markdown.line(line).kind.is_code()
    }

    /// Whether a code block starts or ends outside of this range.
    fn cuts_code(&self, range: &Range<usize>) -> bool {
        use markdown::Kind;

        let kind = |line: usize| {
            let is_there = line < self.text.line_count();
            is_there.then(|| self.markdown.line(line).kind)
        };
        let first = self.text.line_at(range.start);
        let last = self.last_line(range);
        kind(first) == Some(Kind::Code)
            || matches!(kind(last), Some(Kind::Code | Kind::OpenFence))
            || kind(last) == Some(Kind::Fence) && kind(last + 1) == Some(Kind::Code)
    }

    /// A selection that ends at the start of a line doesn't mean that line.
    fn last_line(&self, range: &Range<usize>) -> usize {
        let last = self.text.line_at(range.end);
        let is_empty = range.start < range.end && self.text.line_start(last) == range.end;
        last - usize::from(is_empty)
    }

    fn toggle_selection(&mut self, style: Style) {
        let selected = self.selected();
        let is_backwards = self.selection.head < self.selection.anchor;
        let lines = self.text.line_at(selected.start)..=self.text.line_at(selected.end);
        // Formatting can't go over the end of a paragraph, so each line gets its own. In code, there
        // is none.
        let parts: Vec<(Range<usize>, Range<usize>)> = lines
            .filter(|&index| !self.is_code(index))
            .filter_map(|index| {
                let mut range = self.text.line_range(index);
                let line = self.markdown.line(index);
                let lead = Lead::of(self.text.line(index)).len();
                range.start += match line.kind {
                    markdown::Kind::Heading(_) => lead.max(line.prefix),
                    _ => lead,
                };
                let start = selected.start.max(range.start);
                let end = selected.end.min(range.end).max(start);
                Some((range, trimmed(self.text.as_str(), start..end)?))
            })
            .collect();
        let is_on = parts.iter().all(|(_, part)| {
            let region = self.styled(style, part.start + 1);
            region.is_some_and(|region| region.start <= part.start && part.end <= region.end)
        });

        let mut selection: Option<Range<usize>> = None;
        let mut edits = Vec::new();
        let mut marks = Vec::new();
        let (mut removed, mut added) = (0, 0);
        for (range, part) in parts {
            // On its own, the content of a line is much quicker to work with.
            let mut line = Self::new(&self.fragment(range.clone()), Selection::default());
            let inside = self
                .marks
                .iter()
                .filter(|(_, place)| range.start <= place.start && place.end <= range.end);
            let inside = inside
                .map(|(mark, place)| (*mark, place.start - range.start..place.end - range.start));
            line.marks = inside.collect();
            let part = part.start - range.start..part.end - range.start;
            let part = if is_on {
                line.take_style(style, part)
            } else {
                line.give_style(style, part)
            };
            let start = range.start + added - removed;
            let first = selection.map_or(start + part.start, |selection| selection.start);
            selection = Some(first..start + part.end);
            removed += range.len();
            added += line.text.len();
            edits.push((range, line.content()));
            let inside = line.marks.into_iter();
            marks.extend(inside.map(|(mark, at)| (mark, start + at.start..start + at.end)));
        }
        self.replace_all(edits);
        self.put_marks(marks);
        let Range { start, end } = selection.unwrap_or(selected);
        let (anchor, head) = if is_backwards {
            (end, start)
        } else {
            (start, end)
        };
        self.selection = Selection { anchor, head };
    }

    /// Takes a style away from a part of a line, but leaves it on both sides. Returns where the
    /// part is now.
    fn take_style(&mut self, style: Style, part: Range<usize>) -> Range<usize> {
        let Some(region) = self.styled(style, part.start + 1) else {
            return part;
        };
        let len = self.signs_at(style, region.start);
        let inside = region.start + len..region.end - len;
        let Range { mut start, mut end } = part.start.max(inside.start)..part.end.min(inside.end);
        if start >= end {
            // Only signs are selected.
            return part;
        }
        let text = |range: Range<usize>| {
            trimmed(self.text.as_str(), range).filter(|range| self.has_more_than_signs(range))
        };
        let (before, after) = (text(inside.start..start), text(end..inside.end));

        self.replace(inside.end..region.end, Fragment::default());
        if let Some(after) = after {
            self.wrap(style, after);
        }
        if let Some(before) = before {
            self.wrap(style, before);
            start += 2 * signs(style).len();
            end += 2 * signs(style).len();
        }
        self.replace(region.start..inside.start, Fragment::default());
        start - len..end - len
    }

    /// Gives a part of a line one style from beginning to end. Returns where the part is now.
    fn give_style(&mut self, style: Style, part: Range<usize>) -> Range<usize> {
        let Range { start, mut end } = part;
        // What already has the style in there would end it.
        let mut at = end;
        while at > start {
            match self.styled(style, at) {
                Some(region) if start <= region.start && region.end <= end => {
                    let len = self.signs_at(style, region.start);
                    self.replace(region.end - len..region.end, Fragment::default());
                    self.replace(region.start..region.start + len, Fragment::default());
                    end -= 2 * len;
                    at = region.start;
                }
                _ => at = previous_character(self.text.as_str(), at),
            }
        }
        self.wrap(style, start..end);
        let len = signs(style).len();
        start + len..end + len
    }

    fn wrap(&mut self, style: Style, range: Range<usize>) {
        self.replace(range.end..range.end, Fragment::from_text(signs(style)));
        self.replace(range.start..range.start, Fragment::from_text(signs(style)));
    }

    /// The text around a position that has a style, with its signs. The position before the first
    /// sign isn't in it.
    fn styled(&self, style: Style, position: usize) -> Option<Range<usize>> {
        let index = self.text.line_at(position);
        let line = self.text.line_range(index);
        let column = position - line.start;
        let mut region: Option<Range<usize>> = None;
        for span in &self.markdown.line(index).spans {
            if !span.style.has(style) {
                continue;
            }
            match &mut region {
                Some(region) if region.end == span.range.start => region.end = span.range.end,
                Some(region) if column <= region.end => break,
                _ => region = Some(span.range.clone()),
            }
        }
        let region = region.filter(|region| region.start < column && column <= region.end)?;
        let region = line.start + region.start..line.start + region.end;
        // The first line of a table is bold without any signs.
        let text = &self.text.as_str()[region.clone()];
        let len = self.signs_at(style, region.start);
        let signs = text.get(..len)?;
        let has_signs = signs.starts_with(['*', '_', '~', '`']) && text.len() > 2 * len;
        (has_signs && text.ends_with(signs)).then_some(region)
    }

    /// Whether a part of a line has any text to read, and not only signs that format it.
    fn has_more_than_signs(&self, range: &Range<usize>) -> bool {
        let index = self.text.line_at(range.start);
        let start = self.text.line_start(index);
        let spans = self.markdown.line(index).spans.iter();
        let signs: Vec<_> = spans
            .filter(|span| span.style.has(Style::MARKUP))
            .map(|span| start + span.range.start..start + span.range.end)
            .collect();
        let mut characters = self.text.as_str()[range.clone()].char_indices();
        characters.any(|(at, character)| {
            let at = range.start + at;
            !character.is_whitespace() && !signs.iter().any(|signs| signs.contains(&at))
        })
    }

    fn is_between_signs(&self, style: Style, position: usize) -> bool {
        let (before, after) = self.text.as_str().split_at(position);
        let signs = signs(style);
        // `*`, `**` and `***` around nothing are three different things.
        let stars = |rest: &str, all: &str| all.len() - rest.len();
        let stars = stars(before.trim_end_matches('*'), before)
            .min(stars(after.trim_start_matches('*'), after));
        match style {
            Style::STRONG => stars >= 2,
            Style::EMPHASIS => stars % 2 == 1,
            _ => before.ends_with(signs) && after.starts_with(signs),
        }
    }

    /// How many signs there are at the start of a styled text.
    fn signs_at(&self, style: Style, start: usize) -> usize {
        let text = &self.text.as_str()[start..];
        match style {
            Style::STRONG => 2,
            Style::EMPHASIS => 1,
            Style::STRIKETHROUGH => text.len() - text.trim_start_matches('~').len(),
            _ => text.len() - text.trim_start_matches('`').len(),
        }
    }

    /// Makes whole lines a code block.
    fn fence(&mut self, selected: Range<usize>) {
        let first = self.text.line_at(selected.start);
        let last = self.last_line(&selected);
        let range = self.text.line_start(first)..self.text.line_range(last).end;
        let code = self.fragment(range.clone());
        // The signs around the code must be longer than any in it.
        let longest = code.text().lines().map(|line| {
            let line = line.trim_start();
            line.len() - line.trim_start_matches('`').len()
        });
        let signs = "`".repeat((longest.max().unwrap_or(0) + 1).max(3));
        let Range { start, end } = range;
        let above = Fragment::from_text(&format!("{signs}\n"));
        let moved = above.len();
        // The code itself stays, because something may still have to be pasted into it.
        let marks = self.marks.clone();
        self.replace(end..end, Fragment::from_text(&format!("\n{signs}")));
        self.replace(start..start, above);
        let inside = |place: &Range<usize>| start <= place.start && place.end <= end;
        let marks = marks.into_iter().filter(|(_, place)| inside(place));
        let marks = marks.map(|(mark, place)| (mark, place.start + moved..place.end + moved));
        self.put_marks(marks.collect());
        self.selection = Selection {
            anchor: start + moved,
            head: end + moved,
        };
    }
}

/// Where a mark is after a part of the text was replaced. What's typed right at a mark comes after
/// it.
fn moved_mark(mark: &Range<usize>, edit: &Range<usize>, new: usize) -> Range<usize> {
    let shifted = |position: usize| position - edit.len() + new;
    if edit.start >= mark.end {
        return mark.clone();
    }
    if edit.end <= mark.start {
        return shifted(mark.start)..shifted(mark.end);
    }
    let end = if edit.end < mark.end {
        shifted(mark.end)
    } else {
        edit.start
    };
    let start = if mark.start < edit.start {
        mark.start
    } else {
        end.min(edit.start + new)
    };
    start..end
}

fn signs(style: Style) -> &'static str {
    match style {
        Style::STRONG => "**",
        Style::EMPHASIS => "*",
        Style::STRIKETHROUGH => "~~",
        _ => "`",
    }
}

/// Without the spaces at both ends. `None` if there's nothing else.
fn trimmed(text: &str, range: Range<usize>) -> Option<Range<usize>> {
    let part = &text[range.clone()];
    let start = range.end - part.trim_start().len();
    let end = range.start + part.trim_end().len();
    (start < end).then_some(start..end)
}
