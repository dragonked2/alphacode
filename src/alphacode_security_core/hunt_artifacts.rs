//! Structured hunt artifacts: the matrix/inventory state a hunt builds
//! up as it goes, kept as data instead of prose so it survives context
//! compaction and session resume.
//!
//! The hunt methodology skills teach a set of working artifacts — a
//! recon inventory with a scope verdict per entity, a permission
//! matrix, a request-replay matrix, an auth-channel table, a
//! session-death matrix, and a log of banked "informative"
//! observations that might chain later. Held only in chat context,
//! every one of them evaporates on compaction, and the resumed hunt
//! re-derives (or worse, re-guesses) state it already paid for. This
//! module is those artifacts as serde structs with deterministic
//! (`BTreeMap`-backed) serialization, markdown rendering for reports,
//! and JSON persistence via [`HuntArtifacts::save_to`] /
//! [`HuntArtifacts::load_from`].
//!
//! Two honesty rules are baked into the types rather than left to
//! discipline:
//!
//! * **Recon scope-verdict hard-block.** An entity may be actively
//!   probed only when its scope verdict is affirmatively
//!   [`ScopeVerdict::InScope`]. `Unknown`, `OutOfScope`, and
//!   not-in-the-inventory all block (see
//!   [`ReconInventory::active_probing_allowed`]). Recon routinely
//!   surfaces third-party hosts, sibling products, and stale DNS;
//!   "we found it, so it is probably in scope" is how hunts probe
//!   assets they were never authorized to touch. The default verdict
//!   is therefore `Unknown`, and unknown means *no*.
//! * **Untested is a state, not an absence.** Matrix cells default to
//!   [`CellOutcome::Untested`] and untested cells are enumerable, so a
//!   report can name what was never tried instead of letting silence
//!   read as coverage.
//!
//! Timestamps (`first_seen`, `last_seen`, `banked_at`) are
//! caller-supplied strings (ISO-8601 recommended), matching
//! `scope::ScopeObservation`'s convention; this module never reads a
//! clock, which keeps it deterministic and testable.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// File name for the persisted [`ReconInventory`].
pub const RECON_INVENTORY_FILE: &str = "recon-inventory.json";
/// File name for the persisted [`PermissionMatrix`].
pub const PERMISSION_MATRIX_FILE: &str = "permission-matrix.json";
/// File name for the persisted [`ReplayMatrix`].
pub const REPLAY_MATRIX_FILE: &str = "replay-matrix.json";
/// File name for the persisted [`ChannelTable`].
pub const CHANNEL_TABLE_FILE: &str = "channel-table.json";
/// File name for the persisted [`SessionDeathMatrix`].
pub const SESSION_DEATH_FILE: &str = "session-death.json";
/// File name for the persisted [`InformativesLog`].
pub const INFORMATIVES_FILE: &str = "informatives.json";

/// Whether a recon entity is inside the authorized scope.
///
/// The default is [`ScopeVerdict::Unknown`], and unknown is a hard
/// block on active probing — see the module docs. A verdict must be
/// *earned* from the program scope, never inferred from discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeVerdict {
    /// Affirmatively inside the authorized scope. The only verdict
    /// that permits active probing.
    InScope,
    /// Affirmatively outside the authorized scope. Never probe.
    OutOfScope,
    /// Not yet adjudicated against the program scope. Blocks active
    /// probing exactly like `OutOfScope` until resolved.
    #[default]
    Unknown,
}

impl ScopeVerdict {
    /// Stable snake-case label, as serialized and as rendered.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InScope => "in_scope",
            Self::OutOfScope => "out_of_scope",
            Self::Unknown => "unknown",
        }
    }
}

/// How much the hunt trusts a recon entity's existence/attribution.
/// Deliberately coarse: recon confidence is a triage signal, not a
/// measurement, and a float would pretend otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconConfidence {
    /// Single weak signal (e.g. one passive-DNS hit).
    #[default]
    Low,
    /// Corroborated by a second source or a live response.
    Medium,
    /// Directly observed and attributable to the target.
    High,
}

impl ReconConfidence {
    /// Stable snake-case label, as serialized and as rendered.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// One thing recon turned up: a host, URL, parameter, technology,
/// identity surface, … Identity within an inventory is
/// (`value`, `kind`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconEntity {
    /// The entity itself, e.g. `api.example.com` or `/v2/export`.
    pub value: String,
    /// Entity kind, e.g. `host`, `url`, `parameter`, `technology`.
    /// Free-form so new recon sources need no schema change.
    pub kind: String,
    /// Where it was seen, e.g. `subfinder`, `wayback`, `js-mine`.
    #[serde(default)]
    pub source: String,
    /// Caller-supplied timestamp of first observation.
    #[serde(default)]
    pub first_seen: String,
    /// Caller-supplied timestamp of most recent observation.
    #[serde(default)]
    pub last_seen: String,
    /// Trust in the entity's existence/attribution.
    #[serde(default)]
    pub confidence: ReconConfidence,
    /// Scope adjudication. Defaults to `Unknown`, which hard-blocks
    /// active probing.
    #[serde(default)]
    pub scope: ScopeVerdict,
    /// Why this entity matters, in one line — the signal that made
    /// it worth recording (e.g. `returns 401 JSON, versioned API`).
    #[serde(default)]
    pub signal: String,
}

