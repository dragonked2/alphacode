//! Delta encoding for GUI snapshots (`status` polls and the 10 Hz
//! `live_status` push). Instead of resending the whole snapshot every
//! tick, the bridge diffs against the last snapshot it sent on the same
//! stream and ships only the changed fields/messages.
//!
//! Protocol (version 1), mirrored by `ui/src/utils/snapshotDelta.ts`:
//!
//! * Negotiation: the frontend advertises `snapshot_delta_versions: [1]`
//!   on `subscribe`; the bridge answers `snapshot_delta_version` (the
//!   highest common version, or `null`). A client that never advertises
//!   gets plain full snapshots, byte-identical to the pre-delta wire.
//! * Full frame: the snapshot object plus
//!   `snapshot_delta: {v, kind: "full", seq}`. Sent on first connect,
//!   on version mismatch, when the client's reported base does not
//!   match the bridge's last-sent snapshot (gap), on explicit
//!   `snapshot_full: true`, and whenever a delta would not be smaller.
//! * Delta frame: `{action, owned_snapshot_seq,
//!   snapshot_delta: {v, kind: "delta", seq, base_seq}, patch}` where
//!   applying `patch` to the snapshot with `owned_snapshot_seq ==
//!   base_seq` reproduces the full snapshot exactly.
//! * Patch grammar (recursive):
//!   - `{"$set": value}` — replace wholesale (scalar/type change, new key)
//!   - `{"$append": "suffix"}` — string grew by appending (streamed text)
//!   - `{"$obj": {key: patch, ...}, "$unset": [key, ...]}` — object fields
//!   - `{"$arr": {"len": n, "items": {"<index>": patch, ...}}}` — array
//!     elements by index; `len` shrinks (removals) or grows (appends).
//!
//! `request_id` is injected by the bridge worker *after* encoding, so it
//! is never part of a stored base; the frontend strips it before storing
//! its base and reattaches the current one after reconstruction.

use serde_json::{Map, Value, json};

pub(super) const SNAPSHOT_DELTA_VERSION: u32 = 1;
/// Versions this bridge can speak, newest first.
const SUPPORTED_VERSIONS: &[u32] = &[SNAPSHOT_DELTA_VERSION];

/// Highest version both sides support, if any.
pub(super) fn negotiate_version(client_versions: &[u32]) -> Option<u32> {
    SUPPORTED_VERSIONS
        .iter()
        .copied()
        .find(|version| client_versions.contains(version))
}

/// Diff `new` against `old`. `None` means identical.
pub(super) fn diff_value(old: &Value, new: &Value) -> Option<Value> {
    if old == new {
        return None;
    }
    match (old, new) {
        (Value::String(old_text), Value::String(new_text))
            if !old_text.is_empty() && new_text.starts_with(old_text.as_str()) =>
        {
            Some(json!({ "$append": &new_text[old_text.len()..] }))
        }
        (Value::Object(old_map), Value::Object(new_map)) => {
            let mut fields = Map::new();
            for (key, new_value) in new_map {
                match old_map.get(key) {
                    Some(old_value) => {
                        if let Some(patch) = diff_value(old_value, new_value) {
                            fields.insert(key.clone(), patch);
                        }
                    }
                    None => {
                        fields.insert(key.clone(), json!({ "$set": new_value }));
                    }
                }
            }
            let unset: Vec<&String> = old_map
                .keys()
                .filter(|key| !new_map.contains_key(*key))
                .collect();
            let mut patch = Map::new();
            patch.insert("$obj".to_string(), Value::Object(fields));
            if !unset.is_empty() {
                patch.insert("$unset".to_string(), json!(unset));
            }
            Some(Value::Object(patch))
        }
        (Value::Array(old_items), Value::Array(new_items)) => {
            let mut items = Map::new();
            for (index, new_item) in new_items.iter().enumerate() {
                match old_items.get(index) {
                    Some(old_item) => {
                        if let Some(patch) = diff_value(old_item, new_item) {
                            items.insert(index.to_string(), patch);
                        }
                    }
                    None => {
                        items.insert(index.to_string(), json!({ "$set": new_item }));
                    }
                }
            }
            Some(json!({ "$arr": { "len": new_items.len(), "items": items } }))
        }
        _ => Some(json!({ "$set": new })),
    }
}

