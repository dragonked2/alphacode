use super::*;
use crate::alphacode_app_core::tool::{ToolContext, ToolExecutionMode};
use serde_json::json;
use std::io::Write as _;

fn make_ctx(working_dir: std::path::PathBuf) -> ToolContext {
    ToolContext {
        session_id: "test-session".to_string(),
        message_id: "test-message".to_string(),
        tool_call_id: "test-call".to_string(),
        working_dir: Some(working_dir),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

/// The path is recovered through the shared coercion ladder, so a bare string
/// or a truncated payload must produce the same result as the documented shape.
#[test]
fn read_input_recovers_the_path_through_the_coercion_ladder() {
    let parse = |v: serde_json::Value| ReadInput::from_value(&v).expect("path should be recovered");

    // Documented key.
    assert_eq!(parse(json!({"file_path": "a.rs"})).file_path, "a.rs");
    // Aliases, in the spellings models actually use.
    for key in [
        "path",
        "file",
        "filename",
        "file_name",
        "filePath",
        "filepath",
    ] {
        assert_eq!(
            parse(json!({ key: "a.rs" })).file_path,
            "a.rs",
            "alias {key}"
        );
    }
    // Bare string where an object was expected.
    assert_eq!(parse(json!("a.rs")).file_path, "a.rs");
    // Single-element array wrapper.
    assert_eq!(parse(json!([{"file_path": "a.rs"}])).file_path, "a.rs");
    // Surrounding whitespace, which the transport would otherwise reject.
    assert_eq!(parse(json!({"file_path": "  a.rs  "})).file_path, "a.rs");
}

/// A numeric string for a range field is what providers that coerce tool
/// arguments to strings send; rejecting it broke reads the model had otherwise
/// spelled correctly.
#[test]
fn read_input_accepts_numeric_strings_for_range_fields() {
    let params = ReadInput::from_value(&json!({
        "file_path": "src/lib.rs",
        "start_line": "10",
        "limit": "20"
    }))
    .expect("numeric strings should parse");
    assert_eq!(params.start_line, Some(10));
    assert_eq!(params.limit, Some(20));

    let range = normalize_read_range(&params).expect("range should normalize");
    assert_eq!(range.offset, 9);
    assert_eq!(range.limit, 20);
}

/// A missing path must name the field, the fix, and what actually arrived —
/// a bare serde "missing field `file_path`" is what the model kept retrying.
#[test]
fn read_input_reports_a_missing_path_actionably() {
    let err = ReadInput::from_value(&json!({}))
        .expect_err("empty payload has no path")
        .to_string();
    assert!(err.contains("missing field `file_path`"), "{err}");
    assert!(err.contains("no arguments at all"), "{err}");
}

#[test]
fn normalize_read_range_supports_start_and_end_lines() {
    let params = ReadInput::from_value(&json!({
        "file_path": "src/lib.rs",
        "start_line": 10,
        "end_line": 20
    }))
    .expect("params should parse");

    let range = normalize_read_range(&params).expect("normalize range");
    assert_eq!(
        range,
        NormalizedReadRange {
            offset: 9,
            limit: 11,
            style: ReadRangeStyle::StartEnd,
        }
    );
}

#[test]
fn normalize_read_range_supports_start_line_and_limit() {
    let params = ReadInput::from_value(&json!({
        "file_path": "src/lib.rs",
        "start_line": 10,
        "limit": 20
    }))
    .expect("params should parse");

    let range = normalize_read_range(&params).expect("start_line + limit should work");
    assert_eq!(
        range,
        NormalizedReadRange {
            offset: 9,
            limit: 20,
            style: ReadRangeStyle::StartEnd,
        }
    );
}

#[test]
fn normalize_read_range_prefers_end_line_over_limit() {
    let params = ReadInput::from_value(&json!({
        "file_path": "src/lib.rs",
        "start_line": 10,
        "end_line": 20,
        "limit": 999
    }))
    .expect("params should parse");

    let range = normalize_read_range(&params).expect("end_line should take precedence");
    assert_eq!(
        range,
        NormalizedReadRange {
            offset: 9,
            limit: 11,
            style: ReadRangeStyle::StartEnd,
        }
    );
}

#[test]
fn normalize_read_range_rejects_start_line_and_offset() {
    let params = ReadInput::from_value(&json!({
        "file_path": "src/lib.rs",
        "start_line": 10,
        "offset": 20
    }))
    .expect("params should parse");

    let err = normalize_read_range(&params).expect_err("mixed range styles should fail");
    assert!(
        err.to_string().contains("Conflicting read range")
            && err.to_string().contains("remove the other style"),
        "unexpected error: {err}"
    );
}

#[test]
fn normalize_read_range_accepts_matching_start_line_and_offset() {
    let params = ReadInput::from_value(&json!({
        "file_path": "src/lib.rs",
        "start_line": 10,
        "offset": 9,
        "limit": 20
    }))
    .expect("params should parse");

    let range = normalize_read_range(&params).expect("matching range styles should work");
    assert_eq!(
        range,
        NormalizedReadRange {
            offset: 9,
            limit: 20,
            style: ReadRangeStyle::StartEnd,
        }
    );
}

#[test]
fn normalize_read_range_accepts_end_line_with_zero_offset() {
    let params = ReadInput::from_value(&json!({
        "file_path": "src/lib.rs",
        "end_line": 20,
        "offset": 0
    }))
    .expect("params should parse");

    let range = normalize_read_range(&params).expect("redundant zero offset should work");
    assert_eq!(
        range,
        NormalizedReadRange {
            offset: 0,
            limit: 20,
            style: ReadRangeStyle::StartEnd,
        }
    );
}

#[test]
fn normalize_read_range_rejects_invalid_end_before_start() {
    let params = ReadInput::from_value(&json!({
        "file_path": "src/lib.rs",
        "start_line": 20,
        "end_line": 10
    }))
    .expect("params should parse");

    let err = normalize_read_range(&params).expect_err("invalid range should fail");
    assert!(
        err.to_string()
            .contains("greater than or equal to start_line"),
        "unexpected error: {err}"
    );
}

#[test]
fn normalize_read_range_saturates_extreme_line_numbers() {
    let params = ReadInput::from_value(&json!({
        "file_path": "src/lib.rs",
        "start_line": u64::MAX,
        "end_line": u64::MAX
    }))
    .expect("extreme JSON integers should be parsed without narrowing overflow");

    let range = normalize_read_range(&params).expect("equal extreme endpoints form one line");
    assert_eq!(range.offset, usize::MAX - 1);
    assert_eq!(range.limit, 1);
    assert_eq!(range.next_offset(), usize::MAX);
    assert_eq!(range.next_start_line(), usize::MAX);
}

#[test]
fn read_tool_schema_avoids_openai_incompatible_combinators() {
    let schema = ReadTool::new().parameters_schema();

    assert_eq!(schema.get("type"), Some(&json!("object")));
    assert!(schema.get("allOf").is_none());
    assert!(schema.get("not").is_none());
}

#[test]
fn read_tool_schema_advertises_only_canonical_public_fields() {
    let schema = ReadTool::new().parameters_schema();
    let properties = schema["properties"]
        .as_object()
        .expect("read schema properties should be an object");

    assert!(properties.contains_key("file_path"));
    assert!(properties.contains_key("start_line"));
    assert!(properties.contains_key("limit"));
    assert!(properties.contains_key("end_line"));
    assert!(properties.contains_key("offset"));
}

#[test]
fn read_tool_schema_explains_mutually_exclusive_range_styles() {
    let properties = ReadTool::new().parameters_schema()["properties"].clone();

    assert!(
        properties["start_line"]["description"]
            .as_str()
            .unwrap_or_default()
            .contains("omit offset")
    );
    assert!(
        properties["offset"]["description"]
            .as_str()
            .unwrap_or_default()
            .contains("omit start_line/end_line")
    );
    assert!(
        properties["limit"]["description"]
            .as_str()
            .unwrap_or_default()
            .contains("do not combine the coordinate styles")
    );
}

#[test]
fn read_tool_description_advertises_supported_file_types() {
    let tool = ReadTool::new();
    let description = tool.description().to_lowercase();
    assert!(description.contains("text"), "description={description}");
    assert!(description.contains("image"), "description={description}");
    assert!(description.contains("pdf"), "description={description}");

    let schema = tool.parameters_schema();
    let file_path_description = schema["properties"]["file_path"]["description"]
        .as_str()
        .expect("file_path should have a description");
    assert!(file_path_description.contains("file or directory"));
}

#[tokio::test]
async fn read_tool_supports_start_line_and_end_line() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("sample.txt");
    std::fs::write(&path, "one\ntwo\nthree\nfour\nfive\n").expect("write sample file");

    let tool = ReadTool::new();
    let output = tool
        .execute(
            json!({
                "file_path": "sample.txt",
                "start_line": 2,
                "end_line": 4
            }),
            make_ctx(temp.path().to_path_buf()),
        )
        .await
        .expect("read execution should succeed");

    assert!(
        output.output.contains("2\ttwo"),
        "output={:?}",
        output.output
    );
    assert!(
        output.output.contains("3\tthree"),
        "output={:?}",
        output.output
    );
    assert!(
        output.output.contains("4\tfour"),
        "output={:?}",
        output.output
    );
    assert!(
        !output.output.contains("1\tone"),
        "output={:?}",
        output.output
    );
    assert!(
        !output.output.contains("5\tfive"),
        "output={:?}",
        output.output
    );
}

#[tokio::test]
async fn read_tool_continuation_hint_matches_start_line_style() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("sample.txt");
    std::fs::write(&path, "one\ntwo\nthree\nfour\nfive\n").expect("write sample file");

    let tool = ReadTool::new();
    let output = tool
        .execute(
            json!({
                "file_path": "sample.txt",
                "start_line": 2,
                "end_line": 3
            }),
            make_ctx(temp.path().to_path_buf()),
        )
        .await
        .expect("read execution should succeed");

    assert!(
        output.output.contains("Use `start_line=4` to continue."),
        "output={:?}",
        output.output
    );
}

