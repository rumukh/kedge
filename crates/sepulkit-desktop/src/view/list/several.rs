//! Selecting several sessions in the list, to archive or to delete them at once.
//!
//! Ctrl or Shift with a click begins that, or the menu of a row. From then on, each row has a box. A click on the row
//! still shows its session, so the user can have a look before they decide. Nothing moves until it's over.

use std::time::Instant;

use gpui_kit::{
    App, ClickEvent, Context, Div, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Role, ScrollStrategy, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window,
    accesskit::Toggled,
    base::TestSupportExt as _,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use super::{INDENT, LEFT, List, Wanted};
use crate::{
    key::SessionKey,
    sessions::Row,
    several::{Fate, Mark, Several, Share},
    view::{
        commands::{self, tip},
        icon::Icon,
        look::Look as _,
    },
};

/// As long as the user selects sessions.
pub(super) struct Selecting {
    several: Several,
    /// Has the keys.
    focus: FocusHandle,
}

impl List {
    pub fn is_selecting(&self) -> bool {
        self.selecting.is_some()
    }

    /// Begins, or gives the keys back to the list.
    pub fn select_from_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_at_once(cx);
        let here = self.rows.iter().position(|row| self.is_current(row));
        let here = here.or_else(|| self.rows.iter().position(|row| Mark::of(row).is_some()));
        self.begin(window, cx);
        if let Some(here) = here {
            self.with_several(|several, rows| several.go_to(&rows[here]));
            self.reveal(here, cx);
        }
    }

    /// Also gives the keys to the list.
    fn begin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selecting = self.selecting.get_or_insert_with(|| Selecting {
            several: Several::default(),
            focus: cx.focus_handle(),
        });
        window.focus(&selecting.focus, cx);
        cx.notify();
    }

    /// Nothing happens if the user doesn't select anything.
    fn with_several(&mut self, work: impl FnOnce(&mut Several, &[Row])) {
        if let Some(selecting) = &mut self.selecting {
            work(&mut selecting.several, &self.rows);
        }
    }

    /// The user has looked at a session, and goes on.
    pub fn take_keys_back(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(selecting) = &self.selecting {
            window.focus(&selecting.focus, cx);
            cx.notify();
        }
    }

    pub fn end_selecting(&mut self, cx: &mut Context<Self>) {
        if self.selecting.take().is_some() {
            self.is_old = true;
            cx.notify();
        }
    }

    /// Whether this click on a row is about selecting. If it is, it's done.
    pub(super) fn has_selected(
        &mut self,
        index: usize,
        click: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = click.modifiers();
        let is_range = modifiers.shift;
        let is_it = is_range || modifiers.secondary(cx);
        let row = index - self.unsent.len();
        if is_it {
            if is_range && !self.is_selecting() {
                // It goes from the session on the screen to this one.
                let here = self.rows.iter().position(|row| self.is_current(row));
                self.begin(window, cx);
                if let Some(here) = here {
                    self.with_several(|several, rows| several.go_to(&rows[here]));
                }
            }
            self.select(row, is_range, window, cx);
        } else {
            self.with_several(|several, rows| several.go_to(&rows[row]));
        }
        is_it
    }

    pub(super) fn select(
        &mut self,
        row: usize,
        is_range: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin(window, cx);
        self.with_several(|several, rows| match is_range {
            true => several.extend_to(rows, row),
            false => several.toggle(&rows[row]),
        });
    }

    fn reveal(&self, row: usize, cx: &mut Context<Self>) {
        let index = self.unsent.len() + row;
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// The row that the keys are at.
    fn row_of_keys(&self) -> Option<usize> {
        self.selecting.as_ref()?.several.at(&self.rows)
    }

    /// Goes to the next row with a session, or to the one before. `extends` also selects it.
    fn step(&mut self, is_next: bool, extends: bool, cx: &mut Context<Self>) {
        let at = self.row_of_keys();
        let rows = self.rows.iter().enumerate();
        let rows = rows.filter(|(_, row)| Mark::of(row).is_some());
        let mut rows = rows.map(|(index, _)| index);
        let next = match (at, is_next) {
            (None, _) => rows.next(),
            (Some(at), true) => rows.find(|index| *index > at),
            (Some(at), false) => rows.take_while(|index| *index < at).last(),
        };
        if let Some(next) = next {
            self.with_several(|several, rows| match extends {
                true => several.extend_to(rows, next),
                false => several.go_to(&rows[next]),
            });
            self.reveal(next, cx);
        }
    }

    /// Does what a click on this row does.
    fn open_at_keys(&mut self, cx: &mut Context<Self>) {
        let row = self.row_of_keys().map(|row| &self.rows[row]);
        let key = match row {
            Some(Row::Runs(runs)) => Some(&runs.first),
            Some(Row::Talk(key, _)) => Some(key),
            Some(row) => row.target(),
            None => None,
        };
        if let Some(key) = key.cloned() {
            cx.emit(Wanted::Open(key));
        }
    }

    /// Shows what's below the row that the keys are at, or hides it.
    fn open_below(&mut self, should_open: bool, cx: &mut Context<Self>) {
        let Some(row) = self.row_of_keys().map(|row| self.rows[row].clone()) else {
            return;
        };
        match row {
            Row::Session(member) | Row::Run(member) => {
                let is_open = member.below.as_ref().map(|below| below.is_open);
                if is_open == Some(!should_open) {
                    self.toggle_below(&member.key, cx);
                }
            }
            Row::Runs(runs) if runs.is_open != should_open => self.toggle_runs(&runs.key, cx),
            Row::Lost(lost) if lost.is_open != should_open => self.toggle_runs(&lost.key, cx),
            _ => {}
        }
    }

    /// From top to bottom, without those that somebody else has deleted in the meantime.
    fn selected(&self, cx: &App) -> Vec<SessionKey> {
        let Some(selecting) = &self.selecting else {
            return Vec::new();
        };
        let hosts = self.hosts.read(cx);
        let mut all = selecting.several.in_order(&self.rows);
        all.retain(|key| hosts.entry(key).is_some());
        all
    }

    /// What can be done with them, at the lower end of the list.
    pub(super) fn bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.selecting.as_ref()?;
        let all = self.selected(cx);
        let (hosts, now) = (self.hosts.read(cx), Instant::now());
        // What's on a device that isn't there can't go.
        let refusal = all.iter().find_map(|key| hosts.get(&key.host).refusal(now));
        let is_refused = refusal.is_some();
        let is_ready = !all.is_empty() && !is_refused;
        let (archive, fate) = match self.wish.shows_archived {
            true => ("Take back", Fate::TakeBack),
            false => ("Archive", Fate::Archive),
        };
        let about = refusal.unwrap_or_else(|| match all.len() {
            0 => "Select sessions".to_owned(),
            number => format!("{number} selected"),
        });
        let about = SharedString::from(about);
        let theme = cx.theme();
        let text = div()
            .id("selected")
            .test_support()
            .role(Role::Status)
            .aria_label(about.clone())
            .flex_1()
            .min_w_0()
            .truncate()
            .when(is_refused, |text| text.text_color(theme.warning))
            .child(about);
        let archive = Button::new("archive-selected")
            .xsmall()
            .outline()
            .label(archive)
            .disabled(!is_ready)
            .tooltip(tip(archive, &commands::Archive))
            .on_click(cx.listener(move |this, _, _, cx| this.decide(fate, cx)));
        let delete = Button::new("delete-selected")
            .xsmall()
            .outline()
            .label("Delete…")
            .disabled(!is_ready)
            .tooltip("Delete  Del")
            .on_click(cx.listener(|this, _, _, cx| this.decide(Fate::Delete, cx)));
        let end = Button::new("end-selecting")
            .xsmall()
            .ghost()
            .icon(Icon::Close.in_button())
            .tooltip("Select nothing  Esc")
            .on_click(cx.listener(|this, _, _, cx| {
                this.end_selecting(cx);
                cx.emit(Wanted::Leave);
            }));
        let bar = div()
            .flex_none()
            .px(cx.space(0.8))
            .py(cx.space(0.5))
            .flex()
            .items_center()
            .gap(cx.space(0.35))
            .border_t_1()
            .border_color(theme.sidebar_border)
            .text_size(cx.small())
            .child(text);
        Some(bar.child(archive).child(delete).child(end))
    }

    /// Nobody has to confirm what they can take back. But what runs in the background doesn't come back from the
    /// archive.
    fn decide(&mut self, fate: Fate, cx: &mut Context<Self>) {
        let all = self.selected(cx);
        if all.is_empty() {
            return;
        }
        let hosts = self.hosts.read(cx);
        let has_running = |key| hosts.entry(key).is_some_and(|entry| entry.has_running);
        let ends_something = fate == Fate::Archive && all.iter().any(has_running);
        if fate == Fate::Delete || ends_something {
            return cx.emit(Wanted::Ask(fate, all));
        }
        cx.emit(Wanted::Archive(all, fate == Fate::Archive));
        self.end_selecting(cx);
        cx.emit(Wanted::Leave);
    }

    /// The box in front of a row. What's around it also belongs to it.
    pub(super) fn select_box(
        &self,
        row: &Row,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let share = self.selecting.as_ref()?.several.share_of(row);
        let theme = cx.theme();
        let size = cx.space(0.95);
        let (toggled, mark) = match share {
            Share::Nothing => (Toggled::False, None),
            Share::Some => (Toggled::Mixed, Some(Icon::Less)),
            Share::All => (Toggled::True, Some(Icon::Check)),
        };
        let mark = mark.map(|icon| icon.show(size * 0.85, theme.primary_foreground));
        let is_on = mark.is_some();
        let select = div()
            .size(size)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .border_1()
            .border_color(if is_on { theme.primary } else { cx.quiet() })
            .when(is_on, |it| it.bg(theme.primary))
            .children(mark);
        let row = index - self.unsent.len();
        let around = div()
            .id(("select", index))
            .test_support()
            .role(Role::CheckBox)
            .aria_label("Select")
            .aria_toggled(toggled)
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .w(cx.space(LEFT + INDENT - 0.2))
            .pl(cx.space(LEFT))
            .flex()
            .items_center()
            .child(select)
            .on_click(cx.listener(move |this, click: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.select(row, click.modifiers().shift, window, cx);
            }));
        Some(around)
    }

    /// Shows that the keys are at this row.
    pub(super) fn ring(&self, index: usize, window: &Window, cx: &App) -> Option<Div> {
        let selecting = self.selecting.as_ref()?;
        let has_keys = selecting.focus.is_focused(window);
        let at = self.row_of_keys().filter(|_| has_keys)?;
        (at + self.unsent.len() == index).then(|| {
            div()
                .absolute()
                .inset_0()
                .rounded(cx.theme().radius)
                .border_1()
                .border_color(cx.theme().ring)
        })
    }

    /// The keys that work meanwhile.
    pub(super) fn with_keys(&self, rows: Div, cx: &mut Context<Self>) -> Div {
        let Some(selecting) = &self.selecting else {
            return rows;
        };
        rows.track_focus(&selecting.focus)
            .key_context(commands::SELECTING)
            .on_action(cx.listener(|this, _: &commands::Previous, _, cx| {
                this.step(false, false, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::Next, _, cx| this.step(true, false, cx)))
            .on_action(cx.listener(|this, _: &commands::SelectPrevious, _, cx| {
                this.step(false, true, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::SelectNext, _, cx| {
                this.step(true, true, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::SelectThis, window, cx| {
                if let Some(at) = this.row_of_keys() {
                    this.select(at, false, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &commands::Choose, _, cx| this.open_at_keys(cx)))
            .on_action(cx.listener(|this, _: &commands::GoRight, _, cx| {
                this.open_below(true, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::GoLeft, _, cx| {
                this.open_below(false, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::SelectAll, _, cx| {
                this.with_several(Several::select_all);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &commands::Remove, _, cx| {
                this.decide(Fate::Delete, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::Archive, _, cx| {
                let fate = match this.wish.shows_archived {
                    true => Fate::TakeBack,
                    false => Fate::Archive,
                };
                this.decide(fate, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::Leave, _, cx| {
                this.end_selecting(cx);
                cx.emit(Wanted::Leave);
            }))
    }
}