impl ReconEntity {
    /// A newly seen entity with `Unknown` scope: recorded, but not
    /// probeable until adjudicated.
    pub fn new(value: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            kind: kind.into(),
            source: String::new(),
            first_seen: String::new(),
            last_seen: String::new(),
            confidence: ReconConfidence::default(),
            scope: ScopeVerdict::Unknown,
            signal: String::new(),
        }
    }
}

/// Every entity recon has surfaced, with its scope verdict. This is
/// the artifact that answers "what exists, and what may we touch?"
/// after a compaction or resume.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconInventory {
    /// Entities in first-seen (insertion) order.
    #[serde(default)]
    pub entities: Vec<ReconEntity>,
}

impl ReconInventory {
    /// An empty inventory.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert `entity`, or refresh the existing (`value`, `kind`)
    /// entry. Returns `true` when a new entity was inserted.
    ///
    /// On refresh, the incoming record is the latest observation and
    /// wins: `last_seen` and `scope` are overwritten (a verdict can
    /// move in either direction as scope is adjudicated — including
    /// back to `Unknown`, which re-blocks probing), `source` and
    /// `signal` are overwritten when non-empty, and `confidence`
    /// only ever rises. `first_seen` is preserved from the original
    /// sighting.
    pub fn upsert(&mut self, entity: ReconEntity) -> bool {
        if let Some(existing) = self
            .entities
            .iter_mut()
            .find(|e| e.value == entity.value && e.kind == entity.kind)
        {
            if !entity.last_seen.is_empty() {
                existing.last_seen = entity.last_seen;
            }
            existing.scope = entity.scope;
            if !entity.source.is_empty() {
                existing.source = entity.source;
            }
            if !entity.signal.is_empty() {
                existing.signal = entity.signal;
            }
            existing.confidence = existing.confidence.max(entity.confidence);
            false
        } else {
            self.entities.push(entity);
            true
        }
    }

    /// The entity with exactly this (`value`, `kind`), if recorded.
    pub fn get(&self, value: &str, kind: &str) -> Option<&ReconEntity> {
        self.entities
            .iter()
            .find(|e| e.value == value && e.kind == kind)
    }

    /// Entities present in `self` but absent from `other` (by
    /// `value` + `kind`) — i.e. what a fresh recon pass turned up
    /// that the previous inventory did not know:
    /// `newer.diff_against(&older)`.
    pub fn diff_against<'a>(&'a self, other: &Self) -> Vec<&'a ReconEntity> {
        self.entities
            .iter()
            .filter(|e| other.get(&e.value, &e.kind).is_none())
            .collect()
    }

    /// **Hard block:** may `value` be actively probed?
    ///
    /// Only an affirmative [`ScopeVerdict::InScope`] verdict allows
    /// probing. `Unknown`, `OutOfScope`, and values absent from the
    /// inventory all return `false`. If the same value is recorded
    /// under several kinds, *every* record must be `InScope` — one
    /// unadjudicated or excluded record blocks the value, because
    /// probing cannot tell the records apart.
    ///
    /// Why so strict: recon output is a superset of the authorized
    /// scope, routinely containing third-party infrastructure,
    /// sibling products, and other tenants. Treating discovery as
    /// implicit authorization is the classic way a hunt ends up
    /// probing assets outside its mandate. The verdict has to be
    /// made explicitly, against the program scope, before any
    /// active traffic is sent.
    pub fn active_probing_allowed(&self, value: &str) -> bool {
        let mut seen = false;
        for entity in self.entities.iter().filter(|e| e.value == value) {
            seen = true;
            if entity.scope != ScopeVerdict::InScope {
                return false;
            }
        }
        seen
    }

    /// Render the inventory as a markdown table for reports.
    pub fn render_markdown(&self) -> String {
        let mut out = String::from("## Recon inventory\n\n");
        if self.entities.is_empty() {
            out.push_str("_No entities recorded._\n");
            return out;
        }
        out.push_str("| Value | Kind | Scope | Confidence | Source | Last seen | Signal |\n");
        out.push_str("|---|---|---|---|---|---|---|\n");
        for e in &self.entities {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} |\n",
                escape_md(&e.value),
                escape_md(&e.kind),
                e.scope.as_str(),
                e.confidence.as_str(),
                escape_md(&e.source),
                escape_md(&e.last_seen),
                escape_md(&e.signal),
            ));
        }
        out
    }
}

/// Outcome of one matrix cell: a permission probe, a replay attempt,
/// etc. `Untested` is the default and is a first-class, enumerable
/// state — silence must never read as coverage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellOutcome {
    /// The action/replay succeeded for this identity.
    Allowed,
    /// The action/replay was refused (the control held).
    Denied,
    /// Not yet attempted.
    #[default]
    Untested,
    /// Attempted, but the result was inconclusive (transport error,
    /// 5xx, harness failure). Distinct from `Denied`: an error is
    /// not evidence the control held.
    Error,
}

