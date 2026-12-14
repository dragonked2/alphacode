//! Readable extraction for browser page content.
//!
//! `get_content` used to hand back whatever the content script produced. For
//! `text` that could still be CSS-dominated, and for `html` it was the raw
//! document: one observed page was 12,556 characters of
//! `<link rel="apple-touch-startup-image">` tags. An agent that cannot read a
//! page cannot hunt, so the extraction happens here, in Rust, where it can be
//! tested without a browser.
//!
//! The parser is deliberately small. It does not build a DOM; it walks tags,
//! drops the elements that carry no prose, and decorates block-level text. That
//! is enough to turn a page into something worth spending context on.

/// Elements whose contents are never prose.
const SKIP_ELEMENTS: &[&str] = &[
    "script", "style", "noscript", "template", "svg", "iframe", "object", "canvas", "link", "meta",
    "base", "title",
];

/// Elements that end a line of prose.
const BLOCK_ELEMENTS: &[&str] = &[
    "p",
    "div",
    "section",
    "article",
    "aside",
    "header",
    "footer",
    "nav",
    "main",
    "form",
    "fieldset",
    "table",
    "thead",
    "tbody",
    "tr",
    "ul",
    "ol",
    "dl",
    "dt",
    "dd",
    "li",
    "blockquote",
    "pre",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "br",
    "hr",
];

/// Elements with no closing tag, so their open tag must not swallow the page.
const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Cheap test for "this is markup, not text or JSON".
pub(crate) fn looks_like_html(content: &str) -> bool {
    let trimmed = content.trim_start();
    if !trimmed.starts_with('<') {
        return false;
    }
    // Only the head decides the shape, but cutting at a fixed byte offset panics
    // when a multi-byte character straddles it (a page of CJK or emoji prose is
    // enough to hit this on every extraction). Accumulate whole characters up
    // to the cap instead, so the slice always lands on a char boundary.
    let end = trimmed
        .char_indices()
        .map(|(index, ch)| index + ch.len_utf8())
        .take_while(|end| *end <= 4096)
        .last()
        .unwrap_or(0);
    let low = trimmed[..end].to_ascii_lowercase();
    low.contains("<!doctype") || low.contains("<html") || low.contains("</")
}

/// Extract readable plain text.
pub(crate) fn html_to_text(html: &str) -> String {
    render(html, false)
}

/// Extract readable Markdown: headings, list items, and block structure.
pub(crate) fn html_to_markdown(html: &str) -> String {
    render(html, true)
}

/// Return the subtree matched by a simple selector.
///
/// Supported forms are `tag`, `#id`, `.class`, `tag#id`, and `tag.class`.
/// Anything with a combinator (descendant, child, sibling) or an attribute
/// selector returns `None` so the caller can explain the limitation instead of
/// silently returning the whole page.
pub(crate) fn select_fragment<'a>(html: &'a str, selector: &str) -> Option<&'a str> {
    let selector = selector.trim();
    if selector.is_empty()
        || selector
            .chars()
            .any(|c| matches!(c, ' ' | '>' | '+' | '~' | '[' | ']' | ':' | ',' | '*'))
    {
        return None;
    }
    let mut index = 0;
    while let Some(relative) = html[index..].find('<') {
        let start = index + relative;
        let tag_end = find_tag_end(html, start)?;
        let (name, attributes) = split_tag(&html[start + 1..tag_end - 1]);
        if !name.starts_with('/') && matches_element(&name, attributes, selector) {
            let end = find_matching_close(html, tag_end, &name).unwrap_or(html.len());
            return Some(&html[start..end]);
        }
        index = tag_end;
    }
    None
}

/// True when the document is a client-rendered shell: mostly scripts and
/// almost no static prose.
pub(crate) fn is_spa_shell(html: &str, extracted_text: &str) -> bool {
    script_count(html) >= 3 && extracted_text.split_whitespace().count() < 200
}

/// Number of `<script>` tags in the document.
pub(crate) fn script_count(html: &str) -> usize {
    count_ci(html, "<script")
}

