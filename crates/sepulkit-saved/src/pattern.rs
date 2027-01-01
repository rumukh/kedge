//! Patterns for names, such as `*.txt`.

/// It makes no difference between upper and lower case, and it also fits itself, because `[a]` can be a name:
/// rather too many than too few.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pattern(String);

impl Pattern {
    pub fn new(pattern: &str) -> Self {
        Self(with_one_case(pattern))
    }

    pub fn text(&self) -> &str {
        &self.0
    }

    pub fn fits(&self, name: &str) -> bool {
        let name = with_one_case(name);
        self.0 == name || fits(&self.0, &name)
    }
}

/// In small letters. None of them becomes two, because `?` stands for one.
fn with_one_case(text: &str) -> String {
    fn only(mut all: impl Iterator<Item = char>) -> Option<char> {
        all.next().filter(|_| all.next().is_none())
    }
    let small = |char: char| {
        let large = only(char.to_uppercase()).unwrap_or(char);
        only(large.to_lowercase()).unwrap_or(large)
    };
    text.chars().map(small).collect()
}

/// The same with exactly these letters.
pub fn fits(mut pattern: &str, mut name: &str) -> bool {
    // What comes after the last `*`, and where that has begun to look for it. To go back to that one is
    // enough: an earlier one could only find the same again.
    let mut last = None;
    loop {
        if pattern.starts_with('*') {
            pattern = pattern.trim_start_matches('*');
            last = Some((pattern, name));
        }
        if let Some(after) = without_first(pattern, name) {
            (pattern, name) = after;
            continue;
        }
        if pattern.is_empty() && name.is_empty() {
            return true;
        }
        let mut left = last.map_or("", |(_, begun)| begun).chars();
        let Some((after, _)) = last.filter(|_| left.next().is_some()) else {
            return false;
        };
        (pattern, name) = (after, left.as_str());
        last = Some((pattern, name));
    }
}

/// What's left of both if the first character of the name fits. It isn't about a `*`.
fn without_first<'a, 'b>(pattern: &'a str, name: &'b str) -> Option<(&'a str, &'b str)> {
    let (mut left, mut after) = (pattern.chars(), name.chars());
    let (first, next) = (left.next()?, after.next()?);
    let left = left.as_str();
    let left = match first {
        '?' => left,
        '[' if let Some((set, left)) = left.split_once(']') => {
            is_in_set(next, set).then_some(left)?
        }
        first => (first == next).then_some(left)?,
    };
    Some((left, after.as_str()))
}

/// What's in square brackets: `a-z_`, or `!a-z_` for everything else.
fn is_in_set(char: char, set: &str) -> bool {
    let others = set.strip_prefix(['!', '^']);
    let all: Vec<char> = others.unwrap_or(set).chars().collect();
    let is_range =
        |part: &[char]| matches!(part, [start, '-', end] if (*start..=*end).contains(&char));
    let is_in = all.contains(&char) || all.windows(3).any(is_range);
    is_in != others.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_fit_names() {
        for (pattern, name, does_fit) in [
            ("a*b*c", "aXbYbZc", true),
            ("a*b*c", "aXbYcZ", false),
            ("*ab", "aab", true),
            ("*a?b", "aaxaab", true),
            ("*[a-c]*[!x]", "yby", true),
            ("*[a-c]*[!x]", "ybx", false),
            ("*", "", true),
            ("?*", "", false),
            ("**a**", "a", true),
            ("a", "ab", false),
            ("ab", "a", false),
        ] {
            assert_eq!(fits(pattern, name), does_fit, "{pattern} {name}");
        }
        for (pattern, name) in [
            ("?1.LOG", "\u{130}1.log"),
            ("STRA\u{df}E*", "stra\u{df}e.txt"),
            ("[ID].tsx", "[id].tsx"),
            ("*\u{3c2}", "\u{391}\u{3a3}"),
        ] {
            assert!(Pattern::new(pattern).fits(name), "{pattern} {name}");
        }
        // Anybody can have such a file, and nobody should have to wait for it.
        let begun = std::time::Instant::now();
        assert!(!fits(&("*a".repeat(100) + "*b"), &"a".repeat(255)));
        assert!(begun.elapsed().as_secs() < 5);
    }
}