#[tokio::test]
async fn read_tool_supports_start_line_with_limit() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("sample.txt");
    std::fs::write(&path, "one\ntwo\nthree\nfour\nfive\n").expect("write sample file");

    let tool = ReadTool::new();
    let output = tool
        .execute(
            json!({
                "file_path": "sample.txt",
                "start_line": 2,
                "limit": 2
            }),
            make_ctx(temp.path().to_path_buf()),
        )
        .await
        .expect("read execution should succeed");

    assert!(
        output.output.contains("2\ttwo"),
        "output={:?}",
        output.output
    );
    assert!(
        output.output.contains("3\tthree"),
        "output={:?}",
        output.output
    );
    assert!(
        !output.output.contains("4\tfour"),
        "output={:?}",
        output.output
    );
    assert!(
        output.output.contains("Use `start_line=4` to continue."),
        "output={:?}",
        output.output
    );
}

#[tokio::test]
async fn read_tool_prefers_end_line_over_limit() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("sample.txt");
    std::fs::write(&path, "one\ntwo\nthree\nfour\nfive\n").expect("write sample file");

    let tool = ReadTool::new();
    let output = tool
        .execute(
            json!({
                "file_path": "sample.txt",
                "start_line": 2,
                "end_line": 3,
                "limit": 50
            }),
            make_ctx(temp.path().to_path_buf()),
        )
        .await
        .expect("read execution should succeed");

    assert!(
        output.output.contains("2\ttwo"),
        "output={:?}",
        output.output
    );
    assert!(
        output.output.contains("3\tthree"),
        "output={:?}",
        output.output
    );
    assert!(
        !output.output.contains("4\tfour"),
        "output={:?}",
        output.output
    );
    assert!(
        output.output.contains("Use `start_line=4` to continue."),
        "output={:?}",
        output.output
    );
}

