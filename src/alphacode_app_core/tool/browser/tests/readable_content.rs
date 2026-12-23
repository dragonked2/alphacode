use super::*;

fn content_input(format: &str) -> BrowserInput {
    browser_input(json!({"action": "get_content", "format": format}))
}

const PAGE: &str = "<html><head><style>body{color:#fff}</style></head>\
<body><h1>Report</h1><p>Scope: api.example.com</p>\
<script>var x = 1;</script></body></html>";

#[test]
fn text_extraction_replaces_the_document() {
    let mut result = json!({"content": PAGE, "url": "https://example.com"});
    extract_readable_content(&mut result, &content_input("text"));
    let content = result["content"].as_str().expect("content");
    assert_eq!(content, "Report\nScope: api.example.com");
    assert!(result.get("html").is_none());
    assert_eq!(result["url"], "https://example.com");
}

#[test]
fn raw_html_is_left_alone() {
    let mut result = json!({"content": PAGE});
    extract_readable_content(&mut result, &content_input("html"));
    assert_eq!(result["content"], PAGE);
}

#[test]
fn annotated_output_is_not_rewritten() {
    let annotated = "[1] <h1>Report</h1>";
    let mut result = json!({"content": annotated});
    extract_readable_content(&mut result, &content_input("annotated"));
    assert_eq!(result["content"], annotated);
}

#[test]
fn markdown_keeps_structure() {
    let mut result = json!({"content": PAGE});
    extract_readable_content(&mut result, &content_input("markdown"));
    let content = result["content"].as_str().expect("content");
    assert!(content.contains("# Report"), "{content}");
    assert!(content.contains("Scope: api.example.com"), "{content}");
}

#[test]
fn plain_text_content_is_untouched() {
    let mut result = json!({"content": "already text"});
    extract_readable_content(&mut result, &content_input("text"));
    assert_eq!(result["content"], "already text");
}

#[test]
fn unsupported_selector_falls_back_with_a_note() {
    let mut input = content_input("text");
    input.selector = Some("div > p".into());
    let mut result = json!({"content": PAGE});
    extract_readable_content(&mut result, &input);
    let content = result["content"].as_str().expect("content");
    assert!(content.contains("Report"), "{content}");
    assert!(
        content.contains("not supported for local extraction"),
        "{content}"
    );
}

#[test]
fn supported_selector_narrows_extraction() {
    let mut input = content_input("text");
    input.selector = Some("p".into());
    let mut result = json!({"content": PAGE});
    extract_readable_content(&mut result, &input);
    assert_eq!(result["content"], "Scope: api.example.com");
}

const SCRIPT_ONLY_PAGE: &str = "<html><head><style>body{color:#fff}</style>\
<script>var secret = 1;</script></head><body></body></html>";

#[test]
fn empty_extraction_never_returns_raw_markup() {
    // The raw document is non-empty, so a pre-extraction emptiness check
    // saw nothing wrong and the caller received script/style markup for
    // a text/markdown request. Extraction must report unusable (which
    // triggers the innerText dump) and keep only the note.
    for format in ["text", "markdown"] {
        let mut result = json!({"content": SCRIPT_ONLY_PAGE, "url": "https://example.com"});
        let usable = extract_readable_content(&mut result, &content_input(format));
        assert!(!usable, "{format}: empty extraction reported usable");
        let content = result["content"].as_str().expect("content");
        assert!(content.contains("no readable text extracted"), "{content}");
        assert!(!content.contains("<script"), "{content}");
        assert!(!content.contains("<style"), "{content}");
        assert!(!content.contains("secret"), "{content}");
        assert!(result.get("html").is_none());
        assert_eq!(result["url"], "https://example.com");
    }
    // html format is the escape hatch: raw markup stays, by request.
    let mut result = json!({"content": SCRIPT_ONLY_PAGE});
    assert!(extract_readable_content(
        &mut result,
        &content_input("html")
    ));
    assert_eq!(result["content"], SCRIPT_ONLY_PAGE);
}

#[test]
fn frame_array_extraction_reports_any_usable_frame() {
    let mut result = json!([
        {"content": SCRIPT_ONLY_PAGE},
        {"content": PAGE},
    ]);
    assert!(extract_readable_content(
        &mut result,
        &content_input("text")
    ));
    let frames = result.as_array().expect("frames");
    assert!(
        !frames[0]["content"].as_str().unwrap().contains("<script"),
        "{}",
        frames[0]
    );
    assert_eq!(frames[1]["content"], "Report\nScope: api.example.com");

    let mut result = json!([{"content": SCRIPT_ONLY_PAGE}]);
    assert!(!extract_readable_content(
        &mut result,
        &content_input("text")
    ));
}

#[test]
fn extracted_result_is_capped_to_the_caller_limit() {
    // The bridge was asked for a larger raw document (see the bridge-cap
    // test); the extracted text handed back is still bounded by the
    // caller's limit.
    let long_page = format!(
        "<html><body><p>{}</p></body></html>",
        "readable words ".repeat(200)
    );
    let mut result = json!({"content": long_page});
    assert!(extract_readable_content(
        &mut result,
        &content_input("text")
    ));
    cap_browser_page_content(&mut result, 100);
    let content = result["content"].as_str().expect("content");
    assert!(content.chars().count() <= 100, "{}", content.len());
    assert!(content.contains("truncated at 100 characters"), "{content}");
}

#[test]
fn supported_but_absent_selector_says_no_match_not_unsupported() {
    let mut input = content_input("text");
    input.selector = Some("article.missing".into());
    let mut result = json!({"content": PAGE});
    extract_readable_content(&mut result, &input);
    let content = result["content"].as_str().expect("content");
    assert!(content.contains("matched no element"), "{content}");
    assert!(!content.contains("not supported"), "{content}");
}

#[test]
fn fallback_reason_is_visible_in_the_rendered_body() {
    let result = json!({
        "content": "dumped text",
        "extractionFallback": true,
        "extractionFallbackReason": "readable extraction returned empty content",
    });
    let rendered = format_content_result(&result);
    assert!(rendered.contains("dumped text"), "{rendered}");
    assert!(rendered.contains("extraction fallback"), "{rendered}");
}
