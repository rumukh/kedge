//! Keys for commands and panels, as authors write them: `ctrl-shift-t`. On a Mac, `ctrl` stands for
//! the command key.

const NAMED: [&str; 14] = [
    "enter",
    "escape",
    "space",
    "tab",
    "backspace",
    "delete",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
];

/// The window needs these itself, or the system does. It's one list for Windows and Linux, because the
/// same extension can be used on both. A test of `sepulkit-desktop` finds out if this isn't right any
/// more.
const TAKEN: &str = "\
    ctrl-a ctrl-shift-a alt-a ctrl-b ctrl-c alt-c ctrl-shift-d ctrl-e ctrl-shift-e ctrl-f ctrl-h ctrl-i \
    ctrl-shift-i ctrl-k ctrl-shift-l ctrl-m ctrl-n ctrl-shift-n alt-n ctrl-o ctrl-shift-p ctrl-q \
    ctrl-shift-r ctrl-t ctrl-shift-u ctrl-v ctrl-shift-v ctrl-x ctrl-shift-x ctrl-y alt-y ctrl-z ctrl-shift-z \
    ctrl-0 ctrl-= ctrl-[ ctrl-] ctrl-, ctrl-. ctrl-enter alt-enter alt-escape \
    alt-shift-escape alt-space alt-shift-space ctrl-tab alt-tab alt-shift-tab ctrl-backspace \
    ctrl-shift-backspace ctrl-delete ctrl-up ctrl-shift-up alt-up alt-shift-up ctrl-down \
    ctrl-shift-down alt-down alt-shift-down ctrl-left ctrl-shift-left alt-shift-left ctrl-right \
    ctrl-shift-right alt-shift-right ctrl-home ctrl-shift-home ctrl-end ctrl-shift-end \
    ctrl-pageup ctrl-pagedown f1 f2 f3 shift-f3 alt-f4 alt-shift-f4 f6 f7 f8 f9 shift-f10 f11";

/// The same on a Mac. Text fields need other keys there, and the system does. `alt` with a character
/// is missing here, because that always types something.
const TAKEN_ON_MAC: &str = "\
    ctrl-a ctrl-shift-a ctrl-b ctrl-c ctrl-shift-d ctrl-e ctrl-shift-e ctrl-f ctrl-shift-f ctrl-h \
    ctrl-shift-h ctrl-i ctrl-j ctrl-k ctrl-shift-l ctrl-m ctrl-shift-m ctrl-n ctrl-shift-n ctrl-o \
    ctrl-shift-p ctrl-q ctrl-shift-r ctrl-t ctrl-shift-u ctrl-v ctrl-shift-v ctrl-w ctrl-shift-w ctrl-x \
    ctrl-shift-x ctrl-z ctrl-shift-z ctrl-0 ctrl-shift-3 ctrl-shift-4 ctrl-shift-5 ctrl-= ctrl-[ \
    ctrl-] ctrl-, ctrl-. ctrl-` ctrl-shift-` ctrl-enter alt-enter ctrl-space ctrl-shift-space \
    ctrl-tab ctrl-shift-tab ctrl-backspace ctrl-shift-backspace alt-backspace ctrl-delete \
    alt-delete ctrl-up ctrl-shift-up alt-up alt-shift-up ctrl-down ctrl-shift-down alt-down \
    alt-shift-down ctrl-left ctrl-shift-left alt-left alt-shift-left ctrl-right ctrl-shift-right \
    alt-right alt-shift-right f1 f2 f3 shift-f3 f6 f7 f8 f9 shift-f10 f11";

const IS_MAC: bool = cfg!(target_os = "macos");

/// With neither `ctrl` nor `alt`, it would be in the way when somebody types. With both, too: on
/// many keyboards, that's the key for further characters.
pub(crate) fn is_key(key: &str) -> bool {
    let mut parts: Vec<&str> = key.split('-').collect();
    let last = parts.pop().unwrap_or_default();
    let mut chars = last.chars();
    let is_char = matches!((chars.next(), chars.next()), (Some(char), None)
        if !char.is_whitespace() && !char.is_uppercase());
    let is_function = last
        .strip_prefix('f')
        .and_then(|number| number.parse::<u8>().ok())
        .is_some_and(|number| (1..=24).contains(&number));
    let has = |modifier: &str| parts.contains(&modifier);
    let are_known = parts
        .iter()
        .all(|part| matches!(*part, "ctrl" | "alt" | "shift"));
    (is_char || is_function || NAMED.contains(&last))
        && are_known
        && (has("ctrl") != has("alt") || is_function)
}

/// The same key can be written in several ways, such as `shift-ctrl-t`. This is always the same.
pub fn ordered(key: &str) -> String {
    let parts: Vec<&str> = key.split('-').collect();
    let mut ordered = String::new();
    for modifier in ["ctrl", "alt", "shift"] {
        if parts.contains(&modifier) {
            ordered.push_str(modifier);
            ordered.push('-');
        }
    }
    ordered + parts.last().unwrap_or(&"")
}

/// Whether something else happens with it in Sepulkit's window, so that no extension gets it.
pub fn is_taken(key: &str) -> bool {
    let key = ordered(key);
    let mut taken = if IS_MAC { TAKEN_ON_MAC } else { TAKEN }.split(' ');
    taken.any(|taken| taken == key) || types(&key)
}

/// Whether it types something on this system. On a Mac, `alt-t` is a `†`.
pub fn types(key: &str) -> bool {
    let key = ordered(key);
    let with_alt = key.strip_prefix("alt-").filter(|_| IS_MAC);
    with_alt.is_some_and(|key| {
        let key = key.strip_prefix("shift-").unwrap_or(key);
        key.chars().count() == 1 || key == "space"
    })
}

/// All that an extension can have, on an American keyboard.
pub fn every() -> impl Iterator<Item = String> {
    let chars = ('a'..='z').chain('0'..='9').chain("`=[]\\;',./".chars());
    let functions = (1..=24).map(|number| format!("f{number}"));
    let keys = chars.map(String::from).chain(NAMED.map(String::from));
    let keys = keys.chain(functions);
    let keys = keys.flat_map(|key| {
        let modifiers = ["", "shift-", "ctrl-", "ctrl-shift-", "alt-", "alt-shift-"];
        modifiers.map(|modifiers| format!("{modifiers}{key}"))
    });
    keys.filter(|key| is_key(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_never_get_in_the_way_of_typing() {
        for key in ["ctrl-t", "alt-shift-up", "ctrl-,", "f5", "shift-f12"] {
            assert!(is_key(key), "{key}");
        }
        for key in [
            "t",
            "shift-t",
            "ctrl",
            "ctrl-T",
            "cmd-t",
            "ctrl-foo",
            "",
            "f0",
            "ctrl-alt-t",
        ] {
            assert!(!is_key(key), "{key}");
        }
    }

    #[test]
    fn a_key_is_the_same_however_its_written() {
        assert_eq!(ordered("shift-ctrl-t"), "ctrl-shift-t");
        assert_eq!(ordered("f5"), "f5");
        assert!(every().all(|key| ordered(&key) == key));
    }
}
