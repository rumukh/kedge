//! The recordings of a conversation. Each one is a line with its name and how long it is, and a click plays it. From
//! then on, it also says where somebody is in it, and a click there goes to another place.

use std::{cell::Cell, rc::Rc, time::Duration};

use gpui_kit::{
    component::{
        Sizable,
        button::{Button, ButtonVariants},
    },
    prelude::*,
    *,
};

use super::{
    Transcript,
    icon::Icon,
    images::space,
    palette::{Class, Palette},
    row::{RowView, sized},
};
use crate::{
    document::{Change, Content, Key, Row},
    recording::{Heard, Recording, State, progress, time},
    spot::Spot,
    want::Want,
    words,
};

/// The button and the line beside it, the space around them and between them, and how wide that gets, as multiples of
/// the font's size.
const LINE: f32 = 1.7;
const AROUND: f32 = 0.3;
const RIGHT: f32 = 0.7;
const BESIDE: f32 = 0.6;
const BETWEEN: f32 = 0.8;
const WIDEST: f32 = 32.0;

/// What the name and the track need together. With less than the first, the line only says where somebody is and not
/// how long it is, and with less than the second, it has no name. Whoever has started it has seen both.
const ENOUGH: f32 = 8.0;
const TIGHT: f32 = 5.0;

/// The space between two recordings.
const GAP: f32 = 0.3;

/// What stands for those that came before the ones that are shown.
const MORE: f32 = 2.0;

/// So far goes an arrow.
const JUMP: Duration = Duration::from_secs(5);

/// How high the recordings of a row are.
pub fn height(row: &Row, palette: &Palette) -> f32 {
    let count = row.content.recordings().len() as f32;
    let more = match row.content.hidden_recordings() {
        0 => 0.0,
        _ => MORE + GAP,
    };
    let lines = (LINE + AROUND * 2.0 + GAP) * count - GAP;
    f32::from(palette.size) * (lines + more).max(0.0)
}

impl Transcript {
    /// What the user hears, or why they don't, see [`Want::Play`]. While it plays, its row goes on by itself, so
    /// only changes have to be said. `None` if it's over.
    pub fn set_heard(&mut self, heard: Option<Heard>, cx: &mut Context<Self>) {
        if self.heard == heard {
            return;
        }
        let before = std::mem::replace(&mut self.heard, heard);
        if !self.heard.as_ref().is_some_and(Heard::plays) {
            // The user may be with another conversation, and then nothing else would end this.
            self.step = None;
        }
        let is_about = |row: &Row| {
            let mut all = before.iter().chain(&self.heard);
            all.any(|heard| heard.is_in(row.content.recordings()))
        };
        // Its words may need more space.
        let rows = self.document.rows().iter().enumerate();
        let rows = rows.filter(|(_, row)| is_about(row));
        let changes = rows.map(|(index, _)| Change {
            old: index..index + 1,
            new: 1,
        });
        let changes: Vec<Change> = changes.collect();
        self.apply(&changes, cx);
    }

    fn recording_at(&self, key: Key, spot: Spot) -> Option<Recording> {
        let Spot::Recording(number) = spot else {
            return None;
        };
        let content = &self.document.rows()[self.document.find(key)?].content;
        let index = number.checked_sub(content.hidden_recordings())?;
        content.recordings().get(index).cloned()
    }

    /// Plays it, or pauses it if it plays already.
    pub(super) fn play_or_pause(&self, key: Key, spot: Spot, cx: &mut Context<Self>) {
        let Some(recording) = self.recording_at(key, spot) else {
            return;
        };
        let heard = self.heard.as_ref();
        let heard = heard.filter(|it| it.source == recording.source);
        let from = match heard.map(|it| &it.state) {
            Some(State::Coming { .. } | State::Plays { .. }) => return cx.emit(Want::Pause),
            Some(State::Paused(at)) => *at,
            Some(State::Said { .. }) | None => Duration::ZERO,
        };
        cx.emit(Want::Play { recording, from });
    }

    /// The user has clicked on its track, this share of the way to its end.
    fn play_from(&self, key: Key, spot: Spot, share: f32, cx: &mut Context<Self>) {
        let Some(recording) = self.recording_at(key, spot) else {
            return;
        };
        if let Some(length) = length(&recording, self.heard.as_ref()) {
            let from = length.mul_f32(share.clamp(0.0, 1.0));
            cx.emit(Want::Play { recording, from });
        }
    }