#[tokio::test]
async fn read_tool_reports_an_out_of_range_request_without_calling_the_file_empty() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("sample.txt"), "one\ntwo\n").expect("write sample file");

    let output = ReadTool::new()
        .execute(
            json!({"file_path": "sample.txt", "offset": 20, "limit": 5}),
            make_ctx(temp.path().to_path_buf()),
        )
        .await
        .expect("an out-of-range request is not an I/O error");

    assert!(output.output.contains("no lines in the requested range"));
    assert!(output.output.contains("file contains 2 lines"));
    assert_eq!(output.metadata.as_ref().unwrap()["total_lines"], 2);
}

#[test]
fn binary_detection_accepts_utf8_text_in_non_latin_scripts() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("unicode.txt");
    // CJK, Arabic, and Cyrillic in one buffer (escaped so this file stays plain
    // ASCII) so the binary sniffer sees 2-, 3-, and 4-byte sequences at once.
    std::fs::write(
        &path,
        "\u{65e5}\u{672c}\u{8a9e} \u{0627}\u{0644}\u{0639}\u{0631}\u{0628}\u{064a}\u{0629} \u{0440}\u{0443}\u{0441}\u{0441}\u{043a}\u{0438}\u{0439} \u{044f}\u{0437}\u{044b}\u{043a}\n".repeat(300),
    )
    .expect("write text");

    assert!(
        !is_binary_file(&path),
        "valid UTF-8 text should not be classified as binary"
    );
}

