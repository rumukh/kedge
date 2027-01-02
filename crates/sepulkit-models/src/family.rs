//! What's known about a family of models, because no list says it. This is what their makers promise, or what
//! was tried. If a server refuses something of it after all, [`Provider`](crate::Provider) does without it.

/// Whether a model understands that the effort changes within a conversation.
pub(crate) fn can_change_effort(name: &str) -> bool {
    match name.split_once('-') {
        Some(("claude", _)) => version(name) >= Some((5, 5)),
        Some(("gpt", _)) => version(name) >= Some((6, 0)),
        _ => false,
    }
}

/// Whether it can be told how to use its cache.
pub(crate) fn has_cache_options(name: &str) -> bool {
    name.starts_with("gpt-") && version(name) >= Some((5, 6))
}

/// Whether it still gets what it has thought when a new prompt follows. Tried with one model of each family in
/// December 2026. MAI forgets it with the next prompt, and older ones of Claude and GPT probably do so, too.
pub(crate) fn keeps_thoughts(name: &str) -> bool {
    match name.split_once('-') {
        Some(("claude", _)) => version(name) >= Some((5, 5)),
        Some(("gpt", _)) => version(name) >= Some((5, 6)),
        Some(("grok", _)) => version(name) >= Some((4, 7)),
        _ => false,
    }
}

/// Fable and Mythos have numbers of their own: by Anthropic's documentation, they can do since 5.1 what all others
/// can since 5.5, and keep their thoughts. At Copilot, nobody has tried that.
pub(crate) fn is_ahead(name: &str) -> bool {
    let is_one = name.starts_with("claude-fable-") || name.starts_with("claude-mythos-");
    is_one && version(name) >= Some((5, 1))
}

/// Whether Copilot's model with this name can hear. Tried with each one in January 2027: only GPT-6.3 Astra
/// can. If a newer one can't after all, its server says so, and [`Provider`](crate::Provider) remembers it.
pub(crate) fn hears(name: &str) -> bool {
    name.starts_with("gpt-") && version(name) >= Some((6, 3))
}

/// The first number in a name such as `gpt-6-luna` or `claude-opus-5.6`.
pub(crate) fn version(name: &str) -> Option<(u32, u32)> {
    name.split('-').find_map(|part| {
        let (major, minor) = part.split_once('.').unwrap_or((part, "0"));
        Some((major.parse().ok()?, minor.parse().ok()?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_models_can_do_more() {
        for (name, effort, cache, thoughts, sound) in [
            ("claude-opus-5.6", true, false, true, false),
            ("claude-haiku-5.5", true, false, true, false),
            ("claude-sonnet-5", false, false, false, false),
            ("claude-haiku-4.5", false, false, false, false),
            ("claude-opus-6-fast", true, false, true, false),
            ("claude-fable-5.2", false, false, false, false),
            ("gpt-6-luna", true, true, true, false),
            ("gpt-6.2-astra", true, true, true, false),
            ("gpt-6.3-astra", true, true, true, true),
            ("gpt-10.1-sol", true, true, true, true),
            ("gpt-5.6-sol-fast", false, true, true, false),
            ("gpt-5.3-codex", false, false, false, false),
            ("gpt-next", false, false, false, false),
            ("grok-6.4", false, false, true, false),
            ("mai-code-2-flash", false, false, false, false),
            ("gemini-4-neon", false, false, false, false),
        ] {
            let can = (
                can_change_effort(name),
                has_cache_options(name),
                keeps_thoughts(name),
                hears(name),
            );
            assert_eq!(can, (effort, cache, thoughts, sound), "{name}");
        }
        let names = [
            "claude-fable-5",
            "claude-fable-5.1",
            "claude-mythos-5.2",
            "claude-opus-5.1",
        ];
        assert_eq!(names.map(is_ahead), [false, true, true, false]);
    }
}
