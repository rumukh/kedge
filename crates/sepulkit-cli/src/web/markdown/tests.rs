use std::{
    panic::catch_unwind,
    time::{Duration, Instant},
};

use super::*;

const ADDRESS: &str = "https://example.com/docs/page?a=b";

fn convert(html: &str, all: bool) -> Page {
    from_html(html, false, &Url::parse(ADDRESS).unwrap(), all)
}

#[track_caller]
fn check(html: &str, expected: &str) {
    let page = convert(html, false);
    assert_eq!(
        page.text, expected,
        "\n--- from\n{html}\n--- it is\n{}\n---",
        page.text
    );
}

/// Long enough to be what the page is about.
fn long(word: &str) -> String {
    vec![word; 100].join(" ")
}

#[test]
fn paragraphs_and_headings_are_apart() {
    check(
        "<body>\n<h1> A <i>page</i>\n about it </h1><p>One\n  <b>big</b> <em>word</em>.<p>Two&nbsp;<br>lines<hr>\
         <div>Three</div><div><div>Four</div></div><blockquote><p>Said<p>twice</blockquote>End",
        "# A page about it\n\nOne **big** *word*.\n\nTwo\nlines\n\n---\n\nThree\nFour\n\n> Said\n\n\
         > twice\n\nEnd",
    );
}

#[test]
fn names_stay_as_they_are() {
    check(
        "<p>client_max_body_size *args [0] #1 &lt;T&gt; a\\b <code>a_b</code> <code>a`b</code>",
        "client_max_body_size *args [0] #1 <T> a\\b `a_b` `` a`b ``",
    );
}

#[test]
fn a_link_has_its_whole_address_but_only_once() {
    check(
        "<p><a href=other>One</a> <a href='/x?y#z'>two</a> <a href=other>One again</a>\
         <p><a href='#part'>below</a> <a href='page?a=b#x'>here</a> <a href='javascript:go()'>go</a>\
         <p><a href='https://rust-lang.org/'>https://rust-lang.org</a>, <a href=mailto:a@example.com>mail</a>\
         <p><a href=a>1</a><a href=b>2</a>",
        "[One](https://example.com/docs/other) [two](https://example.com/x?y#z) One again\n\n\
         below here go\n\nhttps://rust-lang.org, [mail](mailto:a@example.com)\n\n\
         [1](https://example.com/docs/a) [2](https://example.com/docs/b)",
    );
    check(
        "<base href='//cdn.example.org/v2/'><a href=x>X</a>",
        "[X](https://cdn.example.org/v2/x)",
    );
}

#[test]
fn a_heading_only_is_a_link_if_all_of_it_is_one() {
    check(
        "<h2>Install<a href='#install'>#</a></h2><h2><a href=/new>News</a></h2>\
         <h2>About <a href=/x>x</a> and y</h2><h3><a href='#a' aria-label=Link>¶</a>Options</h3>",
        "## Install\n\n## [News](https://example.com/new)\n\n## About x and y\n\n### Options",
    );
    // A whole card leads to the same page.
    check(
        "<a href=/post><img src=x.png><h3>A post</h3><p>About it.</a><p>End",
        "### [A post](https://example.com/post)\n\nAbout it.\n\nEnd",
    );
}

