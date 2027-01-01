use std::sync::Arc;

use super::*;
use crate::{
    link::{Link, Target},
    random::Random,
};

/// All blocks, in a form that's easy to compare: what they're in, what they are, and their text
/// with its styles.
fn show(markdown: &Markdown) -> Vec<String> {
    markdown
        .blocks()
        .iter()
        .map(|block| show_block(block))
        .collect()
}

fn show_block(block: &Block) -> String {
    let mut shown = String::from(if block.is_tight { "^" } else { "" });
    for nest in &block.nest {
        shown.push(match nest {
            Nest::Quote => '>',
            Nest::List => '-',
        });
    }
    for marker in &block.markers {
        shown.push_str(&match marker {
            Marker::Bullet => "(*)".to_owned(),
            Marker::Number(number, end) => format!("({number}{end})"),
            Marker::Task { is_done } => format!("({})", if *is_done { 'x' } else { ' ' }),
        });
    }
    if !shown.is_empty() {
        shown.push(' ');
    }
    match &block.kind {
        Kind::Text(text) => shown.push_str(&show_text(text)),
        Kind::Heading(level, text) => shown.push_str(&format!("h{level} {}", show_text(text))),
        Kind::Code(code) => {
            let start = if code.is_first { "[" } else { "" };
            let end = if code.is_last { "]" } else { "" };
            let (name, text) = (&code.fence.info, code.text.text());
            shown.push_str(&format!("code {name} {start}{text}{end}"));
        }
        Kind::Table(table) => {
            let rows = table.rows.iter().map(|row| {
                let cells: Vec<String> = row.iter().map(show_text).collect();
                cells.join(" / ")
            });
            shown.push_str(&format!("table {}", rows.collect::<Vec<_>>().join(" // ")));
        }
        Kind::Rule => shown.push_str("rule"),
    }
    shown
}

fn show_text(text: &Rich) -> String {
    let mut shown = String::new();
    let mut at = 0;
    for (range, style) in text.styles() {
        shown.push_str(&text.text()[at..range.start]);
        let marks = [
            (style.bold, 'b'),
            (style.italic, 'i'),
            (style.struck, 's'),
            (style.code, 'c'),
            (style.link, 'l'),
            (style.added, '+'),
        ];
        let marks: String = marks.iter().filter(|it| it.0).map(|it| it.1).collect();
        shown.push_str(&format!("{{{marks}:{}}}", &text.text()[range.clone()]));
        at = range.end;
    }
    shown.push_str(&text.text()[at..]);
    shown
}

fn check(cases: &[(&str, &[&str])], is_complete: bool) {
    for (text, expected) in cases {
        let shown = show(&Markdown::new(text, is_complete));
        assert_eq!(shown, *expected, "{text:?}");
    }
}

#[test]
fn text_has_its_styles() {
    check(
        &[
            ("Just text", &["Just text"]),
            (
                "**bold** *it* ~~no~~ `a b` ***both***",
                &["{b:bold} {i:it} {s:no} {c:a b} {bi:both}"],
            ),
            ("a\nb  \nc\\\nd<br>e", &["a\nb\nc\nd\ne"]),
            ("a &amp; b &lt;c&gt; \\*d\\*", &["a & b <c> *d*"]),
            ("`` a`b `` and ` x `", &["{c:a`b} and {c:x}"]),
            (
                "# One\ntext\n\n### Two ###",
                &["h1 One", "^ text", "h3 Two"],
            ),
            ("Title\n---\ntext", &["h2 Title", "^ text"]),
            ("a\n\n---\n\nb", &["a", "rule", "b"]),
            ("snake_case_name 2 * 3 * 4", &["snake_case_name 2 * 3 * 4"]),
            ("\ttabs\tstay code", &["code  [tabs    stay code]"]),
        ],
        true,
    );
}

