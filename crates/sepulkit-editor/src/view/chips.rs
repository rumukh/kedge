//! What appears when the mouse rests on a chip.

use std::sync::Arc;

use gpui_kit::{
    AnyElement, AnyView, App, AppContext as _, Context, InteractiveElement as _, IntoElement,
    ObjectFit, ParentElement as _, Pixels, Render, RenderImage, SharedString, Size,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
    component::ActiveTheme as _, div, img, px,
};

use super::Editor;
use crate::{content::File, fragment::Chip};

/// So many lines of a long text are shown.
const LINES: usize = 12;

struct Details {
    image: Option<Arc<RenderImage>>,
    code: Option<SharedString>,
    text: SharedString,
}

impl Render for Details {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let small = theme.font_size * 0.8125;
        let image = self.image.clone().map(|image| {
            // Its pixels are as small as those of the screen, but never too small to see it.
            let size = image
                .size(0)
                .map(|pixels| px(i32::from(pixels) as f32 / 2.));
            img(image)
                .w(size.width)
                .h(size.height)
                .object_fit(ObjectFit::Contain)
                .rounded(theme.radius / 2.)
        });
        let code = self.code.clone().map(|code| {
            div()
                .font_family(theme.mono_font_family.clone())
                .text_size(theme.mono_font_size)
                .whitespace_nowrap()
                .overflow_hidden()
                .child(code)
        });
        div().pt_2().pl_2().child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .max_w(px(560.))
                .p_2()
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius)
                .shadow_md()
                .children(image)
                .children(code)
                .child(
                    div()
                        .text_size(small)
                        .text_color(theme.muted_foreground)
                        .child(self.text.clone()),
                ),
        )
    }
}

impl Editor {
    /// An invisible element of the same size as a chip.
    pub(super) fn details(
        &mut self,
        position: usize,
        chip: &Chip,
        area: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.previews.request(chip, cx);
        let preview = self.previews.of(chip);
        let image = preview.map(|preview| preview.large.clone());
        let chip = chip.clone();
        div()
            .id(("chip", position))
            .w(area.width)
            .h(area.height)
            .cursor_default()
            .tooltip(move |_, cx: &mut App| -> AnyView {
                cx.new(|_| describe(&chip, image.clone())).into()
            })
            .into_any_element()
    }
}

fn describe(chip: &Chip, image: Option<Arc<RenderImage>>) -> Details {
    let mut code = None;
    let place = |file: &File| match file.is_here {
        true => format!("{}, on this computer", file.path),
        false => file.path.clone(),
    };
    let text = match chip {
        Chip::Image(picture) => match (picture.image(), picture.file()) {
            (Some(image), _) => {
                let size = format!("{} × {}", image.width, image.height);
                let name = image.name.as_ref().map(|name| format!("{name}, {size}"));
                name.unwrap_or(size)
            }
            (None, Some(file)) => place(file),
            (None, None) => "Loading…".into(),
        },
        Chip::File(file) => place(file),
        Chip::Session(session) => format!("Session: {}", session.title),
        Chip::Pasted(pasted) => {
            let lines = pasted.text.lines().take(LINES);
            let lines = lines.map(|line| line.chars().take(100).collect::<String>());
            code = Some(lines.collect::<Vec<_>>().join("\n").into());
            "Double-click to turn it into ordinary text".into()
        }
    };
    Details {
        image,
        code,
        text: text.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fragment::Picture;

    #[test]
    fn a_chip_says_if_its_file_is_not_where_the_agent_is() {
        for (is_here, expected) in [
            (false, "C:\\a\\b.png"),
            (true, "C:\\a\\b.png, on this computer"),
        ] {
            let file = File {
                path: "C:\\a\\b.png".into(),
                label: "b.png".into(),
                is_here,
            };
            let picture = Picture::loading(Some(file.clone()));
            for chip in [Chip::File(file.into()), Chip::Image(picture.into())] {
                assert_eq!(describe(&chip, None).text, expected);
            }
        }
    }
}