/// Apply a patch produced by [`diff_value`]. `None` on a malformed patch
/// or a patch that does not fit `base` (the caller must resync full).
/// The frontend is the production applier; this mirror exists so the
/// round-trip is proven on the producing side too.
#[cfg(test)]
pub(super) fn apply_patch(base: &Value, patch: &Value) -> Option<Value> {
    let patch_map = patch.as_object()?;
    if let Some(value) = patch_map.get("$set") {
        if patch_map.len() != 1 {
            return None;
        }
        return Some(value.clone());
    }
    if let Some(suffix) = patch_map.get("$append") {
        if patch_map.len() != 1 {
            return None;
        }
        let mut text = base.as_str()?.to_string();
        text.push_str(suffix.as_str()?);
        return Some(Value::String(text));
    }
    if let Some(fields) = patch_map.get("$obj") {
        let mut result = base.as_object()?.clone();
        if let Some(unset) = patch_map.get("$unset") {
            for key in unset.as_array()? {
                result.remove(key.as_str()?);
            }
        }
        for (key, field_patch) in fields.as_object()? {
            // A `$set` for a brand-new key has no base value; every other
            // patch kind requires the key to exist in the base.
            let field_base = result.get(key).cloned().unwrap_or(Value::Null);
            let applied = apply_patch(&field_base, field_patch)?;
            result.insert(key.clone(), applied);
        }
        return Some(Value::Object(result));
    }
    if let Some(array) = patch_map.get("$arr") {
        let len = usize::try_from(array.get("len")?.as_u64()?).ok()?;
        let mut result = base.as_array()?.clone();
        result.truncate(len);
        for (index, item_patch) in array.get("items")?.as_object()? {
            let index: usize = index.parse().ok()?;
            if index >= len {
                return None;
            }
            if index < result.len() {
                result[index] = apply_patch(&result[index].clone(), item_patch)?;
            } else if index == result.len() {
                result.push(apply_patch(&Value::Null, item_patch)?);
            } else {
                return None;
            }
        }
        if result.len() != len {
            return None;
        }
        return Some(Value::Array(result));
    }
    None
}

fn snapshot_seq(snapshot: &Value) -> Option<u64> {
    snapshot.get("owned_snapshot_seq")?.as_u64()
}

/// Per-connection encoder state. One bridge child serves one frontend
/// connection, so the bases below are exactly what that client was sent.
#[derive(Default)]
pub(super) struct SnapshotDeltaState {
    negotiated: Option<u32>,
    status_base: Option<(u64, Value)>,
    live_base: Option<(u64, Value)>,
}

impl SnapshotDeltaState {
    /// Record the client's advertised versions (on `subscribe`, i.e.
    /// first connect / reconnect). Always resets the bases: a fresh
    /// subscription means the client holds no usable base.
    pub(super) fn negotiate(&mut self, client_versions: &[u32]) -> Option<u32> {
        self.negotiated = negotiate_version(client_versions);
        self.status_base = None;
        self.live_base = None;
        self.negotiated
    }

    fn full_frame(&self, snapshot: Value, seq: u64) -> Value {
        let mut frame = snapshot;
        if let Some(object) = frame.as_object_mut() {
            object.insert(
                "snapshot_delta".to_string(),
                json!({ "v": SNAPSHOT_DELTA_VERSION, "kind": "full", "seq": seq }),
            );
        }
        frame
    }

    fn encode(
        &mut self,
        snapshot: Value,
        base: &mut Option<(u64, Value)>,
        client_base_seq: Option<u64>,
        force_full: bool,
    ) -> Value {
        let Some(seq) = snapshot_seq(&snapshot) else {
            return snapshot;
        };
        if self.negotiated != Some(SNAPSHOT_DELTA_VERSION) {
            // Legacy / version-mismatched client: plain full snapshot,
            // exactly the pre-delta wire shape.
            *base = None;
            return snapshot;
        }
        let delta = if force_full {
            None
        } else {
            match base.as_ref() {
                // Delta only against the exact base the client holds.
                // `client_base_seq` is `None` for the pushed live stream,
                // where the client reports a gap by requesting a full
                // status snapshot instead (which resets the live base).
                Some((base_seq, base_snapshot))
                    if client_base_seq.is_none_or(|reported| reported == *base_seq) =>
                {
                    diff_value(base_snapshot, &snapshot).map(|patch| (*base_seq, patch))
                }
                _ => None,
            }
        };
        let frame = match delta {
            Some((base_seq, patch)) => {
                let frame = json!({
                    "action": snapshot.get("action").cloned().unwrap_or(Value::Null),
                    "owned_snapshot_seq": seq,
                    "snapshot_delta": {
                        "v": SNAPSHOT_DELTA_VERSION,
                        "kind": "delta",
                        "seq": seq,
                        "base_seq": base_seq,
                    },
                    "patch": patch,
                });
                // A delta that is not smaller than the full frame (heavy
                // churn, tiny snapshot) is sent full instead.
                let delta_len = frame.to_string().len();
                let full = self.full_frame(snapshot.clone(), seq);
                if delta_len < full.to_string().len() {
                    frame
                } else {
                    full
                }
            }
            None => self.full_frame(snapshot.clone(), seq),
        };
        *base = Some((seq, snapshot));
        frame
    }