    /// Goes a bit back or on in the recording that the keyboard has reached. Before anybody has started that,
    /// these keys mean nothing here.
    pub(super) fn jump(&self, is_later: bool, cx: &mut Context<Self>) {
        let recording = self.current;
        let recording = recording.and_then(|(key, spot)| self.recording_at(key, spot));
        let started = self.heard.as_ref().zip(recording).filter(|(heard, it)| {
            heard.source == it.source && !matches!(heard.state, State::Said { .. })
        });
        let Some((heard, recording)) = started else {
            return cx.propagate();
        };
        let at = heard.at(cx.background_executor().now());
        let from = match is_later {
            true => at + JUMP,
            false => at.saturating_sub(JUMP),
        };
        let from = from.min(length(&recording, Some(heard)).unwrap_or(from));
        cx.emit(Want::Play { recording, from });
    }
}

/// Whoever plays it knows better how long it is.
fn length(recording: &Recording, heard: Option<&Heard>) -> Option<Duration> {
    let heard = heard.filter(|it| it.source == recording.source);
    heard.and_then(|it| it.length).or(recording.length)
}

impl RowView {
    /// How often it has to be drawn, because a recording plays in there.
    pub(super) fn step(&self) -> Option<Duration> {
        let heard = self.heard().filter(|it| it.plays())?;
        let mut all = self.row().content.recordings().iter();
        let it = all.find(|it| it.source == heard.source)?;
        // More often, nobody would see it on the track, and the seconds should be right.
        let step = length(it, Some(heard)).unwrap_or(Duration::MAX) / 400;
        Some(step.clamp(Duration::from_millis(50), Duration::from_millis(250)))
    }

    /// The recordings of this row, below each other.
    pub(super) fn recordings(&self, window: &Window, cx: &App) -> Option<Div> {
        let content = &self.row().content;
        let (hidden, recordings) = (content.hidden_recordings(), content.recordings());
        if recordings.is_empty() {
            return None;
        }
        let palette = self.palette();
        let more = (hidden > 0).then(|| {
            let count = words::count(hidden, "more recording", "more recordings");
            let button = Button::new("more").label(format!("Show {count}"));
            let button = self.button(button.small().ghost(), Spot::Toggle, true);
            div().flex().child(button)
        });
        let all = recordings.iter().enumerate();
        let all = all.map(|(index, it)| self.recording(it, hidden + index, window, cx));
        let all: Vec<_> = all.collect();
        let column = div().w_full().flex().flex_col().gap(palette.space(GAP));
        Some(column.children(more).children(all))
    }

    fn recording(
        &self,
        recording: &Recording,
        number: usize,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        let palette = self.palette();
        let spot = Spot::Recording(number);
        let heard = self.heard().filter(|it| it.source == recording.source);
        let length = length(recording, heard);
        let state = heard.map(|heard| &heard.state);
        let is_on = heard.is_some_and(Heard::is_on);
        let (said, at) = match (state, heard) {
            (Some(State::Said { words, is_problem }), _) => (Some((words, *is_problem)), None),
            (_, heard) => (None, heard.map(|it| it.at(cx.background_executor().now()))),
        };

        let verb = if is_on { "Pause" } else { "Play" };
        let button = div()
            .debug_selector(|| format!("{verb} {number}"))
            .flex_none()
            .size(palette.space(LINE))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(palette.active.opacity(0.14))
            .child(match is_on {
                true => Icon::Pause.show(palette.space(1.0), palette.active),
                false => Icon::Play.show(palette.space(1.0), palette.active),
            });
        let name = SharedString::from(recording.name.clone());
        let name = sized(&palette.look(Class::Line))
            .min_w_0()
            .flex_shrink_1()
            .truncate()
            .child(name);
        // Before that, there's more room for its name, and it always begins at its start.
        let track = at.zip(length).map(|(at, length)| {
            let length = length.max(Duration::from_millis(1));
            let share = at.as_secs_f32() / length.as_secs_f32();
            self.track(spot, number, share.min(1.0))
        });
        let (times, room) = self.time(number, at, length, state, window);
        let line = div()
            .w_full()
            .h(palette.space(LINE))
            .flex()
            .items_center()
            .gap(palette.space(BETWEEN))
            .map(|line| match track {
                // Where somebody is in there says more than the end of a long name.
                Some(track) if room >= palette.space(TIGHT) => {
                    line.child(name.max_w(relative(0.5))).child(track)
                }
                Some(track) => line.child(track),
                None => line.child(name.flex_1()),
            })
            .children(times);
        let small = palette.look(Class::Small);
        let said = said.map(|(words, is_problem)| {
            let words = sized(&small)
                .w_full()
                .pb(palette.space(0.2))
                .child(SharedString::from(words.clone()));
            words.when(is_problem, |words| words.text_color(palette.danger))
        });

        let about = length.map_or(String::new(), |length| format!(", {}", time(length)));
        let words = match state {
            Some(State::Said { words, .. }) => format!(". {words}"),
            _ => String::new(),
        };
        let is_in_prompt = matches!(&*self.row().content, Content::Prompt(_));
        div()
            .id(("recording", number))
            .debug_selector(|| format!("recording {number}"))
            .role(accesskit::Role::Button)
            .aria_label(format!("{verb} {}{about}{words}", recording.name))
            .w_full()
            .max_w(palette.space(WIDEST))
            .flex()
            .gap(palette.space(BESIDE))
            .pl(palette.space(AROUND))
            .pr(palette.space(RIGHT))
            .py(palette.space(AROUND))
            .rounded(palette.radius)
            .border_1()
            .border_color(match self.is_at(spot) {
                true => palette.ring,
                false => palette.border,
            })
            .bg(match is_in_prompt {
                true => palette.background.opacity(0.7),
                false => palette.surface,
            })
            .hover(|style| style.bg(palette.hover))
            .cursor_pointer()
            // Otherwise, a selection would start here.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(self.act(spot))
            .child(button)
            .child(div().flex_1().min_w_0().child(line).children(said))
            .test_support()
            .into_any_element()
    }

