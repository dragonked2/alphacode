//! Depth tests for the backend-neutral render core: markdown edge cases
//! (unclosed constructs, tables, links, nested emphasis, RTL text),
//! width-aware wrapping (wide CJK, emoji, custom measurers), the styled
//! model, reasoning markup, and currency-dollar preprocessing.
//!
//! Assertions are semantic (block kinds, span roles/attrs, preserved text,
//! width budgets) rather than snapshots of whole documents, so layout
//! tweaks that keep meaning intact do not churn these tests.

use super::*;

fn plain(doc: &Document) -> String {
    doc.lines()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n")
}

fn kinds(doc: &Document) -> Vec<&BlockKind> {
    doc.blocks.iter().map(|block| &block.kind).collect()
}

fn span_with_text<'a>(doc: &'a Document, text: &str) -> &'a StyledSpan {
    doc.lines()
        .flat_map(|line| line.spans.iter())
        .find(|span| span.text == text)
        .unwrap_or_else(|| panic!("no span with text {text:?} in {:?}", plain(doc)))
}

#[test]
fn empty_and_whitespace_input_produce_no_visible_content() {
    for input in ["", "   ", "\n\n\n", "  \n  \n"] {
        let doc = parse_markdown(input);
        assert!(
            doc.lines().all(|line| line.is_blank()),
            "{input:?} produced {:?}",
            plain(&doc)
        );
    }
}

#[test]
fn heading_levels_one_through_six_and_seven_is_a_paragraph() {
    for level in 1..=6u8 {
        let input = format!("{} Title", "#".repeat(level as usize));
        let doc = parse_markdown(&input);
        assert_eq!(
            kinds(&doc),
            vec![&BlockKind::Heading { level }],
            "{input:?}"
        );
        assert_eq!(plain(&doc), "Title");
    }
    // Seven hashes exceed the ATX range and stay literal paragraph text.
    let doc = parse_markdown("####### not a heading");
    assert_eq!(kinds(&doc), vec![&BlockKind::Paragraph]);
    assert!(plain(&doc).contains("not a heading"));
}

#[test]
fn setext_headings_are_recognized() {
    let h1 = parse_markdown("Title\n===\n\nbody");
    assert_eq!(h1.blocks[0].kind, BlockKind::Heading { level: 1 });
    assert_eq!(h1.blocks[0].lines[0].plain_text(), "Title");

    // A --- underline is a level-2 setext heading, not a thematic break.
    let h2 = parse_markdown("Subtitle\n---\n\nbody");
    assert_eq!(h2.blocks[0].kind, BlockKind::Heading { level: 2 });
    assert!(!kinds(&h2).contains(&&BlockKind::ThematicBreak));
}

#[test]
fn nested_emphasis_combines_bold_and_italic() {
    let doc = parse_markdown("***both*** and **bold *italic inside* tail**");
    let both = span_with_text(&doc, "both");
    assert!(both.attrs.bold && both.attrs.italic, "{both:?}");
    let inside = span_with_text(&doc, "italic inside");
    assert!(inside.attrs.bold && inside.attrs.italic, "{inside:?}");
    // After the inner emphasis closes, bold continues without italic.
    let tail = span_with_text(&doc, " tail");
    assert!(tail.attrs.bold && !tail.attrs.italic, "{tail:?}");
}

#[test]
fn strikethrough_and_underscore_emphasis_carry_attrs() {
    let doc = parse_markdown("~~gone~~ and _soft_ and __firm__");
    assert!(span_with_text(&doc, "gone").attrs.strikethrough);
    assert!(span_with_text(&doc, "soft").attrs.italic);
    let firm = span_with_text(&doc, "firm");
    assert!(firm.attrs.bold && firm.role == StyleRole::Strong);
    // Intra-word underscores do not start emphasis.
    let snake = parse_markdown("call foo_bar_baz now");
    assert!(
        snake
            .lines()
            .flat_map(|line| line.spans.iter())
            .all(|span| !span.attrs.italic),
        "{:?}",
        plain(&snake)
    );
    assert!(plain(&snake).contains("foo_bar_baz"));
}