#[test]
fn lists_and_quotes_become_flat() {
    check(
        &[
            ("- a\n- b\n\n- c", &["-(*) a", "^-(*) b", "-(*) c"]),
            (
                "1. a\n   - b\n\n     more\n2. c",
                &["-(1.) a", "^--(*) b", "-- more", "^-(2.) c"],
            ),
            // Many write the same number for each.
            ("1. a\n1. b\n\n1. c", &["-(1.) a", "^-(2.) b", "-(3.) c"]),
            ("3) a\n5) b", &["-(3)) a", "^-(5)) b"]),
            ("1. a\n\ntext\n\n1. b", &["-(1.) a", "text", "-(1.) b"]),
            ("- [ ] a\n- [x] b", &["-( ) a", "^-(x) b"]),
            ("> a\n> b\n>\n> - c", &["> a\nb", ">-(*) c"]),
            ("- - a", &["--(*)(*) a"]),
            ("-\n- a", &["-(*) ", "^-(*) a"]),
            (
                "text\n- a\n- b\n\nend",
                &["text", "^-(*) a", "^-(*) b", "end"],
            ),
            (
                "1. a\n\n   ```sh\n   x\n\n   y\n   ```\n2. b",
                &["-(1.) a", "- code sh [x\n\ny]", "^-(2.) b"],
            ),
        ],
        true,
    );
}

/// Drawing thousands of things inside of each other would need too much memory.
#[test]
fn nesting_has_a_limit() {
    for mark in [">", "- ", "1. ", "> - "] {
        let markdown = Markdown::new(&format!("{}a\n\nb", mark.repeat(40)), true);
        let block = &markdown.blocks()[0];
        assert_eq!((block.nest.len(), block.text().unwrap().text()), (16, "a"));
        assert_eq!(show(&markdown)[1], "b");
    }
}

/// So a part of it can be selected while there's still more to come.
#[test]
fn code_in_several_lines_knows_its_source() {
    for (text, shown, source) in [
        ("- `one\n  \ttwo` three", "tw", "tw"),
        ("1. `one\n   two` three", "tw", "tw"),
        ("> a `one\n> two`", "one tw", "one\n> tw"),
        ("|a|\n|-|\n|`b\\|c`|", "|c", "\\|c"),
        ("`` ü\nb ``", "b", "b"),
    ] {
        let markdown = Markdown::new(text, true);
        let rich = match &markdown.blocks()[0].kind {
            Kind::Table(table) => &table.rows[1][0],
            _ => markdown.blocks()[0].text().unwrap(),
        };
        let at = rich.text().find(shown).unwrap();
        assert_eq!(
            rich.written(at..at + shown.len()),
            source.replace("\\|", "|"),
            "{text}"
        );
    }
}

#[test]
fn a_quote_knows_where_it_goes_on() {
    let text = "> a\n>\n> - b\n>\n>   c\n> - d\n>\n> > e\n>\n> f\n\n> g";
    let markdown = Markdown::new(text, true);
    let shared: Vec<(usize, usize)> = markdown
        .blocks()
        .iter()
        .map(|block| (block.nest.len(), block.shared))
        .collect();
    // a, b, c, d, e, f, and g, which is a quote of its own.
    let expected = [(1, 0), (2, 1), (2, 2), (2, 1), (2, 1), (1, 1), (1, 0)];
    assert_eq!(shared, expected);
}

#[test]
fn code_stays_as_it_is() {
    check(
        &[
            (
                "```rust\nlet *a* = 1;\n\n# no\n```\nb",
                &["code rust [let *a* = 1;\n\n# no]", "^ b"],
            ),
            ("~~~~\n```\n~~~\n~~~~", &["code  [```\n~~~]"]),
            ("```\nnever ends\n\n- a", &["code  [never ends\n\n- a]"]),
            ("```js title=\"x\"\n```", &["code js title=\"x\" []"]),
            ("a\n```\nb\n```", &["a", "^ code  [b]"]),
            ("  ```\n  a\n    b\n  ```\nc", &["code  [a\n  b]", "^ c"]),
            ("```\n\na\n\n```", &["code  [\na\n]"]),
            ("- ```\n  a\n\n  ```", &["-(*) code  [a\n]"]),
        ],
        true,
    );
    let long = format!("```\n{}```", "line\n".repeat(100));
    let markdown = Markdown::new(&long, true);
    let codes = markdown.blocks().iter().map(|block| match &block.kind {
        Kind::Code(code) => (code.is_first, code.is_last, block.is_tight),
        other => panic!("{other:?}"),
    });
    let expected = [
        (true, false, false),
        (false, false, true),
        (false, true, true),
    ];
    assert_eq!(codes.collect::<Vec<_>>(), expected);
}

