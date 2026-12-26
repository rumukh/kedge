//! Draws a panel an extension described, with native controls.
//!
//! Extension code never runs in here. What the user types and scrolls is handled at once, and the
//! extension hears about it afterwards.

use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::{prelude::*, *};
use spike_protocol::ui::{Event, Gap, Item, Node, Panel, Style, Tone};

type Send = Rc<dyn Fn(Event)>;
type Painted = Rc<dyn Fn(u32, &mut App)>;
type Places = Rc<RefCell<HashMap<String, Bounds<Pixels>>>>;

/// A list never gets smaller than this. The panel scrolls instead.
const LIST_HEIGHT: Pixels = px(120.);

pub struct PanelView {
    version: u32,
    panel: Rc<Panel>,
    /// Newer than what is on screen. Only the latest one is ever drawn.
    next: Option<(u32, Panel)>,
    /// Counts the panels that were drawn.
    turn: u64,
    /// Only those that were drawn at least once. A long list may hold thousands.
    fields: HashMap<String, Field>,
    lists: HashMap<String, Rows>,
    send: Send,
    painted: Painted,
    /// Where each button and field was painted last, for tests that click on them.
    places: Option<Places>,
}

/// A text field. It belongs to the app: the user's text survives a new version of the extension.
struct Field {
    state: Entity<InputState>,
    placeholder: String,
    /// Counts what the user did. An extension that has seen fewer edits can't change the text.
    edits: u64,
    /// The panel it was last brought up to date with.
    turn: u64,
    _events: Subscription,
}

struct Rows {
    state: ListState,
    items: Arc<Vec<Item>>,
}

impl PanelView {
    /// `send` gets what the user does. `painted` is told the version each time the panel is painted
    /// anew.
    pub fn new(send: impl Fn(Event) + 'static, painted: impl Fn(u32, &mut App) + 'static) -> Self {
        let root = Node::Column {
            gap: Gap::Small,
            children: Vec::new(),
        };
        Self {
            version: 0,
            panel: Rc::new(Panel::new(String::new(), root)),
            next: None,
            turn: 0,
            fields: HashMap::new(),
            lists: HashMap::new(),
            send: Rc::new(send),
            painted: Rc::new(painted),
            places: None,
        }
    }

    /// Remembers from now on where controls are, so that a test can find them.
    pub fn track_places(&mut self) {
        self.places = Some(Rc::default());
    }

    pub fn place(&self, id: &str) -> Option<Bounds<Pixels>> {
        self.places.as_ref()?.borrow().get(id).copied()
    }

    fn note_place(&self, id: &str, control: AnyElement) -> AnyElement {
        let Some(places) = self.places.clone() else {
            return control;
        };
        let id = id.to_owned();
        let note = canvas(
            move |bounds, _, _| {
                places.borrow_mut().insert(id, bounds);
            },
            |_, (), _, _| (),
        );
        div()
            .relative()
            .child(control)
            .child(note.absolute().top_0().left_0().size_full())
            .into_any_element()
    }