#[test]
fn unclosed_constructs_degrade_to_literal_text() {
    // Unclosed emphasis keeps its markers visible instead of styling.
    let doc = parse_markdown("this is **not closed");
    assert!(plain(&doc).contains("**not closed"), "{:?}", plain(&doc));
    assert!(
        doc.lines()
            .flat_map(|line| line.spans.iter())
            .all(|span| !span.attrs.bold)
    );
    // Unclosed inline code and link syntax stay literal too.
    let doc = parse_markdown("a `code and [link](https://example.com");
    let text = plain(&doc);
    assert!(text.contains("`code"), "{text:?}");
    assert!(text.contains("[link]"), "{text:?}");
}

#[test]
fn unclosed_code_fence_still_yields_a_code_block() {
    let doc = parse_markdown("```rust\nlet x = 1;\nlet y = 2;");
    assert_eq!(
        kinds(&doc),
        vec![&BlockKind::CodeBlock {
            language: Some("rust".to_string())
        }]
    );
    let lines: Vec<String> = doc.blocks[0]
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect();
    assert_eq!(lines, vec!["let x = 1;", "let y = 2;"]);
}

#[test]
fn fence_variants_carry_language_and_literal_content() {
    // Tilde fences work like backtick fences.
    let doc = parse_markdown("~~~python\nprint('hi')\n~~~");
    assert_eq!(
        kinds(&doc),
        vec![&BlockKind::CodeBlock {
            language: Some("python".to_string())
        }]
    );
    // Markdown inside a fence is literal, never re-parsed.
    let doc = parse_markdown("```\n# not a heading\n**not bold**\n```");
    assert_eq!(kinds(&doc), vec![&BlockKind::CodeBlock { language: None }]);
    assert_eq!(plain(&doc), "# not a heading\n**not bold**");
    assert!(
        doc.lines()
            .flat_map(|line| line.spans.iter())
            .all(|span| span.role == StyleRole::Code && span.fill == FillRole::Code)
    );
    // A longer fence can contain a shorter fence as content.
    let doc = parse_markdown("````\n```\ninner\n```\n````");
    assert_eq!(doc.blocks.len(), 1);
    assert!(plain(&doc).contains("inner"));
}

#[test]
fn indented_code_block_has_no_language() {
    let doc = parse_markdown("before\n\n    let x = 1;\n    let y = 2;\n\nafter");
    let code = doc
        .blocks
        .iter()
        .find(|block| matches!(block.kind, BlockKind::CodeBlock { .. }))
        .expect("indented code block");
    assert_eq!(code.kind, BlockKind::CodeBlock { language: None });
    let lines: Vec<String> = code.lines.iter().map(|line| line.plain_text()).collect();
    assert_eq!(lines, vec!["let x = 1;", "let y = 2;"]);
}

#[test]
fn inline_code_spans_keep_backticks_and_skip_emphasis() {
    let doc = parse_markdown("use ``a `b` c`` and `**literal**` here");
    let ticked = span_with_text(&doc, "a `b` c");
    assert_eq!(ticked.role, StyleRole::Code);
    assert_eq!(ticked.fill, FillRole::Code);
    let literal = span_with_text(&doc, "**literal**");
    assert_eq!(literal.role, StyleRole::Code);
    assert!(!literal.attrs.bold);
}

#[test]
fn links_carry_link_role_and_append_destination() {
    let doc = parse_markdown("see [the docs](https://example.com/docs) now");
    let label = span_with_text(&doc, "the docs");
    assert_eq!(label.role, StyleRole::Link);
    assert!(
        plain(&doc).contains("(https://example.com/docs)"),
        "{:?}",
        plain(&doc)
    );
    // A link title is not rendered as body text; the destination is.
    let titled = parse_markdown("[x](https://example.com \"the title\")");
    assert!(plain(&titled).contains("https://example.com"));
    assert!(
        !plain(&titled).contains("the title"),
        "{:?}",
        plain(&titled)
    );
    // Emphasis inside a link label keeps both signals.
    let styled = parse_markdown("[**bold label**](https://example.com)");
    let label = span_with_text(&styled, "bold label");
    assert_eq!(label.role, StyleRole::Link);
    assert!(label.attrs.bold);
}