#[test]
fn tables_have_their_cells() {
    check(
        &[
            (
                "| a | b |\n|:-:|--:|\n| **c** | `d\\|e` |\n| f |",
                &["table a / b // {b:c} / {c:d|e} // f / "],
            ),
            // The parser would drop what has no column.
            ("|a|\n|-|\n|b|c|d|", &["table a // b{+: | }c|d"]),
        ],
        true,
    );
    let rows: String = (0..40).map(|row| format!("| {row} | x |\n")).collect();
    let markdown = Markdown::new(&format!("| a | b |\n|:-:|--:|\n{rows}\nend"), true);
    let tables: Vec<&Table> = markdown
        .blocks()
        .iter()
        .filter_map(|block| match &block.kind {
            Kind::Table(table) => Some(table),
            _ => None,
        })
        .collect();
    let sizes: Vec<usize> = tables.iter().map(|table| table.rows.len()).collect();
    assert_eq!(sizes, [16, 16, 9]);
    assert_eq!(tables[0].source.len(), 15);
    assert_eq!(tables[2].source[8], "| 39 | x |");
    assert_eq!(&*tables[2].head, "| a | b |\n|:-:|--:|");
    let alignments: Vec<Alignment> = tables[1].columns.iter().map(|it| it.alignment).collect();
    assert_eq!(alignments, [Alignment::Center, Alignment::Right]);
}

#[test]
fn a_table_never_has_more_cells_than_a_window_can_draw() {
    let table = |columns: usize| {
        let (head, line) = ("|a".repeat(columns), "|-".repeat(columns));
        format!("{head}|\n{line}|\n{}", "|b|\n".repeat(50))
    };
    let markdown = Markdown::new(&table(50), true);
    let mut rows = 0;
    for block in markdown.blocks() {
        let Kind::Table(table) = &block.kind else {
            panic!("{block:?}");
        };
        let cells: usize = table.rows.iter().map(Vec::len).sum();
        assert!(cells <= 400, "{cells}");
        rows += table.rows.len();
    }
    assert_eq!(rows, 51);

    let text = table(51);
    let markdown = Markdown::new(&text, true);
    let shown = markdown.blocks().iter().map(|block| match &block.kind {
        Kind::Text(text) => text.text(),
        kind => panic!("{kind:?}"),
    });
    assert_eq!(shown.collect::<Vec<_>>().join("\n"), text.trim_end());
}