impl CellOutcome {
    /// Stable snake-case label, as serialized and as rendered.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Denied => "denied",
            Self::Untested => "untested",
            Self::Error => "error",
        }
    }
}

/// Roles × actions authorization matrix. Every cell starts
/// `Untested`; [`PermissionMatrix::untested_cells`] is the hunt's
/// remaining authorization homework, by name.
///
/// Cells serialize as a `BTreeMap` keyed `"role|action"` (tuple keys
/// do not serialize to JSON objects); the map keeps the persisted
/// form deterministic across saves.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionMatrix {
    /// Role/identity names, in matrix row order.
    #[serde(default)]
    pub roles: Vec<String>,
    /// Action names, in matrix column order.
    #[serde(default)]
    pub actions: Vec<String>,
    /// Recorded outcomes keyed `"role|action"`. Absent = untested.
    #[serde(default)]
    pub cells: BTreeMap<String, CellOutcome>,
}

impl PermissionMatrix {
    /// A matrix over `roles` × `actions`, all cells untested.
    /// Duplicate names are dropped, first occurrence wins.
    pub fn new(roles: Vec<String>, actions: Vec<String>) -> Self {
        Self {
            roles: dedup_preserving_order(roles),
            actions: dedup_preserving_order(actions),
            cells: BTreeMap::new(),
        }
    }

    fn cell_key(role: &str, action: &str) -> String {
        format!("{role}|{action}")
    }

    /// Record the outcome of `role` attempting `action`. A role or
    /// action not yet in the matrix is added (appended), so a result
    /// is never silently dropped because the matrix was drawn up
    /// before the role/action was discovered.
    pub fn record(&mut self, role: &str, action: &str, outcome: CellOutcome) {
        if !self.roles.iter().any(|r| r == role) {
            self.roles.push(role.to_string());
        }
        if !self.actions.iter().any(|a| a == action) {
            self.actions.push(action.to_string());
        }
        self.cells.insert(Self::cell_key(role, action), outcome);
    }

    /// The recorded outcome for (`role`, `action`), or
    /// [`CellOutcome::Untested`] if none was recorded.
    pub fn get(&self, role: &str, action: &str) -> CellOutcome {
        self.cells
            .get(&Self::cell_key(role, action))
            .copied()
            .unwrap_or_default()
    }

    /// Every (role, action) cell with no recorded outcome yet, in
    /// row-major order.
    pub fn untested_cells(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for role in &self.roles {
            for action in &self.actions {
                if self.get(role, action) == CellOutcome::Untested {
                    out.push((role.clone(), action.clone()));
                }
            }
        }
        out
    }

    /// Render the matrix as a markdown table (roles as rows, actions
    /// as columns).
    pub fn render_markdown(&self) -> String {
        let mut out = String::from("## Permission matrix\n\n");
        if self.roles.is_empty() || self.actions.is_empty() {
            out.push_str("_No roles/actions defined._\n");
            return out;
        }
        out.push_str("| Role |");
        for action in &self.actions {
            out.push_str(&format!(" {} |", escape_md(action)));
        }
        out.push('\n');
        out.push_str("|---|");
        for _ in &self.actions {
            out.push_str("---|");
        }
        out.push('\n');
        for role in &self.roles {
            out.push_str(&format!("| {} |", escape_md(role)));
            for action in &self.actions {
                out.push_str(&format!(" {} |", self.get(role, action).as_str()));
            }
            out.push('\n');
        }
        out
    }
}

/// One captured request replayed under a different identity (or none).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayEntry {
    /// Human label for the captured request, e.g. `GET /api/users/42`.
    pub request_label: String,
    /// Identity the request was captured as, e.g. `admin`.
    pub captured_as: String,
    /// Identity it was replayed as, e.g. `member` or `anonymous`.
    pub replayed_as: String,
    /// What happened on replay.
    #[serde(default)]
    pub outcome: CellOutcome,
    /// Free-form note (status code, response shape, …).
    #[serde(default)]
    pub note: String,
}

/// Captured-request × replay-identity matrix: the evidence grid for
/// broken-access-control claims. An `Allowed` cell where the
/// replaying identity should have been refused is the finding; the
/// `Denied` cells around it are what make it credible.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayMatrix {
    /// Replay attempts, in recording order.
    #[serde(default)]
    pub entries: Vec<ReplayEntry>,
}

impl ReplayMatrix {
    /// An empty matrix.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a replay attempt. Re-recording the same
    /// (request, captured-as, replayed-as) triple updates the
    /// existing entry's outcome and note instead of duplicating it.
    pub fn record(&mut self, entry: ReplayEntry) {
        if let Some(existing) = self.entries.iter_mut().find(|e| {
            e.request_label == entry.request_label
                && e.captured_as == entry.captured_as
                && e.replayed_as == entry.replayed_as
        }) {
            existing.outcome = entry.outcome;
            existing.note = entry.note;
        } else {
            self.entries.push(entry);
        }
    }