#[test]
fn reference_links_and_autolinks_resolve() {
    let doc = parse_markdown("see [the docs][d] now\n\n[d]: https://example.com/ref");
    assert_eq!(span_with_text(&doc, "the docs").role, StyleRole::Link);
    assert!(plain(&doc).contains("https://example.com/ref"));

    let auto = parse_markdown("visit <https://example.com/auto> today");
    assert!(plain(&auto).contains("https://example.com/auto"));
}

#[test]
fn images_render_alt_text_and_destination() {
    let doc = parse_markdown("![a diagram](img/diagram.png)");
    assert!(
        plain(&doc).contains("[image: a diagram] (img/diagram.png)"),
        "{:?}",
        plain(&doc)
    );
    // Empty alt text falls back to a generic label rather than vanishing.
    let bare = parse_markdown("![](img/x.png)");
    assert!(
        plain(&bare).contains("[image: image]"),
        "{:?}",
        plain(&bare)
    );
}

#[test]
fn table_cells_and_column_alignments_are_preserved() {
    let doc = parse_markdown(
        "| name | count | price |\n|:-----|:-----:|------:|\n| apple | 3 | 1.50 |\n| pear | 12 | 2.00 |",
    );
    assert_eq!(doc.blocks.len(), 1);
    let table = &doc.blocks[0];
    assert_eq!(table.kind, BlockKind::Table);
    assert_eq!(
        table.table,
        vec![
            vec!["name", "count", "price"],
            vec!["apple", "3", "1.50"],
            vec!["pear", "12", "2.00"],
        ]
    );
    assert_eq!(
        table.alignments,
        vec![Alignment::Left, Alignment::Center, Alignment::Right]
    );
    // Layout is the front-end's job: the block carries cells, not lines.
    assert!(table.lines.is_empty());
}

#[test]
fn table_cells_flatten_inline_markup_to_text() {
    let doc = parse_markdown("| a | b |\n|---|---|\n| `code` | **bold** |");
    let table = &doc.blocks[0];
    assert_eq!(table.table[1], vec!["code", "bold"]);
}

#[test]
fn blockquote_gutter_and_multiline_structure() {
    let doc = parse_markdown("> first line\n> second line\n\noutside");
    let quote = doc
        .blocks
        .iter()
        .find(|block| block.kind == BlockKind::BlockQuote)
        .expect("blockquote block");
    assert_eq!(quote.lines.len(), 2);
    assert!(quote.lines[0].plain_text().starts_with("│ "));
    assert!(quote.lines[0].plain_text().contains("first line"));
    assert!(quote.lines[1].plain_text().contains("second line"));
    assert!(plain(&doc).contains("outside"));

    // Nested quotes deepen the gutter.
    let nested = parse_markdown("> > deep");
    let text = plain(&nested);
    assert!(text.contains("deep"), "{text:?}");
    assert!(text.starts_with("│ │"), "{text:?}");
}

#[test]
fn task_list_markers_and_ordered_list_offsets() {
    let doc = parse_markdown("- [x] done\n- [ ] todo");
    let text = plain(&doc);
    assert!(text.contains("[x] done"), "{text:?}");
    assert!(text.contains("[ ] todo"), "{text:?}");

    // An ordered list keeps its authored starting number.
    let ordered = parse_markdown("3. third\n4. fourth");
    let items: Vec<String> = ordered
        .blocks
        .iter()
        .filter(|block| matches!(block.kind, BlockKind::ListItem { ordered: true, .. }))
        .map(|block| block.lines[0].plain_text())
        .collect();
    assert_eq!(items.len(), 2);
    assert!(items[0].starts_with("3. "), "{items:?}");
    assert!(items[1].starts_with("4. "), "{items:?}");
}

#[test]
fn ordered_markers_right_align_when_numbers_gain_a_digit() {
    let doc = parse_markdown("9. nine\n10. ten\n11. eleven");
    let items: Vec<String> = doc
        .blocks
        .iter()
        .filter(|block| matches!(block.kind, BlockKind::ListItem { ordered: true, .. }))
        .map(|block| block.lines[0].plain_text())
        .collect();
    assert_eq!(items.len(), 3);
    // The single-digit marker is padded so the dots line up.
    assert!(items[0].starts_with(" 9. "), "{items:?}");
    assert!(items[1].starts_with("10. "), "{items:?}");
    assert!(items[2].starts_with("11. "), "{items:?}");
}