fn count_ci(haystack: &str, needle: &str) -> usize {
    let hay = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() || needle.len() > hay.len() {
        return 0;
    }
    (0..=hay.len() - needle.len())
        .filter(|&at| hay[at..at + needle.len()].eq_ignore_ascii_case(needle))
        .count()
}

/// True when the opening tag described by `name`/`attributes` matches a simple
/// selector.
fn matches_element(name: &str, attributes: &str, selector: &str) -> bool {
    let mut rest = selector;
    let tag = match rest.find(['#', '.']) {
        Some(position) => {
            let tag = &rest[..position];
            rest = &rest[position..];
            tag
        }
        None => {
            let tag = rest;
            rest = "";
            tag
        }
    };
    if !tag.is_empty() && !tag.eq_ignore_ascii_case(name) {
        return false;
    }
    while let Some(kind) = rest.chars().next() {
        let value_end = rest[1..]
            .find(['#', '.'])
            .map_or(rest.len(), |position| position + 1);
        let value = &rest[1..value_end];
        let matched = match kind {
            '#' => attribute_value(attributes, "id").is_some_and(|id| id == value),
            '.' => attribute_value(attributes, "class").is_some_and(|classes| {
                classes
                    .split_whitespace()
                    .any(|class| class.eq_ignore_ascii_case(value))
            }),
            _ => false,
        };
        if !matched {
            return false;
        }
        rest = &rest[value_end..];
    }
    true
}

/// Value of an attribute in a tag's attribute text.
fn attribute_value(attributes: &str, wanted: &str) -> Option<String> {
    let mut rest = attributes.trim();
    while !rest.is_empty() {
        let name_end = rest
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(rest.len());
        let name = &rest[..name_end];
        rest = rest[name_end..].trim_start();
        let Some(after_eq) = rest.strip_prefix('=') else {
            // A bare attribute: it has no value.
            if name.eq_ignore_ascii_case(wanted) {
                return Some(String::new());
            }
            continue;
        };
        let after_eq = after_eq.trim_start();
        let (value, remaining) = match after_eq.chars().next() {
            Some(quote @ ('"' | '\'')) => {
                let body = &after_eq[1..];
                match body.find(quote) {
                    Some(end) => (&body[..end], &body[end + 1..]),
                    None => (body, ""),
                }
            }
            _ => {
                let end = after_eq.find(char::is_whitespace).unwrap_or(after_eq.len());
                (&after_eq[..end], &after_eq[end..])
            }
        };
        if name.eq_ignore_ascii_case(wanted) {
            return Some(decode_entities(value));
        }
        rest = remaining.trim_start();
    }
    None
}

/// Index just past the close tag that matches an already-consumed open tag.
fn find_matching_close(html: &str, from: usize, name: &str) -> Option<usize> {
    let mut depth = 1usize;
    let mut index = from;
    while let Some(relative) = html[index..].find('<') {
        let start = index + relative;
        let tag_end = find_tag_end(html, start)?;
        let (tag, attributes) = split_tag(&html[start + 1..tag_end - 1]);
        let closing = tag.starts_with('/');
        let tag = tag.trim_start_matches('/');
        if tag.eq_ignore_ascii_case(name) {
            if closing {
                depth -= 1;
                if depth == 0 {
                    return Some(tag_end);
                }
            } else if !is_self_closing(tag, attributes) {
                depth += 1;
            }
        }
        index = tag_end;
    }
    None
}

/// Index just past the `>` that ends the tag starting at `start`.
///
/// Quoted attribute values may contain `>`, so the scan tracks quotes.
fn find_tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut quote: Option<u8> = None;
    for (offset, &byte) in bytes.iter().enumerate().skip(start) {
        match quote {
            Some(active) if byte == active => quote = None,
            Some(_) => {}
            None => match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'>' => return Some(offset + 1),
                _ => {}
            },
        }
    }
    None
}

