//! The look of the whole app: colours, fonts and sizes.
//!
//! It's gpui-kit's theme, which the prompt editor and the transcript use, too. So this is the only
//! place that decides about any of it. The window should be calm enough for a whole day: greys
//! with one colour, no pure black or white behind long texts, and colour only where it means
//! something.

#[cfg(windows)]
use std::path::Path;
use std::rc::Rc;

use gpui_kit::{
    AnyElement, AnyView, App, ClickEvent, Hsla, IntoElement as _, ParentElement as _, Pixels,
    SharedString, Styled as _, Window, WindowAppearance,
    component::{
        ActiveTheme as _, Sizable as _, Theme, ThemeConfig, ThemeMode, button::Button,
        input::CursorBlink, tooltip::Tooltip,
    },
    div, px,
};
use serde_json::json;

use super::system;
use crate::{
    settings::{Appearance, Settings},
    theme::{self, Colors},
};

/// The font of the system, and the one for code that all of them have.
#[cfg(target_os = "macos")]
const FONTS: (&str, &str) = (".SystemUIFont", "Menlo");
#[cfg(not(any(windows, target_os = "macos")))]
const FONTS: (&str, &str) = (".SystemUIFont", "DejaVu Sans Mono");

/// Windows 11 has the first one of each.
#[cfg(windows)]
const TEXT_FONTS: [(&str, &str); 2] = [
    ("SegUIVar.ttf", "Segoe UI Variable Text"),
    ("segoeui.ttf", "Segoe UI"),
];
#[cfg(windows)]
const CODE_FONTS: [(&str, &str); 2] = [
    ("CascadiaMono.ttf", "Cascadia Mono"),
    ("consola.ttf", "Consolas"),
];

/// The names of the fonts that this computer has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fonts {
    text: SharedString,
    code: SharedString,
}

impl Fonts {
    #[cfg(not(windows))]
    pub fn find() -> Self {
        let (text, code) = FONTS;
        Self {
            text: text.into(),
            code: code.into(),
        }
    }