#[test]
fn code_is_exactly_as_it_is_there() {
    check(
        "Before<pre class='language-rust'><code>\nfn <b>main</b>() {\n\n    a&lt;b&gt;;  \n}\n</code></pre>After",
        "Before\n\n```rust\nfn main() {\n\n    a<b>;\n}\n```\n\nAfter",
    );
    check("<pre>a\n```\nb</pre>", "````\na\n```\nb\n````");
    // The language is around it, or also a word above it.
    check(
        "<div class='highlight highlight-source-shell'><pre>ls</pre></div>",
        "```shell\nls\n```",
    );
    // An element for each line, and a button to copy it.
    check(
        "<div>Shell</div><pre><button>Copy</button><code class=language-shell>\
         <span class=line>one</span><span class=line>two</span></code><div>Copied</div></pre>",
        "```shell\none\ntwo\n```",
    );
    // The same with a `code` for each line. Only what comes after the last one is something else.
    check(
        "<pre><div><code>one</code></div><div><code>two</code> three</div><div>Copied</div></pre>",
        "```\none\ntwo three\n```",
    );
    // A column with numbers is only there to talk about its lines.
    for numbers in [
        "<pre>7\n8\n9\n10</pre>",
        "<div>1</div><div>2</div><div>3</div>",
    ] {
        check(
            &format!(
                "Text<table><tr><td>{numbers}<td><pre class=language-c>int a;\n\n  a++;</pre></table>End"
            ),
            "Text\n\n```c\nint a;\n\n  a++;\n```\n\nEnd",
        );
    }
    // But not each number is one of those.
    check(
        "<table><tr><td>404<td><pre>Not Found</pre><tr><td>500<td><pre>Oops</pre></table>",
        "| 404 | `Not Found` |\n|---|---|\n| 500 | `Oops` |",
    );
    check(
        "<table><tr><td>404<td><pre>a\nb</pre></table>",
        "404\n\n`a`\n`b`",
    );
    // In a real table, each cell has to fit into a line.
    check(
        "<table><tr><td><pre>a\nb</pre><td>A<tr><td>1<td><pre>c\nd</pre></table>",
        "| `a`<br>`b` | A |\n|---|---|\n| 1 | `c`<br>`d` |",
    );
    // Two languages, and only one of them shows.
    check(
        "<pre><code class=language-js>let a;</code><code class=language-ts>let a: A;</code></pre>",
        "```js\nlet a;\n```\n\n```ts\nlet a: A;\n```",
    );
}

#[test]
fn lists_keep_their_order() {
    check(
        "<ul><li>One<ul><li>Inner<li><p>Two</p><p>lines</p></ul><li>Next</ul>\
         <ol start=9><li>Nine<li>Ten<li value=3>Three</ol>\
         <dl><dt>Term<dd>What it is</dl>\
         <ul><li><input type=checkbox disabled checked> Done<li><input type=checkbox disabled>Open</ul>",
        "- One\n  - Inner\n  - Two\n\n    lines\n- Next\n\n9. Nine\n10. Ten\n3. Three\n\n\
         - Term\n  What it is\n\n- [x] Done\n- [ ] Open",
    );
}

#[test]
fn a_table_is_one_if_it_has_columns() {
    check(
        "<table><caption>Sizes</caption><thead><tr><th>Name<th>Size</thead>\
         <tr><th>a|b<td>1<br>2<tr><td colspan=2>Both<tr><td rowspan=2>Tall<td>3<tr><td>4</table>End",
        "Sizes\n\n| Name | Size |\n|---|---|\n| a\\|b | 1<br>2 |\n| Both |  |\n| Tall | 3 |\n|  | 4 |\n\nEnd",
    );
    // Old pages put things side by side with it.
    check(
        "<table><tr><td>Menu<td><table><tr><td>Hello<td>there</table></table>",
        "Menu Hello there",
    );
}

#[test]
fn an_image_is_what_it_shows() {
    check(
        "<img src=a.png><img src=b.png alt=''>\
         <p><img alt='A cat' src=cat.png> <img alt=Lazy src='data:image/gif;base64,R0' data-src=dog.png>\
         <p><a href=/home><img alt=Logo src=logo.png></a> <a href=/x><img alt=Icon src=x.png>Text</a>\
         <h2><img alt=Sepulkit src=s.png></h2>",
        "![A cat](https://example.com/docs/cat.png) ![Lazy](https://example.com/docs/dog.png)\n\n\
         [Logo](https://example.com/home) [Text](https://example.com/x)\n\n## Sepulkit",
    );
}

#[test]
fn a_formula_can_be_read() {
    check(
        "10<sup>6</sup> m<sup>2</sup> <math><semantics><mi>x</mi><annotation encoding='application/x-tex'>\
         \\frac{x}{2}</annotation></semantics></math> <math alttext='a+b'><mi>a</mi></math>",
        "10^6 m^2 $\\frac{x}{2}$ $a+b$",
    );
}