    /// Shows this from the next frame on. `Panel::parse` has to have checked it.
    pub fn show(&mut self, version: u32, panel: Panel, cx: &mut Context<Self>) {
        self.next = Some((version, panel));
        cx.notify();
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn panel(&self) -> &Panel {
        &self.panel
    }

    /// The text in a field right now, whether or not the extension knows it yet.
    pub fn field(&self, id: &str, cx: &App) -> Option<SharedString> {
        Some(self.fields.get(id)?.state.read(cx).value())
    }

    /// Takes over the new panel. Fields and scroll positions stay where the ids are the same.
    /// This does nothing for every row of a list, because there may be thousands.
    fn take_over(&mut self, panel: Panel, cx: &mut Context<Self>) {
        self.turn += 1;
        self.fields.retain(|id, _| panel.inputs.contains(id));
        let mut lists = HashMap::new();
        self.update_lists(&panel.root, &mut lists);
        self.lists = lists;
        let old = std::mem::replace(&mut self.panel, Rc::new(panel));
        // Freeing thousands of rows takes a while, so not here.
        if let Some(old) = Rc::into_inner(old) {
            cx.background_executor()
                .spawn(async move { drop(old) })
                .detach();
        }
    }

    fn update_lists(&mut self, node: &Node, lists: &mut HashMap<String, Rows>) {
        match node {
            Node::Column { children, .. } | Node::Row { children, .. } => {
                for child in children {
                    self.update_lists(child, lists);
                }
            }
            Node::List { id, items, .. } => {
                let rows = match self.lists.remove(id) {
                    Some(mut rows) => {
                        rows.update(items);
                        rows
                    }
                    None => Rows::new(items),
                };
                lists.insert(id.clone(), rows);
            }
            Node::Text { .. } | Node::Button { .. } | Node::Input { .. } => {}
        }
    }

    /// The field for an input, made or brought up to date when it's drawn.
    fn field_for(
        &mut self,
        id: &str,
        value: Option<&str>,
        placeholder: &str,
        edit: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let turn = self.turn;
        let field = match self.fields.entry(id.to_owned()) {
            Entry::Occupied(entry) => {
                let field = entry.into_mut();
                if field.turn != turn {
                    field.update(value, placeholder, edit, window, cx);
                }
                field
            }
            Entry::Vacant(entry) => {
                entry.insert(Field::new(id, value, placeholder, edit, window, cx))
            }
        };
        field.turn = turn;
        field.state.clone()
    }

    fn draw(&mut self, node: &Node, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match node {
            Node::Column { gap, children } => {
                // Whatever holds a list gets the space that is left. The list scrolls inside it.
                let fills = holds_list(node);
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .gap(distance(*gap))
                    .when(fills, |column| column.flex_1())
                    .children(children.iter().map(|child| self.draw(child, window, cx)))
                    .into_any_element()
            }
            Node::Row { gap, children } => div()
                .flex()
                .items_center()
                .w_full()
                .gap(distance(*gap))
                .children(children.iter().map(|child| {
                    let grows = matches!(child, Node::Input { .. } | Node::Text { .. });
                    div()
                        .min_w_0()
                        .when(grows, |cell| cell.flex_1())
                        .child(self.draw(child, window, cx))
                }))
                .into_any_element(),
            Node::Text { value, tone, style } => {
                let text = div()
                    .min_w_0()
                    .text_color(colour(*tone, cx))
                    .child(SharedString::from(value.clone()));
                match style {
                    Style::Body => text.text_sm(),
                    Style::Heading => text.text_lg().font_weight(FontWeight::SEMIBOLD),
                    Style::Code => text
                        .text_sm()
                        .font_family(cx.theme().mono_font_family.clone()),
                }
                .into_any_element()
            }
            Node::Button {
                id,
                label,
                tone,
                disabled,
            } => {
                let (event, send) = (Event::Click { id: id.clone() }, Rc::clone(&self.send));
                let button = button(id, label, *tone, cx)
                    .disabled(*disabled)
                    .on_click(move |_, _, _| send(event.clone()));
                self.note_place(id, button.into_any_element())
            }
            Node::Input {
                id,
                label,
                value,
                placeholder,
                disabled,
                edit,
            } => {
                let state = self.field_for(id, value.as_deref(), placeholder, *edit, window, cx);
                let input = Input::new(&state)
                    .small()
                    .aria_label(label.clone())
                    .disabled(*disabled);
                self.note_place(id, input.into_any_element())
            }
            Node::List {
                id, items, empty, ..
            } if items.is_empty() => div()
                .id(SharedString::from(id.clone()))
                .flex_1()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(SharedString::from(empty.clone()))
                .into_any_element(),
            Node::List { id, selectable, .. } => match self.lists.get(id) {
                Some(rows) => self.draw_list(id, rows, *selectable, cx),
                None => Empty.into_any_element(),
            },
        }
    }

    /// Only the rows in view are drawn.
    fn draw_list(
        &self,
        id: &str,
        rows: &Rows,
        selectable: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (view, items) = (cx.entity(), Arc::clone(&rows.items));
        let id: SharedString = id.to_owned().into();
        let name = id.clone();
        let draw_row = move |index: usize, window: &mut Window, cx: &mut App| {
            let Some(item) = items.get(index) else {
                return Empty.into_any_element();
            };
            let (event, name) = (item.key.clone(), name.clone());
            view.update(cx, |this, cx| {
                let send = Rc::clone(&this.send);
                let hover = cx.theme().list_hover;
                div()
                    .id(SharedString::from(item.key.clone()))
                    .w_full()
                    .py_1()
                    .children(
                        item.content
                            .as_ref()
                            .map(|content| this.draw(content, window, cx)),
                    )
                    .when(selectable, |row| {
                        row.hover(move |row| row.bg(hover))
                            .on_click(move |_, _, _| {
                                send(Event::Select {
                                    id: name.to_string(),
                                    key: event.clone(),
                                });
                            })
                    })
                    .into_any_element()
            })
        };
        div()
            .id(id)
            .flex_1()
            .min_h(LIST_HEIGHT)
            .child(list(rows.state.clone(), draw_row).size_full())
            .into_any_element()
    }
}

impl Render for PanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((version, panel)) = self.next.take() {
            self.version = version;
            self.take_over(panel, cx);
        }
        let panel = Rc::clone(&self.panel);
        let (version, painted) = (self.version, Rc::clone(&self.painted));
        div()
            .id("panel")
            .size_full()
            .flex()
            .flex_col()
            .p_3()
            .overflow_y_scroll()
            .child(canvas(|_, _, _| (), move |_, (), _, cx| painted(version, cx)).size_0())
            .child(self.draw(&panel.root, window, cx))
    }
}