#[test]
fn thematic_break_variants_and_block_sequence_order() {
    for rule in ["---", "***", "___", "- - -"] {
        let doc = parse_markdown(&format!("a\n\n{rule}\n\nb"));
        assert!(
            kinds(&doc).contains(&&BlockKind::ThematicBreak),
            "{rule:?} -> {:?}",
            kinds(&doc)
        );
    }
    let doc = parse_markdown("# Head\n\npara\n\n- item\n\n> quote");
    assert_eq!(
        kinds(&doc),
        vec![
            &BlockKind::Heading { level: 1 },
            &BlockKind::Paragraph,
            &BlockKind::ListItem {
                ordered: false,
                depth: 0
            },
            &BlockKind::BlockQuote,
        ]
    );
}

#[test]
fn inline_html_is_tagged_and_escaped_markdown_stays_literal() {
    let doc = parse_markdown("a <b>bold</b> c");
    assert!(
        doc.lines()
            .flat_map(|line| line.spans.iter())
            .any(|span| span.role == StyleRole::Html && span.text.contains("<b>")),
        "{:?}",
        plain(&doc)
    );
    assert!(plain(&doc).contains("bold"));

    let escaped = parse_markdown(r"\*not italic\* and \`not code\`");
    let text = plain(&escaped);
    assert!(text.contains("*not italic*"), "{text:?}");
    assert!(text.contains("`not code`"), "{text:?}");
    assert!(
        escaped
            .lines()
            .flat_map(|line| line.spans.iter())
            .all(|span| !span.attrs.italic)
    );
}

#[test]
fn footnote_reference_and_definition_survive() {
    let doc = parse_markdown("claim[^1] here\n\n[^1]: the source");
    let text = plain(&doc);
    assert!(text.contains("[^1]"), "{text:?}");
    assert!(text.contains("the source"), "{text:?}");
}

#[test]
fn arabic_and_mixed_direction_paragraphs_preserve_logical_text() {
    let arabic = parse_markdown("مرحبا بالعالم");
    assert_eq!(kinds(&arabic), vec![&BlockKind::Paragraph]);
    assert_eq!(plain(&arabic), "مرحبا بالعالم");

    // Logical order is preserved in the model; visual reordering is the
    // bidi layer's job, not the parser's.
    let mixed = parse_markdown("hello مرحبا world");
    assert_eq!(plain(&mixed), "hello مرحبا world");

    let cjk_emoji = parse_markdown("你好世界 🚀 launch");
    assert_eq!(plain(&cjk_emoji), "你好世界 🚀 launch");
}

#[test]
fn currency_amounts_are_not_parsed_as_math() {
    let doc = parse_markdown("it costs $5 and $10 total, not $x$ math");
    let text = plain(&doc);
    assert!(text.contains("$5"), "{text:?}");
    assert!(text.contains("$10"), "{text:?}");
    // Only the real math span carries the Math role.
    let math_spans: Vec<&StyledSpan> = doc
        .lines()
        .flat_map(|line| line.spans.iter())
        .filter(|span| span.role == StyleRole::Math)
        .collect();
    assert_eq!(math_spans.len(), 1, "{text:?}");
    assert_eq!(math_spans[0].text, "x");
}

#[test]
fn smart_punctuation_applies_to_prose_not_code() {
    let doc = parse_markdown("\"quoted\" -- dash");
    let text = plain(&doc);
    assert!(text.contains('“'), "{text:?}");
    assert!(text.contains('–'), "{text:?}");
    let code = parse_markdown("`\"quoted\" -- dash`");
    assert_eq!(
        span_with_text(&code, "\"quoted\" -- dash").role,
        StyleRole::Code
    );
}

#[test]
fn hard_and_soft_breaks_keep_words_in_one_paragraph() {
    let hard = parse_markdown("one  \ntwo");
    assert_eq!(kinds(&hard), vec![&BlockKind::Paragraph]);
    assert!(plain(&hard).contains("one"));
    assert!(plain(&hard).contains("two"));
    let soft = parse_markdown("one\ntwo");
    assert_eq!(kinds(&soft), vec![&BlockKind::Paragraph]);
    assert!(plain(&soft).contains("one two"), "{:?}", plain(&soft));
}

