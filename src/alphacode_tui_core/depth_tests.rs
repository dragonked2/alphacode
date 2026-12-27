//! Depth tests for TUI-core input/render helpers: keybinding parsing,
//! formatting, and matching semantics, plus memory-graph topology
//! construction (ordering, deduplication, label truncation, scoring).
//!
//! The existing unit tests cover platform-specific encodings (kitty
//! sequences, macOS Option translation, scroll/prompt fallbacks); these
//! pin the general parser contract user configuration relies on.

use super::keybind::*;
use super::*;
use crossterm::event::{KeyCode, KeyModifiers};

fn parsed(raw: &str) -> KeyBinding {
    parse_keybinding(raw).unwrap_or_else(|| panic!("{raw:?} should parse"))
}

fn assert_binding(raw: &str, code: KeyCode, modifiers: KeyModifiers) {
    let binding = parsed(raw);
    assert_eq!(binding.code, code, "{raw:?}");
    assert_eq!(binding.modifiers, modifiers, "{raw:?}");
}

#[test]
fn modifier_aliases_all_map_to_the_same_modifiers() {
    for alias in ["ctrl", "control"] {
        assert_binding(
            &format!("{alias}+a"),
            KeyCode::Char('a'),
            KeyModifiers::CONTROL,
        );
    }
    for alias in ["alt", "option", "meta"] {
        assert_binding(&format!("{alias}+a"), KeyCode::Char('a'), KeyModifiers::ALT);
    }
    for alias in ["cmd", "command", "super", "win", "windows"] {
        assert_binding(
            &format!("{alias}+a"),
            KeyCode::Char('a'),
            KeyModifiers::SUPER,
        );
    }
    assert_binding("hyper+a", KeyCode::Char('a'), KeyModifiers::HYPER);
    assert_binding("shift+a", KeyCode::Char('a'), KeyModifiers::SHIFT);
    // Aliases combine freely and duplicate modifiers are harmless.
    assert_binding(
        "control+option+command+shift+ctrl+a",
        KeyCode::Char('a'),
        KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER | KeyModifiers::SHIFT,
    );
}

#[test]
fn named_keys_parse_to_their_key_codes() {
    let cases = [
        ("tab", KeyCode::Tab),
        ("enter", KeyCode::Enter),
        ("return", KeyCode::Enter),
        ("esc", KeyCode::Esc),
        ("escape", KeyCode::Esc),
        ("space", KeyCode::Char(' ')),
        ("left", KeyCode::Left),
        ("right", KeyCode::Right),
        ("up", KeyCode::Up),
        ("down", KeyCode::Down),
        ("pageup", KeyCode::PageUp),
        ("pagedown", KeyCode::PageDown),
        ("home", KeyCode::Home),
        ("end", KeyCode::End),
        ("insert", KeyCode::Insert),
        ("delete", KeyCode::Delete),
        ("backspace", KeyCode::Backspace),
    ];
    for (raw, code) in cases {
        assert_binding(raw, code, KeyModifiers::empty());
        assert_binding(&format!("ctrl+{raw}"), code, KeyModifiers::CONTROL);
    }
    // Backtab spellings imply Shift on Tab.
    assert_binding("backtab", KeyCode::Tab, KeyModifiers::SHIFT);
    assert_binding("shift-tab", KeyCode::Tab, KeyModifiers::SHIFT);
    assert_binding(
        "ctrl+backtab",
        KeyCode::Tab,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    );
}

#[test]
fn function_keys_have_a_bounded_range() {
    assert_binding("f1", KeyCode::F(1), KeyModifiers::empty());
    assert_binding("F12", KeyCode::F(12), KeyModifiers::empty());
    assert_binding("ctrl+f24", KeyCode::F(24), KeyModifiers::CONTROL);
    for invalid in ["f0", "f25", "f999", "fx", "f1x"] {
        assert!(parse_keybinding(invalid).is_none(), "{invalid:?}");
    }
    // A bare "f" is the letter key, not a broken function key.
    assert_binding("f", KeyCode::Char('f'), KeyModifiers::empty());
}

