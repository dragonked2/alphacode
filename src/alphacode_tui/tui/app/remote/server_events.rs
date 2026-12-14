use super::*;
use crate::alphacode_tui::tool::selfdev::ReloadContext;
use crate::alphacode_tui::tui::TuiState;
use crate::alphacode_tui::tui::app as app_mod;
use crate::alphacode_tui::tui::app::remote::swarm_plan_core::RemoteSwarmPlanSnapshot;
use crate::alphacode_tui::tui::app::remote::swarm_status_core::swarm_status_transition_notice;

fn allow_runtime_identity_mismatch() -> bool {
    std::env::var_os("ALPHACODE_ALLOW_SERVER_VERSION_MISMATCH").is_some()
}

fn clear_remote_title_on_session_change(app: &mut App, session_id: &str) {
    let previous = app
        .remote_session_id
        .as_deref()
        .or(app.resume_session_id.as_deref())
        .unwrap_or(&app.session.id);
    if previous != session_id {
        app.session.custom_title = None;
        app.session.title = None;
    }
}

/// Title prefix of the client-only inline plan-graph card.
const PLAN_GRAPH_TITLE_PREFIX: &str = "Plan graph · ";

/// Whether the transcript can actually turn the plan graph into a diagram.
///
/// The markdown renderer only draws a mermaid block when a *native* terminal
/// image protocol is present (`should_render_mermaid_block`); on any other
/// terminal the block falls back to printing the raw Mermaid source. Creating
/// the card on `mermaid_rendering_enabled()` alone therefore dumped ~100 lines
/// of `flowchart LR …` into the transcript on unsupported terminals. Gate on
/// both signals so the card only exists when it renders as a diagram.
fn plan_graph_diagram_renderable() -> bool {
    crate::alphacode_tui::tui::markdown::mermaid_rendering_enabled()
        && crate::alphacode_tui::tui::mermaid::native_image_protocol_available()
}

#[cfg(test)]
mod plan_graph_capability_tests {
    use super::plan_graph_diagram_renderable;

    /// A transcript that cannot draw the diagram must not create the card,
    /// even when mermaid rendering is enabled in config. Without a native
    /// terminal image protocol the markdown renderer prints the raw Mermaid
    /// source, which is what produced the ~100-line `flowchart LR …` dump.
    #[test]
    fn plan_graph_card_is_suppressed_without_a_native_image_protocol() {
        let enabled = crate::alphacode_tui::tui::markdown::with_mermaid_rendering_override(
            Some(true),
            || {
                crate::alphacode_tui::tui::mermaid::with_image_protocol_override(
                    Some(false),
                    plan_graph_diagram_renderable,
                )
            },
        );
        assert!(
            !enabled,
            "no native image protocol must disable the inline plan graph card"
        );
    }

    /// With both signals present the card is created.
    #[test]
    fn plan_graph_card_is_created_with_a_native_image_protocol() {
        let enabled = crate::alphacode_tui::tui::markdown::with_mermaid_rendering_override(
            Some(true),
            || {
                crate::alphacode_tui::tui::mermaid::with_image_protocol_override(
                    Some(true),
                    plan_graph_diagram_renderable,
                )
            },
        );
        assert!(
            enabled,
            "diagram-capable terminal should get the plan graph card"
        );
    }
}