#[test]
fn links_say_where_they_lead() {
    check(
        &[
            ("[a **b**](https://c.d) e", &["{l:a }{bl:b} e"]),
            ("see https://a.b/c.", &["see {l:https://a.b/c}."]),
            ("<https://a.b>", &["{l:https://a.b}"]),
            (
                "[good.com](https://evil.com)",
                &["{l:good.com}{l+: (evil.com)}"],
            ),
            ("[](https://evil.com)", &["{l+:https://evil.com/}"]),
            (
                "a[ ](https://evil.com)b",
                &["a{l: }{l+:https://evil.com/}b"],
            ),
            // What's beside a link can look like a part of it.
            (
                "[good](https://evil.com)[.com](https://good.com)",
                &["{l:good}{l+: (evil.com)}{l:.com}{l+: (good.com)}"],
            ),
            (
                "[good](https://evil.com)\\.c**om**",
                &["{l:good}{l+: (evil.com)}.c{b:om}"],
            ),
            (
                "[good](https://evil.com)&#46;com",
                &["{l:good}{l+: (evil.com)}.com"],
            ),
            ("[good](https://evil.com). com", &["{l:good}. com"]),
            (
                "[good](https://evil.com).com",
                &["{l:good}{l+: (evil.com)}.com"],
            ),
            (
                "good.[com](https://evil.com)",
                &["good.{l:com}{l+: (evil.com)}"],
            ),
            ("Is it good?[a.](https://b.c)Yes", &["Is it good?{l:a.}Yes"]),
            // Nothing is opened that could start a program.
            ("[a](javascript:b)", &["[a](javascript:b)"]),
            ("![Cat](https://a.b/c.png)", &["{l+:Image: }{l:Cat}"]),
            (
                "![Cat](data:image/png;base64,AAAA \"x\ny\")",
                &["{+:Image: }Cat{+: (data:image/png;base64,AAAA – x ⏎ y)}"],
            ),
            (
                "- [a]: b\n\n  > [c\n  > d]: e",
                &["-(*) [a]: b", "-> [c\nd]: e"],
            ),
            // Both ends are visible.
            (
                "[a][1] [b]\n\n[1]: https://c.d\n[b]: e",
                &["[a][1] [b]", "[1]: {l:https://c.d}\n[b]: e"],
            ),
        ],
        true,
    );
}

/// They can take the place of the words that stand for them. So lines with nothing else are blocks of
/// their own.
#[test]
fn a_text_knows_its_images() {
    let show = |text: &str| -> Vec<String> {
        let markdown = Markdown::new(text, true);
        let blocks = markdown.blocks().iter().map(|block| {
            let images = block.images.iter();
            let images = images.map(|image| format!(" <{}|{}>", image.text, image.address));
            let text = block.text().map_or("table", |text| text.text());
            let only = if block.is_images { "!" } else { "" };
            format!("{only}{text}{}", images.collect::<String>())
        });
        blocks.collect()
    };
    for (text, expected) in [
        (
            "![A chart](out/a.png \"Title\")",
            &["!Image: A chart <A chart|out/a.png>"][..],
        ),
        ("![](a.png)", &["!Image: a.png <|a.png>"]),
        (
            "![The end](out/end.ogg)",
            &["!Recording: The end <The end|out/end.ogg>"],
        ),
        ("![](end.mp3)", &["!Recording: end.mp3 <|end.mp3>"]),
        (
            "Look:\n![A](a.png)\n ![B](<b c.png>) ![*C*](c.png)\nThey're **nice\n![D](d.png)**.",
            &[
                "Look:",
                "!Image: A\nImage: B Image: C <A|a.png> <B|b c.png> <C|c.png>",
                "They're nice\nImage: D. <D|d.png>",
            ],
        ),
        ("See ![A](a.png) here", &["See Image: A here <A|a.png>"]),
        ("## ![A](a.png)", &["Image: A <A|a.png>"]),
        (
            "1. One\n\n   ![A](C:\\work\\a.png)\n2. Two",
            &["One", "!Image: A <A|C:\\work\\a.png>", "Two"],
        ),
        (
            "|a|b|\n|-|-|\n|![A](a.png)|![B](b.png)|",
            &["table <A|a.png> <B|b.png>"],
        ),
        (
            "`![A](a.png)`\n\n```\n![B](b.png)\n```",
            &["![A](a.png)", "![B](b.png)"],
        ),
        (
            "[![A](https://a.b/c.png)](d.md)",
            &["!Image: A <A|https://a.b/c.png>"],
        ),
    ] {
        assert_eq!(show(text), expected, "{text}");
    }
    // As long as an address isn't complete, nobody knows what it is.
    let growing = Markdown::new("![A](a.p", false);
    assert!(growing.blocks().iter().all(|block| block.images.is_empty()));
}

