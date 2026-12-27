//! All samples are made up, in the style of the programs that they stand for.

use super::*;
use crate::testing::{Random, rounds};

#[track_caller]
fn check(html: &str, expected: &str) {
    let markdown = to_markdown(html);
    let markdown = markdown.as_deref().unwrap_or("no formatting");
    assert_eq!(markdown, expected, "\n{markdown}\n\nfrom {html}");
}

#[test]
fn text_without_formatting_stays_plain() {
    for html in [
        "just text",
        "<p>One</p><p>Two</p>",
        "<div><span style='color:red;font-size:12pt'>red</span></div>",
        "<b style='font-weight:normal' id='docs-internal-guid-1'><span>text</span></b>",
        "",
        "<html><body></body></html>",
        "<pre>one line</pre>",
        "<img src='https://example.org/a.png' alt='a picture of something'>",
    ] {
        assert_eq!(to_markdown(html), None, "{html}");
    }
}

#[test]
fn inline_formatting() {
    check(
        "a <b>b</b> <i>c</i> <s>d</s> <code>e</code>",
        "a **b** *c* ~~d~~ `e`",
    );
    check("<strong>a <em>b</em></strong> c", "**a *b*** c");
    check("<em>a <strong>b</strong> c</em>", "*a **b** c*");
    check("<b>a</b><b>b</b>", "**ab**");
    // Spaces belong outside of the signs.
    check("a<b> b </b>c", "a **b** c");
    check("<b>a</b> <b>b</b>", "**a b**");
    check("<b>a<br>b</b>", "**a\nb**");
    check("<code>a `b` c</code>", "``a `b` c``");
    check("<code>`a`</code>", "`` `a` ``");
    check("x<sub>2</sub> <b>y</b>", "x2 **y**");
}

#[test]
fn what_isnt_formatting_isnt_taken_for_it() {
    check(
        "<b>a</b> 2 * 3 * 4, snake_case_name",
        "**a** 2 * 3 * 4, snake_case_name",
    );
    check("<b>a</b> *b* _c_", "**a** \\*b\\* \\_c\\_");
    check("<b>a</b><br># b", "**a**\n\\# b");
    check("<b>a</b>* b", "**a*** b");
}

#[test]
fn links() {
    check(
        "see <a href='https://a.b/c d'>this <b>page</b></a>.",
        "see [this **page**](https://a.b/c%20d).",
    );
    check("<a href='https://a.b/'>https://a.b</a>", "https://a.b");
    check(
        "<a href='mailto:me@a.b'>me@a.b</a> <b>x</b>",
        "me@a.b **x**",
    );
    check(
        "<b>x</b> <a href='javascript:void(0)'>do it</a>",
        "**x** do it",
    );
    check("<b>x</b> <a href='#top'>up</a>", "**x** up");
    check("a<a href='https://a.b'> b </a>c", "a [b](https://a.b) c");
}

#[test]
fn web_pages() {
    check(
        "<h1>Title <a href='#title'></a></h1>
         <p>Some <em>text</em>
            over lines.</p>
         <ul><li>one</li><li><p>two</p></li></ul>
         <ol start='3'><li>three<ul><li>deeper</li></ul></li><li>four</li></ol>
         <blockquote><p>quoted</p><p>more</p></blockquote>
         <hr>
         <pre><code class='language-rust'>fn a() {\n    b();\n}\n</code></pre>
         <p>end</p>",
        "# Title\n\n\
         Some *text* over lines.\n\n\
         - one\n- two\n\n\
         3. three\n   - deeper\n4. four\n\n\
         > quoted\n>\n> more\n\n\
         ---\n\n\
         ```rust\nfn a() {\n    b();\n}\n```\n\n\
         end",
    );
}

#[test]
fn lists_with_tasks() {
    check(
        "<ul><li><input type='checkbox' checked disabled> done</li>\
         <li><input type='checkbox'> open</li></ul>",
        "- [x] done\n- [ ] open",
    );
}

