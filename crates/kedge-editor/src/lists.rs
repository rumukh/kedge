//! How lines of lists and quotes begin, and what the next one begins with.

/// Everything before the content of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lead<'a> {
    /// Indentation and quote signs.
    pub outer: &'a str,
    pub item: Option<Item<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item<'a> {
    marker: Marker<'a>,
    /// The marker with the spaces after it, and the box of a task.
    pub text: &'a str,
    spaces: &'a str,
    is_task: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Marker<'a> {
    Bullet(char),
    /// As it's written, for example with a zero before it.
    Number(&'a str, char),
}

impl<'a> Lead<'a> {
    pub fn of(line: &'a str) -> Self {
        let outer = outer_len(line);
        Self {
            outer: &line[..outer],
            item: Item::at_start(&line[outer..]),
        }
    }

    pub fn len(&self) -> usize {
        self.outer.len() + self.item.map_or(0, |item| item.text.len())
    }

    pub fn is_quote(&self) -> bool {
        self.outer.contains('>')
    }

    /// How the next line begins, if the user goes on with the list or the quote.
    pub fn next(&self) -> Option<String> {
        let item = match self.item {
            Some(item) => item.next(),
            None if self.is_quote() => String::new(),
            None => return None,
        };
        Some(format!("{}{item}", self.outer))
    }

    /// The outer part with one quote less.
    pub fn without_last_quote(&self) -> &'a str {
        let end = self.outer.rfind('>').unwrap_or(0);
        &self.outer[..end]
    }
}

impl<'a> Item<'a> {
    fn at_start(text: &'a str) -> Option<Self> {
        if is_rule(text) {
            return None;
        }
        let digits = text.len() - text.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let mut characters = text[digits..].chars();
        let marker = match characters.next()? {
            sign @ ('-' | '*' | '+') if digits == 0 => Marker::Bullet(sign),
            sign @ ('.' | ')') if (1..=9).contains(&digits) => {
                Marker::Number(&text[..digits], sign)
            }
            _ => return None,
        };
        let rest = characters.as_str();
        let after = rest.trim_start_matches([' ', '\t']);
        let spaces = &rest[..rest.len() - after.len()];
        if spaces.is_empty() {
            return None;
        }
        let is_task = ["[ ] ", "[x] ", "[X] "]
            .iter()
            .any(|sign| after.starts_with(sign));
        let content = if is_task { &after[4..] } else { after };
        Some(Self {
            marker,
            text: &text[..text.len() - content.len()],
            spaces,
            is_task,
        })
    }

    fn next(&self) -> String {
        let marker = match self.marker {
            Marker::Bullet(sign) => sign.to_string(),
            Marker::Number(digits, sign) => format!("{}{sign}", counted_on(digits, 1)),
        };
        let task = if self.is_task { "[ ] " } else { "" };
        format!("{marker}{}{task}", self.spaces)
    }

    pub fn number(&self) -> Option<i64> {
        self.digits()?.parse().ok()
    }

    /// The number as it's written.
    pub fn digits(&self) -> Option<&'a str> {
        match self.marker {
            Marker::Number(digits, _) => Some(digits),
            Marker::Bullet(_) => None,
        }
    }

    /// How far the content of an item has to be indented to be part of it.
    pub fn width(&self) -> usize {
        let task = if self.is_task { 4 } else { 0 };
        self.text.len() - task
    }
}

/// Another number, written in the same way.
pub fn counted_on(digits: &str, by: i64) -> String {
    let number = digits.parse::<i64>().unwrap_or(0) + by;
    let width = if digits.starts_with('0') {
        digits.len()
    } else {
        0
    };
    format!("{number:0width$}")
}

fn outer_len(line: &str) -> usize {
    let mut len = 0;
    loop {
        let rest = &line[len..];
        let after = rest.trim_start_matches([' ', '\t']);
        len += rest.len() - after.len();
        if !after.starts_with('>') {
            return len;
        }
        len += 1;
        if line[len..].starts_with(' ') {
            len += 1;
        }
    }
}

/// `---`, which would be a line between two parts of the text.
fn is_rule(text: &str) -> bool {
    let mut signs = text.chars().filter(|c| !c.is_whitespace());
    let Some(first @ ('-' | '*')) = signs.next() else {
        return false;
    };
    let mut count = 1;
    signs.all(|sign| {
        count += 1;
        sign == first
    }) && count >= 3
}

/// How wide indentation is. A tab goes to the next multiple of four.
pub fn width(indentation: &str) -> usize {
    let mut width = 0;
    for character in indentation.chars() {
        width += if character == '\t' { 4 - width % 4 } else { 1 };
    }
    width
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_quotes_go_on() {
        for (line, len, next) in [
            ("- a", 2, Some("- ")),
            ("  * a", 4, Some("  * ")),
            ("+   a", 4, Some("+   ")),
            ("9. a", 3, Some("10. ")),
            ("2) a", 3, Some("3) ")),
            ("- [x] a", 6, Some("- [ ] ")),
            ("- [y] a", 2, Some("- ")),
            ("> a", 2, Some("> ")),
            (">> a", 3, Some(">> ")),
            ("> - a", 4, Some("> - ")),
            (">- ", 3, Some(">- ")),
            ("- ", 2, Some("- ")),
            ("    a", 4, None),
            ("-", 0, None),
            ("-a", 0, None),
            ("---", 0, None),
            ("* * *", 0, None),
            ("**a** b", 0, None),
            ("1234567890. a", 0, None),
            ("a - b", 0, None),
            ("", 0, None),
        ] {
            let lead = Lead::of(line);
            assert_eq!(lead.len(), len, "{line:?}");
            assert_eq!(lead.next().as_deref(), next, "{line:?}");
        }
    }

    #[test]
    fn a_quote_can_be_left() {
        for (line, outer) in [("> a", ""), (">> a", ">"), ("> > a", "> ")] {
            assert_eq!(Lead::of(line).without_last_quote(), outer);
        }
    }
}