#[test]
fn invalid_bindings_are_rejected_not_guessed() {
    for invalid in [
        "",
        "   ",
        "ctrl+",
        "ctrl+shift",
        "+++",
        "ctrl+banana",
        "banana",
        "none",
        "off",
        "disabled",
        "NONE",
        "Off",
    ] {
        assert!(parse_keybinding(invalid).is_none(), "{invalid:?}");
    }
}

#[test]
fn parser_is_lenient_about_case_spacing_and_part_order() {
    assert_binding(
        "  Ctrl + SHIFT + E ",
        KeyCode::Char('e'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    );
    // Modifier after the key still applies.
    assert_binding("a+ctrl", KeyCode::Char('a'), KeyModifiers::CONTROL);
    // Empty segments between pluses are ignored.
    assert_binding("ctrl++a", KeyCode::Char('a'), KeyModifiers::CONTROL);
    // Digits and punctuation are ordinary single-char keys.
    assert_binding("ctrl+1", KeyCode::Char('1'), KeyModifiers::CONTROL);
    assert_binding("alt+;", KeyCode::Char(';'), KeyModifiers::ALT);
    assert_binding("[", KeyCode::Char('['), KeyModifiers::empty());
}

#[test]
fn multi_key_chords_are_rejected_not_truncated() {
    // `ctrl+a+b` cannot be represented as one binding; silently binding
    // Ctrl+B would steal that chord from the user's real configuration.
    for invalid in ["ctrl+a+b", "a+b", "ctrl+tab+enter", "alt+left+right"] {
        assert!(parse_keybinding(invalid).is_none(), "{invalid:?}");
    }
    // In a list, the invalid entry drops out and valid entries survive.
    let bindings = parse_keybinding_list("ctrl+a+b, ctrl+c");
    assert_eq!(bindings.len(), 1);
    assert!(bindings[0].matches(KeyCode::Char('c'), KeyModifiers::CONTROL));
}

#[test]
fn disabled_spellings_are_case_insensitive_but_exact() {
    for raw in ["none", "NONE", "off", "Off", "disabled", "DISABLED"] {
        assert!(is_disabled(raw), "{raw:?}");
    }
    for raw in ["", "nonexistent", "offf", "disable", "ctrl+none"] {
        assert!(!is_disabled(raw), "{raw:?}");
    }
    // Surrounding whitespace is trimmed by the parse entry points.
    assert!(parse_keybinding("  none  ").is_none());
    assert!(parse_keybinding_list("  off ").is_empty());
}

#[test]
fn matching_requires_exact_code_and_modifiers() {
    let binding = parsed("ctrl+a");
    assert!(binding.matches(KeyCode::Char('a'), KeyModifiers::CONTROL));
    // Extra or missing modifiers do not match.
    assert!(!binding.matches(
        KeyCode::Char('a'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    ));
    assert!(!binding.matches(KeyCode::Char('a'), KeyModifiers::empty()));
    assert!(!binding.matches(KeyCode::Char('b'), KeyModifiers::CONTROL));
    // Without Shift in the binding, an uppercase report does not match:
    // case folding only applies to explicitly shifted chords.
    assert!(!binding.matches(KeyCode::Char('A'), KeyModifiers::CONTROL));
}

#[test]
fn backtab_binding_matches_both_terminal_encodings() {
    let binding = parsed("shift+tab");
    assert!(binding.matches(KeyCode::BackTab, KeyModifiers::empty()));
    assert!(binding.matches(KeyCode::Tab, KeyModifiers::SHIFT));
    assert!(!binding.matches(KeyCode::Tab, KeyModifiers::empty()));
    // And a plain Tab binding does not swallow BackTab.
    let plain = parsed("tab");
    assert!(plain.matches(KeyCode::Tab, KeyModifiers::empty()));
    assert!(!plain.matches(KeyCode::BackTab, KeyModifiers::empty()));
}

#[test]
fn macos_option_translation_only_for_plain_alt_letter_bindings() {
    let binding = parsed("alt+a");
    // Option+A on a Mac layout reports 'å' with no modifiers.
    assert!(binding.matches_for_platform(KeyCode::Char('å'), KeyModifiers::empty(), true));
    assert!(!binding.matches_for_platform(KeyCode::Char('å'), KeyModifiers::empty(), false));
    // The translated form with modifiers still present does not match.
    assert!(!binding.matches_for_platform(KeyCode::Char('å'), KeyModifiers::ALT, true));
    // Alt+Shift bindings are not eligible for translation.
    let shifted = parsed("alt+shift+a");
    assert!(!shifted.matches_for_platform(KeyCode::Char('å'), KeyModifiers::empty(), true));
    // The direct encoding keeps working on macOS too.
    assert!(binding.matches_for_platform(KeyCode::Char('a'), KeyModifiers::ALT, true));
}

#[test]
fn macos_option_char_map_covers_letters_and_rejects_others() {
    for (reported, ascii) in [
        ('å', 'a'),
        ('∫', 'b'),
        ('ç', 'c'),
        ('ß', 's'),
        ('†', 't'),
        ('¥', 'y'),
    ] {
        assert_eq!(
            macos_option_char_to_ascii_key(KeyCode::Char(reported)),
            Some(ascii)
        );
    }
    for unmapped in ['a', 'ø', '1', ' '] {
        assert_eq!(
            macos_option_char_to_ascii_key(KeyCode::Char(unmapped)),
            None,
            "{unmapped:?}"
        );
    }
    assert_eq!(macos_option_char_to_ascii_key(KeyCode::Enter), None);
    assert_eq!(macos_option_char_to_ascii_key(KeyCode::F(1)), None);
}

#[test]
fn format_binding_orders_modifiers_and_names_keys() {
    // Platform-independent modifiers format in a fixed order regardless of
    // the order they were combined in.
    let binding = KeyBinding {
        code: KeyCode::Char('a'),
        modifiers: KeyModifiers::SHIFT
            | KeyModifiers::HYPER
            | KeyModifiers::META
            | KeyModifiers::CONTROL,
    };
    assert_eq!(format_binding(&binding), "Ctrl+Meta+Hyper+Shift+A");
    assert_eq!(format_binding(&parsed("ctrl+shift+e")), "Ctrl+Shift+E");
    assert_eq!(format_binding(&parsed("enter")), "Enter");
    assert_eq!(format_binding(&parsed("ctrl+space")), "Ctrl+Space");
    assert_eq!(format_binding(&parsed("shift+f5")), "Shift+F5");
    assert_eq!(format_binding(&parsed("pagedown")), "PageDown");
    assert_eq!(format_binding(&parsed("a")), "A");
    // Codes with no config spelling fall back to a generic label.
    let caps = KeyBinding {
        code: KeyCode::CapsLock,
        modifiers: KeyModifiers::empty(),
    };
    assert_eq!(format_binding(&caps), "Key");
    // Alt/Super labels are platform-specific but always precede the key.
    assert!(format_binding(&parsed("alt+n")).ends_with("+N"));
    assert!(format_binding(&parsed("cmd+n")).ends_with("+N"));
}

#[test]
fn formatted_bindings_parse_back_to_the_same_binding() {
    for raw in [
        "ctrl+shift+tab",
        "ctrl+enter",
        "shift+f5",
        "ctrl+space",
        "ctrl+pageup",
        "hyper+delete",
        "a",
        "ctrl+1",
    ] {
        let binding = parsed(raw);
        let reparsed = parsed(&format_binding(&binding));
        assert_eq!(reparsed.code, binding.code, "{raw:?}");
        assert_eq!(reparsed.modifiers, binding.modifiers, "{raw:?}");
    }
}

#[test]
fn parse_or_default_falls_back_with_its_label() {
    let fallback = parsed("ctrl+g");
    let (binding, label) = parse_or_default("ctrl+k", fallback.clone(), "Ctrl+G");
    assert_eq!(binding.code, KeyCode::Char('k'));
    assert_eq!(label, "Ctrl+K");

    for invalid in ["banana", "", "none"] {
        let (binding, label) = parse_or_default(invalid, fallback.clone(), "Ctrl+G");
        assert_eq!(binding.code, KeyCode::Char('g'), "{invalid:?}");
        assert_eq!(label, "Ctrl+G", "{invalid:?}");
    }
}

#[test]
fn binding_lists_skip_invalid_entries_and_fall_back_when_empty() {
    let list = parse_keybinding_list("ctrl+a, banana, alt+b,, shift+c");
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].code, KeyCode::Char('a'));
    assert_eq!(list[2].code, KeyCode::Char('c'));
    // A disabled spelling inside a list is skipped, not disabling the list.
    assert_eq!(parse_keybinding_list("none, ctrl+a").len(), 1);
    assert!(parse_keybinding_list("").is_empty());
    assert!(parse_keybinding_list("banana, also-bad").is_empty());

    let fallback = vec![parsed("ctrl+g")];
    let (bindings, label) =
        parse_bindings_or_default("ctrl+a, shift+b", fallback.clone(), "Ctrl+G");
    assert_eq!(bindings.len(), 2);
    assert_eq!(label, "Ctrl+A, Shift+B");
    let (bindings, label) = parse_bindings_or_default("off", fallback, "Ctrl+G");
    assert_eq!(bindings.len(), 1);
    assert_eq!(label, "Ctrl+G");
}