#[test]
fn items_with_several_blocks() {
    check(
        "<ol><li><p>one</p><p>more</p><pre>a\nb</pre></li><li>two</li></ol>",
        "1. one\n\n   more\n\n   ```\n   a\n   b\n   ```\n2. two",
    );
}

#[test]
fn tables() {
    check(
        "<table><thead><tr><th>Name</th><th>Size</th></tr></thead>\
         <tbody><tr><td><b>a</b></td><td>1 | 2</td></tr><tr><td>b</td></tr></tbody></table>",
        "| Name | Size |\n| --- | --- |\n| **a** | 1 \\| 2 |\n| b |  |",
    );
    // Mails use tables to put things into their places.
    check(
        "<table><tr><td><p>Hello <b>you</b></p></td></tr><tr><td>Bye</td></tr></table>",
        "Hello **you**\n\nBye",
    );
}

#[test]
fn tables_that_only_put_things_into_their_places() {
    check(
        "<table><tr><td><b>Name</b></td></tr><tr><td>Alice</td></tr><tr><td>Bob</td></tr></table>",
        "**Name**\nAlice\nBob",
    );
    check(
        "<p>Hi <b>Bob</b></p><table cellspacing='0'><tr><td><p>One</p><p>Two</p></td></tr></table>",
        "Hi **Bob**\n\nOne\n\nTwo",
    );
    check(
        "<table><tr><td>Logo</td><td><p>One</p><ul><li>a</li><li>b</li></ul></td></tr></table>",
        "Logo\n\nOne\n\n- a\n- b",
    );
    check(
        "<table><tr><td>&nbsp;</td><td><table><tr><td><b>a</b></td><td>b</td></tr>\
         <tr><td>1</td><td>2</td></tr></table></td></tr></table>",
        "| **a** | b |\n| --- | --- |\n| 1 | 2 |",
    );
    let two = "<p>One</p><p>Two</p>";
    for hidden in ["border: 0", "border: 0px solid #000", "border: none"] {
        check(
            &format!(
                "<table border='0'><tr><td style='{hidden}'><b>a</b></td><td>{two}</td></tr></table>"
            ),
            "**a**\n\nOne\n\nTwo",
        );
    }
    check(
        "<table><tr><td>&nbsp;</td><td style='border:1px solid #ddd'><p>Hi Bob,</p>\
         <p>it's broken:</p><ul><li>a</li><li>b</li></ul></td></tr></table>",
        "Hi Bob,\n\nit's broken:\n\n- a\n- b",
    );
    // Here, it's a table that somebody wants to read.
    check(
        "<table border='1'><tr><td>a</td><td><p>One</p><p>Two</p></td></tr><tr><td></td></tr></table>",
        "| a | One Two |\n| --- | --- |",
    );
    let cell = "<td style='border-left:solid #000000 1pt;padding:5pt'>";
    check(
        &format!(
            "<table style='border:none;border-collapse:collapse'><tr>{cell}<p><b>Name</b></p></td>\
             {cell}<p>Notes</p></td></tr><tr>{cell}<p>A</p></td>{cell}<p>x</p><p>y</p></td></tr></table>"
        ),
        "| **Name** | Notes |\n| --- | --- |\n| A | x y |",
    );
}

/// Mails use tables with one cell for buttons and to keep a distance.
#[test]
fn a_table_with_one_cell_changes_nothing_around_it() {
    let link = "<a href='https://a.b/1'>the build</a>";
    check(
        &format!(
            "<p>See {link}</p><table cellspacing='0'><tr><td>&nbsp;</td></tr></table><p><b>Bob</b></p>"
        ),
        "See [the build](https://a.b/1)\n\n**Bob**",
    );
    check(
        &format!("<p><b>Hi</b></p><table cellspacing='0'><tr><td>{link}</td></tr></table>"),
        "**Hi**\n\n[the build](https://a.b/1)",
    );
    check(
        "<table cellspacing='0'><tr><td>&nbsp;</td></tr></table><p><b>Bob</b></p>",
        "**Bob**",
    );
}

