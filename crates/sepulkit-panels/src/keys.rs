//! Keys for the commands and panels of extensions.
//!
//! An extension only suggests a key. It gets it if that types nothing, and if nobody else has it,
//! wherever that works. Everything is in the list of all commands, too, so nothing depends on a key.
//!
//! GPUI can't take a binding back. So a key stays bound once somebody had it, and what it does is
//! found when somebody presses it.

use std::{collections::HashSet, mem::swap, rc::Rc, slice::from_ref};

use gpui_kit::{
    Action, App, Entity, Global, KeyBinding, KeyBindingContextPredicate, Keystroke,
    OperatingSystem, component::kbd::Kbd,
};

use crate::extensions::Extensions;

/// Somebody has pressed a key that an extension has, or had once.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = sepulkit_panels, no_json)]
pub struct Pressed(Keystroke);

/// What a key can be for, by the name of the extension and its own name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keyed<'a> {
    /// Runs it.
    Command(&'a str, &'a str),
    /// Shows it and goes there, and hides it the next time.
    Panel(&'a str, &'a str),
}

/// The keys that are bound for extensions.
#[derive(Default)]
struct Bound(HashSet<Keystroke>);

impl Global for Bound {}

/// Binds all keys that extensions want and that aren't bound yet, in this context.
pub fn bind(extensions: &Entity<Extensions>, context: &str, cx: &mut App) {
    let os = cx.platform_info().os;
    let keys = extensions.read(cx).keys();
    let keys: Vec<Keystroke> = keys.filter_map(|(_, key)| read(key, os)).collect();
    for key in keys {
        if cx.default_global::<Bound>().0.contains(&key) || is_bound(&key, cx) {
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

/// The name of a place for keys that covers everything else of the window, such as a large image. What a
/// key does there has nothing to do with extensions, so they can have the same one.
pub const COVER: &str = "Cover";

/// Whether somebody does something with this key anywhere.
fn is_bound(key: &Keystroke, cx: &App) -> bool {
    let cover = KeyBindingContextPredicate::Identifier(COVER.into());
    let all = cx.key_bindings();
    let all = all.borrow();
    all.bindings()
        .filter(|binding| binding.predicate().is_none_or(|it| *it != cover))
        .any(|binding| binding.match_keystrokes(from_ref(key)).is_some())
}

/// Whether no extension can have this key here, because it's for something else.
pub fn is_taken(key: &str, cx: &App) -> bool {
    let key = read(key, cx.platform_info().os);
    key.is_none_or(|key| is_bound(&key, cx))
}

/// What this key does at the moment.
pub fn find<'a>(extensions: &'a Extensions, pressed: &Pressed, cx: &App) -> Option<Keyed<'a>> {
    first_with(extensions, &pressed.0, cx.platform_info().os)
}

/// If several want the same key, the first one gets it.
fn first_with<'a>(
    extensions: &'a Extensions,
    key: &Keystroke,
    os: OperatingSystem,
) -> Option<Keyed<'a>> {
    let mut keys = extensions.keys();
    let first = keys.find(|(_, wish)| read(wish, os).as_ref() == Some(key));
    first.map(|(keyed, _)| keyed)
}

/// The key that something really has, such as `Ctrl+Shift+T`.
pub fn describe(extensions: &Extensions, keyed: Keyed, cx: &App) -> Option<String> {
    let os = cx.platform_info().os;
    let (_, wish) = extensions.keys().find(|(it, _)| *it == keyed)?;
    let key = read(wish, os)?;
    let has_it = first_with(extensions, &key, os) == Some(keyed);
    let is_bound = cx
        .try_global::<Bound>()
        .is_some_and(|bound| bound.0.contains(&key));
    (has_it && is_bound).then(|| Kbd::format(&key))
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
        // For windows and pictures of the screen.
        let shift = modifiers.shift;
        let is_of_system = match &*key.key {
            "tab" | "space" | "`" | "h" | "m" | "w" => modifiers.platform,
            "3" | "4" | "5" => modifiers.platform && shift,
            _ => false,
        };
        return (!is_of_system).then_some(key);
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
            ("ctrl-h", Some("ctrl-h"), None),
            ("ctrl-4", Some("ctrl-4"), Some("cmd-4")),
            ("ctrl-shift-4", Some("ctrl-shift-4"), None),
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