#[tokio::test]
async fn read_lists_directories_including_hidden_entries() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".venv")).unwrap();
    std::fs::write(dir.path().join("notes.txt"), "hello").unwrap();
    let output = ReadTool::new()
        .execute(
            json!({"file_path": dir.path()}),
            make_ctx(dir.path().to_path_buf()),
        )
        .await
        .unwrap();
    assert!(output.output.contains(".venv/"));
    assert!(output.output.contains("notes.txt"));
    assert_eq!(output.metadata.unwrap()["type"], "directory");
}

#[tokio::test]
async fn read_directory_paginates_without_losing_entries() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c"] {
        std::fs::write(dir.path().join(name), "").unwrap();
    }
    let mut names = std::collections::BTreeSet::new();
    for offset in 0..3 {
        let output = ReadTool::new()
            .execute(
                json!({"file_path": dir.path(), "offset": offset, "limit": 1}),
                make_ctx(dir.path().to_path_buf()),
            )
            .await
            .unwrap();
        names.insert(output.output.lines().nth(1).unwrap().to_string());
        assert_eq!(output.metadata.unwrap()["has_more"], offset < 2);
    }
    assert_eq!(names.len(), 3);
}

#[tokio::test]
async fn read_empty_directory_and_reject_zero_directory_limit() {
    let dir = tempfile::tempdir().unwrap();
    let tool = ReadTool::new();
    let output = tool
        .execute(
            json!({"file_path": dir.path()}),
            make_ctx(dir.path().to_path_buf()),
        )
        .await
        .unwrap();
    assert!(output.output.contains("(empty directory)"));
    assert!(
        tool.execute(
            json!({"file_path": dir.path(), "limit": 0}),
            make_ctx(dir.path().to_path_buf())
        )
        .await
        .is_err()
    );
}

#[cfg(windows)]
#[tokio::test]
async fn read_windows_drive_root_uses_host_filesystem() {
    let cwd = std::env::current_dir().unwrap();
    let root: std::path::PathBuf = cwd.components().take(2).collect();
    let ctx = make_ctx(cwd);
    assert!(ctx.resolve_path_for_read(&root).is_dir());
    let output = ReadTool::new()
        .execute(json!({"file_path": root, "limit": 3}), ctx)
        .await
        .unwrap();
    assert_eq!(output.metadata.unwrap()["type"], "directory");
}

#[test]
fn readonly_resolution_does_not_weaken_write_protection() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = make_ctx(dir.path().to_path_buf());
    let home = dirs::home_dir().unwrap();
    assert!(ctx.resolve_path_for_read(&home).is_dir());
    assert!(ctx.resolve_path_guarded(&home).is_err());
}

#[test]
fn multi_read_aggregate_scales_with_path_count() {
    // Small reads keep the old flat page; breadth reads scale per
    // path instead of sharing 28k twenty ways.
    assert_eq!(multi_read_aggregate_bytes(1), TEXT_PAGE_BYTES);
    assert_eq!(multi_read_aggregate_bytes(2), TEXT_PAGE_BYTES);
    assert_eq!(multi_read_aggregate_bytes(3), 42_000);
    assert_eq!(multi_read_aggregate_bytes(10), 140_000);
    // Capped at half the native-parallel ceiling (16 x 30k).
    assert_eq!(multi_read_aggregate_bytes(20), 240_000);
    assert_eq!(multi_read_aggregate_bytes(usize::MAX), 240_000);
}