#[test]
fn parse_optional_distinguishes_disabled_from_invalid() {
    let fallback = parsed("ctrl+g");
    for disabled in ["", "  ", "none", "off", "disabled"] {
        let (binding, label) = parse_optional(disabled, fallback.clone(), "Ctrl+G");
        assert!(binding.is_none(), "{disabled:?}");
        assert!(label.is_none(), "{disabled:?}");
    }
    let (binding, label) = parse_optional("ctrl+k", fallback.clone(), "Ctrl+G");
    assert_eq!(binding.unwrap().code, KeyCode::Char('k'));
    assert_eq!(label.as_deref(), Some("Ctrl+K"));
    // Invalid input keeps the feature on its fallback instead of disabling.
    let (binding, label) = parse_optional("banana", fallback, "Ctrl+G");
    assert_eq!(binding.unwrap().code, KeyCode::Char('g'));
    assert_eq!(label.as_deref(), Some("Ctrl+G"));
}

#[test]
fn model_switch_keys_report_direction_and_respect_missing_prev() {
    let keys = ModelSwitchKeys {
        next: parsed("alt+]"),
        prev: Some(parsed("alt+[")),
    };
    assert_eq!(
        keys.direction_for(KeyCode::Char(']'), KeyModifiers::ALT),
        Some(1)
    );
    assert_eq!(
        keys.direction_for(KeyCode::Char('['), KeyModifiers::ALT),
        Some(-1)
    );
    assert_eq!(
        keys.direction_for(KeyCode::Char(']'), KeyModifiers::empty()),
        None
    );
    assert_eq!(
        keys.direction_for(KeyCode::Char('x'), KeyModifiers::ALT),
        None
    );

    let forward_only = ModelSwitchKeys {
        next: parsed("alt+]"),
        prev: None,
    };
    assert_eq!(
        forward_only.direction_for(KeyCode::Char('['), KeyModifiers::ALT),
        None
    );
}

