//! Small pictures. They're part of the program, because gpui-kit's own ones need a crate that isn't
//! allowed.

use gpui_kit::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Command,
    Edit,
    Read,
    Other,
    Thought,
    Group,
    Closed,
    Open,
    Cross,
    Warning,
    Info,
    Down,
    Copy,
    Code,
    Dot,
    /// A box in a list of tasks, and one that's done.
    Task,
    Done,
    Network,
    Secret,
    Costs,
    Folder,
    Conversation,
    Extension,
    /// The place for one that isn't there yet.
    Image,
    /// The place for panels.
    Panels,
    More,
    Add,
    Again,
    Clock,
    Back,
    Play,
    Pause,
}

impl Icon {
    fn lines(self) -> &'static str {
        match self {
            Self::Command => "<path d='M3 4.5l3.5 3.5L3 11.5M8.5 12H13'/>",
            Self::Edit => "<path d='M10.5 3.2l2.3 2.3L6 12.3l-3 .7.7-3zM9 4.7L11.3 7'/>",
            Self::Read => "<path d='M4 2.5h5l3 3v8H4zM9 2.5v3h3M6 8.5h4M6 11h4'/>",
            Self::Other => "<circle cx='8' cy='8' r='5.2'/><path d='M5.6 8h4.8M8 5.6v4.8'/>",
            Self::Thought => {
                "<path d='M6.2 11.2h3.6M6.8 13.4h2.4M6.2 11.2c0-1.1-.5-1.6-1.1-2.3a3.8 3.8 0 1 1 5.8 \
                 0c-.6.7-1.1 1.2-1.1 2.3'/>"
            }
            Self::Group => "<path d='M3 4.5h10M3 8h10M3 11.5h6'/>",
            Self::Closed => "<path d='M6 4l4 4-4 4'/>",
            Self::Open => "<path d='M4 6l4 4 4-4'/>",
            Self::Cross => "<path d='M4.5 4.5l7 7M11.5 4.5l-7 7'/>",
            Self::Warning => "<path d='M8 2.8l5.8 10.4H2.2zM8 6.5v3M8 11.2v.4'/>",
            Self::Info => "<circle cx='8' cy='8' r='5.5'/><path d='M8 7.4v3.4M8 5.1v.4'/>",
            Self::Down => "<path d='M8 3v10M4 9l4 4 4-4'/>",
            Self::Copy => "<path d='M5.5 5.5h7v7h-7zM10.5 5.5v-2h-7v7h2'/>",
            Self::Code => "<path d='M5.6 4.6L2.2 8l3.4 3.4M10.4 4.6L13.8 8l-3.4 3.4'/>",
            Self::Dot => "<circle cx='8' cy='8' r='2.6' fill='black'/>",
            Self::Network => {
                "<circle cx='8' cy='8' r='5.5'/><path d='M2.5 8h11M8 2.5c-3.2 3.4-3.2 7.6 0 11M8 \
                 2.5c3.2 3.4 3.2 7.6 0 11'/>"
            }
            Self::Secret => {
                "<circle cx='5.6' cy='10.4' r='2.6'/><path d='M7.5 8.5L13 3M10.8 5.2l1.9 1.9'/>"
            }
            Self::Costs => "<path d='M2.5 13h11M4.8 10.4V8M8 10.4V3.6M11.2 10.4V6'/>",
            Self::Folder => "<path d='M2.5 12.5v-9h4L8 5.2h5.5v7.3z'/>",
            Self::Conversation => "<path d='M3 3.5h10v7H7.6L4.8 13v-2.5H3z'/>",
            Self::Extension => {
                "<path d='M6.3 4.4a1.7 1.7 0 1 1 3.4 0h2.8v2.9a1.7 1.7 0 1 1 0 3.4v2.8H3.5v-2.8a1.7 \
                 1.7 0 1 0 0-3.4V4.4z'/>"
            }
            Self::Image => {
                "<rect x='2.2' y='3' width='11.6' height='10' rx='1.8'/><circle cx='5.8' cy='6.4' \
                 r='1.1'/><path d='M3 12l3.6-3.2 2 1.7 2.4-2.6 2.6 2.7'/>"
            }
            Self::Panels => {
                "<rect x='2.2' y='3' width='11.6' height='10' rx='1.8'/><path d='M9.7 3v10'/>"
            }
            Self::More => {
                "<g fill='black' stroke='none'><circle cx='3.6' cy='8' r='1.1'/><circle cx='8' \
                 cy='8' r='1.1'/><circle cx='12.4' cy='8' r='1.1'/></g>"
            }
            Self::Add => "<path d='M8 3.2v9.6M3.2 8h9.6'/>",
            Self::Again => "<path d='M12.8 8a4.8 4.8 0 1 1-1.5-3.5M11.6 2.2v2.6H9'/>",
            Self::Clock => "<circle cx='8' cy='8' r='5.4'/><path d='M8 5v3.2l2.1 1.3'/>",
            Self::Back => "<path d='M10 4L6 8l4 4'/>",
            Self::Play => "<path d='M5.6 3.8v8.4L12.2 8z' fill='black'/>",
            Self::Pause => {
                "<g fill='black' stroke='none'><rect x='4.4' y='3.4' width='2.6' height='9.2' \
                 rx='.7'/><rect x='9' y='3.4' width='2.6' height='9.2' rx='.7'/></g>"
            }
            Self::Task => "<rect x='3' y='3' width='10' height='10' rx='2'/>",
            Self::Done => {
                "<rect x='3' y='3' width='10' height='10' rx='2'/><path d='M5.5 8.2l1.8 1.8 3.2-3.8'/>"
            }
        }
    }

    fn picture(self) -> String {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16' fill='none' \
             stroke='black' stroke-width='1.4' stroke-linecap='round' stroke-linejoin='round'>{}\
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