#[test]
fn multi_read_paths_extraction_rules() {
    assert_eq!(multi_read_paths(&json!({"file_path": "a.rs"})), None);
    assert_eq!(multi_read_paths(&json!({"paths": []})), None);
    assert_eq!(multi_read_paths(&json!({"paths": "a.rs"})), None);
    assert_eq!(multi_read_paths(&json!({"paths": ["", "  "]})), None);
    assert_eq!(
        multi_read_paths(&json!({"paths": ["a.rs", 3, " b.rs "]})),
        Some(vec!["a.rs".to_string(), "b.rs".to_string()])
    );
}

#[tokio::test]
async fn multi_path_read_returns_labeled_sections_and_inline_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = dir.path().join("a.txt");
    let b = dir.path().join("b.txt");
    std::fs::write(&a, "alpha\n").expect("write a");
    std::fs::write(&b, "beta\n").expect("write b");
    let missing = dir.path().join("missing.txt");

    let tool = ReadTool::new();
    let out = tool
        .execute(
            json!({"paths": [
                a.to_string_lossy(),
                missing.to_string_lossy(),
                b.to_string_lossy(),
            ]}),
            make_ctx(dir.path().to_path_buf()),
        )
        .await
        .expect("multi-path read should succeed overall");
    let header_a = format!("===== {} =====", a.display());
    let header_b = format!("===== {} =====", b.display());
    assert!(out.output.contains(&header_a), "missing header for a");
    assert!(out.output.contains(&header_b), "missing header for b");
    assert!(out.output.contains("alpha"), "missing a content");
    assert!(out.output.contains("beta"), "missing b content");
    assert!(
        out.output
            .contains(&format!("Error reading {}", missing.display())),
        "missing file must be an inline error section: {}",
        out.output
    );
    // Sections preserve the requested order.
    assert!(
        out.output.find(&header_a).unwrap() < out.output.find(&header_b).unwrap(),
        "sections must preserve path order"
    );
}

#[tokio::test]
async fn byte_pages_resume_at_the_first_omitted_line() {
    let dir = tempfile::tempdir().unwrap();
    let text = (1..=80)
        .map(|i| format!("row-{i}:{}", "\u{754c}".repeat(400)))
        .collect::<Vec<_>>()
        .join("\r\n");
    std::fs::write(dir.path().join("pages.txt"), text).unwrap();
    let ctx = make_ctx(dir.path().to_path_buf());
    let mut offset = 0;
    let mut pages = 0;
    let tool = ReadTool::new();
    loop {
        let out = tool
            .execute(
                json!({"file_path": "pages.txt", "offset": offset}),
                ctx.clone(),
            )
            .await
            .unwrap();
        pages += 1;
        assert!(out.output.len() <= TEXT_PAGE_BYTES + 96);
        let meta = out.metadata.unwrap();
        let end = meta["end_line"].as_u64().unwrap();
        assert!(end > offset && end <= 80);
        let rows: Vec<_> = out
            .output
            .lines()
            .filter(|line| line.contains('\t'))
            .collect();
        assert_eq!(rows.len() as u64, end - offset);
        for (i, line) in rows.into_iter().enumerate() {
            let expected = offset + i as u64 + 1;
            assert!(line.starts_with(&format!("{expected:>5}\trow-{expected}:")));
        }
        if meta["has_more"] == false {
            assert_eq!(end, 80);
            break;
        }
        offset = meta["next_offset"].as_u64().unwrap();
        assert_eq!(offset, end);
    }
    assert!(pages > 1);
}

#[tokio::test]
async fn deep_read_skips_partial_buffers_and_preserves_eof() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = make_ctx(dir.path().to_path_buf());
    let text = format!(
        "{}\r\n{}final",
        "x".repeat(140_000),
        "short\n".repeat(40_000)
    );
    std::fs::write(dir.path().join("log.txt"), text).unwrap();
    let out = ReadTool::new()
        .execute(
            json!({"file_path": "log.txt", "offset": 40001, "limit": 1}),
            ctx,
        )
        .await
        .unwrap();
    assert_eq!(out.output, "40002\tfinal\n");
    assert_eq!(out.metadata.unwrap()["has_more"], false);
}

