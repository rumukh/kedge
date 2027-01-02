//! Everything that has a key.
//!
//! GPUI takes letters from where they are on an American keyboard if the layout has other ones. So
//! Ctrl+N also works where that key types т or ν.

use gpui_kit::{
    Action, App, KeyBinding, Keystroke, OperatingSystem, SharedString, Window, actions,
    component::kbd::Kbd,
};
use sepulkit_panels::keys;

actions!(
    sepulkit,
    [
        NewSession,
        /// One without a project.
        NewChat,
        NewSessionThere,
        FindSession,
        /// In the conversation.
        Find,
        FindNext,
        FindPrevious,
        ShowCommands,
        NextSession,
        PreviousSession,
        LastSession,
        NextUrgent,
        /// To archive or delete them at once.
        SelectSessions,
        ToggleList,
        /// Opens the panels, goes there, and closes them again.
        TogglePanels,
        Rename,
        Archive,
        Delete,
        MarkUnread,
        CopyId,
        OpenFolder,
        /// The agent works somewhere else from then on.
        MoveSession,
        ChooseModel,
        AddFiles,
        /// The opposite of what Enter does. That's mostly later.
        SendLater,
        /// What goes on in the background of this session.
        StopBackground,
        Stop,
        /// Stops the agent, too, but only if it comes twice.
        Interrupt,
        Allow,
        Deny,
        AllowAll,
        /// The opposite of that.
        AskAgain,
        /// To the conversation, or to what the agent asks, or back.
        SwitchPane,
        ShowWaiting,
        /// What sub-agents did.
        ShowChats,
        OpenSettings,
        ShowExtensions,
        ShowAutomations,
        /// To an agent that sets it up.
        NewAutomation,
        ShowDevices,
        LargerText,
        SmallerText,
        NormalText,
        FullScreen,
        Quit,
        // In lists.
        Previous,
        Next,
        Choose,
        /// The one that the keys are at.
        SelectThis,
        /// The next one, too.
        SelectNext,
        SelectPrevious,
        SelectAll,
        MoveUp,
        MoveDown,
        Remove,
        Leave,
        // For models.
        NextLevel,
        PreviousLevel,
        NextContext,
        // For a large image.
        PreviousImage,
        NextImage,
        FirstImage,
        LastImage,
        GoLeft,
        GoRight,
        GoUp,
        GoDown,
        ZoomIn,
        ZoomOut,
        /// So that all of it is visible.
        ZoomToFit,
        /// So that it's as sharp as it can be.
        ZoomToPixels,
        CopyImage,
        SaveImage,
        /// In another program.
        OpenImage,
    ]
);

/// Everything, also a dialog. That's the kit's name for it.
const ROOT: &str = "Root";
/// The whole window, but not a dialog above it.
pub const WINDOW: &str = "Sepulkit";
/// The list of sessions with its search.
pub const LIST: &str = "SessionList";
/// The same while the user selects several of them.
pub const SELECTING: &str = "SelectingSessions";
/// A chat with its prompt.
pub const CHAT: &str = "Chat";
/// Prompts that wait.
pub const WAITING: &str = "WaitingPrompts";
/// The page for a new session.
pub const START: &str = "NewSession";
/// A list to choose from, such as the one with all commands.
pub const CHOICES: &str = "Choices";
/// The one with the models.
pub const MODELS: &str = "Models";
/// The title of a session while the user changes it.
pub const TITLE: &str = "Title";
/// The field for what the user is looking for in a conversation.
pub const FIND: &str = "Find";
/// A chat in which nobody can write.
pub const READ_ONLY: &str = "ReadOnly";
/// An image over the whole window.
pub const VIEWER: &str = keys::COVER;

/// What [`SendLater`] does while the agent works for an automation, because Enter waits for that one then.
pub const SEND_NOW: &str = "Send before the next step, which stops the automation";

/// What [`AllowAll`] and [`AskAgain`] are about in the run of an automation, if that's for all of its runs.
pub const ALLOW_ALL_RUNS: &str = "Allow all in all runs of this automation";
pub const ASK_IN_ALL_RUNS: &str = "Ask again in all runs of this automation";

/// A command that the user can find in the list of all commands.
pub struct Command {
    pub name: &'static str,
    /// What else people call it. The search finds it with these, too.
    pub words: &'static str,
    pub group: &'static str,
    /// The first one is shown.
    pub keys: &'static [&'static str],
    pub action: fn() -> Box<dyn Action>,
    bind: fn(&'static str, &str) -> KeyBinding,
}

