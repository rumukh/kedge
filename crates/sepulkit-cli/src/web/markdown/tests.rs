use std::time::{Duration, Instant};

use super::*;

const ADDRESS: &str = "https://example.com/docs/page?a=b";

fn convert(html: &str, all: bool) -> Page {
    from_html(html, &Url::parse(ADDRESS).unwrap(), all)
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

#[test]
fn whatever_the_page_doesnt_show_isnt_there() {
    check(
        "<p>a<script>if (a < b) '<p>no'</script><style>p{}</style><noscript>no</noscript><!-- no -->\
         <span hidden>no</span><span aria-hidden=true>no</span><span style='color:red; Display : none'>no</span>\
         <dialog>no</dialog><svg><title>no</title></svg><template><p>no</template><select><option>no</select>\
         <button>no</button>b<h2><button>Opens it</button></h2>\
         <div role=tabpanel hidden>For Linux</div>",
        "a b\n\n## Opens it\n\nFor Linux",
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