/// Otherwise, a fraction would be two numbers in a row.
#[test]
fn a_formula_without_its_source_can_be_read_too() {
    check(
        "<p>So <math><mi>x</mi> <mo>=</mo> <mfrac><mrow><mo>−</mo><mi>b</mi><mo>±</mo><msqrt>\
         <msup><mi>b</mi><mn>2</mn></msup><mo>−</mo><mn>4</mn><mi>a</mi><mi>c</mi></msqrt></mrow>\
         <mrow><mn>2</mn><mi>a</mi></mrow></mfrac></math> counts.",
        "So x=(−b±√(b^2−4ac))/(2a) counts.",
    );
    check(
        "<math><munderover><mo>∑</mo><mrow><mi>i</mi><mo>=</mo><mn>1</mn></mrow><mi>n</mi></munderover>\
         <msub><mi>a</mi><mn>12</mn></msub><mroot><mi>x</mi><mn>3</mn></mroot><mtext> if </mtext>\
         <mtable><mtr><mtd><mn>1</mn></mtd><mtd><mn>0</mn></mtd></mtr><mtr><mtd><mn>2</mn></mtd></mtr>\
         </mtable></math>",
        "∑_(i=1)^n a_12 root(x, 3) if 1, 0; 2",
    );
    // `2 3/4` isn't `23/4`.
    let half = "<mfrac><mn>1</mn><mn>2</mn></mfrac>";
    let squared = "<msup><mi>x</mi><mn>2</mn></msup>";
    let sum = "<mrow><mi>a</mi><mo>+</mo><mi>b</mi></mrow>";
    for (formula, expected) in [
        (format!("<mn>3</mn>{half}{half}"), "3 1/2 1/2"),
        (
            format!("{half}<mfrac>{sum}<mi>c</mi></mfrac>"),
            "1/2 (a+b)/c",
        ),
        (
            format!("{squared}<mi>y</mi><mo>+</mo>{squared}<mo>+</mo>"),
            "x^2 y+x^2+",
        ),
        (
            format!("<msubsup><mo>∫</mo><mn>0</mn><mn>1</mn></msubsup><mn>2</mn>{squared}"),
            "∫_0^1 2x^2",
        ),
        ("<mi>f</mi><mo>(</mo><mi>x</mi><mo>)</mo>".into(), "f(x)"),
        (
            format!("{squared}<mphantom><mi>no</mi></mphantom><annotation-xml>no</annotation-xml>"),
            "x^2",
        ),
    ] {
        check(
            &format!("<p>So <math>{formula}</math>."),
            &format!("So {expected}."),
        );
    }
    // The source takes the place of what's there already.
    check(
        "a <math><mfrac><mi>x</mi><annotation encoding=tex>\\frac{x}{2}</annotation></mfrac></math> b",
        "a $\\frac{x}{2}$ b",
    );
}

/// Some elements end where the next one starts. That's also true for those that nobody sees.
#[test]
fn a_hidden_element_can_end_without_saying_so() {
    check(
        "<p>One<p hidden>no<p>Two<p hidden>no<div>Three</div><p hidden>no<h2>Four</h2>",
        "One\n\nTwo\n\nThree\n\n## Four",
    );
    check(
        "<ul><li>One<li hidden>no<ul><li>no</ul>no<li>Two</ul><dl><dt hidden>no<dd>Three</dl>",
        "- One\n- Two\n\n  Three",
    );
    check(
        "<table><tr><th>A<th hidden>no<th>B<tr hidden><td>no<table><tr><td>no</table>no<tr><td>1\
         <p hidden>no<td>2<tbody hidden><tr><td>no<tbody><tr><td>3<td>4</table>",
        "| A | B |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |",
    );
    // The end of the inner table also ends its row and its cell.
    check(
        "<table><tr><td>A<td hidden><table><tr><td>no</table><td>B<td>C<tr><td>D<td>E</table>",
        "| A | B | C |\n|---|---|---|\n| D | E |",
    );
}