#[test]
fn code_in_tables() {
    // Pygments puts all numbers into one cell and all of the code into the next one.
    let code = "```\ndef foo(bar: List[int]):\n    pass\n```";
    check(
        "<table class='highlighttable'><tr><td class='linenos'><div><pre>1\n2</pre></div></td>\
         <td class='code'><div><pre><span></span><span class='k'>def</span> foo(bar: List[int]):\n    \
         <span class='k'>pass</span>\n</pre></div></td></tr></table>",
        code,
    );
    // Other pages have a row for each line.
    let mono = "font-family: ui-monospace, monospace; white-space-collapse: preserve";
    let line = |number: &str, code: &str| {
        format!(
            "<tr><td class='num'>{number}</td><td class='num'>{number}</td>\
             <td class='code'><span style='{mono}'>{code}</span></td></tr>"
        )
    };
    let lines = [
        line("1", "def foo(bar: List[int]):"),
        line("2", "    <b>pass</b>"),
    ];
    check(
        &format!("<table><tbody>{}</tbody></table>", lines.concat()),
        code,
    );
    let lines = [
        line("1", "a = 1"),
        line("2", ""),
        line("3", "  42"),
        "<tr><td colspan='3'><p>Why <i>pass</i>?</p></td></tr>".into(),
        line("4", "b"),
    ]
    .concat();
    check(
        &format!("<table><tbody>{lines}</tbody></table>"),
        "```\na = 1\n\n  42\n```\n\nWhy *pass*?\n\n```\nb\n```",
    );
    // Before and after, one next to the other.
    check(
        "<table><tr><th>Before</th><th>After</th></tr>\
         <tr><td><pre>a\n  b</pre></td><td><pre>c\n  d</pre></td></tr></table>",
        "Before\nAfter\n\n```\na\n  b\n```\n\n```\nc\n  d\n```",
    );
    // GitHub's own pages only have classes, and browsers don't always add what they look like.
    let line = |code: &str| {
        format!(
            "<tr><td data-line-number='1' class='blob-num'></td>\n\
             <td class='blob-code js-file-line'>\n    <span class='blob-code-inner'>{code}</span></td></tr>"
        )
    };
    let lines = [line("fn a() {"), line("    b(<i>1</i>);"), line("}")].concat();
    check(
        &format!("<table data-paste-markdown-skip>{lines}</table>"),
        "```\nfn a() {\n    b(1);\n}\n```",
    );
    // It puts comments into such tables as well.
    check(
        "<table class='d-block' data-paste-markdown-skip><tr><td>\n\
         <p>Please use <a href='https://a.b/1'>this helper</a>:</p>\n\
         <ul><li><b>first</b></li><li>second</li></ul></td></tr></table>",
        "Please use [this helper](https://a.b/1):\n\n- **first**\n- second",
    );
    check(
        "<table data-paste-markdown-skip><tr><td class='d-block comment-body markdown-body'>\n\
         <div class='email-fragment'>See <a href='https://a.b/1'>this</a></div></td></tr></table>",
        "See [this](https://a.b/1)",
    );
    // Some scripts put a table into a code block to number its lines.
    let line = |number: usize, code: &str| {
        format!(
            "<tr><td class='hljs-ln-numbers'><div data-line-number='{number}'></div></td>\
             <td class='hljs-ln-code'>{code}</td></tr>"
        )
    };
    let lines = [line(1, "if a:"), line(2, "    b()")].concat();
    check(
        &format!(
            "<pre><code class='hljs language-python'><table><tbody>{lines}</tbody></table></code></pre>"
        ),
        "```python\nif a:\n    b()\n```",
    );
    check(
        "<pre><code><table><tr><td><pre>1\n2\n</pre></td><td><pre>def a\nend\n</pre></td></tr>\
         </table></code></pre>",
        "```\ndef a\nend\n```",
    );
    // These numbers mean something.
    let mono = "font-family: monospace; white-space: break-spaces";
    let codes = |codes: &[(&str, &str)]| {
        let rows = codes.iter().map(|(number, name)| {
            format!("<tr><td>{number}</td><td><code style='{mono}'>{name}</code></td></tr>")
        });
        format!("<table>{}</table>", rows.collect::<String>())
    };
    check(
        &codes(&[("0", "ok"), ("1", "error"), ("2", "usage")]),
        "| 0 | `ok` |\n| --- | --- |\n| 1 | `error` |\n| 2 | `usage` |",
    );
    check(
        &codes(&[("404", "  not_found"), ("500", "  internal")]),
        "| 404 | `not_found` |\n| --- | --- |\n| 500 | `internal` |",
    );
    check(
        &codes(&[("404", "  not_found")]),
        "| 404 | `not_found` |\n| --- | --- |",
    );
    // Names in a table are something else.
    check(
        "<table><tr><th>Name</th><th>Type</th></tr><tr><td><code>--a</code></td><td>Vec&lt;T&gt;</td>\
         </tr><tr><td><code>--b</code></td><td></td></tr></table>",
        "| Name | Type |\n| --- | --- |\n| `--a` | Vec\\<T\\> |\n| `--b` |  |",
    );
}