#[tokio::test]
async fn multi_read_preserves_all_twenty_sections_with_long_lines() {
    let dir = tempfile::tempdir().unwrap();
    let mut paths = Vec::new();
    for i in 0..MAX_MULTI_READ_PATHS {
        let name = format!("{i}.txt");
        std::fs::write(
            dir.path().join(&name),
            format!("{}\n{}", "a".repeat(3000), "b".repeat(3000)),
        )
        .unwrap();
        paths.push(name);
    }
    let out = ReadTool::new()
        .execute(json!({"paths": paths}), make_ctx(dir.path().to_path_buf()))
        .await
        .unwrap();
    // The aggregate scales with path count (20 paths: 240k cap), so
    // every section keeps both long lines instead of twenty sections
    // sharing one 28k page.
    assert!(out.output.len() > super::super::MAX_TOOL_OUTPUT_CHARS);
    assert!(out.output.len() <= multi_read_aggregate_bytes(MAX_MULTI_READ_PATHS) + 1024);
    let meta = out.metadata.unwrap();
    for i in 0..MAX_MULTI_READ_PATHS {
        let header = format!("===== {i}.txt =====");
        let position = out.output.find(&header).unwrap();
        if i > 0 {
            let previous = format!("===== {}.txt =====", i - 1);
            assert!(position > out.output.find(&previous).unwrap());
        }
        assert_eq!(meta["pages"][i]["has_more"], false);
    }
}

#[tokio::test]
async fn clipped_utf8_line_continues_at_exact_file_byte_after_crlf() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = make_ctx(dir.path().to_path_buf());
    let prefix = "x".repeat(MAX_LINE_LEN - 1);
    let body = format!("one\r\n{prefix}\u{1f4bb}tail");
    std::fs::write(dir.path().join("log.txt"), &body).unwrap();
    let tool = ReadTool::new();
    let page = tool
        .execute(json!({"file_path":"log.txt", "offset":1}), ctx.clone())
        .await
        .unwrap();
    let offset = page.metadata.unwrap()["first_clipped_byte"]
        .as_u64()
        .unwrap();
    assert_eq!(offset as usize, 5 + prefix.len());
    assert!(page.output.contains(&format!("byte_offset={offset}")));
    let middle = tool
        .execute(
            json!({
                "file_path":"log.txt", "byte_offset":offset, "byte_limit":5
            }),
            ctx.clone(),
        )
        .await
        .unwrap();
    assert!(middle.output.starts_with("\u{1f4bb}t"));
    let next = middle.metadata.unwrap()["next_byte_offset"]
        .as_u64()
        .unwrap();
    let last = tool
        .execute(json!({"file_path":"log.txt", "byte_offset":next}), ctx)
        .await
        .unwrap();
    assert_eq!(last.output, "ail");
    assert_eq!(last.metadata.unwrap()["has_more"], false);
}

#[tokio::test]
async fn byte_page_avoids_partial_characters_and_rejects_mixed_coordinates() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = make_ctx(dir.path().to_path_buf());
    std::fs::write(dir.path().join("log.txt"), "abc\u{754c}end").unwrap();
    let tool = ReadTool::new();
    let first = tool
        .execute(
            json!({
                "file_path":"log.txt", "byte_offset":0, "byte_limit":4
            }),
            ctx.clone(),
        )
        .await
        .unwrap();
    assert_eq!(first.metadata.unwrap()["next_byte_offset"], 3);
    for args in [
        json!({"file_path":"log.txt", "byte_offset":4}),
        json!({"file_path":"log.txt", "byte_offset":0, "limit":2}),
        json!({"file_path":"log.txt", "byte_limit":8}),
        json!({"paths":["log.txt"], "byte_offset":0}),
    ] {
        assert!(tool.execute(args, ctx.clone()).await.is_err());
    }
}

#[tokio::test]
async fn large_line_page_resumes_at_next_utf8_line_without_rescanning() {
    let dir = tempfile::tempdir().unwrap();
    let prefix = "0123456789\r\n".repeat(90_000);
    let next = "\u{754c}tail";
    std::fs::write(dir.path().join("large.log"), format!("{prefix}{next}")).unwrap();
    let ctx = make_ctx(dir.path().to_path_buf());
    let tool = ReadTool::new();
    let page = tool
        .execute(
            json!({"file_path": "large.log", "offset": 89999, "limit": 1}),
            ctx.clone(),
        )
        .await
        .unwrap();
    assert_eq!(page.metadata.unwrap()["next_line_byte"], prefix.len());
    assert!(
        page.output
            .contains(&format!("byte_offset={}", prefix.len()))
    );
    let tail = tool
        .execute(
            json!({"file_path": "large.log", "byte_offset": prefix.len()}),
            ctx,
        )
        .await
        .unwrap();
    assert_eq!(tail.output, next);
}