macro_rules! commands {
    ($($group:literal: [
        $($name:literal $([$words:literal])? $action:ident $keys:expr),* $(,)?
    ]),* $(,)?) => {
        &[$($(Command {
            name: $name,
            words: concat!($($words)?),
            group: $group,
            keys: &$keys,
            action: || Box::new($action),
            bind: |keys, place| KeyBinding::new(keys, $action, Some(place)),
        }),*),*]
    };
}

/// In the order in which they're shown.
pub const COMMANDS: &[Command] = commands! {
    "Sessions": [
        "New session" NewSession ["ctrl-n"],
        "New chat, without a folder" ["question ask talk project"] NewChat ["ctrl-t"],
        "New session on another device" NewSessionThere ["ctrl-shift-n"],
        "Find a session" FindSession ["ctrl-k"],
        "Go to the next one that needs you" NextUrgent ["f8"],
        "Go to the one from before" LastSession ["ctrl-tab"],
        "Go to the next one in the list" NextSession ["ctrl-pagedown"],
        "Go to the previous one in the list" PreviousSession ["ctrl-pageup"],
        "Select several" ["archive delete many multiple all at once"]
            SelectSessions [],
        "Show or hide the list" ToggleList ["ctrl-shift-l"],
        "Show or hide the panels" TogglePanels ["f9"],
    ],
    "This session": [
        "Send after this turn" SendLater ["alt-enter"],
        "Allow it, or trust the folder" Allow ["alt-y"],
        "Deny it, or don't trust the folder" Deny ["alt-n"],
        "Allow all in this session" AllowAll ["alt-a"],
        "Ask again in this session" AskAgain [],
        "Stop the agent" Stop ["ctrl-shift-backspace"],
        "Stop what goes on in the background" StopBackground [],
        "Choose the model" ChooseModel ["ctrl-m"],
        "Add files and images" AddFiles ["ctrl-o"],
        "Switch between prompt and conversation" SwitchPane ["f6"],
        "Find in the conversation" Find ["ctrl-f"],
        "Find the next one" FindNext ["f3"],
        "Find the one before" FindPrevious ["shift-f3"],
        "Go to the waiting prompts" ShowWaiting ["alt-up"],
        "See what sub-agents did" ShowChats ["f7"],
        "Rename" Rename ["f2"],
        "Archive, or take back from there" Archive ["ctrl-shift-a"],
        "Mark as new" MarkUnread ["ctrl-shift-u"],
        "Open the folder" OpenFolder [],
        "Work in another folder" ["move project chat change"] MoveSession [],
        "Copy the ID" CopyId [],
        "Delete" Delete [],
    ],
    // These have nothing to do with a session. A few of them also work in dialogs.
    "Sepulkit": [
        "All commands and shortcuts" ["keys keyboard"] ShowCommands ["f1", "ctrl-shift-p"],
        "Settings" ["options preferences api key models anthropic openrouter company provider"]
            OpenSettings ["ctrl-,"],
        "Extensions" ShowExtensions ["ctrl-shift-e"],
        "Automations" ["scheduled repeated recurring reminders timer every day cron"]
            ShowAutomations ["ctrl-shift-r"],
        "Other devices" ShowDevices ["ctrl-shift-d"],
        "Larger text" LargerText ["ctrl-=", "ctrl-+"],
        "Smaller text" SmallerText ["ctrl--"],
        "Normal text" NormalText ["ctrl-0"],
        "Full screen" FullScreen ["f11"],
        "Quit" Quit ["ctrl-q"],
    ],
};

/// A Mac has Cmd where others have Ctrl. A few of those belong to macOS itself.
pub fn on_this_system(keys: &str) -> String {
    match keys {
        _ if !cfg!(target_os = "macos") => keys.to_owned(),
        "ctrl-tab" | "ctrl-pagedown" | "ctrl-pageup" => keys.to_owned(),
        "ctrl-m" => "cmd-shift-m".to_owned(),
        // In a text, this goes up by a paragraph.
        "alt-up" => "cmd-j".to_owned(),
        _ => keys.replace("ctrl-", "cmd-"),
    }
}