#[test]
fn an_image_or_a_formula_has_rules_of_its_own() {
    // Browsers close these tags at once in there, and nowhere else.
    check(
        "<p>One<svg><title/><style/><path d='M0 0'/></svg><p>Two<svg/><p>Three<title/>no</title>",
        "# no\n\nOne\n\nTwo\n\nThree",
    );
    check("<p>One<svg><path><p>Two", "One\n\nTwo");
    // Within a part of them, there can be HTML again.
    check(
        "<p>One<svg><foreignObject><div>no<style><p></style></div></foreignObject><style/>no</svg>Two",
        "OneTwo",
    );
    check(
        "<math alttext=a><mtext><span>no</span></mtext><mi>no</mi></math><p>One",
        "$a$\n\nOne",
    );
    // The end of what's around them is also theirs.
    check(
        "<div>One<svg><g><svg><path></div><script>'</div>'; no()</script><div>Two</div>",
        "One\nTwo",
    );
    check(
        "<math><mi>a</mi><p>One<title>So <b>",
        "# So <b>\n\na\n\nOne",
    );
    let page = "<p>One<script src='a.js'/></p><p/><p>Two</p>";
    let page = from_html(page, true, &Url::parse(ADDRESS).unwrap(), false);
    assert_eq!(page.text, "One\n\nTwo");
    let page = "<table><tr><th/><th>A</th></tr><tr><td>1</td><td/></tr><tr><td>2</td><td>3</td></tr></table>";
    let page = from_html(page, true, &Url::parse(ADDRESS).unwrap(), false);
    assert_eq!(page.text, "|  | A |\n|---|---|\n| 1 |  |\n| 2 | 3 |");
}

#[test]
fn whatever_the_page_doesnt_show_isnt_there() {
    check(
        "<p>a<script>if (a < b) '<p>no'</script><style>p{}</style><noscript>no</noscript><!-- no -->\
         <span hidden>no</span><span aria-hidden=true>no</span><span style='color:red; Display : none'>no</span>\
         <dialog>no</dialog><svg><title>no</title></svg><template><p>no</template><select><option>no</select>\
         <button>no</button>b<h2><button>Opens it</button></h2><dl><dt><button>How?</button><dd>So.</dl>\
         <div role=tabpanel hidden>For Linux</div>",
        "a b\n\n## Opens it\n\n- How?\n  So.\n\nFor Linux",
    );
    // Its scripts would show it.
    check("<body style='display:none'><p>Hello", "Hello");
    // Nobody sees these, but they could tell an agent something, or keep `rg` from finding a word.
    check("in\u{200b}vis\u{ad}ible\u{e0041}\u{202e}", "invisible");
}

#[test]
fn what_is_around_the_text_goes() {
    let around = "<header>Logo</header><nav>Menu</nav>";
    let end = "<aside>Ads</aside><footer>Imprint</footer>";
    let (text, other) = (long("text"), long("other"));
    for page in [
        format!("{around}{other}<main>{text}</main>{end}"),
        format!("{around}{other}<div role=main>{text}</div>{end}"),
        format!("{around}Other<div id=content>{text}</div>{end}"),
        format!("{around}Other<article>{text}</article>{end}"),
        format!("{around}<div>{text}</div>{end}"),
        format!("{around}<main><nav>Here</nav>{text}</main>{end}"),
    ] {
        check(&page, &text);
    }
    check("<main><div role=main><p>Hello</div></main>", "Hello");
    // The start of a section isn't the one of the page.
    check(
        "<header>Logo</header><section><header><h2>Install</h2></header><p>Run it.</section>",
        "## Install\n\nRun it.",
    );
    // Within the text, they belong to it.
    let page = format!("<main><header>By Ada</header>{text}<aside>Note</aside></main>");
    check(&page, &format!("By Ada\n\n{text}\n\nNote"));
    // It's only called like that, or there are several.
    for page in [
        format!("<main>Search</main><p>{text}"),
        format!("<div id=content>Search</div><p>{text}"),
        format!("<article>One</article><article>{text}</article>"),
    ] {
        let text = convert(&page, false).text;
        assert!(
            text.starts_with("Search") || text.starts_with("One"),
            "{text}"
        );
    }
    let page = format!("<nav><a href=/a>Menu</a></nav><main>{text}</main>");
    let all = format!("[Menu](https://example.com/a)\n\n{text}");
    assert_eq!(convert(&page, true).text, all);
}

