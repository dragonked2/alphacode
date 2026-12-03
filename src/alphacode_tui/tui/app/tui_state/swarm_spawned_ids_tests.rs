use super::*;

#[test]
fn spawned_ids_scan_reads_only_swarm_tool_output() {
    let swarm_tool = crate::alphacode_message_types::ToolCall {
        name: "swarm".to_string(),
        ..Default::default()
    };
    let read_tool = crate::alphacode_message_types::ToolCall {
        name: "read".to_string(),
        ..Default::default()
    };
    let messages = vec![
        DisplayMessage::tool_with_title(
            "Spawned new agent: sess-abc\nSpawned new agent: sess-def  \nno marker",
            swarm_tool,
            "swarm",
        ),
        DisplayMessage::tool_with_title("Spawned new agent: ignored", read_tool, "read"),
        DisplayMessage::user("plain user text"),
    ];
    let ids = swarm_spawned_ids_from_transcript(&messages);
    assert!(ids.contains("sess-abc"), "got {ids:?}");
    assert!(ids.contains("sess-def"), "got {ids:?}");
    assert_eq!(ids.len(), 2, "non-swarm tool output leaked in: {ids:?}");
}

#[test]
fn spawned_ids_scan_is_empty_for_transcript_without_swarm_results() {
    let messages = vec![DisplayMessage::user("hello"), DisplayMessage::error("boom")];
    let ids = swarm_spawned_ids_from_transcript(&messages);
    assert!(ids.is_empty(), "got {ids:?}");
}