    /// Entries planned but not yet replayed.
    pub fn untested(&self) -> Vec<&ReplayEntry> {
        self.entries
            .iter()
            .filter(|e| e.outcome == CellOutcome::Untested)
            .collect()
    }

    /// Entries where the replay was refused (the control held).
    pub fn denied(&self) -> Vec<&ReplayEntry> {
        self.entries
            .iter()
            .filter(|e| e.outcome == CellOutcome::Denied)
            .collect()
    }

    /// Render the matrix as a markdown table.
    pub fn render_markdown(&self) -> String {
        let mut out = String::from("## Replay matrix\n\n");
        if self.entries.is_empty() {
            out.push_str("_No replays recorded._\n");
            return out;
        }
        out.push_str("| Request | Captured as | Replayed as | Outcome | Note |\n");
        out.push_str("|---|---|---|---|---|\n");
        for e in &self.entries {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                escape_md(&e.request_label),
                escape_md(&e.captured_as),
                escape_md(&e.replayed_as),
                e.outcome.as_str(),
                escape_md(&e.note),
            ));
        }
        out
    }
}

/// Auth controls on one login channel (web, mobile API, legacy SSO,
/// password-reset flow, …). `None` means *not yet determined* —
/// deliberately distinct from `Some(false)` (*determined absent*),
/// because the weakest-channel comparison is only honest over known
/// values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelEntry {
    /// Channel name, e.g. `web`, `mobile-api`, `legacy-sso`.
    pub channel: String,
    /// Account lockout / throttling present, if determined.
    #[serde(default)]
    pub lockout: Option<bool>,
    /// MFA enforced on this channel, if determined.
    #[serde(default)]
    pub mfa: Option<bool>,
    /// Password policy summary, e.g. `min 12, breached-list check`.
    #[serde(default)]
    pub password_policy: String,
    /// Free-form note.
    #[serde(default)]
    pub note: String,
}

/// Login channels side by side. Attackers use the weakest channel
/// that reaches the same account, so a control present on web but
/// absent on the mobile API is absent, full stop.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelTable {
    /// One row per channel, in recording order.
    #[serde(default)]
    pub entries: Vec<ChannelEntry>,
}

impl ChannelTable {
    /// An empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a channel's controls, replacing any existing row for
    /// the same channel name.
    pub fn record(&mut self, entry: ChannelEntry) {
        if let Some(existing) = self.entries.iter_mut().find(|e| e.channel == entry.channel) {
            *existing = entry;
        } else {
            self.entries.push(entry);
        }
    }

    /// The channel with the weakest *known* controls, when that is
    /// determinable simply and unambiguously: a channel counts a
    /// "gap" for each control (MFA, lockout) it is known to lack
    /// (`Some(false)`) while at least one other channel is known to
    /// have it (`Some(true)`). Returns the unique channel with the
    /// most gaps; `None` when no channel has a gap, when the lead
    /// is tied, or when controls are merely unknown — an unknown is
    /// a question to answer, not evidence of weakness.
    pub fn weakest_channel_hint(&self) -> Option<&str> {
        let any_mfa = self.entries.iter().any(|e| e.mfa == Some(true));
        let any_lockout = self.entries.iter().any(|e| e.lockout == Some(true));
        let mut best: Option<(&str, usize)> = None;
        let mut tied = false;
        for entry in &self.entries {
            let mut gaps = 0;
            if any_mfa && entry.mfa == Some(false) {
                gaps += 1;
            }
            if any_lockout && entry.lockout == Some(false) {
                gaps += 1;
            }
            if gaps == 0 {
                continue;
            }
            match best {
                None => {
                    best = Some((&entry.channel, gaps));
                    tied = false;
                }
                Some((_, best_gaps)) if gaps > best_gaps => {
                    best = Some((&entry.channel, gaps));
                    tied = false;
                }
                Some((_, best_gaps)) if gaps == best_gaps => tied = true,
                _ => {}
            }
        }
        if tied {
            None
        } else {
            best.map(|(channel, _)| channel)
        }
    }

    /// Render the table as markdown.
    pub fn render_markdown(&self) -> String {
        let mut out = String::from("## Auth channels\n\n");
        if self.entries.is_empty() {
            out.push_str("_No channels recorded._\n");
            return out;
        }
        out.push_str("| Channel | Lockout | MFA | Password policy | Note |\n");
        out.push_str("|---|---|---|---|---|\n");
        for e in &self.entries {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                escape_md(&e.channel),
                yes_no_unknown(e.lockout),
                yes_no_unknown(e.mfa),
                escape_md(&e.password_policy),
                escape_md(&e.note),
            ));
        }
        if let Some(weakest) = self.weakest_channel_hint() {
            out.push_str(&format!(
                "\nWeakest known channel: **{}**\n",
                escape_md(weakest)
            ));
        }
        out
    }
}

/// Whether a session-invalidation control held when tested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionDeathState {
    /// Not yet tested.
    #[default]
    Untested,
    /// The session died as it should (replay refused).
    Holds,
    /// The session survived when it should have died — a finding
    /// candidate.
    Fails,
}

