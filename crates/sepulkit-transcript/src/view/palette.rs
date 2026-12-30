//! Colours, fonts and sizes. All of them come from the theme, so the look of the app is decided in
//! one place.

use std::ops::Range;

use gpui_kit::{component::ActiveTheme, *};
use sepulkit_highlight::Kind;

use crate::{
    document::Gap,
    markdown::breadth,
    parts::Tone,
    rich::{Rich, Style},
};

/// The text on this row has this look.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub font: Font,
    pub size: Pixels,
    /// The height of a line.
    pub line: Pixels,
    pub color: Hsla,
}

impl Look {
    /// So many bytes of a text that all look like this.
    pub fn run(&self, length: usize) -> TextRun {
        TextRun {
            len: length,
            font: self.font.clone(),
            color: self.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Body,
    /// What an agent did. There can be many of them below each other.
    Line,
    /// Smaller and less important.
    Small,
    Code,
    /// 1 is the largest.
    Heading(u8),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    font: Font,
    mono: Font,
    pub size: Pixels,
    mono_size: Pixels,
    pub radius: Pixels,
    pub background: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub link: Hsla,
    pub border: Hsla,
    pub selection: Hsla,
    /// Behind what the user is looking for, and behind the one where they are.
    pub found: Hsla,
    pub found_now: Hsla,
    pub ring: Hsla,
    /// Behind code and outputs.
    pub surface: Hsla,
    /// Behind code in a sentence.
    pub chip: Hsla,
    /// Behind what the user has written.
    pub prompt: Hsla,
    pub hover: Hsla,
    pub active: Hsla,
    pub danger: Hsla,
    pub warning: Hsla,
    pub added: Hsla,
    pub removed: Hsla,
    kinds: Vec<(Kind, HighlightStyle)>,
}

/// Everything that code can have.
const KINDS: [Kind; 19] = [
    Kind::Comment,
    Kind::Keyword,
    Kind::String,
    Kind::Escape,
    Kind::Number,
    Kind::Constant,
    Kind::Function,
    Kind::Type,
    Kind::Property,
    Kind::Attribute,
    Kind::Tag,
    Kind::Variable,
    Kind::Heading,
    Kind::Emphasis,
    Kind::Strong,
    Kind::Link,
    Kind::Code,
    Kind::Inserted,
    Kind::Deleted,
];

impl Palette {
    pub fn new(cx: &App) -> Self {
        let theme = cx.theme();
        let kinds = KINDS.iter().filter_map(|&kind| {
            let style = theme.highlight_theme.style(kind.name())?;
            Some((kind, style))
        });
        Self {
            font: font(theme.font_family.clone()),
            mono: font(theme.mono_font_family.clone()),
            size: theme.font_size,
            mono_size: theme.mono_font_size,
            radius: theme.radius,
            background: theme.background,
            text: theme.foreground,
            muted: theme.muted_foreground,
            link: theme.link,
            border: theme.border,
            selection: theme.selection,
            found: theme.yellow_light,
            // It stands out from the others, but text can still be read on it.
            found_now: Hsla {
                l: theme.yellow_light.l + if theme.mode.is_dark() { 0.13 } else { -0.17 },
                ..theme.yellow_light
            },
            ring: theme.ring,
            surface: theme.muted.opacity(0.5),
            chip: theme.foreground.opacity(0.07),
            prompt: theme.muted,
            hover: theme.list_hover,
            active: theme.primary,
            danger: theme.danger,
            warning: theme.warning,
            added: theme.success,
            removed: theme.danger,
            kinds: kinds.collect(),
        }
    }

    pub fn look(&self, class: Class) -> Look {
        let round = |size: Pixels| px(f32::from(size).round());
        let (font, size, line, color) = match class {
            Class::Body => (&self.font, self.size, 1.6, self.text),
            Class::Line => (&self.font, self.size, 1.4, self.text),
            Class::Small => (&self.font, self.size * 0.85, 1.5, self.muted),
            Class::Code => (&self.mono, self.mono_size, 1.55, self.text),
            Class::Heading(level) => {
                let factor = match level {
                    1 => 1.4,
                    2 => 1.2,
                    3 => 1.08,
                    _ => 1.0,
                };
                (&self.font, self.size * factor, 1.4, self.text)
            }
        };
        let mut font = font.clone();
        if let Class::Heading(_) = class {
            font.weight = FontWeight::SEMIBOLD;
        }
        Look {
            font,
            size,
            line: round(size * line),
            color,
        }
    }

    /// How much wider the fonts are than the columns of tables expect, see [`breadth`].
    pub fn breadth(&self, cx: &App) -> f32 {
        let text = cx.text_system();
        let look = self.look(Class::Body);
        let plain = Style::default();
        let bold = Style {
            bold: true,
            ..plain
        };
        let code = Style {
            code: true,
            ..plain
        };
        let breadths = [plain, bold, code].map(|style| {
            let font = text.resolve_font(&self.run(0, style, &look).font);
            breadth(style, |char| {
                let size = text.advance(font, px(1.0), char).ok()?;
                Some(size.width.into())
            })
        });
        breadths.into_iter().fold(1.0, f32::max)
    }

    /// A distance that grows with the text.
    pub fn space(&self, factor: f32) -> Pixels {
        px((f32::from(self.size) * factor).round())
    }

    pub fn gap(&self, gap: Gap) -> Pixels {
        match gap {
            Gap::None => Pixels::ZERO,
            Gap::Tiny => self.space(0.1),
            Gap::Small => self.space(0.4),
            Gap::Medium => self.space(0.8),
            Gap::Large => self.space(1.3),
            Gap::Turn => self.space(2.2),
        }
    }

    /// What extensions call a colour.
    pub fn tone(&self, tone: Tone) -> Hsla {
        match tone {
            Tone::Normal => self.text,
            Tone::Muted => self.muted,
            Tone::Accent => self.active,
            Tone::Good => self.added,
            Tone::Warning => self.warning,
            Tone::Bad => self.danger,
        }
    }

    /// The runs of a text, or of a part of it. GPUI wants to know all of it.
    pub fn runs(&self, text: &Rich, range: Range<usize>, look: &Look) -> Vec<TextRun> {
        let run = |length: usize, style: Style| self.run(length, style, look);
        let mut runs = Vec::new();
        let mut at = range.start;
        for (styled, style) in text.styles() {
            let start = styled.start.clamp(at, range.end);
            let end = styled.end.clamp(start, range.end);
            if start == end {
                continue;
            }
            if at < start {
                runs.push(run(start - at, Style::default()));
            }
            runs.push(run(end - start, *style));
            at = end;
        }
        if at < range.end {
            runs.push(run(range.end - at, Style::default()));
        }
        runs
    }

    fn run(&self, length: usize, style: Style, look: &Look) -> TextRun {
        let mut run = look.run(length);
        if style.code {
            run.font.family = self.mono.family.clone();
        }
        if style.bold {
            run.font.weight = FontWeight::SEMIBOLD;
        }
        if style.italic {
            run.font.style = FontStyle::Italic;
        }
        if style.struck {
            run.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.0),
                color: None,
            });
        }
        let kind = style.kind.and_then(|kind| {
            let known = self.kinds.iter().find(|(known, _)| *known == kind);
            known.map(|(_, style)| style)
        });
        if let Some(kind) = kind {
            run.color = kind.color.unwrap_or(run.color);
            run.font.weight = kind.font_weight.unwrap_or(run.font.weight);
            run.font.style = kind.font_style.unwrap_or(run.font.style);
        }
        if style.link {
            run.color = self.link;
            run.underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(self.link.opacity(0.4)),
                wavy: false,
            });
        }
        if style.added {
            run.color = self.muted;
        }
        if style.quoted {
            run.color = self.muted;
            run.font.style = FontStyle::Italic;
        }
        if style.quiet {
            run.color = self.muted.opacity(0.7);
        }
        run
    }
}