/// Split a tag's inner text into a lowercased name and its attribute text.
fn split_tag(inner: &str) -> (String, &str) {
    let trimmed = inner.trim();
    let name_end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let name = trimmed[..name_end]
        .trim_end_matches('/')
        .to_ascii_lowercase();
    (name, &trimmed[name_end..])
}

fn is_self_closing(name: &str, attributes: &str) -> bool {
    VOID_ELEMENTS.contains(&name) || attributes.trim_end().ends_with('/')
}

/// Walk the document and collect readable text.
fn render(html: &str, markdown: bool) -> String {
    let mut out = String::new();
    let mut index = 0usize;
    while index < html.len() {
        let Some(relative) = html[index..].find('<') else {
            push_text(&mut out, &html[index..]);
            break;
        };
        let start = index + relative;
        if start > index {
            push_text(&mut out, &html[index..start]);
        }
        let tail = &html[start..];
        if tail.starts_with("<!--") {
            index = tail.find("-->").map_or(html.len(), |end| start + end + 3);
            continue;
        }
        if tail.starts_with("<!") || tail.starts_with("<?") {
            index = find_tag_end(html, start).unwrap_or(html.len());
            continue;
        }
        let Some(tag_end) = find_tag_end(html, start) else {
            // An unterminated tag: the rest is text, not markup.
            push_text(&mut out, &html[start + 1..]);
            break;
        };
        let (name, attributes) = split_tag(&html[start + 1..tag_end - 1]);
        let closing = name.starts_with('/');
        let name = name.trim_start_matches('/');
        index = tag_end;

        if SKIP_ELEMENTS.contains(&name) {
            if !closing && !is_self_closing(name, attributes) {
                index = find_matching_close(html, tag_end, name).unwrap_or(html.len());
            }
            continue;
        }

        if BLOCK_ELEMENTS.contains(&name) {
            out.push('\n');
        }
        if markdown && !closing {
            match name {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let level = name[1..].parse::<usize>().unwrap_or(1);
                    for _ in 0..level {
                        out.push('#');
                    }
                    out.push(' ');
                }
                "li" => out.push_str("- "),
                _ => {}
            }
        }
    }
    tidy(&out)
}

/// Append a text node, collapsing whitespace.
fn push_text(out: &mut String, text: &str) {
    let decoded = decode_entities(text);
    let mut seen_word = false;
    for word in decoded.split_whitespace() {
        if seen_word && !out.ends_with(['\n', ' ']) && !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        seen_word = true;
    }
    if seen_word
        && decoded.ends_with(char::is_whitespace)
        && !out.is_empty()
        && !out.ends_with(['\n', ' '])
    {
        out.push(' ');
    }
}