/// Upsert the inline plan-graph card for a `SwarmPlan` broadcast.
///
/// The transcript carries at most one diagram, which coalesces in place so a
/// swarm that ticks several times a second cannot flood the transcript. A
/// version bump rewrites the existing card; if unrelated messages (a DM, a
/// tool row) landed after it, the card is moved back to the bottom so the plan
/// stays the newest thing in view. An emptied plan drops the card, and when the
/// transcript cannot render a diagram (mermaid disabled, or no native terminal
/// image protocol) no card is ever created — the live plan is still shown by
/// the swarm strip and the dedicated swarm page either way.
///
/// Returns whether the transcript changed.
fn upsert_swarm_plan_graph_message(
    app: &mut App,
    version: u64,
    items: &[crate::plan::PlanItem],
) -> bool {
    let diagram = if plan_graph_diagram_renderable() {
        crate::plan::mermaid::swarm_plan_mermaid(items)
    } else {
        None
    };
    let existing = app.display_messages.iter().position(|message| {
        message
            .title
            .as_deref()
            .is_some_and(|title| title.starts_with(PLAN_GRAPH_TITLE_PREFIX))
    });

    let Some(diagram) = diagram else {
        return match existing {
            Some(index) => {
                app.display_messages.remove(index);
                app.bump_display_messages_version();
                true
            }
            None => false,
        };
    };

    let title = format!("{PLAN_GRAPH_TITLE_PREFIX}v{version}");
    let content = format!("```mermaid\n{diagram}\n```");
    match existing {
        Some(index) if index + 1 == app.display_messages.len() => {
            let message = &mut app.display_messages[index];
            if message.title.as_deref() == Some(title.as_str()) && message.content == content {
                return false;
            }
            message.title = Some(title);
            message.content = content;
        }
        Some(index) => {
            app.display_messages.remove(index);
            app.push_display_message(DisplayMessage::swarm(title, content));
            return true;
        }
        None => app.push_display_message(DisplayMessage::swarm(title, content)),
    }
    app.bump_display_messages_version();
    true
}