#[test]
fn a_link_leads_where_the_writer_wanted() {
    for (text, expected) in [
        ("<a@b.cd>", vec!["mailto:a@b.cd"]),
        // A picture in a link leads to where the link does.
        (
            "[![CI](https://a.b/c.svg)](https://a.b/ci)",
            vec!["https://a.b/ci – https://a.b/c.svg"],
        ),
        (
            "[a ![b](c.png \"C\") d](e.md \"E\") [f](g.md)",
            vec!["e.md – E – c.png – C", "g.md"],
        ),
        ("[main.rs:12](main.rs:12)", vec!["main.rs:12"]),
        ("«https://a.b/c»", vec!["https://a.b/c"]),
        // Its text says something else.
        (
            "https://good.com@evil.com/ [a](https://b@c.d)",
            vec!["https://c.d/"],
        ),
        // These lines and stars belong to the address, and not to Markdown.
        (
            "See https://a.b/lib/__main__.html, https://a.b/_c_ and _https://a.b/c_d_",
            vec![
                "https://a.b/lib/__main__.html",
                "https://a.b/_c_",
                "https://a.b/c_d",
            ],
        ),
        (
            "[https://a.b/__c__](https://a.b/__c__) <https://a.b/_d_> [_e_](https://a.b/_e_)",
            vec!["https://a.b/__c__", "https://a.b/_d_", "https://a.b/_e_"],
        ),
        // In Windows, a folder can start with a full stop.
        (
            "[a](C:\\repo\\.github\\a.yml) [b](src\\.b\\c.rs \"T\") ![d](<C:\\.d e.png>)",
            vec![
                "C:\\repo\\.github\\a.yml",
                "src\\.b\\c.rs – T",
                "C:\\.d e.png",
            ],
        ),
        (
            "[a](src/a\\_b.rs) [b](a\\_b.rs)",
            vec!["src/a_b.rs", "a_b.rs"],
        ),
    ] {
        let markdown = Markdown::new(text, true);
        let links = markdown.blocks()[0].text().unwrap().links();
        let links: Vec<String> = links.iter().map(Link::label).collect();
        assert_eq!(links, expected, "{text}");
    }

    // Nobody reads all of that, and it could push something else out of sight.
    let address = format!("https://a.b/{}", "c".repeat(9_000));
    let long = format!("[]({address} \"{}\")", "d".repeat(9_000));
    let markdown = Markdown::new(&long, true);
    let text = markdown.blocks()[0].text().unwrap();
    let start = format!("{}…", &address[..300]);
    assert_eq!(text.text(), start);
    let link = &text.links()[0];
    assert_eq!(link.label(), format!("{start} – {}…", "d".repeat(300)));
    assert_eq!(link.target, Target::Address(address));
}

#[test]
fn addresses_are_shown_as_they_are() {
    check(
        &[
            (
                "**https://a.b/__c__** and https://a.b/*d*e~~f~~ *g*",
                &["{bl:https://a.b/__c__} and {l:https://a.b/*d*e~~f~~} {i:g}"],
            ),
            ("`https://a.b/__c__`", &["{cl:https://a.b/__c__}"]),
            (
                "```\nhttps://a.b/__c__\n```",
                &["code  [https://a.b/__c__]"],
            ),
        ],
        true,
    );
}

/// Some models repeat the same mark until somebody stops them, and that isn't a list any more.
#[test]
fn what_cant_be_meant_is_shown_as_it_is() {
    let text = format!("{}a\nb", "- > 1. ".repeat(50));
    assert_eq!(show(&Markdown::new(&text, true)), [text.trim_end()]);
    let heading = format!("# {}", "a ".repeat(4_000));
    let markdown = Markdown::new(&heading, true);
    assert_eq!(markdown.blocks().len(), 2);
    let is_text = |block: &Arc<Block>| matches!(block.kind, Kind::Text(_));
    assert!(markdown.blocks().iter().all(is_text));
}

