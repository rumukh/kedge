//! Keys for the commands of extensions.
//!
//! An extension only suggests a key. It gets it if that types nothing, and if nobody else has it,
//! wherever that works. A command without a key is still in the list of all commands.
//!
//! GPUI can't take a binding back. So a key stays bound once a command had it, and which command it
//! runs is found when somebody presses it.

use std::{collections::HashSet, mem::swap, rc::Rc, slice::from_ref};

use gpui_kit::{
    Action, App, Entity, Global, KeyBinding, KeyBindingContextPredicate, Keystroke,
    OperatingSystem, component::kbd::Kbd,
};
use kedge_link::extensions::CommandSpec;

use crate::extensions::Extensions;

/// Somebody has pressed a key that a command of an extension has, or had once.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = kedge_panels, no_json)]
pub struct Pressed(Keystroke);

/// The keys that are bound for extensions.
#[derive(Default)]
struct Bound(HashSet<Keystroke>);

impl Global for Bound {}

/// Binds the keys of all commands that don't have theirs yet, in this context.
pub fn bind(extensions: &Entity<Extensions>, context: &str, cx: &mut App) {
    let os = cx.platform_info().os;
    let keys = extensions.read(cx).commands();
    let keys: Vec<Keystroke> = keys.filter_map(|(_, it)| wish(it, os)).collect();
    for key in keys {
        if cx.default_global::<Bound>().0.contains(&key) || is_taken(&key, cx) {
            continue;
        }
        let context = KeyBindingContextPredicate::parse(context).ok().map(Rc::new);
        let (text, action) = (key.unparse(os), Box::new(Pressed(key.clone())));
        if let Ok(binding) = KeyBinding::load(&text, action, context, false, None, cx) {
            cx.bind_keys([binding]);
            cx.global_mut::<Bound>().0.insert(key);
        }
    }
}

/// Whether Kedge does something with this key anywhere.
fn is_taken(key: &Keystroke, cx: &App) -> bool {
    let all = cx.key_bindings();
    let all = all.borrow();
    all.bindings()
        .any(|binding| binding.match_keystrokes(from_ref(key)).is_some())
}

/// The command that this key runs at the moment, and its extension.
pub fn find<'a>(
    extensions: &'a Extensions,
    pressed: &Pressed,
    cx: &App,
) -> Option<(&'a str, &'a CommandSpec)> {
    first_with(extensions, &pressed.0, cx.platform_info().os)
}

/// If several want the same key, the first one gets it.
fn first_with<'a>(
    extensions: &'a Extensions,
    key: &Keystroke,
    os: OperatingSystem,
) -> Option<(&'a str, &'a CommandSpec)> {
    let mut commands = extensions.commands();
    commands.find(|(_, command)| wish(command, os).as_ref() == Some(key))
}

/// The key that a command really has, such as `Ctrl+Shift+T`.
pub fn describe(
    extensions: &Extensions,
    extension: &str,
    command: &CommandSpec,
    cx: &App,
) -> Option<String> {
    let os = cx.platform_info().os;
    let key = wish(command, os)?;
    let first = first_with(extensions, &key, os);
    let has_it = first.is_some_and(|(from, it)| from == extension && it.name == command.name);
    let is_bound = cx
        .try_global::<Bound>()
        .is_some_and(|bound| bound.0.contains(&key));
    (has_it && is_bound).then(|| Kbd::format(&key))
}

fn wish(command: &CommandSpec, os: OperatingSystem) -> Option<Keystroke> {
    read(command.key.as_deref()?, os)
}

/// The host has already refused what types something everywhere. But not every system is the same.
fn read(key: &str, os: OperatingSystem) -> Option<Keystroke> {
    if key.is_empty() || key.contains(char::is_whitespace) {
        return None;
    }
    let mut key = Keystroke::parse_with_os(key, os).ok()?;
    let types = key.key.chars().count() == 1 || key.key == "space";
    let modifiers = &mut key.modifiers;
    if os == OperatingSystem::Mac {
        if modifiers.alt && types {
            return None;
        }
        swap(&mut modifiers.control, &mut modifiers.platform);
        return Some(key);
    }
    // They're for windows, and work in every program.
    let is_of_system = modifiers.alt && ["space", "f4", "tab", "escape"].contains(&&*key.key);
    (!is_of_system).then_some(key)
}

#[cfg(test)]
mod tests {
    use OperatingSystem::{Linux, Mac, Windows};

    use super::*;

    #[test]
    fn a_key_means_the_same_on_every_system_or_nothing() {
        let show = |key: &str, os| Some(read(key, os)?.unparse(os));
        for (key, elsewhere, on_mac) in [
            ("ctrl-shift-t", Some("ctrl-shift-t"), Some("cmd-shift-t")),
            ("alt-t", Some("alt-t"), None),
            ("alt-left", Some("alt-left"), Some("alt-left")),
            ("f12", Some("f12"), Some("f12")),
            ("alt-f4", None, Some("alt-f4")),
            ("alt-space", None, None),
            ("ctrl-t x", None, None),
            ("", None, None),
        ] {
            assert_eq!(show(key, Windows).as_deref(), elsewhere, "{key}");
            assert_eq!(show(key, Linux).as_deref(), elsewhere, "{key}");
            assert_eq!(show(key, Mac).as_deref(), on_mac, "{key}");
        }
    }
}
