//! A list to choose from, with a search. Everything in it works with the keyboard.

use std::{mem, ops::Range};

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    UniformListScrollHandle, Window,
    base::TestSupportExt as _,
    component::{
        ActiveTheme as _,
        input::{Input, InputEvent, InputState},
        scroll::Scrollbar,
    },
    div,
    prelude::FluentBuilder as _,
    px, uniform_list,
};

use super::{commands, icon::Icon, look::Look as _};

/// So many rows are visible at once.
const VISIBLE: usize = 12;

/// A row, as a multiple of the font's size.
const ROW: f32 = 2.2;

const NOTHING: &str = "Nothing found.";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    pub label: SharedString,
    /// Quieter, next to it.
    pub detail: SharedString,
    /// Nobody sees these, but a search finds them.
    pub words: SharedString,
    /// On the right, such as the keys that do the same.
    pub note: SharedString,
    /// Those with the same one belong together. It's shown as long as nobody searches.
    pub group: SharedString,
    pub is_current: bool,
}

pub enum Event {
    /// The user wants this one, by its place in the list that was given.
    Chosen(usize),
    /// The user is looking at another one now.
    Moved,
    /// The user wants none of them, or does something else now.
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    /// The group of this choice.
    Head(usize),
    Choice(usize),
}

pub struct Choices {
    all: Vec<Choice>,
    rows: Vec<Row>,
    /// A place in `rows`.
    selected: usize,
    search: Entity<InputState>,
    scroll: UniformListScrollHandle,
    /// Whether it had the keys in the last picture.
    had_focus: bool,
    /// What it says if there's nothing to choose from.
    empty: SharedString,
    /// Whether a search also shows which group each of them is in.
    names_groups: bool,
    _heard: Subscription,
}

impl EventEmitter<Event> for Choices {}

impl Focusable for Choices {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
}

impl Choices {
    pub fn new(
        placeholder: impl Into<SharedString>,
        all: Vec<Choice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let heard = cx.subscribe(&search, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => {
                this.find(cx);
                cx.emit(Event::Moved);
            }
            InputEvent::PressEnter { .. } => this.choose(cx),
            _ => {}
        });
        let mut choices = Self {
            all,
            rows: Vec::new(),
            selected: 0,
            search,
            scroll: UniformListScrollHandle::new(),
            had_focus: false,
            empty: NOTHING.into(),
            names_groups: false,
            _heard: heard,
        };
        choices.find(cx);
        choices
    }

    /// Two in different groups can have the same name. So whoever finds them with a search also sees the group.
    pub fn naming_groups(mut self) -> Self {
        self.names_groups = true;
        self
    }

    /// What the user is looking for.
    pub fn text(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_owned()
    }

    /// Somebody else is still looking, so nobody can say yet that there's nothing.
    pub fn set_looking(&mut self, is_looking: bool, cx: &mut Context<Self>) {
        self.empty = if is_looking { "Looking …" } else { NOTHING }.into();
        cx.notify();
    }

    /// There are other ones to choose from now.
    pub fn set(&mut self, all: Vec<Choice>, cx: &mut Context<Self>) {
        let selected = self.selected();
        self.all = all;
        self.find(cx);
        if let Some(selected) = selected {
            self.select(Row::Choice(selected));
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle(cx), cx);
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle(cx).is_focused(window)
    }

    /// What the user is looking at.
    pub fn selected(&self) -> Option<usize> {
        match self.rows.get(self.selected)? {
            Row::Choice(index) => Some(*index),
            Row::Head(_) => None,
        }
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        let search = self.search.read(cx).value().to_string();
        self.rows = find(&self.all, &search);
        let current = self.all.iter().position(|choice| choice.is_current);
        let first = self.rows.iter().find(|row| matches!(row, Row::Choice(_)));
        let first = first.copied();
        self.selected = 0;
        if let Some(row) = first {
            self.select(row);
        }
        if let (true, Some(current)) = (search.is_empty(), current) {
            self.select(Row::Choice(current));
        }
        cx.notify();
    }

    fn select(&mut self, row: Row) {
        if let Some(index) = self.rows.iter().position(|it| *it == row) {
            self.selected = index;
            self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
    }

    fn step(&mut self, is_next: bool, cx: &mut Context<Self>) {
        let is_choice = |index: &usize| matches!(self.rows[*index], Row::Choice(_));
        let there = match is_next {
            true => (self.selected + 1..self.rows.len()).find(is_choice),
            false => (0..self.selected).rev().find(is_choice),
        };
        if let Some(there) = there {
            self.selected = there;
            self.scroll.scroll_to_item(there, ScrollStrategy::Nearest);
            cx.emit(Event::Moved);
            cx.notify();
        }
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        if let Some(selected) = self.selected() {
            cx.emit(Event::Chosen(selected));
        }
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let line = div()
            .h(cx.space(ROW))
            .w_full()
            .px(cx.space(0.7))
            .flex()
            .items_center()
            .gap(cx.space(0.6));
        let choice = match self.rows[index] {
            Row::Head(choice) => {
                let head = line
                    .pt(cx.space(0.4))
                    .text_size(cx.smaller())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(cx.quiet());
                return head
                    .child(self.all[choice].group.clone())
                    .into_any_element();
            }
            Row::Choice(choice) => choice,
        };
        let Choice {
            label,
            mut detail,
            note,
            group,
            is_current,
            ..
        } = self.all[choice].clone();
        let has_heads = matches!(self.rows.first(), Some(Row::Head(_)));
        if self.names_groups && !has_heads && detail.is_empty() {
            detail = group;
        }
        line.id(("choice", choice))
            .test_support()
            .rounded(theme.radius)
            .text_size(cx.small())
            .map(|row| match index == self.selected {
                true => row.bg(theme.list_active),
                false => row.hover(|row| row.bg(theme.list_hover)),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap(cx.space(0.6))
                    .child(div().flex_none().child(label))
                    .child(div().truncate().text_color(cx.quiet()).child(detail)),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(cx.smaller())
                    .text_color(cx.quiet())
                    .child(note),
            )
            .when(is_current, |row| {
                row.child(Icon::Check.show(cx.space(1.0), theme.primary))
            })
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Event::Chosen(choice))))
            .into_any_element()
    }
}