impl Field {
    fn new(
        id: &str,
        value: Option<&str>,
        placeholder: &str,
        edits: u64,
        window: &mut Window,
        cx: &mut Context<PanelView>,
    ) -> Self {
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder.to_owned())
                .default_value(value.unwrap_or_default().to_owned())
        });
        let id = id.to_owned();
        let events = cx.subscribe(&state, move |this: &mut PanelView, state, event, cx| {
            let Some(field) = this.fields.get_mut(&id) else {
                return;
            };
            let (id, value) = (id.clone(), state.read(cx).value().to_string());
            match event {
                InputEvent::Change => {
                    field.edits += 1;
                    (this.send)(Event::Change {
                        id,
                        value,
                        edit: field.edits,
                    });
                }
                InputEvent::PressEnter { .. } => {
                    (this.send)(Event::Submit {
                        id,
                        value,
                        edit: field.edits,
                    });
                }
                InputEvent::Focus | InputEvent::Blur => {}
            }
        });
        Self {
            state,
            placeholder: placeholder.to_owned(),
            edits,
            turn: 0,
            _events: events,
        }
    }

    fn update(
        &mut self,
        value: Option<&str>,
        placeholder: &str,
        edit: u64,
        window: &mut Window,
        cx: &mut Context<PanelView>,
    ) {
        self.state.update(cx, |state, cx| {
            if self.placeholder != placeholder {
                self.placeholder = placeholder.to_owned();
                state.set_placeholder(placeholder.to_owned(), window, cx);
            }
            // The user is ahead: the extension answered to an older text.
            if let Some(value) = value
                && edit >= self.edits
                && state.value() != value
            {
                state.set_value(value.to_owned(), window, cx);
            }
        });
    }
}

impl Rows {
    fn new(items: &Arc<Vec<Item>>) -> Self {
        Self {
            state: ListState::new(items.len(), ListAlignment::Top, px(200.)),
            items: Arc::clone(items),
        }
    }

    /// Keeps the scroll position. Rows are recognised by their key.
    fn update(&mut self, items: &Arc<Vec<Item>>) {
        let (old, new) = changed(&self.items, items, |a, b| a.key == b.key);
        if old.len() != new.len() || !old.is_empty() {
            self.state.splice(old, new.len());
        }
        let (old, new) = changed(&self.items, items, |a, b| a == b);
        if old.len() == new.len() && !new.is_empty() {
            // The same rows with other content may have another height.
            self.state.remeasure_items(new);
        }
        self.items = Arc::clone(items);
    }
}