/// GPUI wants keys that stay as long as the app.
fn lasting(keys: &'static str) -> &'static str {
    match cfg!(target_os = "macos") {
        true => Box::leak(on_this_system(keys).into_boxed_str()),
        false => keys,
    }
}

/// Something that works in one place, so it's not a command.
pub struct Hint {
    pub name: &'static str,
    pub group: &'static str,
    pub keys: &'static str,
}

const fn hint(name: &'static str, group: &'static str, keys: &'static str) -> Hint {
    Hint { name, group, keys }
}

/// What the editor and the transcript do with keys. They have them, this only tells about them.
pub const HINTS: &[Hint] = &[
    hint("Send", "In the prompt", "Enter or Ctrl+Enter"),
    hint("New line", "In the prompt", "Shift+Enter"),
    hint("Stop the agent", "In the prompt", "Escape, twice"),
    hint("Earlier prompts", "In the prompt", "Up, if it's empty"),
    hint("Name a file or another session", "In the prompt", "@"),
    hint("Use a skill", "In the prompt", "/ at the start"),
    hint("Bold", "In the prompt", "Ctrl+B or **text**"),
    hint("Italic", "In the prompt", "Ctrl+I or *text*"),
    hint("Code", "In the prompt", "Ctrl+E or `text`"),
    hint(
        "Struck through",
        "In the prompt",
        "Ctrl+Shift+X or ~~text~~",
    ),
    hint("Paste without formatting", "In the prompt", "Ctrl+Shift+V"),
    hint(
        "Scroll",
        "In the conversation",
        "Arrows, Page Up, Page Down",
    ),
    hint(
        "Go to the start or the end",
        "In the conversation",
        "Home, End",
    ),
    hint(
        "Go to another prompt",
        "In the conversation",
        "Alt+Up, Alt+Down",
    ),
    hint(
        "Go to the next button or link",
        "In the conversation",
        "Tab, or Shift+Tab from the end",
    ),
    hint("Press it", "In the conversation", "Enter"),
    hint(
        "Go back or on in a recording",
        "In the conversation",
        "Left, Right",
    ),
    hint("Copy what's selected", "In the conversation", "Ctrl+C"),
    hint(
        "Select several sessions",
        "In the list",
        "Ctrl or Shift and a click",
    ),
    hint("Select one, or don't", "While you select", "Space"),
    hint("Select the next one, too", "While you select", "Shift+Down"),
    hint("Select all", "While you select", "Ctrl+A"),
    hint("Have a look at one", "While you select", "Enter"),
    hint(
        "Show or hide what's below one",
        "While you select",
        "Right, Left",
    ),
    hint("Delete them", "While you select", "Delete"),
    hint("Find the next one", "In the search", "Enter"),
    hint("Find the one before", "In the search", "Shift+Enter"),
    hint("Go to another image", "In a large image", "Left, Right"),
    hint(
        "Larger, or smaller",
        "In a large image",
        "+, -, or the wheel of the mouse",
    ),
    hint("All of it, or every pixel", "In a large image", "0, 1"),
    hint("Copy it", "In a large image", "Ctrl+C"),
    hint("Save it as a file", "In a large image", "Ctrl+S"),
    hint("Open it in another program", "In a large image", "Ctrl+O"),
    hint("Back to the conversation", "In a large image", "Escape"),
];

/// What these do is only possible with an image over the window.
macro_rules! in_viewer {
    ($($keys:literal $action:ident),* $(,)?) => {
        [$(KeyBinding::new(lasting($keys), $action, Some(VIEWER))),*]
    };
}

pub fn bind(cx: &mut App) {
    for command in COMMANDS {
        let place = match command.group {
            "Sepulkit" => ROOT,
            _ => WINDOW,
        };
        let keys = command.keys.iter();
        cx.bind_keys(keys.map(|keys| (command.bind)(lasting(keys), place)));
    }
    for list in [LIST, SELECTING, CHOICES, WAITING, START] {
        cx.bind_keys([
            KeyBinding::new("up", Previous, Some(list)),
            KeyBinding::new("down", Next, Some(list)),
            KeyBinding::new("escape", Leave, Some(list)),
        ]);
    }
    cx.bind_keys([
        KeyBinding::new("tab", NextLevel, Some(MODELS)),
        KeyBinding::new("shift-tab", PreviousLevel, Some(MODELS)),
        KeyBinding::new("alt-c", NextContext, Some(MODELS)),
        KeyBinding::new("escape", Leave, Some(TITLE)),
        KeyBinding::new("escape", Leave, Some(FIND)),
        KeyBinding::new("escape", Leave, Some(READ_ONLY)),
        KeyBinding::new("escape", Interrupt, Some(CHAT)),
        KeyBinding::new("space", SelectThis, Some(SELECTING)),
        KeyBinding::new("enter", Choose, Some(SELECTING)),
        KeyBinding::new("right", GoRight, Some(SELECTING)),
        KeyBinding::new("left", GoLeft, Some(SELECTING)),
        KeyBinding::new("shift-down", SelectNext, Some(SELECTING)),
        KeyBinding::new("shift-up", SelectPrevious, Some(SELECTING)),
        KeyBinding::new(lasting("ctrl-a"), SelectAll, Some(SELECTING)),
        KeyBinding::new("delete", Remove, Some(SELECTING)),
        // That's what most keyboards for a Mac have instead.
        KeyBinding::new("backspace", Remove, Some(SELECTING)),
        KeyBinding::new("enter", Choose, Some(CHOICES)),
        KeyBinding::new("enter", Choose, Some(WAITING)),
        KeyBinding::new("alt-up", MoveUp, Some(WAITING)),
        KeyBinding::new("alt-down", MoveDown, Some(WAITING)),
        KeyBinding::new("delete", Remove, Some(WAITING)),
    ]);
    cx.bind_keys(in_viewer![
        "escape" Leave,
        "left" GoLeft,
        "right" GoRight,
        "up" GoUp,
        "down" GoDown,
        "pageup" PreviousImage,
        "pagedown" NextImage,
        "home" FirstImage,
        "end" LastImage,
        "+" ZoomIn,
        "=" ZoomIn,
        "ctrl-+" ZoomIn,
        "ctrl-=" ZoomIn,
        "-" ZoomOut,
        "ctrl--" ZoomOut,
        "0" ZoomToFit,
        "ctrl-0" ZoomToFit,
        "1" ZoomToPixels,
        "ctrl-1" ZoomToPixels,
        "ctrl-c" CopyImage,
        "ctrl-s" SaveImage,
        "ctrl-o" OpenImage,
    ]);
}

/// The keys of an action, in words, such as `Ctrl+N`. Empty if it has none.
pub fn keys(action: &dyn Action) -> String {
    let command = COMMANDS.iter().find(|it| (it.action)().partial_eq(action));
    let keys = command.and_then(|command| command.keys.first());
    keys.map_or_else(|| describe(keys_in_viewer(action)), |keys| describe(keys))
}

/// Those that the buttons above a large image tell about.
fn keys_in_viewer(action: &dyn Action) -> &'static str {
    let keys: [(Box<dyn Action>, &str); 9] = [
        (Box::new(PreviousImage), "left"),
        (Box::new(NextImage), "right"),
        (Box::new(ZoomIn), "+"),
        (Box::new(ZoomOut), "-"),
        (Box::new(ZoomToFit), "0"),
        (Box::new(ZoomToPixels), "1"),
        (Box::new(CopyImage), "ctrl-c"),
        (Box::new(SaveImage), "ctrl-s"),
        (Box::new(OpenImage), "ctrl-o"),
    ];
    let mut keys = keys.into_iter();
    let found = keys.find(|(it, _)| it.partial_eq(action));
    found.map_or("", |(_, keys)| keys)
}

/// The keys of a [`Hint`] on this system.
pub fn describe_hint(hint: &Hint) -> String {
    match cfg!(target_os = "macos") {
        true => hint.keys.replace("Ctrl+", "Cmd+"),
        false => hint.keys.to_owned(),
    }
}

/// `Ctrl+Shift+P` instead of `ctrl-shift-p`.
pub fn describe(keys: &str) -> String {
    // The system only matters for an alias that nothing in here uses.
    match Keystroke::parse_with_os(&on_this_system(keys), OperatingSystem::Unknown) {
        Ok(stroke) => Kbd::format(&stroke),
        Err(_) => String::new(),
    }
}

/// What a button does, and its keys.
pub fn tip(text: &str, action: &dyn Action) -> SharedString {
    match keys(action) {
        keys if keys.is_empty() => text.to_owned().into(),
        keys => format!("{text}  {keys}").into(),
    }
}

/// Does the same as the keys of an action, for a button.
pub fn run(action: impl Action) -> impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static {
    move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx)
}