    /// Encode a `status` snapshot. `client_version`/`client_base_seq`
    /// are what the frontend reported on the poll; `force_full` is its
    /// explicit resync request.
    pub(super) fn encode_status(
        &mut self,
        snapshot: Value,
        client_version: Option<u32>,
        client_base_seq: Option<u64>,
        force_full: bool,
    ) -> Value {
        match client_version {
            Some(version) if version == SNAPSHOT_DELTA_VERSION => {
                if self.negotiated.is_none() {
                    // Status arrived before subscribe negotiated (or the
                    // client only advertises on polls): adopt it, but
                    // with no base the first frame is still full.
                    self.negotiated = Some(SNAPSHOT_DELTA_VERSION);
                }
            }
            Some(_) => {
                // Version mismatch: drop to plain full snapshots until
                // the client re-subscribes with a supported version.
                self.negotiated = None;
                self.status_base = None;
                self.live_base = None;
            }
            None => {}
        }
        if force_full {
            // Explicit resync also resets the pushed stream, so the next
            // live tick is a full frame the client can re-base on.
            self.live_base = None;
        }
        // Split the borrow: `encode` needs `&mut self` for the
        // negotiated flag and `&mut` the status base.
        let mut base = self.status_base.take();
        let frame = self.encode(snapshot, &mut base, client_base_seq, force_full);
        self.status_base = base;
        frame
    }