#[test]
fn nothing_is_hidden() {
    check(
        &[
            // Codes such as `&#x202E;` can be in an address or in the name of a language, too.
            (
                "![Cat](x:&#x202E;gpj.exe)",
                &["{+:Image: }Cat{+: (x:[U+202E]gpj.exe)}"],
            ),
            (
                "- ```&#x202E;txt.exe\n  a\n  ```",
                &["-(*) code [U+202E]txt.exe [a]"],
            ),
            ("a <b>c</b> <!-- d -->", &["a <b>c</b> <!-- d -->"]),
            ("<!--\nhidden\n-->\n\na", &["<!--\nhidden\n-->", "a"]),
            ("a &#x202E; b\u{202e}", &["a [U+202E] b[U+202E]"]),
            ("#", &["#"]),
        ],
        true,
    );
}

#[test]
fn unfinished_marks_count_at_once() {
    check(
        &[
            ("This is **bo", &["This is {b:bo}"]),
            ("This is **bold *and ", &["This is {b:bold }{bi:and}"]),
            ("a `co", &["a {c:co}"]),
            ("a **b `c*", &["a {b:b }{bc:c}"]),
            ("[link **a**](http", &["{l:link }{bl:a}"]),
            ("- **a** b\n- *c", &["-(*) {b:a} b", "^-(*) {i:c}"]),
            ("| a |\n|---|\n| **b", &["table a // {b:b}"]),
            ("2 * 3 and snake_ca", &["2 * 3 and snake_ca"]),
            // These can't be closed together, but nobody has written what would do it.
            ("a ~~b ~c", &["a ~~b ~c"]),
            ("```\na\n\n", &["code  [a\n]"]),
        ],
        false,
    );
}

/// Each of these would take minutes if something was done again for every mark.
#[test]
fn no_text_takes_much_longer_than_others() {
    const SIZE: usize = 100_000;
    let fill = |part: &str| part.repeat(SIZE / part.len());
    for text in [
        format!("http://a/{}", fill(")")),
        fill("a *b* "),
        fill("a <b "),
        format!("{}{}", fill("_a "), fill("a* ")),
        fill("http://a.b\n"),
        fill("[a](b)"),
        format!("[{}](b)", fill("![a](b)")),
        format!("{}a\n{}", fill("- "), fill("b\n")),
        format!("http://a/{}", fill("_")),
        fill("http://a/_b_ "),
        fill("[a]"),
        format!("```\n{}", fill("a")),
    ] {
        for is_complete in [true, false] {
            assert!(!Markdown::new(&text, is_complete).blocks().is_empty());
        }
    }
}

#[test]
fn what_could_be_anything_waits() {
    for end in [
        "-",
        "- ",
        "1",
        "1.",
        "1. ",
        "#",
        "## ",
        "**",
        "```",
        "```ru",
        "---",
        "==",
        "> ",
        "- [",
        "- [x] ",
        "| a | b |",
        "| a | b |\n",
        "| a | b |\n|--",
        "`",
        "- - ",
    ] {
        let shown = show(&Markdown::new(&format!("a\n\n{end}"), false));
        assert_eq!(shown, ["a"], "{end:?}");
        let shown = show(&Markdown::new(&format!("a\n{end}"), false));
        assert_eq!(shown, ["a"], "{end:?}");
    }
    for (text, shown) in [
        ("a *", "a"),
        ("a **", "a"),
        ("a \\", "a"),
        ("a ![", "a"),
        ("a!", "a!"),
        ("```\na\n``", "code  [a]"),
    ] {
        assert_eq!(show(&Markdown::new(text, false)), [shown], "{text:?}");
    }
}