// ---- wrapping ----

fn wrapped_texts(line: &StyledLine, width: usize) -> Vec<String> {
    wrap_line(line, width, &ColumnWidth)
        .iter()
        .map(|line| line.plain_text())
        .collect()
}

#[test]
fn wrap_zero_width_and_exact_fit_are_noops() {
    let line = StyledLine::from_spans(vec![StyledSpan::plain("a very long line of text")]);
    assert_eq!(wrapped_texts(&line, 0), vec!["a very long line of text"]);
    let exact = StyledLine::from_spans(vec![StyledSpan::plain("12345678")]);
    assert_eq!(wrapped_texts(&exact, 8), vec!["12345678"]);
    // One column narrower forces a split, losing no characters.
    let split = wrapped_texts(&exact, 7);
    assert!(split.len() > 1);
    assert_eq!(split.concat(), "12345678");
}

#[test]
fn wrap_respects_wide_cjk_columns() {
    assert_eq!(ColumnWidth.measure("你"), 2);
    assert_eq!(ColumnWidth.measure("你好"), 4);
    let line = StyledLine::from_spans(vec![StyledSpan::plain("你好世界你好")]);
    let wrapped = wrap_line(&line, 4, &ColumnWidth);
    assert_eq!(wrapped.len(), 3);
    for line in &wrapped {
        assert!(ColumnWidth.measure(&line.plain_text()) <= 4);
        assert_eq!(line.plain_text().chars().count(), 2);
    }
    assert_eq!(
        wrapped
            .iter()
            .map(|line| line.plain_text())
            .collect::<String>(),
        "你好世界你好"
    );
}

#[test]
fn wrap_mixed_cjk_ascii_and_emoji_widths() {
    assert_eq!(ColumnWidth.measure("🚀"), 2);
    // A combining mark adds no column of its own.
    assert_eq!(ColumnWidth.measure("e\u{301}"), 1);
    let line = StyledLine::from_spans(vec![StyledSpan::plain("hi 你好 🚀 ok")]);
    let wrapped = wrap_line(&line, 6, &ColumnWidth);
    assert!(wrapped.len() > 1);
    for line in &wrapped {
        assert!(
            ColumnWidth.measure(&line.plain_text()) <= 6,
            "{:?}",
            line.plain_text()
        );
    }
    let joined = wrapped
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join(" ");
    for word in ["hi", "你好", "🚀", "ok"] {
        assert!(joined.contains(word), "{joined:?} missing {word}");
    }
}

#[test]
fn wrap_preserves_ansi_escaped_text_without_losing_bytes() {
    // ANSI sequences are ordinary text to the neutral wrapper (front-ends
    // strip or interpret them before wrapping); the wrapper's contract is
    // only that it does not drop or reorder bytes.
    let text = "\u{1b}[31mhello world\u{1b}[0m again";
    let line = StyledLine::from_spans(vec![StyledSpan::plain(text)]);
    let wrapped = wrapped_texts(&line, 8);
    assert!(wrapped.len() > 1, "{wrapped:?}");
    assert_eq!(wrapped.concat(), text);
}

#[test]
fn wrap_empty_and_whitespace_only_lines_stay_single_blank() {
    let empty = StyledLine::empty();
    let wrapped = wrap_line(&empty, 10, &ColumnWidth);
    assert_eq!(wrapped.len(), 1);
    assert!(wrapped[0].is_blank());

    let spaces = StyledLine::from_spans(vec![StyledSpan::plain("        ")]);
    let wrapped = wrap_line(&spaces, 3, &ColumnWidth);
    assert_eq!(wrapped.len(), 1);
    assert!(wrapped[0].is_blank());
}