/// Parse a alphacode version string into an orderable `(major, minor, patch)`, but
/// only for *clean release* builds.
///
/// Dev/dirty builds share a base semver and cannot be ordered against each other
/// or against releases (issue #277/#291: a self-dev / branched daemon must never
/// be force-downgraded just because its version string differs). So we refuse to
/// classify anything carrying a `-dev` or `dirty` marker as an orderable version
/// and return `None`, leaving such daemons to the existing `server_has_update`
/// (mtime-directional) path.
fn parse_release_semver(version: &str) -> Option<(u32, u32, u32)> {
    let lower = version.trim().to_ascii_lowercase();
    if lower.contains("-dev") || lower.contains("dirty") {
        return None;
    }
    // Take the leading token, e.g. "v0.17.0 (d741696f)" -> "0.17.0".
    let token = lower
        .split([' ', '(', ')', ','])
        .next()
        .unwrap_or(&lower)
        .trim();
    let token = token.strip_prefix('v').unwrap_or(token);
    let mut parts = token.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// True when the connected server reports a clean release version strictly older
/// than this client's own clean release version.
///
/// This is the missing client-side staleness signal behind issue #295: a server
/// old enough to predate the self-reported staleness machinery reports
/// `server_has_update: None`, so it can never tell us it is stale and the client
/// happily attaches to it (then a `set_route`-shaped request explodes against the
/// ancient protocol). We detect that case independently here.
///
/// Gated on clean release semvers on BOTH sides, so dev/dirty/self-dev daemons
/// (which cannot be ordered) are never affected.
fn server_release_is_older_than_client(server_version: Option<&str>, client_version: &str) -> bool {
    let Some(server) = server_version.and_then(parse_release_semver) else {
        return false;
    };
    let Some(client) = parse_release_semver(client_version) else {
        return false;
    };
    server < client
}

/// Decide whether to defer applying remote session state because the server we
/// attached to is not running the binary we expect.
///
/// Precedence:
/// - The client independently measured the server's release version as strictly
///   older than its own clean release version -> defer. This wins even over the
///   server's own `server_has_update: Some(false)` self-report, because a stale
///   long-lived daemon legitimately reports "no newer binary to reload into"
///   (its `shared-server` channel still points at its own old build) while the
///   client can plainly see it is an older release. Trusting the server here is
///   exactly what left "current client, stale server" stuck (the daemon's reload
///   decision runs old code that can never drag itself forward). The newer
///   client is authoritative, so it defers and repairs the channel before
///   reloading.
/// - `Some(true)`: the server self-reported a newer binary on disk -> defer.
/// - `Some(false)`: the server is new enough to self-assess and found nothing
///   newer to reload into, AND the client could not prove it is older -> trust
///   it, do not fight it with a forced reload.
/// - `None`: the server is too old to self-report. Fall back to our own
///   client-side release-version comparison, which is the only signal that can
///   catch a pre-self-heal daemon.
fn should_defer_history_for_runtime_identity_with_allow(
    server_has_update: Option<bool>,
    client_detected_stale: bool,
    allow_mismatch: bool,
) -> bool {
    if allow_mismatch {
        return false;
    }
    // A client-proven-older server always wins: never let an old daemon's
    // (locally correct but globally wrong) "no update" self-report veto the
    // client's own release-order comparison.
    if client_detected_stale {
        return true;
    }
    match server_has_update {
        Some(true) => true,
        Some(false) => false,
        None => false,
    }
}

/// The client's own version string, used for release-staleness comparison.
///
/// Production always reads the compiled-in build metadata. A test-only env
/// override exists so the end-to-end `handle_server_event` path can be exercised
/// from a dev/dirty test binary (whose real version would otherwise be
/// unorderable and short-circuit the comparison).
fn client_release_version() -> String {
    if (cfg!(test) || cfg!(debug_assertions))
        && let Some(v) = std::env::var_os("ALPHACODE_TEST_CLIENT_VERSION_OVERRIDE")
    {
        return v.to_string_lossy().into_owned();
    }
    crate::alphacode_build_meta::version().to_string()
}

fn should_defer_history_for_runtime_identity(
    server_has_update: Option<bool>,
    server_version: Option<&str>,
) -> bool {
    let client_detected_stale =
        server_release_is_older_than_client(server_version, &client_release_version());
    should_defer_history_for_runtime_identity_with_allow(
        server_has_update,
        client_detected_stale,
        allow_runtime_identity_mismatch(),
    )
}

#[cfg(test)]
mod runtime_identity_tests {
    use super::{
        parse_release_semver, server_release_is_older_than_client,
        should_defer_history_for_runtime_identity_with_allow,
    };

    #[test]
    fn runtime_identity_gate_defers_stale_server_history_by_default() {
        assert!(should_defer_history_for_runtime_identity_with_allow(
            Some(true),
            false,
            false
        ));
        assert!(!should_defer_history_for_runtime_identity_with_allow(
            Some(false),
            false,
            false
        ));
        assert!(!should_defer_history_for_runtime_identity_with_allow(
            None, false, false
        ));
    }

    #[test]
    fn runtime_identity_gate_allows_explicit_mismatch_escape_hatch() {
        assert!(!should_defer_history_for_runtime_identity_with_allow(
            Some(true),
            false,
            true
        ));
        assert!(!should_defer_history_for_runtime_identity_with_allow(
            None, true, true
        ));
    }

    #[test]
    fn client_detected_older_server_always_defers() {
        // Ancient server (server_has_update: None) that the client independently
        // measured as older -> defer. This is the issue #295 macOS case where a
        // pre-self-heal daemon can never set server_has_update itself.
        assert!(should_defer_history_for_runtime_identity_with_allow(
            None, true, false
        ));
        // A server that self-reports "no newer binary" (Some(false)) but that the
        // client can PROVE is an older release -> still defer. The daemon's
        // self-report is locally correct (its own shared-server channel points at
        // its old build) but globally wrong; the newer client is authoritative.
        // This is the "current client, stale server" report: trusting Some(false)
        // here is exactly what left the server stuck on the old version forever.
        assert!(should_defer_history_for_runtime_identity_with_allow(
            Some(false),
            true,
            false
        ));
        // Same-release/newer server (client could not prove it is older) that
        // self-reports "no newer binary" -> trust it, do not force a reload loop.
        assert!(!should_defer_history_for_runtime_identity_with_allow(
            Some(false),
            false,
            false
        ));
    }

    #[test]
    fn parse_release_semver_refuses_unorderable_dev_builds() {
        assert_eq!(parse_release_semver("v0.17.0 (d741696f)"), Some((0, 17, 0)));
        assert_eq!(parse_release_semver("0.14.2"), Some((0, 14, 2)));
        // Dev/dirty builds share a base semver and must not be ordered.
        assert_eq!(parse_release_semver("v0.18.4-dev (102e9750, dirty)"), None);
        assert_eq!(parse_release_semver("v0.14.2-dev (38452185, dirty)"), None);
        assert_eq!(parse_release_semver("unknown"), None);
    }

    #[test]
    fn server_release_older_than_client_is_selfdev_safe() {
        // Clean release older than clean client -> stale.
        assert!(server_release_is_older_than_client(
            Some("v0.14.2 (38452185)"),
            "v0.17.0 (d741696f)"
        ));
        // Equal or newer -> not stale.
        assert!(!server_release_is_older_than_client(
            Some("v0.17.0"),
            "v0.17.0"
        ));
        assert!(!server_release_is_older_than_client(
            Some("v0.18.0"),
            "v0.17.0"
        ));
        // Either side dev/dirty/unparseable -> never claim staleness (protects
        // self-dev and branched daemons from a forced downgrade).
        assert!(!server_release_is_older_than_client(
            Some("v0.14.2-dev (abc, dirty)"),
            "v0.17.0"
        ));
        assert!(!server_release_is_older_than_client(
            Some("v0.14.2"),
            "v0.17.0-dev (abc, dirty)"
        ));
        assert!(!server_release_is_older_than_client(None, "v0.17.0"));
    }
}

/// Fingerprint of the last fully-applied History payload for one client
/// instance, so byte-identical bootstrap redeliveries can be dropped without
/// rebuilding the display transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AppliedHistoryFingerprint {
    session_id: String,
    fingerprint: u64,
}

