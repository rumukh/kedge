//! Colours from extensions.
//!
//! An author only gives a few of them, and the rest follows from these: what's below the mouse, the
//! borders of fields, the backgrounds of diffs. Text can always be read, whatever they choose. If its
//! colour is too close to the one behind it, it moves away from that until it isn't.

use sepulkit_link::extensions::Theme;
use serde_json::{Map, Value, json};

/// Names of colours, and what they are.
pub type Colors = Map<String, Value>;

/// How much brighter one colour has to be than the other: for text, and for what's less important or
/// larger. These are the numbers of WCAG.
const TEXT: f32 = 4.5;
const SIGN: f32 = 3.0;

/// The parts of a colour, from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Color {
    red: f32,
    green: f32,
    blue: f32,
}

const WHITE: Color = Color::grey(1.0);
const BLACK: Color = Color::grey(0.0);

impl Color {
    const fn grey(light: f32) -> Self {
        Self {
            red: light,
            green: light,
            blue: light,
        }
    }

    /// `#f80`, `#ff8800` or `#ff880080`. If it's transparent, something of `behind` can be seen.
    fn read(text: &str, behind: Self) -> Option<Self> {
        let digits = text.strip_prefix('#')?;
        if !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
            return None;
        }
        let digits = match digits.len() {
            3 => digits.chars().flat_map(|digit| [digit, digit]).collect(),
            6 | 8 => digits.to_owned(),
            _ => return None,
        };
        let part = |at: usize| {
            let part = digits.get(at..at + 2)?;
            Some(f32::from(u8::from_str_radix(part, 16).ok()?) / 255.0)
        };
        let color = Self {
            red: part(0)?,
            green: part(2)?,
            blue: part(4)?,
        };
        Some(behind.mix(color, part(6).unwrap_or(1.0)))
    }

    /// So much of the other one.
    fn mix(self, other: Self, share: f32) -> Self {
        let mix = |one: f32, other: f32| one + (other - one) * share;
        Self {
            red: mix(self.red, other.red),
            green: mix(self.green, other.green),
            blue: mix(self.blue, other.blue),
        }
    }

    /// How bright it looks.
    fn light(self) -> f32 {
        let linear = |part: f32| match part <= 0.04045 {
            true => part / 12.92,
            false => ((part + 0.055) / 1.055).powf(2.4),
        };
        0.2126 * linear(self.red) + 0.7152 * linear(self.green) + 0.0722 * linear(self.blue)
    }

    fn contrast(self, other: Self) -> f32 {
        let (one, other) = (self.light() + 0.05, other.light() + 0.05);
        one.max(other) / one.min(other)
    }

    /// Moves away from all of these until it can be read on them.
    fn readable_on(self, behind: &[Self], least: f32) -> Self {
        let worst = |color: Self| {
            let contrasts = behind.iter().map(|it| color.contrast(*it));
            contrasts.fold(f32::INFINITY, f32::min)
        };
        if worst(self) >= least {
            return self;
        }
        let end = match worst(WHITE) > worst(BLACK) {
            true => WHITE,
            false => BLACK,
        };
        let steps = (1..=20).map(|step| self.mix(end, step as f32 / 20.0));
        steps
            .into_iter()
            .find(|it| worst(*it) >= least)
            .unwrap_or(end)
    }

    /// Moves towards the page until this text can be read on it, as it can on the page.
    fn under(self, text: Self, page: Self, least: f32) -> Self {
        let steps = (0..=20).map(|step| self.mix(page, step as f32 / 20.0));
        steps
            .into_iter()
            .find(|it| it.contrast(text) >= least)
            .unwrap_or(page)
    }

    fn solid(self) -> Value {
        self.with_share(None)
    }

    /// Lets something of what's behind it through.
    fn thin(self, share: f32) -> Value {
        self.with_share(Some(share))
    }

    fn with_share(self, share: Option<f32>) -> Value {
        let byte = |part: f32| (part * 255.0).round().clamp(0.0, 255.0) as u8;
        let (red, green, blue) = (byte(self.red), byte(self.green), byte(self.blue));
        let share = share.map_or(String::new(), |share| format!("{:02x}", byte(share)));
        json!(format!("#{red:02x}{green:02x}{blue:02x}{share}"))
    }
}

