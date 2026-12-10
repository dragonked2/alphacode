use super::{MAX_SSE_INCOMPLETE_BUFFER_BYTES, append_sse_chunk, ensure_sse_incomplete_within_cap};

#[test]
fn append_sse_chunk_accumulates_below_the_cap() {
    let mut buffer = String::new();
    append_sse_chunk(&mut buffer, "data: hello").expect("below the cap");
    append_sse_chunk(&mut buffer, "\n\ndata: world").expect("below the cap");
    assert_eq!(buffer, "data: hello\n\ndata: world");
}

#[test]
fn delimiter_free_chunks_past_the_cap_error_out() {
    // The W-01 attack/bug shape: chunks arrive but no event delimiter
    // ever does, so nothing is ever consumed from the buffer.
    let mut buffer = String::new();
    let chunk = "x".repeat(64 * 1024);
    let mut result = Ok(());
    for _ in 0..=(MAX_SSE_INCOMPLETE_BUFFER_BYTES / chunk.len()) {
        result = append_sse_chunk(&mut buffer, &chunk);
        if result.is_err() {
            break;
        }
    }
    let err = result.expect_err("feeding past the cap without a delimiter must fail");
    assert!(
        err.to_string().contains("incomplete-event"),
        "unexpected error: {err}"
    );
    assert!(buffer.len() <= MAX_SSE_INCOMPLETE_BUFFER_BYTES);
}

#[test]
fn rejected_sse_chunk_preserves_buffer() {
    let mut buffer = String::from("data: retained");
    let oversized = "x".repeat(MAX_SSE_INCOMPLETE_BUFFER_BYTES);
    assert!(append_sse_chunk(&mut buffer, &oversized).is_err());
    assert_eq!(buffer, "data: retained");
}

#[test]
fn ensure_sse_incomplete_within_cap_boundaries() {
    assert!(ensure_sse_incomplete_within_cap(0).is_ok());
    assert!(ensure_sse_incomplete_within_cap(MAX_SSE_INCOMPLETE_BUFFER_BYTES).is_ok());
    assert!(ensure_sse_incomplete_within_cap(MAX_SSE_INCOMPLETE_BUFFER_BYTES + 1).is_err());
}