/// Last fully-applied History payload fingerprint, keyed by
/// `App::remote_client_instance_id`.
///
/// This is deliberately NOT stored on `RemoteConnection`: a reconnect builds a
/// fresh connection (resetting `has_loaded_history`), and that reconnect
/// re-bootstrap is exactly the duplicate full-payload delivery this state must
/// survive to dedup. Keeping it module-local also keeps the dedup concern
/// entirely inside the History handler. Entries are tiny (session id + u64);
/// the map is bounded because many short-lived `App`s only exist in tests.
static LAST_APPLIED_HISTORY: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, AppliedHistoryFingerprint>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn last_applied_history_fingerprint(instance_id: &str) -> Option<AppliedHistoryFingerprint> {
    LAST_APPLIED_HISTORY
        .lock()
        .ok()
        .and_then(|map| map.get(instance_id).cloned())
}

fn record_applied_history_fingerprint(instance_id: &str, session_id: &str, fingerprint: u64) {
    if let Ok(mut map) = LAST_APPLIED_HISTORY.lock() {
        // Bound growth from short-lived test/replay Apps; one entry per live
        // client is the steady state, so clearing is harmless (worst case one
        // extra full re-apply per client).
        if !map.contains_key(instance_id) && map.len() >= 64 {
            map.clear();
        }
        map.insert(
            instance_id.to_string(),
            AppliedHistoryFingerprint {
                session_id: session_id.to_string(),
                fingerprint,
            },
        );
    }
}