/// Changes Sepulkit's own colours and those for code into the ones of a theme.
pub fn apply(theme: &Theme, colors: &mut Colors, code: &mut Colors) {
    let given = |colors: &Colors, name: &str, behind: Color| {
        colors
            .get(name)
            .and_then(Value::as_str)
            .and_then(|color| Color::read(color, behind))
    };
    let own = |name: &str| given(colors, name, WHITE).unwrap_or(BLACK);
    let found = own("base.yellow.light");
    let page = given(&theme.colors, "background", BLACK).unwrap_or_else(|| own("background"));
    let theirs = |name: &str| given(&theme.colors, name, page);

    // Towards the text, so it's brighter in a dark theme and darker in a light one.
    let ink = theirs("text").unwrap_or_else(|| own("foreground"));
    let ink = ink.readable_on(&[page], TEXT);
    // All backgrounds have the same text, so none can be dark if another one is bright.
    let end = match ink.light() > page.light() {
        true => WHITE,
        false => BLACK,
    };
    let raised = |share: f32| page.mix(ink, share).under(end, page, TEXT);
    let (soft, firm) = (raised(0.055), raised(0.095));
    let surface = theirs("surface").unwrap_or_else(|| match theme.dark {
        true => page.mix(WHITE, 0.04),
        false => page.mix(WHITE, 0.6),
    });
    let surface = surface.under(end, page, TEXT);
    let side =
        theirs("sidebar").unwrap_or_else(|| page.mix(BLACK, if theme.dark { 0.22 } else { 0.04 }));
    let side = side.under(end, page, TEXT);
    let behind = [page, soft, firm, surface, side];
    let ink = ink.readable_on(&behind, TEXT);
    let quiet = theirs("muted").unwrap_or_else(|| ink.mix(page, 0.35));
    let quiet = quiet.readable_on(&behind, TEXT.min(ink.contrast(page) * 0.8));
    let border = theirs("border").unwrap_or_else(|| raised(0.12));
    let accent = theirs("accent").unwrap_or_else(|| own("primary.background"));
    let accent = accent.readable_on(&behind, SIGN);
    let link = theirs("link").unwrap_or(accent).readable_on(&behind, TEXT);
    let on = |color: Color, wanted: Option<Color>| {
        let usual = match color.contrast(WHITE) > color.contrast(BLACK) {
            true => WHITE,
            false => BLACK.mix(color, 0.1),
        };
        wanted.unwrap_or(usual).readable_on(&[color], TEXT)
    };
    // Whatever can be pressed gets stronger below the mouse.
    let stronger =
        |color: Color, share: f32| color.mix(if theme.dark { WHITE } else { BLACK }, share);

    let mut set = |name: &str, color: Value| drop(colors.insert(name.to_owned(), color));
    set("background", page.solid());
    for name in [
        "foreground",
        "popover.foreground",
        "secondary.foreground",
        "accent.foreground",
        "sidebar.foreground",
        "sidebar.accent.foreground",
    ] {
        set(name, ink.solid());
    }
    set("muted.foreground", quiet.solid());
    set("muted.background", soft.solid());
    set("secondary.background", firm.solid());
    set("secondary.hover.background", raised(0.13).solid());
    set("secondary.active.background", raised(0.18).solid());
    set("switch.background", raised(0.28).solid());
    set("popover.background", surface.solid());
    for name in ["sidebar.background", "title_bar.background"] {
        set(name, side.solid());
    }
    set("sidebar.accent.background", side.mix(ink, 0.09).solid());
    for name in ["border", "sidebar.border", "title_bar.border"] {
        set(name, border.solid());
    }
    set("input.border", border.mix(ink, 0.12).solid());
    let marked = page.mix(accent, 0.14).under(ink, page, TEXT);
    set("accent.background", marked.solid());
    for name in ["caret", "ring", "drag.border"] {
        set(name, accent.solid());
    }
    set("base.yellow.light", found.under(ink, page, TEXT).solid());
    let selection = theirs("selection").map(|color| color.under(ink, page, SIGN));
    let selection = selection.map_or_else(|| accent.thin(0.25), Color::solid);
    set("selection.background", selection);
    set("list.active.background", accent.thin(0.14));
    set("drop_target.background", accent.thin(0.14));
    set("list.hover.background", ink.thin(0.05));
    set("scrollbar.thumb.background", ink.thin(0.24));
    set("scrollbar.thumb.hover.background", ink.thin(0.38));
    set("link", link.solid());
    for name in ["link.hover", "link.active"] {
        set(name, stronger(link, 0.2).solid());
    }
    set("base.blue", link.solid());

    let words = [
        ("primary", accent, theirs("accentText")),
        ("info", accent, theirs("accentText")),
    ];
    let signs = [
        ("success", "good", "base.green"),
        ("warning", "warning", "base.yellow"),
        ("danger", "bad", "base.red"),
    ];
    let signs = signs.map(|(name, theirs_name, base)| {
        let color = theirs(theirs_name).unwrap_or_else(|| {
            let own = match theme.dark {
                true => ["#74ba8c", "#dda54a", "#e07b6d"],
                false => ["#2c7a4b", "#a86400", "#b43a2e"],
            };
            let own = own[["good", "warning", "bad"]
                .iter()
                .position(|it| *it == theirs_name)
                .unwrap_or(0)];
            Color::read(own, page).unwrap_or(ink)
        });
        let color = color.readable_on(&behind, SIGN);
        set(base, color.solid());
        (name, color, None)
    });
    for (name, color, text) in words.into_iter().chain(signs) {
        set(&format!("{name}.background"), color.solid());
        set(
            &format!("{name}.hover.background"),
            stronger(color, 0.12).solid(),
        );
        set(
            &format!("{name}.active.background"),
            stronger(color, 0.22).solid(),
        );
        set(&format!("{name}.foreground"), on(color, text).solid());
    }

    paint_code(theme, code, &[page, soft], ink);
}