#[test]
fn workspace_navigation_checks_directions_in_priority_order() {
    let shared = parsed("ctrl+h");
    let keys = WorkspaceNavigationKeys {
        left: vec![shared.clone()],
        down: vec![parsed("ctrl+j")],
        up: vec![parsed("ctrl+k")],
        right: vec![shared, parsed("ctrl+l")],
    };
    assert_eq!(
        keys.direction_for(KeyCode::Char('j'), KeyModifiers::CONTROL),
        Some(WorkspaceNavigationDirection::Down)
    );
    assert_eq!(
        keys.direction_for(KeyCode::Char('k'), KeyModifiers::CONTROL),
        Some(WorkspaceNavigationDirection::Up)
    );
    assert_eq!(
        keys.direction_for(KeyCode::Char('l'), KeyModifiers::CONTROL),
        Some(WorkspaceNavigationDirection::Right)
    );
    // The same binding in two directions resolves to the earlier check.
    assert_eq!(
        keys.direction_for(KeyCode::Char('h'), KeyModifiers::CONTROL),
        Some(WorkspaceNavigationDirection::Left)
    );
    assert_eq!(
        keys.direction_for(KeyCode::Char('x'), KeyModifiers::CONTROL),
        None
    );
    let empty = WorkspaceNavigationKeys {
        left: Vec::new(),
        down: Vec::new(),
        up: Vec::new(),
        right: Vec::new(),
    };
    assert_eq!(
        empty.direction_for(KeyCode::Char('h'), KeyModifiers::CONTROL),
        None
    );
}