/// Hash a JSON value structurally without serializing it to a string, so large
/// tool inputs contribute to the fingerprint in one allocation-free pass.
fn hash_json_value(value: &serde_json::Value, hasher: &mut impl std::hash::Hasher) {
    use std::hash::Hash;
    match value {
        serde_json::Value::Null => 0u8.hash(hasher),
        serde_json::Value::Bool(b) => {
            1u8.hash(hasher);
            b.hash(hasher);
        }
        serde_json::Value::Number(n) => {
            2u8.hash(hasher);
            n.to_string().hash(hasher);
        }
        serde_json::Value::String(s) => {
            3u8.hash(hasher);
            s.hash(hasher);
        }
        serde_json::Value::Array(items) => {
            4u8.hash(hasher);
            items.len().hash(hasher);
            for item in items {
                hash_json_value(item, hasher);
            }
        }
        serde_json::Value::Object(map) => {
            5u8.hash(hasher);
            map.len().hash(hasher);
            for (key, item) in map {
                key.hash(hasher);
                hash_json_value(item, hasher);
            }
        }
    }
}

/// Cheap structural fingerprint of a full History payload.
///
/// Reconnects, session-switch storms, and the history-recovery watchdog can
/// redeliver the same multi-megabyte bootstrap payload within seconds.
/// Re-applying it rebuilds the whole display transcript (~3-4x the wire size
/// in transient arenas) for zero visible change. One pass over message bytes,
/// no allocations proportional to payload size.
fn history_payload_fingerprint(messages: &[crate::protocol::HistoryMessage]) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    messages.len().hash(&mut hasher);
    for message in messages {
        message.role.hash(&mut hasher);
        message.content.hash(&mut hasher);
        match &message.tool_calls {
            Some(calls) => {
                calls.len().hash(&mut hasher);
                for call in calls {
                    call.hash(&mut hasher);
                }
            }
            None => usize::MAX.hash(&mut hasher),
        }
        match &message.tool_data {
            Some(tool) => {
                1u8.hash(&mut hasher);
                tool.id.hash(&mut hasher);
                tool.name.hash(&mut hasher);
                tool.intent.hash(&mut hasher);
                tool.thought_signature.hash(&mut hasher);
                hash_json_value(&tool.input, &mut hasher);
            }
            None => 0u8.hash(&mut hasher),
        }
    }
    hasher.finish()
}

/// Pure skip decision for a full History payload: skip only when the session
/// did not change, the display still has content to preserve, and the payload
/// fingerprints identical to the one most recently applied for this session.
/// Session switches and rewinds always re-apply (a rewind's truncated payload
/// fingerprints differently, and a session switch flips `session_changed`).
fn should_skip_identical_history_payload(
    session_changed: bool,
    display_is_empty: bool,
    last_applied: Option<&AppliedHistoryFingerprint>,
    session_id: &str,
    fingerprint: u64,
) -> bool {
    !session_changed
        && !display_is_empty
        && last_applied
            .is_some_and(|entry| entry.session_id == session_id && entry.fingerprint == fingerprint)
}

/// True when the incoming rendered-image set is (cheaply) identical to the
/// already-retained set: same count and, per image, same data length plus
/// equal cheap metadata. Image data is compared by length only so duplicate
/// multi-megabyte base64 payloads are never traversed byte-by-byte.
fn history_images_match_retained(
    incoming: &[crate::session::RenderedImage],
    retained: &[crate::session::RenderedImage],
) -> bool {
    incoming.len() == retained.len()
        && incoming.iter().zip(retained.iter()).all(|(a, b)| {
            a.data.len() == b.data.len()
                && a.media_type == b.media_type
                && a.label == b.label
                && a.source == b.source
                && a.anchor == b.anchor
        })
}

#[cfg(test)]
mod history_dedup_tests {
    use super::{
        AppliedHistoryFingerprint, history_images_match_retained, history_payload_fingerprint,
        should_skip_identical_history_payload,
    };
    use crate::alphacode_tui::protocol::HistoryMessage;
    use crate::alphacode_tui::session::{RenderedImage, RenderedImageSource};