/// The rows for a search. Without one, everything is there, with heads for the groups. What's only found by the words
/// that nobody sees comes last.
fn find(all: &[Choice], search: &str) -> Vec<Row> {
    let search = search.to_lowercase();
    let words: Vec<&str> = search.split_whitespace().collect();
    let has_all = |text: &str| words.iter().all(|word| text.contains(word));
    let (mut rows, mut others) = (Vec::new(), Vec::new());
    let mut group = &SharedString::default();
    for (index, choice) in all.iter().enumerate() {
        if words.is_empty() && choice.group != *group {
            group = &choice.group;
            rows.push(Row::Head(index));
        }
        let text = format!("{} {} {}", choice.label, choice.detail, choice.group);
        let text = text.to_lowercase();
        if has_all(&text) {
            rows.push(Row::Choice(index));
        } else if has_all(&format!("{text} {}", choice.words.to_lowercase())) {
            others.push(Row::Choice(index));
        }
    }
    rows.extend(others);
    rows
}

impl Render for Choices {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The keys go somewhere else now, for example to a dialog. GPUI only says that if the window is in front. If
        // it isn't, that alone is no reason to close this.
        let has_focus = self.has_focus(window, cx);
        if mem::replace(&mut self.had_focus, has_focus) && !has_focus {
            cx.emit(Event::Left);
        }
        let theme = cx.theme();
        let height = cx.space(ROW) * self.rows.len().clamp(1, VISIBLE) as f32;
        let margin = cx.space(0.4);
        let rows = uniform_list(
            "choices",
            self.rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let rows = range.map(|index| {
                    let row = this.row(index, cx);
                    div().w_full().px(margin).child(row)
                });
                rows.collect()
            }),
        );
        let is_empty = self.rows.is_empty();
        div()
            .key_context(commands::CHOICES)
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &commands::Previous, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &commands::Next, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &commands::Choose, _, cx| this.choose(cx)))
            .on_action(cx.listener(|_, _: &commands::Leave, _, cx| cx.emit(Event::Left)))
            .child(
                div()
                    .px(cx.space(0.3))
                    .py(cx.space(0.2))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        Input::new(&self.search)
                            .appearance(false)
                            .prefix(Icon::Search.show(cx.space(1.1), cx.quiet())),
                    ),
            )
            .child(
                div()
                    .relative()
                    .my(margin)
                    .h(height)
                    .when(is_empty, |list| {
                        list.child(
                            div()
                                .px(cx.space(1.1))
                                .py(cx.space(0.4))
                                .text_size(cx.small())
                                .text_color(cx.quiet())
                                .child(self.empty.clone()),
                        )
                    })
                    .child(rows.size_full().track_scroll(&self.scroll))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .left_auto()
                            .w(px(12.0))
                            .child(Scrollbar::vertical(&self.scroll)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_finds_every_word_and_hides_the_groups() {
        let choice = |label: &'static str, group: &'static str| Choice {
            label: label.into(),
            group: group.into(),
            ..Choice::default()
        };
        let all = [
            Choice {
                words: "find a place".into(),
                ..choice("New session", "Sessions")
            },
            choice("Find a session", "Sessions"),
            Choice {
                words: "options".into(),
                ..choice("Settings", "Sepulkit")
            },
        ];
        let everything = [
            Row::Head(0),
            Row::Choice(0),
            Row::Choice(1),
            Row::Head(2),
            Row::Choice(2),
        ];
        assert_eq!(find(&all, ""), everything);
        // What the user can read counts for more.
        assert_eq!(find(&all, "SESS find"), [Row::Choice(1), Row::Choice(0)]);
        assert_eq!(find(&all, "sepulkit"), [Row::Choice(2)]);
        assert_eq!(find(&all, "option"), [Row::Choice(2)]);
        assert_eq!(find(&all, "x"), []);
    }
}
