//! Small pictures, drawn for Sepulkit. They're part of the program, because gpui-kit's own ones need a
//! crate that isn't allowed.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Hsla, Pixels, SharedString, Styled as _, Svg, component, svg};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// Sepulkit itself.
    Sepulka,
    Sidebar,
    New,
    Less,
    Search,
    Settings,
    More,
    Folder,
    Close,
    Check,
    Down,
    Left,
    Right,
    Up,
    Send,
    Later,
    Stop,
    Attach,
    Model,
    Pencil,
    Trash,
    Archive,
    Shield,
    ShieldOff,
    Warning,
    Person,
    Chats,
    /// What an agent has started.
    Below,
    Start,
    Pause,
    Clock,
    Grip,
    Copy,
    Save,
    Open,
    /// Another device.
    Device,
}

impl Icon {
    fn lines(self) -> &'static str {
        match self {
            Self::Sepulka => {
                "<path d='M6.3 3.4a1.7 1.7 0 1 1 2.6 1.4C8.2 5.2 8 5.6 8 6.6M2.5 11.2c0-2.7 2.3-4.6 \
                 5.5-4.6s5.5 1.9 5.5 4.6c0 1.9-1.7 2.7-5.5 2.7s-5.5-.8-5.5-2.7z'/><g fill='black' \
                 stroke='none'><circle cx='5.9' cy='10.4' r='1'/><circle cx='10.1' cy='10.4' r='1'/></g>"
            }
            Self::Sidebar => {
                "<rect x='2.2' y='3' width='11.6' height='10' rx='1.8'/><path d='M6.3 3v10'/>"
            }
            Self::New => "<path d='M8 3.2v9.6M3.2 8h9.6'/>",
            Self::Less => "<path d='M3.2 8h9.6'/>",
            Self::Search => "<circle cx='7' cy='7' r='4.1'/><path d='M10.1 10.1l3.3 3.3'/>",
            Self::Settings => {
                "<path d='M2.6 4.6h6.2M12 4.6h1.4M2.6 11.4h1.6M7.2 11.4h6.2'/><circle cx='10.4' \
                 cy='4.6' r='1.6'/><circle cx='5.6' cy='11.4' r='1.6'/>"
            }
            Self::More => {
                "<g fill='black' stroke='none'><circle cx='3.6' cy='8' r='1.1'/><circle cx='8' \
                 cy='8' r='1.1'/><circle cx='12.4' cy='8' r='1.1'/></g>"
            }
            Self::Folder => {
                "<path d='M2.2 12V4.4c0-.6.4-1 1-1h3l1.4 1.6h5.2c.6 0 1 .4 1 1v6c0 .6-.4 1-1 \
                 1H3.2c-.6 0-1-.4-1-1z'/>"
            }
            Self::Close => "<path d='M4.4 4.4l7.2 7.2M11.6 4.4l-7.2 7.2'/>",
            Self::Check => "<path d='M3.4 8.4l3 3 6.2-6.8'/>",
            Self::Down => "<path d='M4.4 6.4L8 10l3.6-3.6'/>",
            Self::Left => "<path d='M9.6 4.4L6 8l3.6 3.6'/>",
            Self::Right => "<path d='M6.4 4.4L10 8l-3.6 3.6'/>",
            Self::Up => "<path d='M4.4 9.6L8 6l3.6 3.6'/>",
            Self::Send => "<path d='M8 13V3.4M3.9 7.4L8 3.3l4.1 4.1'/>",
            Self::Later => "<path d='M3 4.4h10M3 8h10M3 11.6h5.4'/>",
            Self::Stop => "<rect x='4.4' y='4.4' width='7.2' height='7.2' rx='1.4' fill='black'/>",
            Self::Attach => {
                "<path d='M12.8 7.4l-4.9 4.9a3 3 0 0 1-4.3-4.3l5.2-5.2a2 2 0 0 1 2.9 2.9l-5.2 5.2a1 \
                 1 0 0 1-1.5-1.5l4.7-4.7'/>"
            }
            Self::Model => {
                "<path d='M8 2.4l1.3 4.3L13.6 8l-4.3 1.3L8 13.6 6.7 9.3 2.4 8l4.3-1.3z'/>"
            }
            Self::Pencil => "<path d='M10.6 3.1l2.3 2.3-6.8 6.8-3 .7.7-3zM9.1 4.6l2.3 2.3'/>",
            Self::Trash => {
                "<path d='M3 4.6h10M6.2 4.4V3h3.6v1.4M4.4 4.8l.6 8.2h6l.6-8.2M6.8 7.2v3.4M9.2 7.2v3.4'/>"
            }
            Self::Archive => {
                "<rect x='2.4' y='3.2' width='11.2' height='3' rx='.8'/><path d='M3.4 6.4v5.6c0 \
                 .5.4.9.9.9h7.4c.5 0 .9-.4.9-.9V6.4M6.6 8.8h2.8'/>"
            }
            Self::Shield => {
                "<path d='M8 2.4l4.8 1.8v3.6c0 3-2 5-4.8 5.9-2.8-.9-4.8-2.9-4.8-5.9V4.2zM5.9 \
                 8l1.5 1.5 2.8-3'/>"
            }
            Self::ShieldOff => {
                "<path d='M8 2.4l4.8 1.8v3.6c0 3-2 5-4.8 5.9-2.8-.9-4.8-2.9-4.8-5.9V4.2zM8 \
                 5.6v2.9M8 10.6v.3'/>"
            }
            Self::Warning => "<path d='M8 2.8l5.8 10.4H2.2zM8 6.6v3M8 11.3v.3'/>",
            Self::Person => {
                "<circle cx='8' cy='5.6' r='2.5'/><path d='M3.2 13.2c.5-2.6 2.3-3.9 4.8-3.9s4.3 \
                 1.3 4.8 3.9'/>"
            }
            Self::Chats => {
                "<path d='M2.6 9.4V4.2c0-.6.4-1 1-1h6c.6 0 1 .4 1 1v3.4c0 .6-.4 1-1 1H5.4zM12 \
                 6.4h.4c.6 0 1 .4 1 1v5.4l-2.6-1.8H7.6c-.5 0-.9-.3-1-.7'/>"
            }
            Self::Below => "<path d='M4 3v4.6c0 1.1.9 2 2 2h6.6M9.9 6.8l2.9 2.8-2.9 2.8'/>",
            Self::Start => "<path d='M5.4 3.6v8.8L12.2 8z'/>",
            Self::Pause => "<path d='M6 4.2v7.6M10 4.2v7.6'/>",
            Self::Clock => "<circle cx='8' cy='8' r='5.4'/><path d='M8 5v3.2l2.1 1.3'/>",
            Self::Grip => {
                "<g fill='black' stroke='none'><circle cx='6' cy='4.4' r='.9'/><circle cx='10' \
                 cy='4.4' r='.9'/><circle cx='6' cy='8' r='.9'/><circle cx='10' cy='8' r='.9'/>\
                 <circle cx='6' cy='11.6' r='.9'/><circle cx='10' cy='11.6' r='.9'/></g>"
            }
            Self::Copy => {
                "<rect x='5.6' y='5.6' width='7.4' height='7.4' rx='1.4'/><path d='M10.4 5.4V4c0-.6-.4-1-1-1H4c-.6 0-1 .4-1 1v5.4c0 .6.4 1 1 1h1.4'/>"
            }
            Self::Save => {
                "<path d='M8 2.8v7M4.9 6.9L8 10l3.1-3.1M3 11v1.2c0 .6.4 1 1 1h8c.6 0 1-.4 1-1V11'/>"
            }
            Self::Open => {
                "<path d='M9.4 3h3.6v3.6M12.8 3.2L7.6 8.4M11 9.4v2.6c0 .6-.4 1-1 1H4c-.6 0-1-.4-1-1V6c0-.6.4-1 1-1h2.6'/>"
            }
            Self::Device => {
                "<rect x='2' y='3.2' width='12' height='7.8' rx='1.3'/><path d='M5.6 13.4h4.8M8 11v2.4'/>"
            }
        }
    }

    fn picture(self) -> String {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16' fill='none' \
             stroke='black' stroke-width='1.3' stroke-linecap='round' stroke-linejoin='round'>{}\
             </svg>",
            self.lines()
        )
    }

    pub fn show(self, size: Pixels, color: Hsla) -> Svg {
        svg()
            .data(self.picture().as_bytes())
            .size(size)
            .flex_none()
            .text_color(color)
    }

    /// For a button, which decides about its size and colour.
    pub fn in_button(self) -> component::Icon {
        component::Icon::default().data(self.picture().as_bytes())
    }
}

/// The few pictures that gpui-kit's own controls ask for.
pub struct Pictures;

impl AssetSource for Pictures {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        let icon = match path {
            "icons/check.svg" => Icon::Check,
            "icons/chevron-down.svg" | "icons/chevrons-up-down.svg" => Icon::Down,
            "icons/chevron-right.svg" => Icon::Right,
            "icons/chevron-up.svg" => Icon::Up,
            "icons/close.svg" | "icons/x.svg" | "icons/circle-x.svg" => Icon::Close,
            "icons/search.svg" => Icon::Search,
            "icons/triangle-alert.svg" => Icon::Warning,
            _ => return Ok(None),
        };
        Ok(Some(icon.picture().into_bytes().into()))
    }

    fn list(&self, _: &str) -> gpui_kit::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