#[test]
fn the_title_is_a_heading_unless_it_is_there_already() {
    check(
        "<title>\n A  page | Site</title><h1>A page</h1><p>Text",
        "# A page | Site\n\n# A page\n\nText",
    );
    check(
        "<title>A page</title><h1>A page</h1><p>Text",
        "# A page\n\nText",
    );
    let page = convert("<title>App</title><script src=a.js></script>", false);
    assert_eq!((&*page.title, &*page.text), ("App", ""));
    assert!(page.has_scripts);
}

#[test]
fn a_page_can_lead_to_another() {
    let lead = |content: &str| {
        let page = format!("<meta http-equiv=Refresh content=\"{content}\">");
        convert(&page, false).leads_to.map(String::from)
    };
    let next = Some("https://example.com/docs/next".to_owned());
    assert_eq!(lead("0; url=next"), next);
    assert_eq!(lead("5;URL='next'"), next);
    // It only loads itself again, now or much later.
    for content in ["30", "0; url=page?a=b", "600; url=next", "0; url=http://["] {
        assert_eq!(lead(content), None, "{content}");
    }
}

#[test]
fn a_broken_page_is_read_anyway() {
    check(
        "</p></div><b>bold<p>not any more<ul><li>item</ol></ul></table><td>cell</td><a href=x>open",
        "**bold**\n\nnot any more\n\n- item\n\ncell [open](https://example.com/docs/x)",
    );
    check("a <  b <3 & c &nope; <", "a < b <3 & c &nope; <");
    check("<h2>One<h3>Two<p>Text", "## One\n\n### Two\n\nText");
    check("<div><script>never ends <p>Text", "");
    check("<div><nav>never ends</div><p>Text", "Text");
    check("\0a<\0p>b</\u{1}>c", "a<p>bc");
    // These take something away that somebody else still knows.
    check("<a href='#'><main>§§§§</main></a>Text", "Text");
    check(
        "x<math><table><tr><td>ä<annotation encoding=tex>y",
        "x\n\nä$y$",
    );
}

/// The same numbers each time.
struct Dice(u64);

impl Dice {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15))
    }

    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }
}

/// Writes valid pages in which each word comes once.
struct Author {
    dice: Dice,
    page: String,
    count: usize,
    shown: Vec<String>,
    /// So many elements around are hidden.
    hidden: usize,
}

impl Author {
    fn word(&mut self, is_shown: bool) -> String {
        self.count += 1;
        let word = format!("w{}", self.count);
        if is_shown && self.hidden == 0 {
            self.shown.push(word.clone());
        }
        word
    }

    fn words(&mut self) {
        for _ in 0..=self.dice.roll(3) {
            let kind = self.dice.roll(12);
            let word = self.word(kind > 2);
            let words = match kind {
                0 => format!("<svg><title/><style/><g><path d=x /><text>{word}</text></g></svg>"),
                1 => format!("<svg><title>{word}</title><g></g></svg>"),
                2 => format!(
                    "<svg><foreignObject><div>{word}<p><b>x</b></div></foreignObject><title/></svg>"
                ),
                3 => {
                    let other = self.word(true);
                    format!("<math><mfrac><mi>{word}</mi><mtext>{other}</mtext></mfrac></math>")
                }
                4 => format!(" <b>{word}</b>"),
                5 => format!(" <span>{word}</span>"),
                6 => format!(" <code>{word}</code>"),
                7 => format!(" <a href=x>{word}</a>"),
                _ => format!(" {word}"),
            };
            self.page += &words;
            self.page.push(' ');
        }
    }