#[test]
fn wrap_merges_same_style_tokens_but_not_different_roles() {
    let line = StyledLine::from_spans(vec![
        StyledSpan::plain("aa "),
        StyledSpan::plain("bb "),
        StyledSpan::plain("cc"),
    ]);
    let wrapped = wrap_line(&line, 5, &ColumnWidth);
    assert_eq!(wrapped[0].plain_text(), "aa bb");
    // Same-style tokens merge into one span instead of fragmenting.
    assert_eq!(wrapped[0].spans.len(), 1, "{:?}", wrapped[0].spans);

    let styled = StyledLine::from_spans(vec![
        StyledSpan::new("aa ", StyleRole::Text),
        StyledSpan::new("bb ", StyleRole::Code).with_fill(FillRole::Code),
        StyledSpan::plain("cc"),
    ]);
    let wrapped = wrap_line(&styled, 5, &ColumnWidth);
    assert_eq!(wrapped[0].plain_text(), "aa bb");
    assert!(wrapped[0].spans.len() > 1, "{:?}", wrapped[0].spans);
    assert!(
        wrapped[0]
            .spans
            .iter()
            .any(|span| span.role == StyleRole::Code && span.fill == FillRole::Code)
    );
}

#[test]
fn wrap_hard_split_preserves_span_attrs_and_fill() {
    let line = StyledLine::from_spans(vec![
        StyledSpan::new("abcdefghij", StyleRole::Code)
            .with_fill(FillRole::Code)
            .bold(),
    ]);
    let wrapped = wrap_line(&line, 4, &ColumnWidth);
    assert!(wrapped.len() >= 3);
    for line in &wrapped {
        for span in &line.spans {
            assert_eq!(span.role, StyleRole::Code);
            assert_eq!(span.fill, FillRole::Code);
            assert!(span.attrs.bold);
        }
    }
}

#[test]
fn wrap_honors_a_custom_width_measurer() {
    // A backend measuring in characters (not terminal columns) wraps the
    // same CJK text differently: the algorithm is measurer-driven.
    struct CharCount;
    impl WidthMeasure for CharCount {
        fn measure(&self, text: &str) -> usize {
            text.chars().count()
        }
    }
    let line = StyledLine::from_spans(vec![StyledSpan::plain("你好世界")]);
    let by_chars = wrap_line(&line, 2, &CharCount);
    assert_eq!(by_chars.len(), 2);
    assert_eq!(by_chars[0].plain_text(), "你好");
    let by_columns = wrap_line(&line, 2, &ColumnWidth);
    assert_eq!(by_columns.len(), 4);
    assert_eq!(by_columns[0].plain_text(), "你");
}

#[test]
fn wrap_lines_wraps_each_line_independently_in_order() {
    let lines = vec![
        StyledLine::aligned(vec![StyledSpan::plain("one two three")], Alignment::Center),
        StyledLine::from_spans(vec![StyledSpan::plain("short")]),
        StyledLine::aligned(vec![StyledSpan::plain("four five six")], Alignment::Right),
    ];
    let wrapped = wrap_lines(&lines, 7, &ColumnWidth);
    let texts: Vec<String> = wrapped.iter().map(|line| line.plain_text()).collect();
    assert!(texts.iter().any(|text| text == "short"), "{texts:?}");
    // Alignment follows the source line each fragment came from.
    let short_index = texts.iter().position(|text| text == "short").unwrap();
    assert!(
        wrapped[..short_index]
            .iter()
            .all(|line| line.alignment == Alignment::Center)
    );
    assert!(
        wrapped[short_index + 1..]
            .iter()
            .all(|line| line.alignment == Alignment::Right)
    );
    for line in &wrapped {
        assert!(ColumnWidth.measure(&line.plain_text()) <= 7);
    }
}

// ---- model ----

#[test]
fn styled_span_builders_compose_without_clobbering() {
    let span = StyledSpan::new("x", StyleRole::Code)
        .with_fill(FillRole::Code)
        .bold()
        .italic();
    assert_eq!(span.role, StyleRole::Code);
    assert_eq!(span.fill, FillRole::Code);
    assert!(span.attrs.bold && span.attrs.italic);
    assert!(!span.attrs.strikethrough && !span.attrs.underline);

    let plain = StyledSpan::plain("y");
    assert_eq!(plain.role, StyleRole::Text);
    assert_eq!(plain.fill, FillRole::None);
    assert_eq!(plain.attrs, TextAttrs::none());
    assert_eq!(StyleRole::default(), StyleRole::Text);
    assert_eq!(Alignment::default(), Alignment::Left);

    // with_attrs replaces the whole attribute set.
    let replaced = StyledSpan::plain("z").bold().with_attrs(TextAttrs {
        underline: true,
        ..TextAttrs::none()
    });
    assert!(replaced.attrs.underline && !replaced.attrs.bold);
}

