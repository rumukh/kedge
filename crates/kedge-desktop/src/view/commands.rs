//! Everything that has a key.
//!
//! GPUI takes letters from where they are on an American keyboard if the layout has other ones. So
//! Ctrl+N also works where that key types т or ν.

use gpui_kit::{Action, App, KeyBinding, SharedString, Window, actions, component::kbd::Kbd};

actions!(
    kedge,
    [
        NewSession,
        FindSession,
        ShowCommands,
        NextSession,
        PreviousSession,
        LastSession,
        NextUrgent,
        ToggleList,
        Rename,
        Archive,
        Delete,
        MarkUnread,
        CopyId,
        OpenFolder,
        ChooseModel,
        AddFiles,
        SendLater,
        Stop,
        /// To the conversation, or to what the agent asks, or back.
        SwitchPane,
        ShowWaiting,
        OpenSettings,
        LargerText,
        SmallerText,
        NormalText,
        FullScreen,
        Quit,
        // In lists.
        Previous,
        Next,
        Choose,
        MoveUp,
        MoveDown,
        Remove,
        Leave,
    ]
);

/// The whole window.
pub const WINDOW: &str = "Kedge";
/// The list of sessions with its search.
pub const LIST: &str = "SessionList";
/// Prompts that wait.
pub const WAITING: &str = "WaitingPrompts";
/// The page for a new session.
pub const START: &str = "NewSession";
/// A list to choose from, such as the one with all commands.
pub const CHOICES: &str = "Choices";

/// A command that the user can find in the list of all commands.
pub struct Command {
    pub name: &'static str,
    pub group: &'static str,
    /// The first one is shown.
    pub keys: &'static [&'static str],
    pub action: fn() -> Box<dyn Action>,
    bind: fn(&'static str) -> KeyBinding,
}

macro_rules! commands {
    ($($group:literal: [$($name:literal $action:ident $keys:expr),* $(,)?]),* $(,)?) => {
        &[$($(Command {
            name: $name,
            group: $group,
            keys: &$keys,
            action: || Box::new($action),
            bind: |keys| KeyBinding::new(keys, $action, Some(WINDOW)),
        }),*),*]
    };
}

/// In the order in which they're shown.
pub const COMMANDS: &[Command] = commands! {
    "Sessions": [
        "New session" NewSession ["ctrl-n"],
        "Find a session" FindSession ["ctrl-k"],
        "Go to the next one that needs you" NextUrgent ["f8"],
        "Go to the one from before" LastSession ["ctrl-tab"],
        "Go to the next one in the list" NextSession ["ctrl-pagedown"],
        "Go to the previous one in the list" PreviousSession ["ctrl-pageup"],
        "Show or hide the list" ToggleList ["ctrl-shift-l"],
    ],
    "This session": [
        "Send after this turn" SendLater ["alt-enter"],
        "Stop the agent" Stop ["ctrl-shift-backspace"],
        "Choose the model" ChooseModel ["ctrl-m"],
        "Add files and images" AddFiles ["ctrl-o"],
        "Switch between prompt and conversation" SwitchPane ["f6"],
        "Go to the waiting prompts" ShowWaiting ["alt-up"],
        "Rename" Rename ["f2"],
        "Archive, or take back from there" Archive ["ctrl-shift-a"],
        "Mark as new" MarkUnread ["ctrl-shift-u"],
        "Open the folder" OpenFolder [],
        "Copy the ID" CopyId [],
        "Delete" Delete [],
    ],
    "Kedge": [
        "All commands and keys" ShowCommands ["f1", "ctrl-shift-p"],
        "Settings" OpenSettings ["ctrl-,"],
        "Larger text" LargerText ["ctrl-=", "ctrl-+"],
        "Smaller text" SmallerText ["ctrl--"],
        "Normal text" NormalText ["ctrl-0"],
        "Full screen" FullScreen ["f11"],
        "Quit" Quit ["ctrl-q"],
    ],
};

pub fn bind(cx: &mut App) {
    for command in COMMANDS {
        cx.bind_keys(
            command
                .keys
                .iter()
                .map(|keys: &&'static str| (command.bind)(keys)),
        );
    }
    for list in [LIST, CHOICES, WAITING, START] {
        cx.bind_keys([
            KeyBinding::new("up", Previous, Some(list)),
            KeyBinding::new("down", Next, Some(list)),
            KeyBinding::new("escape", Leave, Some(list)),
        ]);
    }
    cx.bind_keys([
        KeyBinding::new("enter", Choose, Some(CHOICES)),
        KeyBinding::new("enter", Choose, Some(WAITING)),
        KeyBinding::new("alt-up", MoveUp, Some(WAITING)),
        KeyBinding::new("alt-down", MoveDown, Some(WAITING)),
        KeyBinding::new("delete", Remove, Some(WAITING)),
    ]);
}

/// The keys of an action, in words, such as `Ctrl+N`. Empty if it has none.
pub fn keys(action: &dyn Action) -> String {
    let command = COMMANDS.iter().find(|it| (it.action)().partial_eq(action));
    let keys = command.and_then(|command| command.keys.first());
    keys.map_or(String::new(), |keys| describe(keys))
}

/// `Ctrl+Shift+P` instead of `ctrl-shift-p`.
pub fn describe(keys: &'static str) -> String {
    match gpui_kit::Keystroke::parse(keys) {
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