    fn element(&mut self, name: &str, may_end_silently: bool, fill: impl FnOnce(&mut Self)) {
        let is_hidden = self.dice.roll(6) == 0;
        self.page += &format!("<{name}{}>", if is_hidden { " hidden" } else { "" });
        self.hidden += usize::from(is_hidden);
        fill(self);
        self.hidden -= usize::from(is_hidden);
        if !may_end_silently || self.dice.roll(2) == 0 {
            self.page += &format!("</{name}>");
        }
    }

    fn blocks(&mut self, depth: usize) {
        for _ in 0..=self.dice.roll(3) {
            self.block(depth);
        }
    }

    fn block(&mut self, depth: usize) {
        let kind = if depth == 0 { 0 } else { self.dice.roll(9) };
        let several = 1 + self.dice.roll(3);
        let inner = |author: &mut Self| author.blocks(depth - 1);
        match kind {
            0 | 1 => self.element("p", true, Self::words),
            2 => self.element("div", false, inner),
            3 => self.element("section", false, inner),
            4 => self.element("blockquote", false, inner),
            5 => self.element("h2", false, Self::words),
            6 => self.element("ul", false, |author| {
                for _ in 0..several {
                    author.element("li", true, |author| {
                        author.words();
                        author.blocks(depth - 1);
                    });
                }
            }),
            7 => self.element("dl", false, |author| {
                for _ in 0..several {
                    author.element("dt", true, Self::words);
                    author.element("dd", true, |author| author.blocks(depth - 1));
                }
            }),
            _ => self.element("table", false, |author| {
                for _ in 0..several {
                    author.element("tbody", true, |author| {
                        for _ in 0..several {
                            author.element("tr", true, |author| {
                                author.element("th", true, Self::words);
                                author.element("td", true, |author| author.blocks(depth - 1));
                            });
                        }
                    });
                }
            }),
        }
    }
}

#[test]
fn every_word_of_a_page_comes_once_and_in_order() {
    for seed in 1..=1_500 {
        let mut author = Author {
            dice: Dice::new(seed),
            page: String::new(),
            count: 0,
            shown: Vec::new(),
            hidden: 0,
        };
        // Without a word that everybody sees, the hidden ones would count.
        author.page = author.word(true);
        author.blocks(4);
        let text = convert(&author.page, true).text;
        let is_part = |c: char| c.is_ascii_alphanumeric();
        let words = text.split(|c| !is_part(c));
        let words: Vec<_> = words.filter(|word| word.starts_with('w')).collect();
        assert_eq!(words, author.shown, "{seed}: {}\n---\n{text}", author.page);
    }
}

#[test]
fn no_nonsense_breaks_it() {
    const NAMES: [&str; 40] = [
        "p",
        "div",
        "main",
        "main",
        "article",
        "section",
        "a",
        "a",
        "b",
        "code",
        "pre",
        "h1",
        "h2",
        "ul",
        "ol",
        "li",
        "dl",
        "dt",
        "dd",
        "table",
        "tr",
        "td",
        "th",
        "tbody",
        "caption",
        "math",
        "mfrac",
        "msup",
        "mrow",
        "mi",
        "annotation",
        "svg",
        "title",
        "script",
        "nav",
        "blockquote",
        "sup",
        "button",
        "img",
        "br",
    ];
    const VALUES: [&str; 14] = [
        "",
        "",
        "",
        " hidden",
        " href='#'",
        " href=x",
        " role=main",
        " encoding=tex",
        " colspan=3",
        " rowspan=9",
        " start=-9223372036854775808",
        " class=language-js",
        " alt=§",
        " hidden=until-found",
    ];
    const TEXTS: [&str; 8] = ["§§§§", " ", "ä", "word", "`", "a\n\nb", "|", "\u{200b}"];
    for seed in 1..=4_000 {
        let mut dice = Dice::new(seed);
        let mut page = String::new();
        for _ in 0..dice.roll(60) {
            let name = NAMES[dice.roll(NAMES.len())];
            match dice.roll(5) {
                0 => page += TEXTS[dice.roll(TEXTS.len())],
                1 => page += &format!("</{name}>"),
                _ => {
                    let end = ["", "", "", "/"][dice.roll(4)];
                    page += &format!("<{name}{}{end}>", VALUES[dice.roll(VALUES.len())]);
                }
            }
        }
        for (xml, all) in [(false, false), (false, true), (true, false)] {
            let read = catch_unwind(|| {
                from_html(&page, xml, &Url::parse(ADDRESS).unwrap(), all);
            });
            assert!(read.is_ok(), "{seed}: {page}");
        }
    }
}