#[tokio::test]
async fn page_lookahead_stops_before_consuming_a_giant_unreturned_line() {
    use tokio::io::AsyncSeekExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("giant.log");
    let prefix = format!("{}\n", "a".repeat(120));
    std::fs::write(&path, format!("{prefix}{}", "b".repeat(128 * 1024))).unwrap();
    let file = tokio::fs::File::open(&path).await.unwrap();
    let mut reader = tokio::io::BufReader::with_capacity(1024, file);
    let range = NormalizedReadRange {
        offset: 0,
        limit: 2,
        style: ReadRangeStyle::OffsetLimit,
    };
    let page = read_text_range(&mut reader, range, 256).await.unwrap();
    assert_eq!(page.lines_observed, 1);
    assert_eq!(page.next_line_byte, Some(prefix.len()));
    assert!(reader.stream_position().await.unwrap() <= 1024);
}

#[tokio::test]
async fn cancelled_multi_read_does_not_return_inline_failures_as_success() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = make_ctx(dir.path().to_path_buf());
    let signal = crate::alphacode_agent_runtime::InterruptSignal::new();
    signal.fire();
    ctx.graceful_shutdown_signal = Some(signal);
    let result = ReadTool::new()
        .execute(json!({"paths":["a.log", "b.log"]}), ctx)
        .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn directory_byte_budget_keeps_complete_names_and_contiguous_offsets() {
    let dir = tempfile::tempdir().unwrap();
    let mut expected = std::collections::BTreeSet::new();
    for i in 0..17 {
        let name = format!("entry-{i:02}-{}.txt", "x".repeat(55));
        std::fs::write(dir.path().join(&name), "").unwrap();
        expected.insert(name);
    }
    let mut offset = 0;
    let mut seen = std::collections::BTreeSet::new();
    loop {
        let range = NormalizedReadRange {
            offset,
            limit: 10,
            style: ReadRangeStyle::OffsetLimit,
        };
        let page = read_directory(dir.path(), "folder", range, 360)
            .await
            .unwrap();
        assert!(page.output.len() <= 360);
        let meta = page.metadata.unwrap();
        let count = meta["entries"].as_u64().unwrap() as usize;
        assert!((1..10).contains(&count));
        for name in page.output.lines().skip(1).take(count) {
            assert!(seen.insert(name.to_owned()));
        }
        offset += count;
        if meta["has_more"] == false {
            assert!(meta["next_offset"].is_null());
            break;
        }
        assert_eq!(meta["next_offset"], offset);
        assert!(
            page.output
                .contains(&format!("offset={offset} and limit=10"))
        );
    }
    assert_eq!(expected, seen);
}

#[test]
fn filename_suggestions_keep_the_best_three_candidates() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "notes1.txt",
        "notes2.txt",
        "notes3.txt",
        "notes4.txt",
        "notes.txt",
    ] {
        std::fs::write(dir.path().join(name), "").unwrap();
    }
    let suggestions = find_similar_files(&dir.path().join("NOTES.txt"));
    assert_eq!(suggestions.len(), 3);
    assert!(suggestions[0].ends_with("notes.txt"));
}

fn write_test_office_archive(path: &std::path::Path, entries: &[(&str, &str)]) {
    let file = std::fs::File::create(path).expect("create Office archive");
    let mut archive = zip::ZipWriter::new(file);
    for (name, contents) in entries {
        archive
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .expect("start Office archive entry");
        archive
            .write_all(contents.as_bytes())
            .expect("write Office archive entry");
    }
    archive.finish().expect("finish Office archive");
}