#[test]
fn nothing_on_a_page_is_overlooked() {
    check(
        "<p><b>Steps</b></p><ul><div><li>one</li><li>two</li></div>and <i>more</i><p>end</p></ul>",
        "**Steps**\n\n- one\n- two\n  and *more*\n\n  end",
    );
    check(
        "<h2><button>Is it free?</button></h2><p>Yes</p><button>Copy</button>",
        "## Is it free?\n\nYes",
    );
    check(
        "<table><caption>Sizes</caption><tr><th>a</th><th>b</th></tr></table>",
        "Sizes\n\n| a | b |\n| --- | --- |",
    );
    // This is too much. The plain text has everything.
    let html = format!("<p><b>a</b></p>{}deep", "<div>".repeat(200));
    assert_eq!(to_markdown(&html), None);
}

#[test]
fn excel() {
    let sheet = |rows: &str| {
        format!(
            "<html xmlns:x='urn:schemas-microsoft-com:office:excel'><head><style>\
             .xl65 {{mso-number-format:Standard;}}</style></head><body>\
             <table border=0 cellpadding=0 cellspacing=0 width=128 style='width:96pt'>\
             <col width=64 span=2 style='width:48pt'>{rows}</table></body></html>"
        )
    };
    check(
        &sheet(
            "<tr height=20><td height=20 class=xl65 width=64>Year</td><td>Sum</td></tr>\
             <tr height=20><td height=20 align=right>2025</td><td align=right>1.5</td></tr>",
        ),
        "| Year | Sum |\n| --- | --- |\n| 2025 | 1.5 |",
    );
    assert_eq!(to_markdown(&sheet("<tr><td>one cell</td></tr>")), None);
}

#[test]
fn google_docs() {
    check(
        "<meta charset='utf-8'><b style='font-weight:normal;' id='docs-internal-guid-1'>\
         <p dir='ltr' style='line-height:1.38;margin-top:0pt;margin-bottom:0pt;'>\
         <span style='font-size:11pt;font-weight:400;font-style:normal;'>Some </span>\
         <span style='font-size:11pt;font-weight:700;'>bold</span>\
         <span style='font-weight:400;font-style:italic;'> and italic</span></p>\
         <ul style='margin-top:0;'><li dir='ltr' aria-level='1'><p role='presentation'>\
         <span style='font-weight:400'>one</span></p></li>\
         <ul><li dir='ltr' aria-level='2'><p role='presentation'><span>two</span></p></li></ul>\
         </ul></b><br class='Apple-interchange-newline'>",
        "Some **bold** *and italic*\n\n- one\n  - two",
    );
}