/// Decode the entities that carry meaning in prose.
fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let candidate = &rest[amp..];
        let semi = candidate.find(';').filter(|&end| end <= 10);
        let Some(end) = semi else {
            out.push('&');
            rest = &candidate[1..];
            continue;
        };
        let entity = &candidate[1..end];
        let decoded = match entity {
            "amp" => Some("&"),
            "lt" => Some("<"),
            "gt" => Some(">"),
            "quot" => Some("\""),
            "apos" | "#39" => Some("'"),
            "nbsp" => Some(" "),
            "mdash" => Some("—"),
            "ndash" => Some("–"),
            "hellip" => Some("…"),
            "rsquo" => Some("’"),
            "lsquo" => Some("‘"),
            "ldquo" => Some("“"),
            "rdquo" => Some("”"),
            _ => {
                let number = entity.strip_prefix('#').and_then(|number| {
                    if let Some(hex) = number.strip_prefix(['x', 'X']) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        number.parse::<u32>().ok()
                    }
                });
                if let Some(c) = number.and_then(char::from_u32) {
                    out.push(c);
                }
                rest = &candidate[end + 1..];
                continue;
            }
        };
        match decoded {
            Some(text) => out.push_str(text),
            None => {
                out.push_str(&candidate[..end + 1]);
            }
        }
        rest = &candidate[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Trim each line and drop the empty ones, so blocks sit one per line.
fn tidy(text: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for line in text.split('\n') {
        let line = line.trim();
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_like_html_requires_markup() {
        assert!(looks_like_html("<!doctype html><html></html>"));
        assert!(looks_like_html("<div>hi</div>"));
        assert!(!looks_like_html("plain text"));
        assert!(!looks_like_html("{\"error\":\"denied\"}"));
        assert!(!looks_like_html("  some words"));
    }

    #[test]
    fn looks_like_html_does_not_panic_on_multibyte_text_past_the_cap() {
        // Regression: the head was cut at a fixed byte offset, which panics
        // when a multi-byte character straddles it. CJK prose (3 bytes per
        // char) or emoji (4) is enough; this used to abort the whole
        // `get_content` call for any such page.
        for filler in ["界", "🦀", "é"] {
            let mut page = String::from("<html><body>");
            while page.len() < 4096 {
                page.push_str(filler);
            }
            page.push_str("</body></html>");
            // The point is that extraction must not panic wherever the byte
            // boundary falls; the result itself is always markup here.
            assert!(looks_like_html(&page), "failed for filler {filler:?}");
        }
        // A short multi-byte document must still classify as markup.
        assert!(looks_like_html("<p>日本語のテキスト</p>"));
    }

    #[test]
    fn drops_styles_scripts_and_link_tags() {
        let html = "<html><head><link rel=\"stylesheet\" href=\"a.css\"><style>body{color:#fff}</style><script>var x = \"<p>no</p>\";</script></head><body><p>Hello world</p></body></html>";
        assert_eq!(html_to_text(html), "Hello world");
    }

    #[test]
    fn keeps_block_structure_on_separate_lines() {
        let html = "<div>Scope</div><div>In scope: api.example.com</div><p>Out: admin</p>";
        assert_eq!(
            html_to_text(html),
            "Scope\nIn scope: api.example.com\nOut: admin"
        );
    }

    #[test]
    fn collapses_inline_whitespace() {
        let html = "<p>one\n   two   <b>three</b></p>";
        assert_eq!(html_to_text(html), "one two three");
    }

    #[test]
    fn decodes_entities() {
        let html = "<p>&amp; &lt;tag&gt; &#65; &#x42; &nbsp;done</p>";
        assert_eq!(html_to_text(html), "& <tag> A B done");
    }

    #[test]
    fn markdown_decorates_headings_and_lists() {
        let html = "<h1>Title</h1><ul><li>one</li><li>two</li></ul>";
        let text = html_to_markdown(html);
        assert!(text.contains("# Title"), "{text}");
        assert!(text.contains("- one"), "{text}");
        assert!(text.contains("- two"), "{text}");
    }

    #[test]
    fn selects_by_id() {
        let html = "<div id=\"a\">first</div><div id=\"b\">second</div>";
        let fragment = select_fragment(html, "#b").expect("id match");
        assert_eq!(html_to_text(fragment), "second");
    }

    #[test]
    fn selects_by_class_and_tag() {
        let html = "<p>one</p><div class=\"x y\">two</div>";
        let fragment = select_fragment(html, "div.x").expect("class match");
        assert_eq!(html_to_text(fragment), "two");
    }

    #[test]
    fn refuses_unsupported_selectors() {
        let html = "<div><p>one</p></div>";
        assert!(select_fragment(html, "div > p").is_none());
        assert!(select_fragment(html, "p:first-child").is_none());
        assert!(select_fragment(html, "[data-x]").is_none());
    }

    #[test]
    fn nested_markup_keeps_matching_close() {
        let html = "<div><div><script>bad()</script><p>ok</p></div></div>";
        assert_eq!(html_to_text(html), "ok");
    }

    #[test]
    fn detects_client_rendered_shells() {
        let shell = "<html><body><script>a()</script><script>b()</script><script>c()</script><div id=\"root\"></div></body></html>";
        assert!(is_spa_shell(shell, &html_to_text(shell)));
        let article = "<html><body><p>Real prose here.</p></body></html>";
        assert!(!is_spa_shell(article, &html_to_text(article)));
        assert_eq!(script_count(shell), 3);
    }
}
