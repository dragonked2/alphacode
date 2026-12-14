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