impl SessionDeathState {
    /// Stable snake-case label, as serialized and as rendered.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Untested => "untested",
            Self::Holds => "holds",
            Self::Fails => "fails",
        }
    }
}

/// The canonical session-death checks every auth hunt owes an answer
/// for, in matrix order.
pub const SESSION_DEATH_CHECKS: [&str; 5] = [
    "logout-replay",
    "timeout-replay",
    "fixation",
    "concurrent-session",
    "password-change-invalidation",
];

/// One session-death check and its state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDeathRow {
    /// Check name; one of [`SESSION_DEATH_CHECKS`] or a hunt-specific
    /// addition (e.g. `remember-me-invalidation`).
    pub check: String,
    /// Whether the control held.
    #[serde(default)]
    pub state: SessionDeathState,
    /// Free-form note (how it was tested, observed lifetime, …).
    #[serde(default)]
    pub note: String,
}

/// Does the session actually die? One row per invalidation trigger.
/// A fresh matrix carries the five canonical checks, all `Untested`,
/// so an untouched matrix renders as five named gaps rather than as
/// an empty table that reads like "nothing to see".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDeathMatrix {
    /// Check rows, canonical checks first.
    #[serde(default)]
    pub rows: Vec<SessionDeathRow>,
}

impl Default for SessionDeathMatrix {
    fn default() -> Self {
        Self {
            rows: SESSION_DEATH_CHECKS
                .iter()
                .map(|check| SessionDeathRow {
                    check: (*check).to_string(),
                    state: SessionDeathState::Untested,
                    note: String::new(),
                })
                .collect(),
        }
    }
}

impl SessionDeathMatrix {
    /// A matrix with the five canonical checks, all untested.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the state of `check`, with an optional note. A check
    /// not yet in the matrix is appended, so hunt-specific checks
    /// (remember-me, role-change invalidation, …) sit alongside the
    /// canonical five.
    pub fn record(&mut self, check: &str, state: SessionDeathState, note: impl Into<String>) {
        if let Some(row) = self.rows.iter_mut().find(|r| r.check == check) {
            row.state = state;
            row.note = note.into();
        } else {
            self.rows.push(SessionDeathRow {
                check: check.to_string(),
                state,
                note: note.into(),
            });
        }
    }

    /// Add any canonical checks missing from `rows` (e.g. after
    /// loading a file written before a check was added to
    /// [`SESSION_DEATH_CHECKS`]), preserving recorded states.
    pub fn ensure_canonical_checks(&mut self) {
        for check in SESSION_DEATH_CHECKS {
            if !self.rows.iter().any(|r| r.check == check) {
                self.rows.push(SessionDeathRow {
                    check: check.to_string(),
                    state: SessionDeathState::Untested,
                    note: String::new(),
                });
            }
        }
    }

    /// Checks not yet tested, in matrix order.
    pub fn untested(&self) -> Vec<&str> {
        self.rows
            .iter()
            .filter(|r| r.state == SessionDeathState::Untested)
            .map(|r| r.check.as_str())
            .collect()
    }

    /// Render the matrix as a markdown table.
    pub fn render_markdown(&self) -> String {
        let mut out = String::from("## Session-death matrix\n\n");
        out.push_str("| Check | State | Note |\n");
        out.push_str("|---|---|---|\n");
        for row in &self.rows {
            out.push_str(&format!(
                "| {} | {} | {} |\n",
                escape_md(&row.check),
                row.state.as_str(),
                escape_md(&row.note),
            ));
        }
        out
    }
}

/// One banked "informative": an observation that is not a finding on
/// its own but might become one link in a chain. Banking it as data
/// (instead of a chat aside) is what lets a later phase — or a
/// resumed session — actually chain it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InformativeEntry {
    /// What was observed, e.g. `error page reflects tenant slug`.
    pub observation: String,
    /// Surface it was observed on, e.g. `web`, `api.example.com`.
    #[serde(default)]
    pub surface: String,
    /// What it could chain with / enable, in one line.
    #[serde(default)]
    pub chain_potential: String,
    /// Caller-supplied timestamp when it was banked.
    #[serde(default)]
    pub banked_at: String,
}

/// The hunt's banked informatives, in banking order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InformativesLog {
    /// Banked observations.
    #[serde(default)]
    pub entries: Vec<InformativeEntry>,
}

impl InformativesLog {
    /// An empty log.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bank an observation. Appends unconditionally — the same
    /// observation on a new surface, or re-observed later, is new
    /// chain material, not a duplicate to suppress.
    pub fn add(&mut self, entry: InformativeEntry) {
        self.entries.push(entry);
    }

    /// Render the log as a markdown table.
    pub fn render_markdown(&self) -> String {
        let mut out = String::from("## Informatives\n\n");
        if self.entries.is_empty() {
            out.push_str("_No informatives banked yet._\n");
            return out;
        }
        out.push_str("| Observation | Surface | Chain potential | Banked at |\n");
        out.push_str("|---|---|---|---|\n");
        for e in &self.entries {
            out.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                escape_md(&e.observation),
                escape_md(&e.surface),
                escape_md(&e.chain_potential),
                escape_md(&e.banked_at),
            ));
        }
        out
    }
}