#[test]
fn word() {
    let item = |level: usize, marker: &str, text: &str| {
        format!(
            "<p class=MsoListParagraphCxSpMiddle style='margin-left:.5in;text-indent:-.25in;\
             mso-list:l0 level{level} lfo1'><![if !supportLists]><span style='font-family:Symbol;\
             mso-fareast-font-family:Symbol'><span style='mso-list:Ignore'>{marker}<span \
             style='font:7.0pt \"Times New Roman\"'>&nbsp;&nbsp; </span></span></span><![endif]>\
             {text}<o:p></o:p></p>"
        )
    };
    let body = [
        "<h2>Title<o:p></o:p></h2><p class=MsoNormal>First <b>bold<o:p></o:p></b></p>".into(),
        item(1, "\u{b7}", "one"),
        item(2, "o", "deeper"),
        item(1, "\u{b7}", "two"),
        item(1, "1.", "first"),
        item(1, "2.", "second"),
        "<p class=MsoNormal><o:p>&nbsp;</o:p></p><p class=MsoNormal>End</p>".into(),
    ]
    .concat();
    check(
        &format!(
            "<html xmlns:o='urn:schemas-microsoft-com:office:office'><head><style>\
             p.MsoNormal {{margin:0in;}}</style></head><body lang=EN-US>\
             <!--StartFragment-->{body}<!--EndFragment--></body></html>"
        ),
        "## Title\n\nFirst **bold**\n\n- one\n  - deeper\n- two\n\n1. first\n2. second\n\nEnd",
    );
}

#[test]
fn code_editors_and_terminals() {
    check(
        "<div style='color: #d4d4d4;background-color: #1e1e1e;font-family: Consolas, \
         \"Courier New\", monospace;font-weight: normal;white-space: pre;'>\
         <div><span style='color: #569cd6;'>fn</span> main() {</div>\
         <div>    <span style='color: #dcdcaa;'>run</span>();</div><br><div>}</div></div>",
        "```\nfn main() {\n    run();\n\n}\n```",
    );
    check(
        "<html><head></head><body><pre style=\"font-family:'JetBrains Mono',monospace;\">\
         <span style='color:#cf8e6d;'>if </span>a:<br>    b<br></pre></body></html>",
        "```\nif a:\n    b\n```",
    );
    // One line is mostly a name or a command, and belongs into a sentence.
    assert_eq!(
        to_markdown("<div style='font-family:Consolas;white-space:pre'><div>main()</div></div>"),
        None
    );
}

#[test]
fn chats() {
    check(
        "<div>Hello <img alt='\u{1f642}' src='https://example.org/1.png'></div>\
         <div><br></div><div>see <strong>this</strong></div>",
        "Hello \u{1f642}\n\nsee **this**",
    );
}

#[test]
fn hidden_parts_stay_hidden() {
    check(
        "<b>a</b><script>x()</script><style>b{}</style><span style='display:none'>no</span>\
         <button>Copy</button>",
        "**a**",
    );
}

#[test]
fn the_clipboard_says_where_the_page_is() {
    let content = b"Version:0.9\r\nStartHTML:0000000097\r\nEndHTML:0000000168\r\n\
        SourceURL:https://example.org/?a=1\r\n<html><body><!--StartFragment--><b>\xc3\xa4</b>\
        <!--EndFragment--></body></html>\0\0";
    let html = from_clipboard(content);
    assert!(
        html.starts_with("<html>") && html.ends_with("</html>"),
        "{html}"
    );
    check(&html, "**ä**");
    assert_eq!(from_clipboard(b"nothing"), "");
}

#[test]
fn some_programs_only_give_formatted_text() {
    let html = "<h1>a</h1><p>b <b>c</b></p><ul><li>d</li><li>e</li></ul>";
    assert_eq!(to_plain_text(html), "a\nb c\nd e");
}