    /// Looks at the disk. That's much faster than asking Windows for all fonts, which gpui-kit does
    /// if nobody tells it.
    #[cfg(windows)]
    pub fn find() -> Self {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let folder = Path::new(&root).join("Fonts");
        let find = |fonts: [(&str, &'static str); 2]| {
            let [first, last] = fonts;
            let is_there = folder.join(first.0).exists();
            if is_there { first.1 } else { last.1 }
        };
        Self {
            text: find(TEXT_FONTS).into(),
            code: find(CODE_FONTS).into(),
        }
    }
}

impl gpui_kit::Global for Fonts {}

/// Call this before gpui-kit's own `init`, so that it doesn't look for fonts.
pub fn prepare(fonts: Fonts, settings: &Settings, cx: &mut App) {
    let mut theme = Theme::default();
    theme.cursor_blink = blink();
    theme.light_theme = config(ThemeMode::Light, &fonts, settings);
    theme.dark_theme = config(ThemeMode::Dark, &fonts, settings);
    cx.set_global(theme);
    cx.set_global(fonts);
}

/// Shows everything as the user wants it.
pub fn apply(settings: &Settings, system: WindowAppearance, cx: &mut App) {
    let fonts = cx.global::<Fonts>().clone();
    let theme = Theme::global_mut(cx);
    theme.light_theme = config(ThemeMode::Light, &fonts, settings);
    theme.dark_theme = config(ThemeMode::Dark, &fonts, settings);
    let mode = match settings.appearance {
        Appearance::Light => ThemeMode::Light,
        Appearance::Dark => ThemeMode::Dark,
        Appearance::System => system.into(),
    };
    Theme::change(mode, None, cx);
}

/// The whole window is drawn anew each time, so it matters that the cursor stops at some point.
fn blink() -> CursorBlink {
    let (interval, timeout) = system::caret();
    let blink = CursorBlink::blinking(interval.unwrap_or_default());
    match timeout {
        Some(timeout) => blink.with_idle_timeout(timeout),
        None => blink,
    }
}

fn config(mode: ThemeMode, fonts: &Fonts, settings: &Settings) -> Rc<ThemeConfig> {
    let size = settings.text.pixels();
    let (name, mut colors, mut code) = match mode {
        ThemeMode::Light => ("Sepulkit light", light(), light_code()),
        ThemeMode::Dark => ("Sepulkit dark", dark(), dark_code()),
    };
    let chosen = settings.theme(mode == ThemeMode::Dark);
    if let Some(chosen) = chosen.filter(|chosen| !chosen.is_off && !settings.safe_mode) {
        theme::apply(&chosen.theme, &mut colors, &mut code);
    }
    let config = json!({
        "name": name,
        "mode": mode.name(),
        "font.family": fonts.text,
        "font.size": size,
        "mono_font.family": fonts.code,
        // Letters of code look larger than others of the same size.
        "mono_font.size": (size * 0.88 * 2.0).round() / 2.0,
        "radius": 6,
        "radius.lg": 10,
        "shadow": true,
        "colors": colors,
        "highlight": { "syntax": code },
    });
    let config: Result<ThemeConfig, _> = serde_json::from_value(config);
    Rc::new(config.expect("the theme is complete"))
}

fn light() -> Colors {
    colors(&[
        ("background", "#fdfdfd"),
        ("foreground", "#1f2327"),
        ("muted.background", "#f1f2f4"),
        ("muted.foreground", "#62696f"),
        ("border", "#e2e4e7"),
        ("input.border", "#cfd3d7"),
        ("caret", "#1b6985"),
        ("ring", "#1b6985"),
        ("selection.background", "#1b698538"),
        ("link", "#165d77"),
        ("link.hover", "#0f485d"),
        ("link.active", "#0f485d"),
        ("primary.background", "#1b6985"),
        ("primary.hover.background", "#175b74"),
        ("primary.active.background", "#134d62"),
        ("primary.foreground", "#ffffff"),
        ("secondary.background", "#e9ebee"),
        ("secondary.hover.background", "#e0e3e7"),
        ("secondary.active.background", "#d5d9de"),
        ("secondary.foreground", "#1f2327"),
        ("accent.background", "#e6eef2"),
        ("accent.foreground", "#1f2327"),
        ("danger.background", "#b43a2e"),
        ("danger.hover.background", "#9e3227"),
        ("danger.active.background", "#892a20"),
        ("danger.foreground", "#ffffff"),
        ("warning.background", "#a86400"),
        ("warning.hover.background", "#925700"),
        ("warning.active.background", "#7d4a00"),
        ("warning.foreground", "#ffffff"),
        ("success.background", "#2c7a4b"),
        ("success.foreground", "#ffffff"),
        ("info.background", "#1b6985"),
        ("info.foreground", "#ffffff"),
        ("popover.background", "#ffffff"),
        ("popover.foreground", "#1f2327"),
        ("list.background", "#00000000"),
        ("list.hover.background", "#1f23270d"),
        ("list.active.background", "#1b69851f"),
        ("list.active.border", "#00000000"),
        ("sidebar.background", "#f3f4f6"),
        ("sidebar.foreground", "#2b3035"),
        ("sidebar.accent.background", "#e1e6ea"),
        ("sidebar.accent.foreground", "#1f2327"),
        ("sidebar.border", "#e2e4e7"),
        ("title_bar.background", "#f3f4f6"),
        ("title_bar.border", "#e2e4e7"),
        ("scrollbar.background", "#00000000"),
        ("scrollbar.thumb.background", "#1f232740"),
        ("scrollbar.thumb.hover.background", "#1f232766"),
        ("switch.background", "#c3c8cd"),
        ("drag.border", "#1b6985"),
        ("drop_target.background", "#1b69851f"),
        ("overlay", "#1f232740"),
        ("base.blue", "#165d77"),
        ("base.red", "#b43a2e"),
        ("base.green", "#2c7a4b"),
        ("base.yellow", "#a86400"),
        // Behind what the user is looking for.
        ("base.yellow.light", "#ffe899"),
    ])
}

fn dark() -> Colors {
    colors(&[
        ("background", "#1c1e21"),
        ("foreground", "#dcdfe3"),
        ("muted.background", "#27292d"),
        ("muted.foreground", "#989fa7"),
        ("border", "#303338"),
        ("input.border", "#42464c"),
        ("caret", "#7dbdd3"),
        ("ring", "#6fb3ca"),
        ("selection.background", "#6fb3ca47"),
        ("link", "#85c3d8"),
        ("link.hover", "#a5d6e6"),
        ("link.active", "#a5d6e6"),
        ("primary.background", "#6fb3ca"),
        ("primary.hover.background", "#82c0d5"),
        ("primary.active.background", "#5ea3ba"),
        ("primary.foreground", "#10181c"),
        ("secondary.background", "#303338"),
        ("secondary.hover.background", "#383c42"),
        ("secondary.active.background", "#42464c"),
        ("secondary.foreground", "#dcdfe3"),
        ("accent.background", "#2c3a41"),
        ("accent.foreground", "#e7eaed"),
        ("danger.background", "#e07b6d"),
        ("danger.hover.background", "#e98d80"),
        ("danger.active.background", "#cf6a5c"),
        ("danger.foreground", "#1d0f0d"),
        ("warning.background", "#dda54a"),
        ("warning.hover.background", "#e6b363"),
        ("warning.active.background", "#c99239"),
        ("warning.foreground", "#1d1507"),
        ("success.background", "#74ba8c"),
        ("success.foreground", "#0d1911"),
        ("info.background", "#6fb3ca"),
        ("info.foreground", "#10181c"),
        ("popover.background", "#25272b"),
        ("popover.foreground", "#dcdfe3"),
        ("list.background", "#00000000"),
        ("list.hover.background", "#ffffff0d"),
        ("list.active.background", "#6fb3ca29"),
        ("list.active.border", "#00000000"),
        ("sidebar.background", "#16181a"),
        ("sidebar.foreground", "#c8ccd1"),
        ("sidebar.accent.background", "#282b2f"),
        ("sidebar.accent.foreground", "#eceef0"),
        ("sidebar.border", "#26292d"),
        ("title_bar.background", "#16181a"),
        ("title_bar.border", "#26292d"),
        ("scrollbar.background", "#00000000"),
        ("scrollbar.thumb.background", "#ffffff38"),
        ("scrollbar.thumb.hover.background", "#ffffff5c"),
        ("switch.background", "#4a4f55"),
        ("drag.border", "#6fb3ca"),
        ("drop_target.background", "#6fb3ca29"),
        ("overlay", "#00000066"),
        ("base.blue", "#85c3d8"),
        ("base.red", "#e07b6d"),
        ("base.green", "#74ba8c"),
        ("base.yellow", "#dda54a"),
        ("base.yellow.light", "#4d3f17"),
    ])
}

fn colors(colors: &[(&str, &str)]) -> Colors {
    let colors = colors.iter();
    colors
        .map(|(name, color)| ((*name).to_owned(), json!(color)))
        .collect()
}

/// Only what helps to find one's way: names stay as they are.
fn light_code() -> Colors {
    code([
        "#70777e", "#8a3b8f", "#2f7244", "#9a5a00", "#1b5f9e", "#0f6b74", "#5f4bb0", "#1f2327",
    ])
}

fn dark_code() -> Colors {
    code([
        "#858c94", "#cf9fdc", "#9ccb9f", "#e0b072", "#8bbdf0", "#7fcbd2", "#b3a6ee", "#dcdfe3",
    ])
}

fn code(
    [
        quiet,
        keyword,
        string,
        number,
        function,
        kind,
        attribute,
        text,
    ]: [&str; 8],
) -> Colors {
    let color = |color: &str| json!({ "color": color });
    let code = json!({
        "comment": { "color": quiet, "font_style": "italic" },
        "comment.doc": { "color": quiet, "font_style": "italic" },
        "keyword": color(keyword),
        "string": color(string),
        "string.escape": color(number),
        "string.regex": color(string),
        "string.special": color(string),
        "number": color(number),
        "boolean": color(number),
        "constant": color(number),
        "function": color(function),
        "constructor": color(kind),
        "type": color(kind),
        "tag": color(keyword),
        "attribute": color(attribute),
        "property": color(attribute),
        "variable": color(text),
        "variable.special": color(attribute),
        "title": { "color": function, "font_weight": 600 },
        "emphasis": { "font_style": "italic" },
        "emphasis.strong": { "font_weight": 600 },
        "link_text": color(function),
        "link_uri": color(function),
        "text.literal": color(string),
        "text.code.span": color(string),
    });
    serde_json::from_value(code).unwrap_or_default()
}

/// For `flex_shrink`: what gets shorter before anything else in the line does.
pub const FIRST: f32 = 1_000.0;

/// For [`tooltip`](gpui_kit::StatefulInteractiveElement::tooltip): what's shown when the mouse rests
/// on something. If it's long, it takes several lines.
pub fn explain(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    move |window, cx| {
        let text = text.clone();
        let words = move |_: &mut Window, cx: &mut App| {
            let widest = cx.space(28.0);
            div().max_w(widest).child(text.clone())
        };
        Tooltip::element(words).build(window, cx)
    }
}

/// One of several things that the user can do. A [`Button`] takes so much of the stack that a few of them in an iterator
/// can be too much for the first thread of Windows, so this is already an element.
pub fn small_button(
    id: impl Into<SharedString>,
    label: &'static str,
    run: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let button = Button::new(id.into()).label(label);
    button.outline().small().on_click(run).into_any_element()
}

/// Sizes and colours that only the window itself needs.
pub trait Look {
    /// A distance that grows with the text.
    fn space(&self, factor: f32) -> Pixels;
    /// For everything around the conversation.
    fn small(&self) -> Pixels;
    fn smaller(&self) -> Pixels;
    fn quiet(&self) -> Hsla;
}

impl Look for App {
    fn space(&self, factor: f32) -> Pixels {
        px((f32::from(self.theme().font_size) * factor).round())
    }

    fn small(&self) -> Pixels {
        px((f32::from(self.theme().font_size) * 0.9 * 2.0).round() / 2.0)
    }

    fn smaller(&self) -> Pixels {
        px((f32::from(self.theme().font_size) * 0.8 * 2.0).round() / 2.0)
    }

    fn quiet(&self) -> Hsla {
        self.theme().muted_foreground
    }
}