    fn message(role: &str, content: &str) -> HistoryMessage {
        HistoryMessage {
            role: role.to_string(),
            content: content.to_string(),
            tool_calls: None,
            tool_data: None,
        }
    }

    fn image(data: &str) -> RenderedImage {
        RenderedImage {
            media_type: "image/png".to_string(),
            data: data.to_string(),
            label: None,
            source: RenderedImageSource::UserInput,
            anchor: None,
        }
    }

    #[test]
    fn identical_payloads_fingerprint_equal() {
        let a = vec![message("user", "hi"), message("assistant", "hello")];
        let b = vec![message("user", "hi"), message("assistant", "hello")];
        assert_eq!(
            history_payload_fingerprint(&a),
            history_payload_fingerprint(&b)
        );
    }

    #[test]
    fn fingerprint_changes_on_content_role_count_and_tool_data() {
        let base = vec![message("user", "hi"), message("assistant", "hello")];
        let fp = history_payload_fingerprint(&base);

        let content = vec![message("user", "hi"), message("assistant", "hello!")];
        assert_ne!(fp, history_payload_fingerprint(&content));

        let role = vec![message("user", "hi"), message("system", "hello")];
        assert_ne!(fp, history_payload_fingerprint(&role));

        let count = vec![message("user", "hi")];
        assert_ne!(fp, history_payload_fingerprint(&count));

        let mut tool = base.clone();
        tool[1].tool_data = Some(super::ToolCall {
            id: "t1".to_string(),
            name: "bash".to_string(),
            input: serde_json::json!({"command": "ls"}),
            intent: None,
            thought_signature: None,
        });
        assert_ne!(fp, history_payload_fingerprint(&tool));

        // Same tool call with different input must differ too.
        let mut tool_other = tool.clone();
        tool_other[1].tool_data.as_mut().unwrap().input = serde_json::json!({"command": "pwd"});
        assert_ne!(
            history_payload_fingerprint(&tool),
            history_payload_fingerprint(&tool_other)
        );
    }

    #[test]
    fn skip_decision_requires_same_session_same_fingerprint_and_intact_display() {
        let entry = AppliedHistoryFingerprint {
            session_id: "ses_a".to_string(),
            fingerprint: 42,
        };

        // Exact match with intact display and unchanged session -> skip.
        assert!(should_skip_identical_history_payload(
            false,
            false,
            Some(&entry),
            "ses_a",
            42
        ));
        // Session switch must always re-apply.
        assert!(!should_skip_identical_history_payload(
            true,
            false,
            Some(&entry),
            "ses_a",
            42
        ));
        // A cleared display must be repopulated even for an identical payload.
        assert!(!should_skip_identical_history_payload(
            false,
            true,
            Some(&entry),
            "ses_a",
            42
        ));
        // Different session id -> re-apply.
        assert!(!should_skip_identical_history_payload(
            false,
            false,
            Some(&entry),
            "ses_b",
            42
        ));
        // Different payload (e.g. rewind truncation) -> re-apply.
        assert!(!should_skip_identical_history_payload(
            false,
            false,
            Some(&entry),
            "ses_a",
            43
        ));
        // Nothing applied yet -> re-apply.
        assert!(!should_skip_identical_history_payload(
            false, false, None, "ses_a", 42
        ));
    }

    #[test]
    fn images_match_retained_compares_count_and_lengths() {
        let retained = vec![image("aaaa"), image("bbbbbb")];
        let same = vec![image("aaaa"), image("bbbbbb")];
        assert!(history_images_match_retained(&same, &retained));
        // Length-only comparison: equal lengths count as identical.
        let same_len = vec![image("cccc"), image("dddddd")];
        assert!(history_images_match_retained(&same_len, &retained));

        assert!(!history_images_match_retained(&[], &retained));
        let fewer = vec![image("aaaa")];
        assert!(!history_images_match_retained(&fewer, &retained));
        let diff_len = vec![image("aaaa"), image("bbbbb")];
        assert!(!history_images_match_retained(&diff_len, &retained));
        let mut diff_meta = vec![image("aaaa"), image("bbbbbb")];
        diff_meta[0].media_type = "image/jpeg".to_string();
        assert!(!history_images_match_retained(&diff_meta, &retained));
        assert!(history_images_match_retained(&[], &[]));
    }
}