/// What an author calls it, and all that it stands for in gpui-kit.
const CODE: [(&str, &[&str]); 9] = [
    ("comment", &["comment", "comment.doc"]),
    ("keyword", &["keyword", "tag"]),
    (
        "string",
        &[
            "string",
            "string.regex",
            "string.special",
            "text.literal",
            "text.code.span",
        ],
    ),
    ("number", &["number", "string.escape"]),
    ("constant", &["constant", "boolean"]),
    ("function", &["function", "title", "link_text", "link_uri"]),
    ("type", &["type", "constructor"]),
    ("property", &["property", "attribute", "variable.special"]),
    ("variable", &["variable"]),
];

fn paint_code(theme: &Theme, code: &mut Colors, behind: &[Color], ink: Color) {
    for (theirs, names) in CODE {
        let given = theme.syntax.get(theirs).and_then(Value::as_str);
        for name in names {
            let Some(Value::Object(style)) = code.get_mut(*name) else {
                continue;
            };
            let color = given.or_else(|| style.get("color").and_then(Value::as_str));
            let color = color.and_then(|color| Color::read(color, behind[0]));
            let color = match (given, theirs) {
                // Names look like all other text, unless the author wants something else.
                (None, "variable") => ink,
                _ => color.unwrap_or(ink),
            };
            // Comments may be quieter than the rest.
            let least = if theirs == "comment" { SIGN } else { TEXT };
            let color = color.readable_on(behind, least);
            style.insert("color".into(), color.solid());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(dark: bool, colors: Value) -> Theme {
        Theme {
            dark,
            colors: serde_json::from_value(colors).unwrap(),
            ..Theme::default()
        }
    }

    fn own() -> (Colors, Colors) {
        let colors = json!({
            "background": "#ffffff", "foreground": "#000000", "primary.background": "#1b6985",
            "overlay": "#00000040", "base.yellow.light": "#ffe899",
        });
        let code = json!({
            "comment": { "color": "#70777e", "font_style": "italic" },
            "keyword": { "color": "#8a3b8f" },
            "variable": { "color": "#1f2327" },
        });
        let read = |value| serde_json::from_value(value).unwrap();
        (read(colors), read(code))
    }

    fn applied(theme: &Theme) -> (Colors, Colors) {
        let (mut colors, mut code) = own();
        apply(theme, &mut colors, &mut code);
        (colors, code)
    }

    fn color(colors: &Colors, name: &str) -> Color {
        Color::read(colors[name].as_str().unwrap(), WHITE).unwrap()
    }

    #[test]
    fn colours_are_read_as_people_write_them() {
        let orange = Color::read("#f80", WHITE).unwrap();
        assert_eq!(Color::read("#ff8800", BLACK), Some(orange));
        assert_eq!(orange.solid(), json!("#ff8800"));
        assert_eq!(orange.thin(0.5), json!("#ff880080"));
        assert_eq!(Color::read("#ff880000", WHITE), Some(WHITE));
        for text in ["red", "#ff88", "#gggggg", ""] {
            assert_eq!(Color::read(text, WHITE), None, "{text}");
        }
        assert!((WHITE.contrast(BLACK) - 21.0).abs() < 0.01);
    }

    #[test]
    fn what_an_author_wants_stays_as_it_is_if_it_can_be_read() {
        let given = json!({
            "background": "#1e1e2e", "surface": "#313244", "text": "#cdd6f4", "accent": "#89b4fa",
            "link": "#89dceb", "bad": "#f38ba8", "sidebar": "#181825",
        });
        let (colors, _) = applied(&theme(true, given));
        for (name, expected) in [
            ("background", "#1e1e2e"),
            ("popover.background", "#313244"),
            ("foreground", "#cdd6f4"),
            ("primary.background", "#89b4fa"),
            ("ring", "#89b4fa"),
            ("link", "#89dceb"),
            ("danger.background", "#f38ba8"),
            ("sidebar.background", "#181825"),
        ] {
            assert_eq!(colors[name], json!(expected), "{name}");
        }
        // Everything else is still there.
        assert_eq!(colors["overlay"], json!("#00000040"));
    }

    #[test]
    fn everything_can_be_read_whatever_an_author_wants() {
        let strange = [
            json!({ "background": "#777777", "text": "#777777", "accent": "#777777" }),
            json!({ "background": "#000000", "text": "#000000", "muted": "#010101" }),
            json!({ "background": "#ffffff", "surface": "#000000", "text": "#ffffff" }),
            json!({ "background": "#ffff00", "accent": "#ffff00", "accentText": "#ffff00",
                    "good": "#ffff00", "bad": "#ffff00", "link": "#ffff00" }),
            json!({ "text": "nonsense", "background": 5 }),
            json!({}),
        ];
        for given in strange {
            for dark in [true, false] {
                let (colors, code) = applied(&theme(dark, given.clone()));
                let page = color(&colors, "background");
                let reads = |name: &str, behind: Color, least: f32| {
                    let contrast = color(&colors, name).contrast(behind);
                    assert!(
                        contrast >= least - 0.05,
                        "{given}, {dark}: {name} has {contrast}"
                    );
                };
                reads("foreground", page, TEXT);
                reads("foreground", color(&colors, "base.yellow.light"), TEXT);
                reads("link", page, TEXT);
                reads("muted.foreground", page, SIGN);
                for name in ["primary", "success", "warning", "danger"] {
                    reads(&format!("{name}.background"), page, SIGN);
                    let behind = color(&colors, &format!("{name}.background"));
                    reads(&format!("{name}.foreground"), behind, TEXT);
                }
                let keyword = code["keyword"]["color"].as_str().unwrap();
                let keyword = Color::read(keyword, page).unwrap();
                assert!(keyword.contrast(page) >= TEXT - 0.05, "{given}, {dark}");
            }
        }
    }

    /// Menus, lists and buttons have backgrounds of their own.
    #[test]
    fn all_text_can_be_read_where_it_is() {
        let some = [
            "#000000", "#ffffff", "#777777", "#757575", "#ff0000", "#00ff00", "#0000ff", "#ffff00",
            "#1e1e2e", "#cccccc",
        ];
        let at = |index: usize| some[index % some.len()];
        for index in 0..some.len().pow(3) {
            let (page, surface, text) = (index, index / 10, index / 100);
            let given = json!({
                "background": at(page), "surface": at(surface), "text": at(text),
                "sidebar": at(surface + text), "selection": at(page + text),
                "accent": at(page + surface), "muted": at(page + surface + text),
            });
            let (colors, _) = applied(&theme(index % 2 == 0, given.clone()));
            for (text, behind, least) in [
                ("foreground", "background", TEXT),
                ("popover.foreground", "popover.background", TEXT),
                ("sidebar.foreground", "sidebar.background", TEXT),
                ("accent.foreground", "accent.background", TEXT),
                ("link", "popover.background", TEXT),
                ("secondary.foreground", "secondary.background", TEXT),
                (
                    "sidebar.accent.foreground",
                    "sidebar.accent.background",
                    SIGN,
                ),
                ("foreground", "selection.background", SIGN),
                ("muted.foreground", "popover.background", SIGN),
                ("muted.foreground", "sidebar.background", SIGN),
                ("danger.background", "popover.background", SIGN),
            ] {
                let contrast = color(&colors, text).contrast(color(&colors, behind));
                let is_fine = contrast >= least - 0.05;
                assert!(is_fine, "{given}: {text} has {contrast} on {behind}");
            }
        }
    }

    #[test]
    fn code_keeps_what_the_author_does_not_change() {
        let mut night = theme(true, json!({ "background": "#101010", "text": "#eeeeee" }));
        night.syntax = serde_json::from_value(json!({ "keyword": "#ff99ff" })).unwrap();
        let (_, code) = applied(&night);
        assert_eq!(code["keyword"]["color"], json!("#ff99ff"));
        assert_eq!(code["comment"]["font_style"], json!("italic"));
        assert_eq!(code["variable"]["color"], json!("#eeeeee"));
    }
}