    /// Encode a pushed `live_status` snapshot (10 Hz coalesced upstream).
    pub(super) fn encode_live(&mut self, snapshot: Value) -> Value {
        let mut base = self.live_base.take();
        let frame = self.encode(snapshot, &mut base, None, false);
        self.live_base = base;
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live_snapshot(seq: u64) -> Value {
        json!({
            "action": "live_status",
            "owned_snapshot_seq": seq,
            "owned_busy": true,
            "owned_error": null,
            "live_replies": ["Checking the files."],
            "live_tools": [
                {"id": "t1", "name": "read", "output": "done", "status": "done"},
                {"id": "t2", "name": "shell", "output": "partial", "status": "running"},
            ],
            "queued_steers": ["also check tests"],
            "live_thinking": {"text": "hmm", "active": true},
        })
    }

    fn status_snapshot(seq: u64, busy: bool) -> Value {
        json!({
            "action": "status",
            "owned_snapshot_seq": seq,
            "owned_busy": busy,
            "sessions": [
                {"id": "__companion__", "title": "AlphaCode chat", "state": "working",
                 "detail": "Start a background chat here.", "saved": false},
                {"id": "s2", "title": "Other chat", "state": "ready",
                 "detail": "Idle", "saved": true},
            ],
            "reply": "Checking the files. Found the issue in the bridge module.",
            "live_replies": ["Checking the files."],
            "token_metrics": {"input_tokens": 1200, "output_tokens": 340,
                              "context_size": 1540, "context_max": 200000},
        })
    }

    fn assert_round_trip(old: &Value, new: &Value) {
        let patch = diff_value(old, new).expect("snapshots differ");
        let applied = apply_patch(old, &patch).expect("patch applies");
        assert_eq!(&applied, new, "apply(delta) must equal the full snapshot");
    }

    #[test]
    fn apply_delta_equals_full_for_representative_mutations() {
        let base = live_snapshot(1);

        // Message append (new reply segment + new tool).
        let mut appended = live_snapshot(2);
        appended["live_replies"] = json!(["Checking the files.", "All fixed."]);
        appended["live_tools"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id": "t3", "name": "edit", "output": "", "status": "running"}));
        assert_round_trip(&base, &appended);

        // Message edit: streamed text grows by appending to a segment,
        // and a running tool's output grows the same way.
        let mut edited = live_snapshot(2);
        edited["live_replies"] = json!(["Checking the files. Found it."]);
        edited["live_tools"][1]["output"] = json!("partial output, more");
        edited["live_thinking"]["text"] = json!("hmm, interesting");
        assert_round_trip(&base, &edited);
        let patch = diff_value(&base, &edited).unwrap();
        let patch_text = patch.to_string();
        assert!(
            patch_text.contains("$append"),
            "growth uses append: {patch_text}"
        );
        assert!(
            !patch_text.contains("Checking the files."),
            "unchanged prefix is not resent: {patch_text}"
        );

        // Field changes: busy flips, error appears, nested field removed.
        let mut fields = live_snapshot(2);
        fields["owned_busy"] = json!(false);
        fields["owned_error"] = json!("boom");
        fields["live_thinking"] = json!({"text": "hmm"});
        assert_round_trip(&base, &fields);

        // Removals: steer consumed, tool list shrinks, key disappears
        // entirely (live_reply is only present when segments are empty).
        let mut with_reply = live_snapshot(1);
        with_reply["live_reply"] = json!("Checking the files.");
        let mut removed = live_snapshot(2);
        removed["queued_steers"] = json!([]);
        removed["live_tools"] =
            json!([{"id": "t1", "name": "read", "output": "done", "status": "done"}]);
        assert_round_trip(&with_reply, &removed);

        // Type change and wholesale replacement.
        let mut typed = live_snapshot(2);
        typed["live_thinking"] = Value::Null;
        typed["queued_steers"] = json!("none");
        assert_round_trip(&base, &typed);

        // Identical snapshots diff to nothing.
        assert_eq!(diff_value(&base, &base.clone()), None);
    }

    #[test]
    fn negotiation_picks_highest_common_version() {
        assert_eq!(negotiate_version(&[1]), Some(1));
        assert_eq!(negotiate_version(&[2, 1]), Some(1));
        assert_eq!(negotiate_version(&[2]), None);
        assert_eq!(negotiate_version(&[]), None);
    }

    #[test]
    fn first_frame_full_then_delta_then_fallbacks() {
        let mut state = SnapshotDeltaState::default();

        // Legacy client (never negotiated): plain full, no envelope.
        let frame = state.encode_live(live_snapshot(1));
        assert!(frame.get("snapshot_delta").is_none());
        assert_eq!(frame["live_replies"][0], "Checking the files.");

        // First connect after negotiation: full frame with envelope.
        assert_eq!(state.negotiate(&[1]), Some(1));
        let frame = state.encode_live(live_snapshot(2));
        assert_eq!(frame["snapshot_delta"]["kind"], "full");
        assert_eq!(frame["snapshot_delta"]["v"], 1);

        // Next tick: delta against seq 2, reconstructs exactly.
        let mut next = live_snapshot(3);
        next["live_replies"] = json!(["Checking the files. Done."]);
        let frame = state.encode_live(next.clone());
        assert_eq!(frame["snapshot_delta"]["kind"], "delta");
        assert_eq!(frame["snapshot_delta"]["base_seq"], 2);
        let applied = apply_patch(&live_snapshot(2), &frame["patch"]).unwrap();
        assert_eq!(applied, next);

        // Explicit full request on status resets the live base too.
        let status = status_snapshot(4, true);
        let frame = state.encode_status(status, Some(1), None, true);
        assert_eq!(frame["snapshot_delta"]["kind"], "full");
        let frame = state.encode_live(live_snapshot(5));
        assert_eq!(
            frame["snapshot_delta"]["kind"], "full",
            "live re-bases after resync"
        );

        // Gap / base mismatch on status: client reports a base the
        // bridge did not send last, so the answer is full.
        let status = status_snapshot(6, false);
        let frame = state.encode_status(status.clone(), Some(1), Some(4), false);
        assert_eq!(frame["snapshot_delta"]["kind"], "delta");
        let status = status_snapshot(7, false);
        let frame = state.encode_status(status, Some(1), Some(999), false);
        assert_eq!(
            frame["snapshot_delta"]["kind"], "full",
            "base mismatch falls back"
        );

        // Version mismatch: plain full snapshots, no envelope.
        let status = status_snapshot(8, false);
        let frame = state.encode_status(status, Some(99), Some(7), false);
        assert!(frame.get("snapshot_delta").is_none());
        let frame = state.encode_live(live_snapshot(9));
        assert!(
            frame.get("snapshot_delta").is_none(),
            "live also falls back"
        );

        // Re-subscribe with an unsupported version only: legacy wire.
        assert_eq!(state.negotiate(&[99]), None);
        let frame = state.encode_live(live_snapshot(10));
        assert!(frame.get("snapshot_delta").is_none());
    }

    #[test]
    fn delta_not_smaller_than_full_falls_back() {
        let mut state = SnapshotDeltaState::default();
        state.negotiate(&[1]);
        let small = json!({"action": "live_status", "owned_snapshot_seq": 1, "owned_busy": true});
        let frame = state.encode_live(small);
        assert_eq!(frame["snapshot_delta"]["kind"], "full");
        // Every field changes: the patch is bigger than the snapshot.
        let churned =
            json!({"action": "live_status", "owned_snapshot_seq": 2, "owned_busy": false});
        let frame = state.encode_live(churned);
        assert_eq!(frame["snapshot_delta"]["kind"], "full");
    }

    #[test]
    fn malformed_patch_is_rejected() {
        let base = live_snapshot(1);
        assert_eq!(apply_patch(&base, &json!({"nope": 1})), None);
        assert_eq!(apply_patch(&base, &json!({"$append": "x"})), None);
        assert_eq!(
            apply_patch(&base, &json!({"$arr": {"len": 5, "items": {}}})),
            None,
            "array patch that cannot reach len is rejected"
        );
    }
}