#[test]
fn effort_and_centered_toggle_keys_match_their_bindings() {
    let effort = EffortSwitchKeys {
        increase: parsed("alt+right"),
        decrease: parsed("alt+left"),
    };
    assert_eq!(
        effort.direction_for(KeyCode::Right, KeyModifiers::ALT),
        Some(1)
    );
    assert_eq!(
        effort.direction_for(KeyCode::Left, KeyModifiers::ALT),
        Some(-1)
    );
    assert_eq!(
        effort.direction_for(KeyCode::Right, KeyModifiers::empty()),
        None
    );

    let enabled = CenteredToggleKeys {
        toggle: Some(parsed("ctrl+m")),
    };
    assert!(enabled.matches(KeyCode::Char('m'), KeyModifiers::CONTROL));
    assert!(!enabled.matches(KeyCode::Char('m'), KeyModifiers::empty()));
    let disabled = CenteredToggleKeys { toggle: None };
    assert!(!disabled.matches(KeyCode::Char('m'), KeyModifiers::CONTROL));
    assert!(!disabled.matches(KeyCode::Enter, KeyModifiers::empty()));
}

#[test]
fn scroll_keys_page_bookmark_and_precedence() {
    let keys = ScrollKeys {
        up: parsed("alt+k"),
        down: parsed("alt+j"),
        up_fallback: Some(parsed("ctrl+u")),
        down_fallback: None,
        page_up: parsed("pageup"),
        page_down: parsed("pagedown"),
        prompt_up: parsed("alt+["),
        prompt_down: parsed("alt+]"),
        bookmark: parsed("ctrl+g"),
    };
    assert_eq!(
        keys.scroll_amount(KeyCode::PageUp, KeyModifiers::empty()),
        Some(-10)
    );
    assert_eq!(
        keys.scroll_amount(KeyCode::PageDown, KeyModifiers::empty()),
        Some(10)
    );
    assert_eq!(
        keys.scroll_amount(KeyCode::Char('u'), KeyModifiers::CONTROL),
        Some(-LINE_SCROLL_AMOUNT)
    );
    assert!(keys.is_bookmark(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert!(!keys.is_bookmark(KeyCode::Char('g'), KeyModifiers::ALT));
    // Prompt chords are not line scrolls, and vice versa.
    assert_eq!(
        keys.scroll_amount(KeyCode::Char('['), KeyModifiers::ALT),
        None
    );
    assert_eq!(
        keys.prompt_jump(KeyCode::Char('k'), KeyModifiers::ALT),
        Some(-1),
        "built-in alt+k prompt fallback still applies"
    );

    // When up and down are bound to the same key, up wins (checked first).
    let conflicted = ScrollKeys {
        down: parsed("alt+k"),
        ..ScrollKeys {
            up: parsed("alt+k"),
            down: parsed("alt+j"),
            up_fallback: None,
            down_fallback: None,
            page_up: parsed("pageup"),
            page_down: parsed("pagedown"),
            prompt_up: parsed("alt+["),
            prompt_down: parsed("alt+]"),
            bookmark: parsed("ctrl+g"),
        }
    };
    assert_eq!(
        conflicted.scroll_amount(KeyCode::Char('k'), KeyModifiers::ALT),
        Some(-LINE_SCROLL_AMOUNT)
    );
}

#[test]
fn alt_chord_labels_end_with_the_key_on_every_platform() {
    assert!(alt_chord("N").ends_with("+N"));
    assert!(alt_chord_lower("n").ends_with("+n"));
    assert_eq!(
        alt_label(),
        alt_label_for_platform(cfg!(target_os = "macos"))
    );
    assert_eq!(LINE_SCROLL_AMOUNT, 3);
}

// ---- copy selection + graph topology ----

#[test]
fn copy_selection_values_compare_and_copy() {
    let start = CopySelectionPoint {
        pane: CopySelectionPane::Input,
        abs_line: 4,
        column: 2,
    };
    let range = CopySelectionRange {
        start,
        end: CopySelectionPoint {
            pane: CopySelectionPane::Input,
            abs_line: 6,
            column: 0,
        },
    };
    // Points are Copy: the original is still usable after building a range.
    assert_eq!(range.start, start);
    assert_ne!(range.start, range.end);
    let status = CopySelectionStatus {
        pane: CopySelectionPane::Chat,
        has_action: true,
        selected_chars: 12,
        selected_lines: 3,
        dragging: false,
    };
    assert_eq!(status.clone(), status);
    assert_eq!(status.pane.label(), "Chat");
}

fn node(degree: usize, is_memory: bool, is_active: bool, confidence: f32) -> GraphNode {
    GraphNode {
        id: "mem:x".to_string(),
        label: "x".to_string(),
        kind: "fact".to_string(),
        is_memory,
        is_active,
        confidence,
        degree,
    }
}

#[test]
fn graph_node_score_weights_degree_memory_activity_confidence() {
    assert_eq!(graph_node_score(&node(0, false, false, 0.0)), 0.0);
    assert_eq!(graph_node_score(&node(3, false, false, 0.0)), 3.0);
    assert_eq!(graph_node_score(&node(3, true, true, 0.5)), 7.0);
    // Each signal strictly increases the score.
    let base = graph_node_score(&node(1, false, false, 0.0));
    assert!(graph_node_score(&node(2, false, false, 0.0)) > base);
    assert!(graph_node_score(&node(1, true, false, 0.0)) > base);
    assert!(graph_node_score(&node(1, false, true, 0.0)) > base);
    assert!(graph_node_score(&node(1, false, false, 1.0)) > base);
}

#[test]
fn graph_topology_of_nothing_is_empty() {
    let (nodes, edges) = build_graph_topology(None, None);
    assert!(nodes.is_empty());
    assert!(edges.is_empty());
    let empty = crate::alphacode_memory_types::MemoryGraph::new();
    let (nodes, edges) = build_graph_topology(Some(&empty), Some(&empty));
    assert!(nodes.is_empty());
    assert!(edges.is_empty());
}

fn memory_with_id(id: &str, content: &str) -> crate::alphacode_memory_types::MemoryEntry {
    let mut entry = crate::alphacode_memory_types::MemoryEntry::new(
        crate::alphacode_memory_types::MemoryCategory::Fact,
        content,
    );
    entry.id = id.to_string();
    entry
}

#[test]
fn graph_topology_orders_nodes_deterministically_by_kind_then_id() {
    use crate::alphacode_memory_types::{ClusterEntry, MemoryGraph, TagEntry};

    let mut graph = MemoryGraph::new();
    // Insert in scrambled order; output order must not depend on hash order.
    graph.add_memory(memory_with_id("mem:c", "third"));
    graph.add_memory(memory_with_id("mem:a", "first"));
    graph.add_memory(memory_with_id("mem:b", "second"));
    graph
        .tags
        .insert("tag:zeta".to_string(), TagEntry::new("zeta"));
    graph
        .tags
        .insert("tag:alpha".to_string(), TagEntry::new("alpha"));
    let mut cluster = ClusterEntry::new("main");
    cluster.name = Some("Main cluster".to_string());
    graph.clusters.insert("cluster:main".to_string(), cluster);

    let (nodes, _) = build_graph_topology(Some(&graph), None);
    let ids: Vec<&str> = nodes.iter().map(|node| node.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "mem:a",
            "mem:b",
            "mem:c",
            "tag:alpha",
            "tag:zeta",
            "cluster:main"
        ]
    );
    let tag = nodes.iter().find(|node| node.id == "tag:alpha").unwrap();
    assert_eq!(tag.kind, "tag");
    assert_eq!(tag.label, "alpha");
    assert!(!tag.is_memory && tag.is_active);
    let cluster = nodes.iter().find(|node| node.id == "cluster:main").unwrap();
    assert_eq!(cluster.kind, "cluster");
    assert_eq!(cluster.label, "Main cluster");
    // Rebuilding yields the identical order (no per-frame jitter).
    let (again, _) = build_graph_topology(Some(&graph), None);
    assert_eq!(
        again.iter().map(|node| &node.id).collect::<Vec<_>>(),
        nodes.iter().map(|node| &node.id).collect::<Vec<_>>()
    );
}

#[test]
fn graph_topology_deduplicates_edges_and_ignores_self_and_unknown() {
    use crate::alphacode_memory_types::{Edge, EdgeKind, MemoryGraph};

    let mut graph = MemoryGraph::new();
    graph.add_memory(memory_with_id("mem:a", "alpha"));
    graph.add_memory(memory_with_id("mem:b", "beta"));
    let edges = graph.edges.entry("mem:a".to_string()).or_default();
    edges.push(Edge::new("mem:b", EdgeKind::RelatesTo { weight: 1.0 }));
    edges.push(Edge::new("mem:b", EdgeKind::RelatesTo { weight: 1.0 }));
    edges.push(Edge::new("mem:a", EdgeKind::RelatesTo { weight: 1.0 }));
    edges.push(Edge::new(
        "mem:missing",
        EdgeKind::RelatesTo { weight: 1.0 },
    ));
    // A different kind between the same pair is a distinct edge.
    edges.push(Edge::new("mem:b", EdgeKind::Contradicts));

    let (nodes, edges) = build_graph_topology(Some(&graph), None);
    assert_eq!(edges.len(), 2);
    let kinds: Vec<&str> = edges.iter().map(|edge| edge.kind.as_str()).collect();
    assert!(kinds.contains(&"relates_to"), "{kinds:?}");
    assert!(kinds.contains(&"contradicts"), "{kinds:?}");
    // Degree counts each deduplicated edge once on both endpoints.
    for node in &nodes {
        assert_eq!(node.degree, 2, "{}", node.id);
    }
    assert!(edges.iter().all(|edge| edge.source != edge.target));
}

#[test]
fn graph_topology_truncates_long_labels_at_word_boundaries() {
    use crate::alphacode_memory_types::MemoryGraph;

    let mut graph = MemoryGraph::new();
    graph.add_memory(memory_with_id(
        "mem:long",
        "alpha beta gamma delta epsilon zeta eta theta",
    ));
    graph.add_memory(memory_with_id("mem:word", &"x".repeat(60)));
    graph.add_memory(memory_with_id("mem:short", "short label"));

    let (nodes, _) = build_graph_topology(Some(&graph), None);
    let long = nodes.iter().find(|node| node.id == "mem:long").unwrap();
    assert!(long.label.ends_with("..."), "{:?}", long.label);
    assert!(long.label.chars().count() <= 30, "{:?}", long.label);
    // Truncation backs up to a word boundary instead of cutting mid-word.
    assert_eq!(long.label, "alpha beta gamma delta...");
    let word = nodes.iter().find(|node| node.id == "mem:word").unwrap();
    assert_eq!(word.label.chars().count(), 30);
    assert!(word.label.ends_with("..."));
    let short = nodes.iter().find(|node| node.id == "mem:short").unwrap();
    assert_eq!(short.label, "short label");
}

#[test]
fn graph_topology_carries_memory_activity_and_confidence() {
    use crate::alphacode_memory_types::MemoryGraph;

    let mut graph = MemoryGraph::new();
    let mut inactive = memory_with_id("mem:old", "superseded fact");
    inactive.active = false;
    inactive.confidence = 0.5;
    graph.add_memory(inactive);
    graph.add_memory(memory_with_id("mem:new", "current fact"));

    let (nodes, _) = build_graph_topology(Some(&graph), None);
    let old = nodes.iter().find(|node| node.id == "mem:old").unwrap();
    assert!(old.is_memory);
    assert!(!old.is_active);
    assert!((old.confidence - 0.5).abs() < 0.01, "{}", old.confidence);
    let new = nodes.iter().find(|node| node.id == "mem:new").unwrap();
    assert!(new.is_active);
    // The active, confident memory outranks the superseded one.
    assert!(graph_node_score(new) > graph_node_score(old));
}