/// Texts with everything that agents write.
const REPLIES: &[&str] = &[
    "I'll look at **both** files first.\n\nThe problem is in `parse()`: it *drops* the last \
     line.\nThat's why the test fails.\n",
    "# Summary\n\nIt works now:\n\n- **First**: the `cache` is cleared\n- Second\n  - nested with \
     `code`\n  - more\n- Third\n\n1. One\n2. Two\n\n   A second paragraph.\n\n3. Three\n\n---\n\nDone.",
    "```rust\nfn main() {\n    println!(\"**hi**\");\n}\n```\n\nThen run:\n\n```sh\ncargo run\n```\n",
    "| Name | Value |\n|------|------:|\n| `a` | 1 |\n| **b** | 2 |\n\nAnd text.",
    "> A quote with **bold**\n> in two lines\n\nText with ~~old~~ new, 5 * 3 and snake_case.\n",
    "1. Do this:\n\n   ```powershell\n   Get-Item x\n\n   Get-Item y\n   ```\n\n2. Then that.\n",
    "Unicode: 👨‍👩‍👧 – „Привет“ — *日本語*\n\n- [ ] open\n- [x] done\n",
];

/// Lets a text grow in random steps. After each one, everything has to be as if it was new.
fn grow(text: &str, random: &mut Random) {
    let mut markdown = Markdown::new("", false);
    let mut end = 0;
    while end < text.len() {
        end = text.ceil_char_boundary(end + 1 + random.below(12));
        let done: Vec<Arc<Block>> = markdown.blocks()[..markdown.closed].to_vec();
        markdown.update(&text[..end], false);
        let new = Markdown::new(&text[..end], false);
        assert_eq!(show(&markdown), show(&new), "{:?}", &text[..end]);
        assert_eq!(markdown.blocks(), new.blocks(), "{:?}", &text[..end]);
        // What was done is still the same object.
        for (old, new) in done.iter().zip(markdown.blocks()) {
            assert!(Arc::ptr_eq(old, new));
        }
    }
    markdown.update(text, true);
    let new = Markdown::new(text, true);
    assert_eq!(markdown.blocks(), new.blocks(), "{text:?}");
}

#[test]
fn text_that_grows_is_as_if_it_was_new() {
    let mut random = Random(3);
    for reply in REPLIES {
        for _ in 0..10 {
            grow(reply, &mut random);
        }
    }
    let all = REPLIES.join("\n\n");
    grow(&all, &mut random);
    // Some models repeat a word until somebody stops them.
    for word in ["and `on` ", "and on\n", "on"] {
        let text = format!("- It goes {}", word.repeat(16_000 / word.len()));
        let start = text.floor_char_boundary(5_500);
        let mut markdown = Markdown::new(&text[..start], false);
        for end in (start..text.len()).step_by(97) {
            markdown.update(&text[..end], false);
            let new = Markdown::new(&text[..end], false);
            assert_eq!(markdown.blocks(), new.blocks());
        }
        let blocks = markdown.blocks();
        assert_eq!(blocks.len(), 3);
        for (index, block) in blocks.iter().enumerate() {
            assert_eq!((block.continues, block.is_tight), (index > 0, index > 0));
            assert_eq!(
                (block.nest.len(), block.markers.len()),
                (1, usize::from(index == 0))
            );
            assert!(block.text().unwrap().text().len() <= 6_000);
        }
    }
}

/// Whatever is shown stays. Only the end of the last block may still change.
#[test]
fn nothing_flickers() {
    for reply in REPLIES {
        let finished = Markdown::new(reply, true);
        for end in (0..=reply.len()).filter(|&end| reply.is_char_boundary(end)) {
            let part = Markdown::new(&reply[..end], false);
            for (index, block) in part.blocks().iter().enumerate() {
                let place = format!("{:?} {:?}", &reply[..end], show_block(block));
                let last = &finished.blocks()[index];
                assert_eq!(block.nest, last.nest, "{place}");
                assert_eq!(block.markers, last.markers, "{place}");
                let same_kind =
                    std::mem::discriminant(&block.kind) == std::mem::discriminant(&last.kind);
                assert!(same_kind, "{place}");
                let (Some(text), Some(last)) = (block.text(), last.text()) else {
                    continue;
                };
                assert!(last.text().starts_with(text.text()), "{place}");
                // Colours of code may need the rest of a word.
                if !matches!(block.kind, Kind::Code(_)) {
                    for (at, _) in text.text().char_indices() {
                        assert_eq!(text.style_at(at), last.style_at(at), "{place}");
                    }
                }
            }
        }
    }
}