#[test]
fn styled_line_plain_text_and_blank_detection() {
    let line = StyledLine::from_spans(vec![
        StyledSpan::plain("hello "),
        StyledSpan::new("world", StyleRole::Strong),
    ]);
    assert_eq!(line.plain_text(), "hello world");
    assert!(!line.is_blank());
    assert_eq!(line.alignment, Alignment::Left);

    assert!(StyledLine::empty().is_blank());
    assert!(StyledLine::from_spans(vec![StyledSpan::plain("  \t ")]).is_blank());
    assert!(!StyledLine::from_spans(vec![StyledSpan::plain(" . ")]).is_blank());
    assert_eq!(StyledLine::default().plain_text(), "");
}

#[test]
fn block_constructors_and_document_line_iteration() {
    let table = Block::aligned_table(
        vec![vec!["a".to_string()], vec!["1".to_string()]],
        vec![Alignment::Right],
    );
    assert_eq!(table.kind, BlockKind::Table);
    assert_eq!(table.alignments, vec![Alignment::Right]);
    assert_eq!(table.list_depth, 0);
    assert_eq!(table.clone().in_list(2).list_depth, 2);

    let doc = Document {
        blocks: vec![
            Block::new(
                BlockKind::Paragraph,
                vec![StyledLine::from_spans(vec![StyledSpan::plain("one")])],
            ),
            Block::table(vec![vec!["cell".to_string()]]),
            Block::new(
                BlockKind::Paragraph,
                vec![
                    StyledLine::from_spans(vec![StyledSpan::plain("two")]),
                    StyledLine::from_spans(vec![StyledSpan::plain("three")]),
                ],
            ),
        ],
    };
    let texts: Vec<String> = doc.lines().map(|line| line.plain_text()).collect();
    assert_eq!(texts, vec!["one", "two", "three"]);
    assert!(Document::default().lines().next().is_none());
}

#[test]
fn document_serde_round_trip_preserves_structure() {
    let doc = parse_markdown("# Title\n\npara **bold**\n\n| a |\n|---|\n| 1 |");
    let json = serde_json::to_string(&doc).expect("serialize document");
    let restored: Document = serde_json::from_str(&json).expect("deserialize document");
    assert_eq!(restored, doc);
    // Empty table/alignment/list-depth fields stay out of the wire form.
    let para_only = parse_markdown("just text");
    let json = serde_json::to_string(&para_only).unwrap();
    assert!(!json.contains("\"table\""), "{json}");
    assert!(!json.contains("\"list_depth\""), "{json}");
}

// ---- reasoning markup ----

#[test]
fn reasoning_markup_escapes_inline_markdown_characters() {
    let markup = reasoning_line_markup("a *b* _c_ `d` [e] <f> & ~g~ |h| $i$ \\j");
    for escaped in [
        r"\*b\*", r"\_c\_", r"\`d\`", r"\[e\]", r"\<f\>", r"\&", r"\~g\~", r"\|h\|", r"\$i\$",
        r"\\j",
    ] {
        assert!(markup.contains(escaped), "{markup:?} missing {escaped:?}");
    }
    assert!(markup.starts_with('*'));
    assert!(markup.ends_with("*  \n"), "{markup:?}");
    assert!(markup.contains(REASONING_SENTINEL));
}