fn make_test_tar(name: &str, contents: &[u8]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(contents.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    builder.append_data(&mut header, name, contents).unwrap();
    builder.into_inner().unwrap()
}

#[test]
fn chat_archive_reader_handles_tar_targz_and_standalone_gzip() {
    let dir = tempfile::tempdir().unwrap();
    let tar_bytes = make_test_tar("notes.txt", b"text from TAR\n");
    let tar_path = dir.path().join("project.tar");
    std::fs::write(&tar_path, &tar_bytes).unwrap();
    assert!(
        handle_archive_file(&tar_path, "project.tar")
            .unwrap()
            .output
            .contains("text from TAR")
    );

    let tar_gz_path = dir.path().join("project.tar.gz");
    let mut tar_gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    tar_gz.write_all(&tar_bytes).unwrap();
    std::fs::write(&tar_gz_path, tar_gz.finish().unwrap()).unwrap();
    assert!(
        handle_archive_file(&tar_gz_path, "project.tar.gz")
            .unwrap()
            .output
            .contains("text from TAR")
    );

    let gzip_path = dir.path().join("notes.txt.gz");
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(b"text from GZIP\n").unwrap();
    std::fs::write(&gzip_path, gzip.finish().unwrap()).unwrap();
    assert!(
        handle_archive_file(&gzip_path, "notes.txt.gz")
            .unwrap()
            .output
            .contains("text from GZIP")
    );
}

#[test]
fn chat_archive_reader_extracts_text_entries_and_skips_binary_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("project.zip");
    let file = std::fs::File::create(&path).unwrap();
    let mut archive = zip::ZipWriter::new(file);
    archive
        .start_file("src/main.rs", zip::write::SimpleFileOptions::default())
        .unwrap();
    archive.write_all(b"fn main() {}\n").unwrap();
    archive
        .start_file("assets/data.bin", zip::write::SimpleFileOptions::default())
        .unwrap();
    archive.write_all(&[0, 255, 0, 1]).unwrap();
    archive.finish().unwrap();

    let output = handle_archive_file(&path, "project.zip").unwrap();
    assert!(output.output.contains("src/main.rs"));
    assert!(output.output.contains("fn main() {}"));
    assert!(!output.output.contains("assets/data.bin"));
}

#[test]
fn chat_archive_reader_rejects_expansion_over_its_text_budget() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.zip");
    let file = std::fs::File::create(&path).unwrap();
    let mut archive = zip::ZipWriter::new(file);
    archive
        .start_file("large.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    archive
        .write_all(&vec![b'x'; 16 * 1024 * 1024 + 1])
        .unwrap();
    archive.finish().unwrap();

    let error = match handle_archive_file(&path, "large.zip") {
        Ok(_) => panic!("oversized archive should be rejected"),
        Err(error) => error,
    };
    assert!(format!("{error:#}").contains("16 MiB expanded text limit"));
}

#[test]
fn chat_archive_reader_marks_a_shortened_text_preview() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.zip");
    let file = std::fs::File::create(&path).unwrap();
    let mut archive = zip::ZipWriter::new(file);
    archive
        .start_file("long.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    archive.write_all(&vec![b'x'; 64 * 1024]).unwrap();
    archive.finish().unwrap();

    let output = handle_archive_file(&path, "long.zip").unwrap();
    assert!(output.output.contains("Archive text preview capped"));
    assert!(output.output.contains("specific extracted file"));
}

#[test]
fn macro_enabled_word_documents_and_templates_use_the_ooxml_reader() {
    let dir = tempfile::tempdir().unwrap();
    let document_xml =
        r#"<document><body><p><r><t>Readable office content</t></r></p></body></document>"#;
    for name in ["draft.docm", "template.dotx"] {
        let path = dir.path().join(name);
        write_test_office_archive(&path, &[("word/document.xml", document_xml)]);
        let output = handle_office_file(&path, name).unwrap();
        assert!(output.output.contains("Readable office content"), "{name}");
    }
}

#[test]
fn spreadsheet_preview_caps_expanded_shared_strings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repeated.xlsx");
    let shared_value = "x".repeat(2_000);
    let mut rows = String::from("<worksheet><sheetData>");
    for row in 1..=1_000 {
        rows.push_str(&format!(
            "<row r=\"{row}\"><c r=\"A{row}\" t=\"s\"><v>0</v></c></row>"
        ));
    }
    rows.push_str("</sheetData></worksheet>");
    let shared = format!("<sst><si><t>{shared_value}</t></si></sst>");
    write_test_office_archive(
        &path,
        &[
            ("xl/sharedStrings.xml", &shared),
            ("xl/worksheets/sheet1.xml", &rows),
        ],
    );

    let output = handle_office_file(&path, "repeated.xlsx").unwrap();
    assert!(output.output.contains("Extracted text (preview capped"));
    assert!(output.output.len() < super::super::MAX_TOOL_OUTPUT_CHARS);
}