/// Words between all kinds of marks. Whatever the marks mean, all words have to be visible.
#[test]
fn every_word_is_visible() {
    const MARKS: &[&str] = &[
        "*",
        "**",
        "_",
        "~~",
        "`",
        "``",
        "```",
        "\n```",
        "~~~\n",
        "[",
        "](",
        "](http://",
        ")",
        "![",
        "<",
        ">",
        "</",
        "<!--",
        "-->",
        "\n",
        "\n\n",
        "\n- ",
        "\n1. ",
        "\n> ",
        "\n  ",
        "\n    ",
        "\n# ",
        "|",
        "\n|",
        "|\n",
        "\n|-|-|\n",
        "\n|-|\n|",
        "\\",
        "&",
        "&#x41;",
        "&#x41",
        ";",
        "\"",
        "'",
        "\n---\n",
        "\n===\n",
        ":",
        "]: ",
        "\n[",
        " ",
        "  ",
        "\t",
        "<br>",
        "<b>",
        "!",
        "(",
        "\r",
        "\u{200d}",
        "👩",
        "https://a.b/_c_",
        "http://a.b/__d",
        "](https://a.b/_e_)",
        "](C:\\a\\.b)",
    ];
    let mut random = Random(4);
    for _ in 0..1_000 {
        let count = 2 + random.below(24);
        let mut text = String::new();
        let mut words = Vec::new();
        for index in 0..count {
            for _ in 0..1 + random.below(2) {
                text.push_str(MARKS[random.below(MARKS.len())]);
            }
            if random.below(3) > 0 {
                let word = format!("w{index}x");
                text.push_str(&word);
                words.push(word);
            }
        }
        let markdown = Markdown::new(&text, true);
        let mut visible = String::new();
        let mut see = |text: &Rich| {
            visible.push_str(text.text());
            for link in text.links() {
                visible.push_str(&link.target.describe());
                visible.push_str(&link.title);
            }
        };
        for block in markdown.blocks() {
            match &block.kind {
                Kind::Table(table) => table.rows.iter().flatten().for_each(&mut see),
                Kind::Code(code) => see(&Rich::literal(&code.fence.info)),
                _ => {}
            }
            if let Some(text) = block.text() {
                see(text);
            }
        }
        for word in words {
            assert!(
                visible.contains(&word),
                "{word} in {text:?}\n{:#?}",
                show(&markdown)
            );
        }
        grow(&text, &mut random);
        // Marks that are only there because the text isn't finished aren't visible.
        let unfinished = Markdown::new(&text, false);
        let visible = unfinished.blocks().iter().filter_map(|block| block.text());
        let visible: String = visible.map(|text| text.text()).collect();
        for mark in ['*', '_', '~', '`'] {
            let count = |text: &str| text.matches(mark).count();
            assert!(count(&visible) <= count(&text), "{text:?}\n{visible}");
        }
    }
}

#[test]
fn a_long_reply_doesnt_get_slower() {
    let mut text = String::new();
    let mut markdown = Markdown::new("", false);
    let paragraph = "Some **words** and `code` in a paragraph that isn't very long.\n\n- item\n";
    let mut times = Vec::new();
    for _ in 0..4 {
        let parts = (0..10).map(|_| {
            let start = std::time::Instant::now();
            for _ in 0..50 {
                text.push_str(paragraph);
                markdown.update(&text, false);
            }
            start.elapsed()
        });
        // The computer may be busy with something else for some of them.
        times.push(parts.min().unwrap());
    }
    assert!(times[3] < times[0] * 5, "{times:?}");
}