/// What's in several tables is written several times. That mustn't count as a long page.
#[test]
fn a_page_in_tables_is_whole() {
    let tables = "<table><tr><td>".repeat(MOST_TABLES);
    let page = convert(
        &(tables + &"word ".repeat(400_000) + "</table>".repeat(MOST_TABLES).as_str() + "<p>End"),
        false,
    );
    assert!(!page.is_cut && page.text.ends_with("word\n\nEnd"));
    let wide = "<td colspan=50>x".repeat(20_000);
    let page = convert(&format!("<table><tr>{wide}<tr>{wide}</table>End"), false);
    assert!(!page.is_cut);
    assert_eq!(
        (page.text.matches('x').count(), page.text.contains('|')),
        (40_000, false)
    );
}

#[test]
fn no_page_makes_a_text_without_an_end() {
    let lists = "<ol start=-9223372036854775808><li>".repeat(12);
    for start in [
        String::new(),
        "<main>".repeat(75),
        "<table><tr><td>".repeat(MOST_TABLES),
    ] {
        let page = start.clone() + &lists + "<pre>" + &"a\n".repeat(300_000);
        let page = convert(&page, false);
        let size = page.text.len();
        assert!(page.is_cut, "{start}: {size}");
        assert!(size > LARGEST - 1000 && size <= LARGEST, "{start}: {size}");
    }
}
#[test]
fn no_page_takes_long() {
    let nested = |tag: &str| format!("<{tag}>").repeat(50_000);
    let pages = [
        nested("div"),
        nested("ul><li"),
        nested("blockquote"),
        nested("table><tr><td"),
        nested("b"),
        nested("a href=x"),
        nested("h1"),
        nested("main"),
        nested("pre"),
        nested("math"),
        nested("nav"),
        nested("p hidden"),
        nested("td colspan=1000 rowspan=1000"),
        format!(
            "<table>{}</table>",
            "<tr><td rowspan=99 colspan=99>a<td>b".repeat(20_000)
        ),
        format!("<pre>{}", "`".repeat(400_000)),
        format!("<pre>{}", "<code class=a></code>".repeat(20_000)),
        (0..20_000).map(|n| format!("<x{n}>")).collect(),
        format!(
            "<nav>{}",
            (0..20_000).map(|n| format!("<x{n}>")).collect::<String>()
        ),
        "</div>".repeat(60_000),
        "<".repeat(400_000),
        "&amp".repeat(100_000),
        "<a b".repeat(100_000),
        format!(
            "<a {}>",
            (0..40_000).map(|n| format!("a{n} ")).collect::<String>()
        ),
        "a\n".repeat(200_000),
        "\u{200b}".repeat(150_000),
        "\u{1}".repeat(400_000),
        format!(
            "<base href='/{}'>{}",
            "b".repeat(400_000),
            "<a href=c>d</a>".repeat(20_000)
        ),
    ];
    for page in &pages {
        let start = Instant::now();
        let size = convert(page, false).text.len();
        let took = start.elapsed();
        println!(
            "{took:?} for {size} from {}",
            &page[..page.floor_char_boundary(30)]
        );
        // Most need some milliseconds. If the time grew with the square of the size, it would be minutes.
        assert!(
            took < Duration::from_secs(20),
            "{took:?} for {}",
            &page[..30]
        );
    }
}