pub(in crate::alphacode_tui::tui::app) fn handle_server_event(
    app: &mut App,
    event: ServerEvent,
    remote: &mut impl RemoteEventState,
) -> bool {
    let eager_stream_redraw = !crate::perf::tui_policy().enable_decorative_animations;
    if app.is_processing {
        app.last_stream_activity = Some(Instant::now());
    }

    let had_remote_resume_activity = app.remote_resume_activity.is_some();

    // A turn can start in this session without this client sending a message:
    // swarm wake delivery, background-task wakes, scheduled tasks, resume-all,
    // or another window attached to the same session. When live turn-stream
    // events arrive while this client thinks the session is idle, adopt the
    // turn so the status line/spinner reflect the in-progress work and the
    // terminal Done/Error event can settle it like a resumed remote turn.
    let externally_started_turn_event = app.current_message_id.is_none()
        && !app.is_processing
        && matches!(
            &event,
            ServerEvent::TextDelta { .. }
                | ServerEvent::TextReplace { .. }
                | ServerEvent::ReasoningDelta { .. }
                | ServerEvent::ReasoningDone { .. }
                | ServerEvent::ToolStart { .. }
                | ServerEvent::ToolInput { .. }
                | ServerEvent::ToolExec { .. }
                | ServerEvent::ToolDone { .. }
                | ServerEvent::BatchProgress { .. }
                | ServerEvent::ConnectionPhase { .. }
                | ServerEvent::StatusDetail { .. }
        );
    if externally_started_turn_event {
        crate::logging::info(
            "Adopting externally started turn: stream event received while idle with no current_message_id",
        );
        app.is_processing = true;
        if app.processing_started.is_none() {
            app.processing_started = Some(Instant::now());
        }
        app.last_stream_activity = Some(Instant::now());
    }

    if matches!(
        &event,
        ServerEvent::TextDelta { .. }
            | ServerEvent::TextReplace { .. }
            | ServerEvent::ReasoningDelta { .. }
            | ServerEvent::ReasoningDone { .. }
            | ServerEvent::ToolStart { .. }
            | ServerEvent::ToolInput { .. }
            | ServerEvent::ToolExec { .. }
            | ServerEvent::ToolDone { .. }
            | ServerEvent::SidePaneImages { .. }
            | ServerEvent::GeneratedImage { .. }
            | ServerEvent::BatchProgress { .. }
            | ServerEvent::TokenUsage { .. }
            | ServerEvent::KvCacheRequest { .. }
            | ServerEvent::ConnectionType { .. }
            | ServerEvent::ConnectionPhase { .. }
            | ServerEvent::StatusDetail { .. }
            | ServerEvent::MessageEnd { .. }
            | ServerEvent::RetryRollback { .. }
            | ServerEvent::UpstreamProvider { .. }
            | ServerEvent::Interrupted
            | ServerEvent::Done { .. }
            | ServerEvent::Error { .. }
    ) {
        app.remote_resume_activity = None;
    }

    match event {
        event @ (ServerEvent::TextDelta { .. }
        | ServerEvent::TextReplace { .. }
        | ServerEvent::ReasoningDelta { .. }
        | ServerEvent::ReasoningDone { .. }
        | ServerEvent::TokenUsage { .. }
        | ServerEvent::KvCacheRequest { .. }
        | ServerEvent::ConnectionType { .. }
        | ServerEvent::ConnectionPhase { .. }
        | ServerEvent::StatusDetail { .. }
        | ServerEvent::MessageEnd { .. }
        | ServerEvent::RetryRollback { .. }
        | ServerEvent::UpstreamProvider { .. }) => stream::apply(
            app,
            event,
            remote,
            eager_stream_redraw,
            had_remote_resume_activity,
        ),
        event @ (ServerEvent::ToolStart { .. }
        | ServerEvent::ToolInput { .. }
        | ServerEvent::ToolExec { .. }
        | ServerEvent::ToolDone { .. }
        | ServerEvent::GeneratedImage { .. }
        | ServerEvent::BatchProgress { .. }
        | ServerEvent::SidePaneImages { .. }
        | ServerEvent::SidePanelState { .. }
        | ServerEvent::TodosUpdated { .. }
        | ServerEvent::SwarmStatus { .. }
        | ServerEvent::SwarmPlan { .. }
        | ServerEvent::SwarmPlanProposal { .. }
        | ServerEvent::McpStatus { .. }
        | ServerEvent::MemoryInjected { .. }
        | ServerEvent::MemoryActivity { .. }
        | ServerEvent::Notification { .. }
        | ServerEvent::StdinRequest { .. }) => tools_and_swarm::apply(
            app,
            event,
            remote,
            eager_stream_redraw,
            had_remote_resume_activity,
        ),
        event @ (ServerEvent::Ack { .. }
        | ServerEvent::Interrupted
        | ServerEvent::ProviderGuardrail { .. }
        | ServerEvent::Done { .. }
        | ServerEvent::Error { .. }
        | ServerEvent::SessionCloseRequested { .. }) => turn_lifecycle::apply(
            app,
            event,
            remote,
            eager_stream_redraw,
            had_remote_resume_activity,
        ),
        event @ (ServerEvent::SessionId { .. }
        | ServerEvent::SessionTranscript { .. }
        | ServerEvent::SessionRenamed { .. }
        | ServerEvent::ExternalUserPrompt { .. }
        | ServerEvent::SessionBookmark { .. }
        | ServerEvent::History { .. }
        | ServerEvent::CompactedHistory { .. }) => history::apply(
            app,
            event,
            remote,
            eager_stream_redraw,
            had_remote_resume_activity,
        ),
        event @ (ServerEvent::Pong { .. }
        | ServerEvent::Reloading { .. }
        | ServerEvent::ReloadProgress { .. }
        | ServerEvent::ModelChanged { .. }
        | ServerEvent::AvailableModelsUpdated { .. }
        | ServerEvent::ReasoningEffortChanged { .. }
        | ServerEvent::ServiceTierChanged { .. }
        | ServerEvent::TransportChanged { .. }
        | ServerEvent::CompactionModeChanged { .. }
        | ServerEvent::SoftInterruptInjected { .. }
        | ServerEvent::Transcript { .. }
        | ServerEvent::InputShellResult { .. }
        | ServerEvent::Compaction { .. }
        | ServerEvent::SplitResponse { .. }
        | ServerEvent::CompactResult { .. }
        | ServerEvent::ResumeAllResult { .. }) => runtime_settings::apply(
            app,
            event,
            remote,
            eager_stream_redraw,
            had_remote_resume_activity,
        ),
        _ => false,
    }
}

fn runtime_activity_status_notice(message: &str) -> String {
    message
        .lines()
        .find_map(|line| {
            let line = line.trim();
            (!line.is_empty()).then_some(line)
        })
        .unwrap_or("Alphacode activity")
        .trim_matches('*')
        .trim()
        .trim_end_matches('.')
        .to_string()
}

#[path = "server_events/stream.rs"]
mod stream;

#[path = "server_events/tools_and_swarm.rs"]
mod tools_and_swarm;

#[path = "server_events/turn_lifecycle.rs"]
mod turn_lifecycle;

#[path = "server_events/history.rs"]
mod history;

#[path = "server_events/runtime_settings.rs"]
mod runtime_settings;