#[test]
fn reasoning_markup_empty_partial_and_whitespace_lines() {
    assert_eq!(reasoning_line_markup(""), "\n");
    assert_eq!(reasoning_partial_markup(""), "");
    // Partial markup is the completed form minus the hard-break newline.
    let partial = reasoning_partial_markup("thinking");
    assert_eq!(reasoning_line_markup("thinking"), format!("{partial}  \n"));
    // Whitespace-only bodies still get sentinel-flanked emphasis so the
    // asterisks are not left literal by flanking rules.
    let spaces = reasoning_line_markup("   ");
    assert!(
        spaces.starts_with(&format!("*{REASONING_SENTINEL}")),
        "{spaces:?}"
    );
    assert!(
        spaces.contains(&format!("{REASONING_SENTINEL}*")),
        "{spaces:?}"
    );
    // Arabic reasoning text passes through unescaped.
    assert!(reasoning_line_markup("أفكر في الحل").contains("أفكر في الحل"));
}

#[test]
fn reasoning_summary_counts_lines() {
    assert!(reasoning_summary_line_markup(0).contains("▸ thought"));
    assert!(!reasoning_summary_line_markup(0).contains("lines"));
    assert!(!reasoning_summary_line_markup(1).contains("lines"));
    assert!(reasoning_summary_line_markup(2).contains("▸ thought (2 lines)"));
    assert!(reasoning_summary_line_markup(137).contains("(137 lines)"));
    // Summaries use the same completed-line framing as reasoning lines.
    assert!(reasoning_summary_line_markup(3).ends_with("*  \n"));
}

// ---- preprocessing ----

#[test]
fn escape_currency_dollars_edge_cases() {
    // Multiple amounts in one line are each escaped.
    assert_eq!(escape_currency_dollars("$5 or $10"), "\\$5 or \\$10");
    // A trailing dollar with no digit after it is left alone.
    assert_eq!(escape_currency_dollars("costs 5$"), "costs 5$");
    assert_eq!(escape_currency_dollars("$"), "$");
    // Dollar-letter is math territory, untouched.
    assert_eq!(escape_currency_dollars("$x + $y$"), "$x + $y$");
    // Double-backtick code spans protect their contents too.
    assert_eq!(escape_currency_dollars("``$5``"), "``$5``");
    // An unclosed fence keeps the rest of the input literal.
    let unclosed = "```\n$5 forever";
    assert_eq!(escape_currency_dollars(unclosed), unclosed);
    // Idempotent: escaping twice changes nothing further.
    let once = escape_currency_dollars("pay $5, keep $x$");
    assert_eq!(escape_currency_dollars(&once), once);
}

#[test]
fn normalize_latex_math_leaves_plain_text_unchanged() {
    for text in [
        "plain prose, no math",
        "# Heading\n\n- list $5 item",
        "already $$x^2$$ display",
        "inline $x^2$ stays",
    ] {
        assert_eq!(normalize_latex_math(text), text, "{text:?}");
    }
}

// ---- bidi classification ----

#[test]
fn rtl_classification_distinguishes_arabic_hebrew_and_latin() {
    assert!(contains_rtl("مرحبا"));
    assert!(contains_rtl("שלום"));
    assert!(contains_rtl("hello مرحبا"));
    assert!(!contains_rtl("hello world 123"));
    assert!(!contains_rtl(""));
    assert!(is_rtl_char('م'));
    assert!(is_rtl_char('ש'));
    assert!(!is_rtl_char('a'));
    assert!(!is_rtl_char('5'));
    // Arabic-specific classification excludes Hebrew.
    assert!(is_arabic_char('م'));
    assert!(!is_arabic_char('ש'));
    // Tashkeel marks are transparent; base letters are not.
    assert!(is_arabic_transparent('\u{064e}'));
    assert!(!is_arabic_transparent('م'));
}

#[test]
fn base_and_dominant_direction_follow_strong_characters() {
    assert!(detect_base_direction("hello").is_ltr());
    assert!(detect_base_direction("مرحبا").is_rtl());
    // Leading neutrals (digits, punctuation) do not decide the base level.
    assert!(detect_base_direction("123 مرحبا").is_rtl());
    assert!(detect_base_direction("... hello").is_ltr());
    assert!(detect_base_direction("123").is_ltr());
    assert!(detect_base_direction("").is_ltr());

    // Dominant direction counts strong characters, so a mostly-Arabic
    // line with an embedded English word stays RTL and vice versa.
    assert!(detect_dominant_direction("مرحبا بالعالم hello").is_rtl());
    assert!(detect_dominant_direction("hello world مرحبا").is_ltr());
}