    /// Where somebody is, and how long it is. That always has the same place, so nothing moves while it plays. Also
    /// returns how much room there is for the name and the track.
    fn time(
        &self,
        number: usize,
        at: Option<Duration>,
        length: Option<Duration>,
        state: Option<&State>,
        window: &Window,
    ) -> (Option<Div>, Pixels) {
        let palette = self.palette();
        let look = palette.look(Class::Small);
        let width = |text: String| {
            let run = [look.run(text.len())];
            let line = window
                .text_system()
                .shape_line(text.into(), look.size, &run, None);
            line.width
        };
        let show = |is_tight| {
            let text = match state {
                Some(State::Coming { is_slow: true, .. }) => "Loading…".to_owned(),
                _ => progress(at, length, is_tight),
            };
            let end = at.and(length);
            let longest = width(progress(end, length, is_tight)).max(width(text.clone()));
            (text, longest)
        };
        let all = space(self.row(), self.width(), palette).min(palette.space(WIDEST));
        let others = [AROUND, LINE, BESIDE, BETWEEN, BETWEEN, RIGHT].map(|it| palette.space(it));
        let all = others.into_iter().fold(all - px(2.0), |all, it| all - it);
        let (mut text, mut longest) = show(false);
        if all - longest < palette.space(ENOUGH) {
            (text, longest) = show(true);
        }
        let label = sized(&look)
            .debug_selector(|| format!("time {number}"))
            .flex_none()
            .w(longest.ceil());
        let label = (!text.is_empty()).then(|| label.flex().justify_end().child(text));
        (label, all - longest)
    }

    /// A line from the start to the end. `share` is where somebody is in there.
    fn track(&self, spot: Spot, number: usize, share: f32) -> Stateful<Div> {
        let palette = self.palette();
        let thick = palette.space(0.2).max(px(2.0));
        let (active, rest) = (palette.active, palette.text.opacity(0.18));
        let bar = |color: Hsla| {
            let bar = div().absolute().left_0().top(thick).h(thick);
            bar.rounded_full().bg(color)
        };
        let place = Rc::new(Cell::new(Bounds::default()));
        let remember = {
            let place = place.clone();
            canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| {})
        };
        let (transcript, key) = (self.shared().transcript.clone(), self.key());
        let go = move |event: &ClickEvent, _: &mut Window, cx: &mut App| {
            // The rest of the line pauses it.
            cx.stop_propagation();
            let place: Bounds<Pixels> = place.get();
            let share = (event.position().x - place.left()) / place.size.width.max(px(1.0));
            let _ = transcript.update(cx, |this, cx| this.play_from(key, spot, share, cx));
        };
        div()
            .id(("track", number))
            .debug_selector(|| format!("track {number}"))
            .relative()
            .flex_1()
            .min_w(palette.space(2.0))
            .h_full()
            .flex()
            .items_center()
            .on_click(go)
            .child(remember.absolute().inset_0())
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(thick * 3.0)
                    .child(bar(rest).w_full())
                    .child(bar(active).w(relative(share)))
                    .child(
                        div()
                            .absolute()
                            .left(relative(share))
                            .ml(thick * -1.5)
                            .size(thick * 3.0)
                            .rounded_full()
                            .bg(active),
                    ),
            )
    }
}