/// All hunt artifacts together: the structured state that is saved
/// before compaction / at phase boundaries and reloaded on resume.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HuntArtifacts {
    /// Recon entities with scope verdicts.
    pub recon_inventory: ReconInventory,
    /// Roles × actions authorization matrix.
    pub permission_matrix: PermissionMatrix,
    /// Captured-request replay matrix.
    pub replay_matrix: ReplayMatrix,
    /// Login-channel control comparison.
    pub channel_table: ChannelTable,
    /// Session-invalidation checks.
    pub session_death: SessionDeathMatrix,
    /// Banked informative observations.
    pub informatives: InformativesLog,
}

impl HuntArtifacts {
    /// Empty artifacts (session-death matrix pre-seeded with the
    /// canonical checks, all untested).
    pub fn new() -> Self {
        Self::default()
    }

    /// Persist every artifact as its own JSON file in `dir`
    /// (created if needed): [`RECON_INVENTORY_FILE`],
    /// [`PERMISSION_MATRIX_FILE`], [`REPLAY_MATRIX_FILE`],
    /// [`CHANNEL_TABLE_FILE`], [`SESSION_DEATH_FILE`],
    /// [`INFORMATIVES_FILE`]. Each file is written to a temporary
    /// sibling and renamed over the target, so a crash mid-save
    /// leaves either the old or the new file, never a torn one.
    /// All payloads are serialized before any file is touched.
    pub fn save_to(&self, dir: &Path) -> std::io::Result<()> {
        let payloads: [(&str, String); 6] = [
            (RECON_INVENTORY_FILE, to_json(&self.recon_inventory)?),
            (PERMISSION_MATRIX_FILE, to_json(&self.permission_matrix)?),
            (REPLAY_MATRIX_FILE, to_json(&self.replay_matrix)?),
            (CHANNEL_TABLE_FILE, to_json(&self.channel_table)?),
            (SESSION_DEATH_FILE, to_json(&self.session_death)?),
            (INFORMATIVES_FILE, to_json(&self.informatives)?),
        ];
        std::fs::create_dir_all(dir)?;
        for (name, payload) in &payloads {
            write_atomic(&dir.join(name), payload.as_bytes())?;
        }
        Ok(())
    }

    /// Load artifacts previously written by [`Self::save_to`].
    /// Missing files (including a missing directory) load as that
    /// artifact's default, so a hunt can resume from a partial or
    /// first-run directory; a present-but-corrupt file is an error,
    /// never silently reset — losing recorded state quietly is worse
    /// than failing loudly.
    pub fn load_from(dir: &Path) -> std::io::Result<Self> {
        let mut session_death: SessionDeathMatrix =
            read_json_or_default(&dir.join(SESSION_DEATH_FILE))?;
        session_death.ensure_canonical_checks();
        Ok(Self {
            recon_inventory: read_json_or_default(&dir.join(RECON_INVENTORY_FILE))?,
            permission_matrix: read_json_or_default(&dir.join(PERMISSION_MATRIX_FILE))?,
            replay_matrix: read_json_or_default(&dir.join(REPLAY_MATRIX_FILE))?,
            channel_table: read_json_or_default(&dir.join(CHANNEL_TABLE_FILE))?,
            session_death,
            informatives: read_json_or_default(&dir.join(INFORMATIVES_FILE))?,
        })
    }
}

fn to_json<T: Serialize>(value: &T) -> std::io::Result<String> {
    serde_json::to_string_pretty(value)
        .map(|mut json| {
            json.push('\n');
            json
        })
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))
}

fn read_json_or_default<T>(path: &Path) -> std::io::Result<T>
where
    T: serde::de::DeserializeOwned + Default,
{
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{}: {e}", path.display()),
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(std::io::Error::new(
            e.kind(),
            format!("{}: {e}", path.display()),
        )),
    }
}