#[test]
fn code_with_fences_in_it() {
    check("<pre>```\na\n```</pre>", "````\n```\na\n```\n````");
}

#[test]
fn deep_nesting_does_no_harm() {
    let html = "<div><b>".repeat(5_000) + "a";
    to_markdown(&html);
    let html = "<ul><li>".repeat(5_000) + "a";
    to_markdown(&html);
    // Whoever reads each table twice needs years for this one.
    let html = "<table><tr><td>".repeat(35) + "<b>a</b>";
    check(&html, "**a**");
    let html = "<b>a</b>".to_owned() + &"<table><tr><td>".repeat(20_000) + "b";
    assert_eq!(to_markdown(&html), None, "a part is missing");
    let html = "<b>a</b>".to_owned() + &"<div>".repeat(200) + "42";
    assert_eq!(to_markdown(&html), None, "numbers matter as well");
}

#[test]
fn cells_can_take_several_rows_and_columns() {
    check(
        "<table><tr><th>Team</th><th colspan='2'>Who</th></tr>\
         <tr><td rowspan='2'>A</td><td>Ann</td><td>Lead</td></tr>\
         <tr><td>Bob</td><td>Dev</td></tr><tr><td>B</td><td>Cem</td><td>Dev</td></tr></table>",
        "| Team | Who |  |\n| --- | --- | --- |\n| A | Ann | Lead |\n|  | Bob | Dev |\n\
         | B | Cem | Dev |",
    );
    // But not over the end of their part of the table.
    check(
        "<table><thead><tr><th rowspan='2'>A</th><th>B</th></tr></thead>\
         <tbody><tr><td>1</td><td>2</td></tr></tbody></table>",
        "| A | B |\n| --- | --- |\n| 1 | 2 |",
    );
}

/// Whatever comes: nothing panics, and no letter gets lost or is made up.
#[test]
fn random_pages_keep_their_text() {
    let tags = [
        "b",
        "i",
        "s",
        "code",
        "p",
        "div",
        "ul",
        "ol",
        "li",
        "h2",
        "blockquote",
        "span",
        "em",
        "table",
        "tr",
        "td",
        "td",
        "th",
        "pre",
    ];
    let mut random = Random::new(31);
    for _ in 0..rounds(3_000) {
        let mut html = String::new();
        let mut open = Vec::new();
        let (mut expected, mut digits) = (String::new(), 0);
        let mut last = 'a';
        for _ in 0..random.below(25) {
            match random.below(5) {
                0 | 1 => {
                    let tag = random.one_of(&tags);
                    html += &format!("<{tag}>");
                    open.push(tag);
                }
                2 => {
                    if let Some(tag) = open.pop() {
                        html += &format!("</{tag}>");
                    }
                }
                _ => {
                    html += random.one_of(&["", " ", "*", "_", "`", "# ", "- "]);
                    html.push(last);
                    expected.push(last);
                    last = if last == 'z' {
                        'a'
                    } else {
                        (last as u8 + 1) as char
                    };
                    let after = random.one_of(&["", " ", "*", "_", "~~", "1. "]);
                    digits += usize::from(after.starts_with('1'));
                    html += after;
                }
            }
        }
        let page = parse(&html);
        assert_eq!(letters_in(&page), expected.len() + digits, "{html}");
        assert_eq!(letters_of(&read(&page)), letters_in(&page), "{html}");
        if let Some(markdown) = to_markdown(&html) {
            let letters = markdown.chars().filter(char::is_ascii_lowercase);
            let mut letters: Vec<char> = letters.collect();
            let mut expected: Vec<char> = expected.chars().collect();
            if html.contains("<t") {
                // What's in the wrong place of a table comes before it.
                letters.sort_unstable();
                expected.sort_unstable();
            }
            assert_eq!(letters, expected, "{html}\n{markdown}");
        }
    }
}