/// The parts that differ, after leaving out what is the same at the start and at the end.
fn changed(
    old: &[Item],
    new: &[Item],
    same: impl Fn(&Item, &Item) -> bool,
) -> (Range<usize>, Range<usize>) {
    let start = old.iter().zip(new).take_while(|(a, b)| same(a, b)).count();
    let (old_rest, new_rest) = (&old[start..], &new[start..]);
    let end = old_rest
        .iter()
        .rev()
        .zip(new_rest.iter().rev())
        .take_while(|(a, b)| same(a, b));
    let end = end.count();
    (start..old.len() - end, start..new.len() - end)
}

/// One box around the label. The keyboard, the focus and screen readers are gpui-kit's part. Its
/// ready-made button looks the same but takes three times as long to draw.
fn button(id: &str, label: &str, tone: Tone, cx: &App) -> Button {
    let theme = cx.theme();
    let clear = gpui_kit::transparent_black();
    let (normal, hover, active, text, border) = match tone {
        Tone::Normal => (
            clear,
            theme.secondary_hover,
            theme.secondary_active,
            theme.foreground,
            theme.border,
        ),
        Tone::Muted => (
            clear,
            theme.secondary_hover,
            theme.secondary_active,
            theme.muted_foreground,
            clear,
        ),
        Tone::Accent => (
            theme.primary,
            theme.primary_hover,
            theme.primary_active,
            theme.primary_foreground,
            clear,
        ),
        Tone::Good => (
            theme.success,
            theme.success_hover,
            theme.success_active,
            theme.success_foreground,
            clear,
        ),
        Tone::Warning => (
            theme.warning,
            theme.warning_hover,
            theme.warning_active,
            theme.warning_foreground,
            clear,
        ),
        Tone::Bad => (
            theme.danger,
            theme.danger_hover,
            theme.danger_active,
            theme.danger_foreground,
            clear,
        ),
    };
    let (ring, faded) = (theme.ring, text.opacity(0.5));
    let label = SharedString::from(label.to_owned());
    Button::new(SharedString::from(id.to_owned()))
        .accessibility_label(label.clone())
        .flex_shrink_0()
        .h_6()
        .px_2()
        .text_sm()
        .whitespace_nowrap()
        .rounded(theme.radius)
        .border_1()
        .border_color(border)
        .bg(normal)
        .text_color(text)
        .hover(|style| style.bg(hover))
        .active(|style| style.bg(active))
        .focus_visible(|style| style.border_color(ring))
        .styles(|styles| styles.disabled(|style| style.text_color(faded)))
        .child(label)
}

fn holds_list(node: &Node) -> bool {
    match node {
        Node::List { .. } => true,
        Node::Column { children, .. } => children.iter().any(holds_list),
        _ => false,
    }
}

fn distance(gap: Gap) -> Pixels {
    match gap {
        Gap::None => px(0.),
        Gap::Small => px(6.),
        Gap::Medium => px(12.),
        Gap::Large => px(24.),
    }
}

fn colour(tone: Tone, cx: &App) -> Hsla {
    let theme = cx.theme();
    match tone {
        Tone::Normal => theme.foreground,
        Tone::Muted => theme.muted_foreground,
        Tone::Accent => theme.primary,
        Tone::Good => theme.success,
        Tone::Warning => theme.warning,
        Tone::Bad => theme.danger,
    }
}

#[cfg(test)]
mod tests {
    // Not everything: gpui-kit has a `test` attribute of its own.
    use super::Item;

    fn items(keys: &str) -> Vec<Item> {
        keys.chars()
            .map(|key| Item {
                key: key.into(),
                content: None,
            })
            .collect()
    }

    #[test]
    fn finds_the_rows_that_changed() {
        let changed =
            |old: &str, new: &str| super::changed(&items(old), &items(new), |a, b| a.key == b.key);
        assert_eq!(changed("abc", "abc"), (3..3, 3..3));
        assert_eq!(changed("abc", "abxc"), (2..2, 2..3));
        assert_eq!(changed("abc", "ac"), (1..2, 1..1));
        assert_eq!(changed("abc", "xyz"), (0..3, 0..3));
        assert_eq!(changed("", "ab"), (0..0, 0..2));
        assert_eq!(changed("aa", "aaa"), (2..2, 2..3));
    }
}