/// Write `bytes` to `path` via a temporary sibling + rename, so
/// readers never observe a partially written artifact.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "artifact".to_string());
    let temp = path.with_file_name(format!(".{file_name}.tmp-{}", std::process::id()));
    let result = std::fs::write(&temp, bytes).and_then(|()| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn dedup_preserving_order(values: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(values.len());
    for value in values {
        if !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

/// Escape a value for a markdown table cell.
fn escape_md(value: &str) -> String {
    value.replace('|', "\\|").replace(['\n', '\r'], " ")
}

fn yes_no_unknown(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "yes",
        Some(false) => "no",
        None => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(value: &str, kind: &str, scope: ScopeVerdict) -> ReconEntity {
        ReconEntity {
            scope,
            ..ReconEntity::new(value, kind)
        }
    }

    #[test]
    fn active_probing_hard_block_semantics() {
        let mut inventory = ReconInventory::new();
        // Absent from the inventory: blocked.
        assert!(!inventory.active_probing_allowed("api.example.com"));

        // Recorded but unadjudicated: blocked.
        inventory.upsert(entity("api.example.com", "host", ScopeVerdict::Unknown));
        assert!(!inventory.active_probing_allowed("api.example.com"));

        // Affirmatively out of scope: blocked.
        inventory.upsert(entity("api.example.com", "host", ScopeVerdict::OutOfScope));
        assert!(!inventory.active_probing_allowed("api.example.com"));

        // Only an affirmative in-scope verdict allows probing.
        inventory.upsert(entity("api.example.com", "host", ScopeVerdict::InScope));
        assert!(inventory.active_probing_allowed("api.example.com"));

        // The same value under another kind, still unadjudicated,
        // re-blocks it: probing cannot tell the records apart.
        inventory.upsert(entity("api.example.com", "url", ScopeVerdict::Unknown));
        assert!(!inventory.active_probing_allowed("api.example.com"));
    }

    #[test]
    fn upsert_refreshes_existing_entity() {
        let mut inventory = ReconInventory::new();
        let mut first = entity("a.example.com", "host", ScopeVerdict::Unknown);
        first.first_seen = "2026-12-13T00:00:00Z".to_string();
        first.last_seen = "2026-12-13T00:00:00Z".to_string();
        assert!(inventory.upsert(first));

        let mut again = entity("a.example.com", "host", ScopeVerdict::InScope);
        again.last_seen = "2026-12-13T01:00:00Z".to_string();
        again.confidence = ReconConfidence::High;
        assert!(!inventory.upsert(again));

        assert_eq!(inventory.entities.len(), 1);
        let stored = inventory.get("a.example.com", "host").expect("stored");
        assert_eq!(stored.first_seen, "2026-12-13T00:00:00Z");
        assert_eq!(stored.last_seen, "2026-12-13T01:00:00Z");
        assert_eq!(stored.scope, ScopeVerdict::InScope);
        assert_eq!(stored.confidence, ReconConfidence::High);
    }

    #[test]
    fn inventory_diff_reports_only_new_entities() {
        let mut older = ReconInventory::new();
        older.upsert(entity("a.example.com", "host", ScopeVerdict::InScope));
        older.upsert(entity("b.example.com", "host", ScopeVerdict::Unknown));

        let mut newer = older.clone();
        newer.upsert(entity("c.example.com", "host", ScopeVerdict::Unknown));
        // Same value, new kind: also a new entity.
        newer.upsert(entity("a.example.com", "url", ScopeVerdict::Unknown));

        let diff = newer.diff_against(&older);
        let values: Vec<(&str, &str)> = diff
            .iter()
            .map(|e| (e.value.as_str(), e.kind.as_str()))
            .collect();
        assert_eq!(
            values,
            vec![("c.example.com", "host"), ("a.example.com", "url")]
        );
        assert!(older.diff_against(&newer).is_empty());
    }

    #[test]
    fn permission_matrix_untested_cells() {
        let mut matrix = PermissionMatrix::new(
            vec!["admin".to_string(), "member".to_string()],
            vec!["read".to_string(), "delete".to_string()],
        );
        assert_eq!(matrix.untested_cells().len(), 4);
        assert_eq!(matrix.get("member", "delete"), CellOutcome::Untested);

        matrix.record("admin", "delete", CellOutcome::Allowed);
        matrix.record("member", "delete", CellOutcome::Denied);
        assert_eq!(
            matrix.untested_cells(),
            vec![
                ("admin".to_string(), "read".to_string()),
                ("member".to_string(), "read".to_string()),
            ]
        );

        // Recording an undiscovered role/action extends the matrix
        // instead of dropping the result.
        matrix.record("anonymous", "read", CellOutcome::Denied);
        assert!(matrix.roles.iter().any(|r| r == "anonymous"));
        assert_eq!(matrix.get("anonymous", "read"), CellOutcome::Denied);

        let md = matrix.render_markdown();
        assert!(md.contains("| member | untested | denied |"), "{md}");
    }

    #[test]
    fn replay_matrix_queries_and_upsert() {
        let mut matrix = ReplayMatrix::new();
        let entry = |replayed_as: &str, outcome: CellOutcome| ReplayEntry {
            request_label: "GET /api/users/42".to_string(),
            captured_as: "admin".to_string(),
            replayed_as: replayed_as.to_string(),
            outcome,
            note: String::new(),
        };
        matrix.record(entry("member", CellOutcome::Denied));
        matrix.record(entry("anonymous", CellOutcome::Untested));
        // Re-recording the same triple updates, never duplicates.
        matrix.record(entry("member", CellOutcome::Allowed));

        assert_eq!(matrix.entries.len(), 2);
        assert_eq!(matrix.denied().len(), 0);
        assert_eq!(matrix.untested().len(), 1);
        assert_eq!(matrix.untested()[0].replayed_as, "anonymous");
        assert!(matrix.render_markdown().contains("allowed"));
    }

    #[test]
    fn weakest_channel_hint_requires_known_unambiguous_gap() {
        let channel = |name: &str, lockout: Option<bool>, mfa: Option<bool>| ChannelEntry {
            channel: name.to_string(),
            lockout,
            mfa,
            password_policy: String::new(),
            note: String::new(),
        };
        let mut table = ChannelTable::new();
        // Unknown controls are not evidence of weakness.
        table.record(channel("web", Some(true), Some(true)));
        table.record(channel("mobile-api", None, None));
        assert_eq!(table.weakest_channel_hint(), None);

        // Known-absent MFA where web enforces it: determinable.
        table.record(channel("mobile-api", Some(true), Some(false)));
        assert_eq!(table.weakest_channel_hint(), Some("mobile-api"));

        // A second channel with the same gap count ties: ambiguous,
        // so no hint rather than an arbitrary pick.
        table.record(channel("legacy-sso", Some(true), Some(false)));
        assert_eq!(table.weakest_channel_hint(), None);

        // Losing lockout too breaks the tie honestly.
        table.record(channel("legacy-sso", Some(false), Some(false)));
        assert_eq!(table.weakest_channel_hint(), Some("legacy-sso"));
    }

    #[test]
    fn session_death_matrix_defaults_to_canonical_checks() {
        let mut matrix = SessionDeathMatrix::new();
        assert_eq!(matrix.rows.len(), SESSION_DEATH_CHECKS.len());
        assert_eq!(matrix.untested().len(), SESSION_DEATH_CHECKS.len());

        matrix.record(
            "logout-replay",
            SessionDeathState::Fails,
            "200 after logout",
        );
        assert_eq!(matrix.untested().len(), SESSION_DEATH_CHECKS.len() - 1);
        let md = matrix.render_markdown();
        assert!(
            md.contains("| logout-replay | fails | 200 after logout |"),
            "{md}"
        );
        assert!(md.contains("| fixation | untested |"), "{md}");
    }

    #[test]
    fn informatives_render_markdown() {
        let mut log = InformativesLog::new();
        assert!(log.render_markdown().contains("No informatives banked"));
        log.add(InformativeEntry {
            observation: "error page reflects tenant slug".to_string(),
            surface: "web".to_string(),
            chain_potential: "stored XSS if slug is admin-settable".to_string(),
            banked_at: "2026-12-13T02:00:00Z".to_string(),
        });
        let md = log.render_markdown();
        assert!(md.contains("## Informatives"), "{md}");
        assert!(
            md.contains(
                "| error page reflects tenant slug | web | \
                 stored XSS if slug is admin-settable | 2026-12-13T02:00:00Z |"
            ),
            "{md}"
        );
    }

    #[test]
    fn save_load_roundtrip_and_missing_files_default() {
        let dir = std::env::temp_dir().join(format!(
            "alphacode-hunt-artifacts-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        // Missing directory entirely: everything defaults, and the
        // session-death matrix still names its canonical checks.
        let fresh = HuntArtifacts::load_from(&dir).expect("missing dir loads as default");
        assert_eq!(fresh, HuntArtifacts::default());
        assert_eq!(fresh.session_death.rows.len(), SESSION_DEATH_CHECKS.len());

        let mut artifacts = HuntArtifacts::new();
        artifacts
            .recon_inventory
            .upsert(entity("api.example.com", "host", ScopeVerdict::InScope));
        artifacts.permission_matrix = PermissionMatrix::new(
            vec!["member".to_string()],
            vec!["read".to_string(), "delete".to_string()],
        );
        artifacts
            .permission_matrix
            .record("member", "delete", CellOutcome::Denied);
        artifacts.replay_matrix.record(ReplayEntry {
            request_label: "GET /api/users/42".to_string(),
            captured_as: "admin".to_string(),
            replayed_as: "member".to_string(),
            outcome: CellOutcome::Denied,
            note: "403".to_string(),
        });
        artifacts.channel_table.record(ChannelEntry {
            channel: "web".to_string(),
            lockout: Some(true),
            mfa: Some(true),
            password_policy: "min 12".to_string(),
            note: String::new(),
        });
        artifacts
            .session_death
            .record("logout-replay", SessionDeathState::Holds, "401 on replay");
        artifacts.informatives.add(InformativeEntry {
            observation: "verbose stack trace".to_string(),
            surface: "api.example.com".to_string(),
            chain_potential: "path disclosure for upload chain".to_string(),
            banked_at: "2026-12-13T02:00:00Z".to_string(),
        });

        artifacts.save_to(&dir).expect("save");
        for name in [
            RECON_INVENTORY_FILE,
            PERMISSION_MATRIX_FILE,
            REPLAY_MATRIX_FILE,
            CHANNEL_TABLE_FILE,
            SESSION_DEATH_FILE,
            INFORMATIVES_FILE,
        ] {
            assert!(dir.join(name).is_file(), "missing {name}");
        }
        let loaded = HuntArtifacts::load_from(&dir).expect("load");
        assert_eq!(loaded, artifacts);
        assert!(
            loaded
                .recon_inventory
                .active_probing_allowed("api.example.com")
        );

        // A corrupt file fails loudly instead of silently resetting.
        std::fs::write(dir.join(RECON_INVENTORY_FILE), "{not json").expect("corrupt");
        assert!(HuntArtifacts::load_from(&dir).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
