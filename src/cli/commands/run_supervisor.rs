//! Progress-based stall supervision and a durable run record for
//! `alphacode run`.
//!
//! The failure this exists for (measured on the task-kind benchmark
//! across two releases): a run's request hangs silently — phase lines
//! keep printing, but no response, error, timeout, or exit ever arrives,
//! and `--resume` re-enters the same transport and hangs identically.
//! The shared retry/backoff core is deliberately *not* modified; this
//! module supervises from the run layer instead:
//!
//! - Progress is measured by what the agent actually did — token usage,
//!   completed turns, and activity marks (tool starts/finishes, streamed
//!   progress) from `crate::session_metrics` — never by socket chatter,
//!   so a transport that keeps the connection warm while delivering
//!   nothing still counts as stalled.
//! - A turn with no progress for `ALPHACODE_RUN_STALL_SECS` (0 disables)
//!   is aborted. The default is derived from the provider budgets this
//!   supervisor sits above — the response-header wait and the
//!   effort-scaled stream idle timeout, plus margin — because a fixed
//!   budget shorter than a legitimate provider wait (a slow first token
//!   at high reasoning effort) aborts healthy turns. An explicit env
//!   value still wins, including a deliberately short one:
//!   the turn future is dropped, the run record is finalized as
//!   `stalled`, and the command exits non-zero with a message that
//!   distinguishes "transport never produced anything" from "stalled
//!   after real progress". A per-turn deadline
//!   (`ALPHACODE_RUN_TURN_DEADLINE_SECS`, default 3600s, 0 disables)
//!   bounds a turn that keeps trickling progress forever.
//! - Every run writes `<alphacode_dir>/sessions/<id>.run.json` next to
//!   the session file itself: status, turns, cumulative tokens, and the
//!   last-progress age, refreshed when the counters change and at the terminal write. A killed or
//!   stalled run therefore leaves its partial state on disk, and the
//!   session file (saved at turn start and periodically during a turn)
//!   remains resumable with `--resume <id>`.

use std::future::Future;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const DEFAULT_TURN_DEADLINE_SECS: u64 = 3600;
/// Margin added past the longest legitimate provider wait before the
/// supervisor calls a turn stalled, so the provider's own timeout/error
/// surfaces first and the supervisor only catches true silence.
const STALL_MARGIN: Duration = Duration::from_secs(60);

/// Stall budget derived from the provider waits it supervises: it must
/// exceed both the response-header budget and the longest
/// (effort-scaled) stream idle budget, or it aborts turns that are
/// legitimately still waiting on the provider.
fn derived_stall_after(header_wait: Duration, max_idle_wait: Duration) -> Duration {
    header_wait.max(max_idle_wait).saturating_add(STALL_MARGIN)
}

fn default_stall_after() -> Duration {
    let header_wait = Duration::from_secs(
        crate::config::config()
            .provider
            .stream_response_header_timeout_secs
            .max(1),
    );
    derived_stall_after(
        header_wait,
        crate::alphacode_base::provider::max_stream_idle_timeout(),
    )
}
const POLL_INTERVAL: Duration = Duration::from_secs(5);

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Stall/deadline knobs for the supervisor. Zero disables each bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StallConfig {
    pub stall_after: Duration,
    pub turn_deadline: Duration,
    pub poll_interval: Duration,
}

impl StallConfig {
    pub fn from_env() -> Self {
        Self::from_values(
            std::env::var("ALPHACODE_RUN_STALL_SECS").ok().as_deref(),
            std::env::var("ALPHACODE_RUN_TURN_DEADLINE_SECS")
                .ok()
                .as_deref(),
        )
    }

    fn from_values(stall_secs: Option<&str>, deadline_secs: Option<&str>) -> Self {
        let parse = |raw: Option<&str>, default: Duration| -> Duration {
            raw.and_then(|value| value.trim().parse::<u64>().ok())
                .map(Duration::from_secs)
                .unwrap_or(default)
        };
        Self {
            stall_after: parse(stall_secs, default_stall_after()),
            turn_deadline: parse(
                deadline_secs,
                Duration::from_secs(DEFAULT_TURN_DEADLINE_SECS),
            ),
            poll_interval: POLL_INTERVAL,
        }
    }

    pub fn disabled(&self) -> bool {
        self.stall_after.is_zero() && self.turn_deadline.is_zero()
    }
}

/// One observation of a session's progress counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProgressSample {
    pub cumulative_tokens: u64,
    pub turns: u64,
    pub last_activity_age_secs: Option<u64>,
}

pub(crate) fn sample_session(session_id: &str) -> ProgressSample {
    match crate::session_metrics::snapshot(session_id, Duration::from_secs(3600)) {
        Some(snapshot) => ProgressSample {
            cumulative_tokens: snapshot.cumulative_total_tokens,
            turns: snapshot.turns,
            last_activity_age_secs: snapshot.last_activity_age_secs,
        },
        None => ProgressSample::default(),
    }
}

/// Pure progress tracker: an observation counts as progress when the
/// token or turn counters moved, or when the activity age *decreased*
/// (an activity mark — tool start/finish, streamed progress — landed
/// since the previous observation). Anything else is idleness, however
/// warm the underlying connection looks.
#[derive(Debug)]
pub struct ProgressProbe {
    last_tokens: u64,
    last_turns: u64,
    last_activity_age_secs: Option<u64>,
    last_progress: Instant,
    ever_progressed: bool,
}

impl ProgressProbe {
    pub fn new(baseline: &ProgressSample, now: Instant) -> Self {
        Self {
            last_tokens: baseline.cumulative_tokens,
            last_turns: baseline.turns,
            last_activity_age_secs: baseline.last_activity_age_secs,
            last_progress: now,
            ever_progressed: false,
        }
    }

    /// Observe a new sample; returns true when it counts as progress.
    pub fn observe(&mut self, sample: &ProgressSample, now: Instant) -> bool {
        let counters_moved =
            sample.cumulative_tokens > self.last_tokens || sample.turns > self.last_turns;
        let activity_landed = match (self.last_activity_age_secs, sample.last_activity_age_secs) {
            (Some(before), Some(now_age)) => now_age < before,
            _ => false,
        };
        self.last_tokens = sample.cumulative_tokens.max(self.last_tokens);
        self.last_turns = sample.turns.max(self.last_turns);
        self.last_activity_age_secs = sample.last_activity_age_secs;
        if counters_moved || activity_landed {
            self.last_progress = now;
            self.ever_progressed = true;
            true
        } else {
            false
        }
    }

    pub fn ever_progressed(&self) -> bool {
        self.ever_progressed
    }

    pub fn idle_for(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.last_progress)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StallKind {
    /// No progress was ever observed during this run.
    NoProgress,
    /// The run produced tokens/turns, then stopped.
    StalledAfterProgress,
    /// The turn kept trickling but exceeded its total deadline.
    DeadlineExceeded,
}

#[derive(Debug, Clone)]
pub struct StallReport {
    pub kind: StallKind,
    pub idle_for: Duration,
    pub turns: u64,
    pub cumulative_tokens: u64,
}

impl StallReport {
    pub fn detail(&self) -> String {
        match self.kind {
            StallKind::NoProgress => format!(
                "no progress (no tokens, tool calls, or turn events) for {}s",
                self.idle_for.as_secs()
            ),
            StallKind::StalledAfterProgress => format!(
                "no progress for {}s after {} turn(s), {} tokens",
                self.idle_for.as_secs(),
                self.turns,
                self.cumulative_tokens
            ),
            StallKind::DeadlineExceeded => format!(
                "turn exceeded its deadline ({}s elapsed)",
                self.idle_for.as_secs()
            ),
        }
    }

    pub fn message(&self, session_id: &str, record_path: Option<&std::path::Path>) -> String {
        let record_note = record_path
            .map(|path| format!(" The run record is at {}.", path.display()))
            .unwrap_or_default();
        match self.kind {
            StallKind::NoProgress => format!(
                "Run stalled: {} — the provider transport appears unavailable (requests hang without responding). \
                 Partial state, if any, is in the session file; resume later with --resume {session_id} once the transport responds.{record_note}",
                self.detail()
            ),
            StallKind::StalledAfterProgress => format!(
                "Run stalled: {}. The session is saved through its last completed work and can be resumed with --resume {session_id}.{record_note}",
                self.detail()
            ),
            StallKind::DeadlineExceeded => format!(
                "Run aborted: {}. The session is saved through its last completed work and can be resumed with --resume {session_id}.{record_note}",
                self.detail()
            ),
        }
    }
}

/// The typed form of a stall error. `Display` is exactly the message
/// the supervisor has always produced ("Run stalled: …"), so anything
/// matching on the text is unaffected; the type exists so the run
/// loop can *recognise* a stall — and its kind — without string
/// matching, which is what makes bounded auto-resume possible.
#[derive(Debug)]
pub struct StallError {
    pub report: StallReport,
    message: String,
}

impl StallError {
    pub fn kind(&self) -> StallKind {
        self.report.kind
    }
}

impl std::fmt::Display for StallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StallError {}

/// Stable opening of the auto-resume continuation. The continuation
/// is a synthetic supervisor message, not a user task: task-text
/// routing must classify it as such and keep reading the original
/// brief, or security routing (skill body, ledger re-injection,
/// gates) silently drops after the first stall+resume (audit
/// P4/W2). `is_auto_poke_message` in `alphacode_base::todo` is the
/// classifier that must recognize this prefix.
pub const AUTO_RESUME_CONTINUATION_PREFIX: &str =
    "The previous turn stalled at the transport layer";

/// The continuation sent when a stalled run auto-resumes. The session
/// (todos, findings ledger, coverage ledger, recorded evidence) is
/// preserved across the resume; the message says so, because an agent
/// that believes it is starting over will re-run settled probes and
/// burn the budget the resume was meant to save.
pub const AUTO_RESUME_CONTINUATION_MESSAGE: &str = "The previous turn stalled at the transport layer — no response arrived — and the run supervisor aborted it. Your session state is intact: todos, findings ledger, coverage ledger and all recorded evidence are preserved. Continue the task from where you left off. Do not restart from scratch, and do not repeat probes whose results are already recorded.";

/// Whether a message is the supervisor's synthetic auto-resume
/// continuation (as opposed to operator task text).
pub fn is_auto_resume_continuation(message: &str) -> bool {
    message
        .trim_start()
        .starts_with(AUTO_RESUME_CONTINUATION_PREFIX)
}

/// The continuation actually sent on auto-resume: the synthetic
/// notice plus the original task, bounded. Embedding the brief is
/// belt-and-braces for routing that keys on the latest task text —
/// even where the synthetic classification has not landed, the
/// original brief's terms are present, so hunt routing cannot
/// silently switch off after a stall. The cap keeps a huge brief
/// from being re-sent whole on every resume.
pub fn auto_resume_continuation(original_task: &str) -> String {
    const MAX_EMBEDDED_TASK_CHARS: usize = 8_000;
    let task = original_task.trim();
    if task.is_empty() || is_auto_resume_continuation(task) {
        return AUTO_RESUME_CONTINUATION_MESSAGE.to_string();
    }
    let embedded: String = task.chars().take(MAX_EMBEDDED_TASK_CHARS).collect();
    let truncated = if task.chars().count() > MAX_EMBEDDED_TASK_CHARS {
        "\n[original task truncated in this continuation; the full brief is in the session history]"
    } else {
        ""
    };
    format!(
        "{AUTO_RESUME_CONTINUATION_MESSAGE}\n\nOriginal task (unchanged; resume it, do not restart it):\n{embedded}{truncated}"
    )
}

/// Default bound on *consecutive no-progress* stall auto-resumes per
/// `alphacode run` invocation.
pub const DEFAULT_MAX_AUTO_RESUMES: u32 = 3;

/// Env override for the auto-resume bound (`ALPHACODE_RUN_AUTO_RESUME`).
/// The value is the number of consecutive stalls with no intervening
/// progress the run tolerates before giving up; a resume that yields
/// new progress re-arms it. `0` disables auto-resume; an unparseable
/// value falls back to the default rather than disabling a safety
/// behaviour by typo.
pub const AUTO_RESUME_ENV: &str = "ALPHACODE_RUN_AUTO_RESUME";

/// Default hard cap on total auto-resumes in one invocation, however
/// productive the session is between stalls. Each resume also draws
/// from the run's shared synthetic-continuation budget (see
/// `RunPokeState`), and the poke counters survive resumes, so this cap
/// is a backstop rather than the only bound; twelve stall windows is
/// already hours of wall clock spent waiting on a hanging transport.
pub const DEFAULT_MAX_TOTAL_AUTO_RESUMES: u32 = 12;

/// Env override for the total auto-resume cap
/// (`ALPHACODE_RUN_AUTO_RESUME_MAX_TOTAL`). Each resume still costs a
/// full stall window of wall clock, so without a total cap a provider
/// that hangs on nearly every turn would keep one invocation waiting
/// out the outage indefinitely.
pub const AUTO_RESUME_MAX_TOTAL_ENV: &str = "ALPHACODE_RUN_AUTO_RESUME_MAX_TOTAL";

/// Whether a stalled run may auto-resume, and how many times.
///
/// This lives in the orchestration layer on purpose: the supervisor
/// detects the stall and the run loop resumes the *session*; nothing
/// here touches the shared retry/backoff machinery, which stays as it
/// is. A deadline abort is never auto-resumed — the turn was making
/// progress and was cut for time, so an immediate identical retry
/// would predictably hit the same deadline; the transport stalls
/// (no progress at all, or progress then silence) are the shape a
/// fresh turn can actually recover from, as the AlphaBench run
/// showed: two transport stalls, then a manual resume completed.
///
/// The budget is progress-keyed rather than a flat count. A flat count
/// is the wrong shape for a provider that hangs about once per turn:
/// every attempt makes a few productive turns and then stalls, so a
/// flat budget of 3 is exhausted within minutes even though the
/// session is demonstrably alive — one unattended hunt burned a flat
/// budget at zero findings while every resume recovered cleanly and no
/// work was lost. Only a streak of stalls with no progress between
/// them counts toward exhaustion; the total cap still terminates a
/// session that trickles forever.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoResumePolicy {
    /// Consecutive stalls with no progress between them that exhaust
    /// the budget. `0` disables auto-resume entirely.
    pub max_consecutive_no_progress: u32,
    /// Total resumes allowed in one invocation regardless of progress.
    pub max_total_resumes: u32,
}

impl AutoResumePolicy {
    pub fn from_env() -> Self {
        Self::from_values(
            std::env::var(AUTO_RESUME_ENV).ok().as_deref(),
            std::env::var(AUTO_RESUME_MAX_TOTAL_ENV).ok().as_deref(),
        )
    }

    fn from_values(raw: Option<&str>, raw_total: Option<&str>) -> Self {
        let max_consecutive_no_progress = raw
            .and_then(|value| value.trim().parse::<u32>().ok())
            .unwrap_or(DEFAULT_MAX_AUTO_RESUMES);
        let max_total_resumes = raw_total
            .and_then(|value| value.trim().parse::<u32>().ok())
            .unwrap_or(DEFAULT_MAX_TOTAL_AUTO_RESUMES);
        Self {
            max_consecutive_no_progress,
            max_total_resumes,
        }
    }
}

/// Stateful resume budget for one `run` invocation. The run loop feeds
/// it each stall's session-cumulative progress counters (the same
/// snapshot the supervisor records on the stall report) and the budget
/// decides whether the loop may resume. Pure state machine — no clock,
/// no I/O — so the exhaustion rules are unit-testable without a
/// session.
#[derive(Clone, Debug)]
pub struct ResumeBudget {
    policy: AutoResumePolicy,
    last_turns: u64,
    last_tokens: u64,
    consecutive_no_progress: u32,
    total_resumes: u32,
}

impl ResumeBudget {
    /// `baseline` is the session's cumulative progress when the
    /// invocation started (zeroes for a fresh session), so a stall is
    /// judged against progress made since the previous stall, never
    /// against progress that predates this invocation.
    pub fn new(policy: AutoResumePolicy, baseline: &ProgressSample) -> Self {
        Self {
            policy,
            last_turns: baseline.turns,
            last_tokens: baseline.cumulative_tokens,
            consecutive_no_progress: 0,
            total_resumes: 0,
        }
    }

    /// Record a stall and decide whether the run may auto-resume.
    /// Progress — either counter strictly advancing since the previous
    /// stall — re-arms the consecutive budget; a stall with no progress
    /// spends one unit of it.
    pub fn record_stall(&mut self, kind: StallKind, sample: &ProgressSample) -> bool {
        if self.policy.max_consecutive_no_progress == 0
            || matches!(kind, StallKind::DeadlineExceeded)
        {
            return false;
        }
        let progressed =
            sample.turns > self.last_turns || sample.cumulative_tokens > self.last_tokens;
        if progressed {
            self.consecutive_no_progress = 0;
        } else {
            self.consecutive_no_progress = self.consecutive_no_progress.saturating_add(1);
        }
        self.last_turns = self.last_turns.max(sample.turns);
        self.last_tokens = self.last_tokens.max(sample.cumulative_tokens);
        if self.consecutive_no_progress > self.policy.max_consecutive_no_progress
            || self.total_resumes >= self.policy.max_total_resumes
        {
            return false;
        }
        self.total_resumes = self.total_resumes.saturating_add(1);
        true
    }

    pub fn total_resumes(&self) -> u32 {
        self.total_resumes
    }

    pub fn consecutive_no_progress(&self) -> u32 {
        self.consecutive_no_progress
    }
}

/// The durable run record, serialized to `<session_id>.run.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub session_id: String,
    pub pid: u32,
    /// "capture" | "plain" | "ndjson"
    pub mode: String,
    /// "running" | "completed" | "stalled" | "failed"
    pub status: String,
    pub started_at_unix: u64,
    pub updated_at_unix: u64,
    pub turns_completed: u64,
    pub cumulative_total_tokens: u64,
    pub cumulative_output_tokens: u64,
    pub last_progress_age_secs: Option<u64>,
    pub detail: Option<String>,
    /// Every stall verdict this session's record has carried, oldest
    /// first. Attempts overwrite the record's status, so without
    /// this the stall history post-mortems need was lost on the
    /// first auto-resume (audit §5 supervisor details).
    #[serde(default)]
    pub stall_history: Vec<String>,
    #[serde(skip)]
    path: PathBuf,
    #[serde(skip)]
    terminal: bool,
    /// Last JSON actually persisted, so an unchanged record is not
    /// rewritten on every supervisor poll.
    #[serde(skip)]
    last_written: Option<String>,
}

impl RunRecord {
    pub fn record_path(session_id: &str) -> Option<PathBuf> {
        crate::storage::alphacode_dir()
            .ok()
            .map(|dir| dir.join("sessions").join(format!("{session_id}.run.json")))
    }

    /// Create the record at its standard location; `None` when the
    /// sessions directory cannot be written (supervision continues
    /// without the record rather than failing the run).
    pub fn create(session_id: &str, mode: &str) -> Option<Self> {
        let path = Self::record_path(session_id)?;
        Self::create_at(path, session_id, mode)
    }

    pub fn create_at(path: PathBuf, session_id: &str, mode: &str) -> Option<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok()?;
        }
        let now = unix_now();
        // Carry the previous record's stall history forward: a new
        // attempt overwrites status, not history.
        let stall_history = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<RunRecord>(&raw).ok())
            .filter(|previous| previous.session_id == session_id)
            .map(|previous| previous.stall_history)
            .unwrap_or_default();
        let record = Self {
            session_id: session_id.to_string(),
            pid: std::process::id(),
            mode: mode.to_string(),
            status: "running".to_string(),
            started_at_unix: now,
            updated_at_unix: now,
            turns_completed: 0,
            cumulative_total_tokens: 0,
            cumulative_output_tokens: 0,
            last_progress_age_secs: None,
            detail: None,
            stall_history,
            path,
            terminal: false,
            last_written: None,
        };
        let mut record = record;
        record.write();
        Some(record)
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Refresh the progress counters from a fresh sample, persisting
    /// only when the counters actually changed. The supervisor polls
    /// every few seconds; rewriting identical pretty JSON each poll is
    /// pure I/O churn, and the age/`updated_at` fields would make every
    /// poll look like a change, so they refresh in memory here and are
    /// persisted on the next counter change or the terminal write.
    pub fn touch(&mut self, sample: &ProgressSample) {
        if self.terminal {
            return;
        }
        let changed = self.turns_completed != sample.turns
            || self.cumulative_total_tokens != sample.cumulative_tokens;
        self.turns_completed = sample.turns;
        self.cumulative_total_tokens = sample.cumulative_tokens;
        self.last_progress_age_secs = sample.last_activity_age_secs;
        if changed {
            self.updated_at_unix = unix_now();
            self.write();
        }
    }

    /// Write a terminal status. A `stalled` verdict is never overwritten:
    /// it is the diagnosis later code paths must not paper over.
    pub fn finish(&mut self, status: &str, detail: Option<String>) {
        if self.terminal {
            return;
        }
        self.status = status.to_string();
        if status == "stalled" {
            // Bounded history: a weeks-long hunt can stall often;
            // keep the most recent verdicts rather than growing
            // the record forever.
            const MAX_STALL_HISTORY: usize = 50;
            if self.stall_history.len() >= MAX_STALL_HISTORY {
                self.stall_history.remove(0);
            }
            self.stall_history.push(format!(
                "{}: {}",
                unix_now(),
                detail.as_deref().unwrap_or("stalled")
            ));
        }
        if detail.is_some() {
            self.detail = detail;
        }
        self.updated_at_unix = unix_now();
        self.terminal = true;
        self.write();
    }

    fn write(&mut self) {
        let Ok(json) = serde_json::to_string_pretty(self) else {
            return;
        };
        if self.last_written.as_deref() == Some(json.as_str()) {
            return;
        }
        // Write-then-rename so a reader (or a post-mortem) never sees a
        // half-written record. The temp name is unique per process and
        // per write: two supervisors for the same session (or a resume
        // racing the original) must not interleave writes into one
        // shared `json.tmp`.
        static WRITE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = WRITE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = self
            .path
            .with_extension(format!("json.tmp-{}-{seq}", std::process::id()));
        if std::fs::write(&tmp, &json).is_ok() {
            if std::fs::rename(&tmp, &self.path).is_ok() {
                self.last_written = Some(json);
            } else {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

/// Supervises the turns of one `alphacode run` invocation.
pub struct RunSupervisor {
    session_id: String,
    config: StallConfig,
    record: Option<RunRecord>,
    any_progress: bool,
}

impl RunSupervisor {
    pub fn new(session_id: &str, mode: &str) -> Self {
        Self {
            session_id: session_id.to_string(),
            config: StallConfig::from_env(),
            record: RunRecord::create(session_id, mode),
            any_progress: false,
        }
    }

    pub fn record_path(&self) -> Option<PathBuf> {
        self.record
            .as_ref()
            .map(|record| record.path().to_path_buf())
    }

    /// Run one turn under supervision. On stall the turn future is
    /// dropped (aborting the attempt), the record is finalized as
    /// `stalled`, and an error carrying the diagnosis is returned.
    pub async fn supervised_turn<T>(
        &mut self,
        turn: impl Future<Output = anyhow::Result<T>>,
    ) -> anyhow::Result<T> {
        // Progress is judged per turn: a productive earlier turn
        // must not reclassify this turn's no-progress stall as
        // "stalled after progress" forever (sticky-flag defect).
        self.any_progress = false;
        if self.config.disabled() {
            let outcome = turn.await;
            if outcome.is_ok() {
                self.any_progress = true;
            }
            return outcome;
        }
        crate::session_metrics::record_activity(&self.session_id);
        let started = Instant::now();
        let mut probe = ProgressProbe::new(&sample_session(&self.session_id), started);
        let mut turn = std::pin::pin!(turn);
        loop {
            tokio::select! {
                outcome = &mut turn => {
                    if outcome.is_ok() {
                        self.any_progress = true;
                    }
                    return outcome;
                }
                _ = tokio::time::sleep(self.config.poll_interval) => {
                    let sample = sample_session(&self.session_id);
                    let now = Instant::now();
                    if probe.observe(&sample, now) {
                        self.any_progress = true;
                    }
                    if let Some(record) = &mut self.record {
                        record.touch(&sample);
                    }
                    if let Some(report) = self.stall_check(&probe, &sample, started, now) {
                        return Err(self.stall_error(report));
                    }
                }
            }
        }
    }

    /// Begin a manually-polled watch for loops that own their own
    /// `select!` (the ndjson event loop). Call `check` on a timer tick;
    /// on `Some(report)`, drop the turn future and surface
    /// `stall_error(report)`.
    pub fn begin_watch(&mut self) -> TurnWatch<'_> {
        self.any_progress = false;
        crate::session_metrics::record_activity(&self.session_id);
        let started = Instant::now();
        let probe = ProgressProbe::new(&sample_session(&self.session_id), started);
        TurnWatch {
            supervisor: self,
            probe,
            started,
        }
    }

    fn stall_check(
        &self,
        probe: &ProgressProbe,
        sample: &ProgressSample,
        started: Instant,
        now: Instant,
    ) -> Option<StallReport> {
        let kind = if !self.config.turn_deadline.is_zero()
            && now.saturating_duration_since(started) >= self.config.turn_deadline
        {
            Some(StallKind::DeadlineExceeded)
        } else if !self.config.stall_after.is_zero()
            && probe.idle_for(now) >= self.config.stall_after
        {
            Some(if self.any_progress || probe.ever_progressed() {
                StallKind::StalledAfterProgress
            } else {
                StallKind::NoProgress
            })
        } else {
            None
        };
        kind.map(|kind| StallReport {
            kind,
            idle_for: match kind {
                StallKind::DeadlineExceeded => now.saturating_duration_since(started),
                _ => probe.idle_for(now),
            },
            turns: sample.turns,
            cumulative_tokens: sample.cumulative_tokens,
        })
    }

    fn stall_error(&mut self, report: StallReport) -> anyhow::Error {
        let message = report.message(&self.session_id, self.record.as_ref().map(|r| r.path()));
        if let Some(record) = &mut self.record {
            record.finish("stalled", Some(report.detail()));
        }
        anyhow::Error::new(StallError { report, message })
    }

    /// Finalize the record at the end of the run. Never overwrites a
    /// `stalled` verdict recorded earlier.
    pub fn finish(&mut self, status: &str, detail: Option<String>) {
        if let Some(record) = &mut self.record {
            let sample = sample_session(&self.session_id);
            record.touch(&sample);
            record.finish(status, detail);
        }
    }
}

/// A manually-polled turn watch; see [`RunSupervisor::begin_watch`].
pub struct TurnWatch<'a> {
    supervisor: &'a mut RunSupervisor,
    probe: ProgressProbe,
    started: Instant,
}

impl TurnWatch<'_> {
    /// How often the owning loop should call [`TurnWatch::check`].
    pub fn poll_interval(&self) -> Duration {
        self.supervisor.config.poll_interval
    }

    pub fn check(&mut self) -> Option<StallReport> {
        if self.supervisor.config.disabled() {
            return None;
        }
        let sample = sample_session(&self.supervisor.session_id);
        let now = Instant::now();
        if self.probe.observe(&sample, now) {
            self.supervisor.any_progress = true;
        }
        if let Some(record) = &mut self.supervisor.record {
            record.touch(&sample);
        }
        self.supervisor
            .stall_check(&self.probe, &sample, self.started, now)
    }

    pub fn into_stall_error(self, report: StallReport) -> anyhow::Error {
        self.supervisor.stall_error(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(tokens: u64, turns: u64, age: Option<u64>) -> ProgressSample {
        ProgressSample {
            cumulative_tokens: tokens,
            turns,
            last_activity_age_secs: age,
        }
    }

    #[test]
    fn probe_counts_token_and_turn_movement_as_progress() {
        let t0 = Instant::now();
        let mut probe = ProgressProbe::new(&sample(100, 1, Some(3)), t0);
        assert!(!probe.observe(&sample(100, 1, Some(9)), t0 + Duration::from_secs(6)));
        assert!(probe.observe(&sample(160, 1, Some(9)), t0 + Duration::from_secs(7)));
        assert!(probe.ever_progressed());
        assert_eq!(probe.idle_for(t0 + Duration::from_secs(7)), Duration::ZERO);
        assert!(!probe.observe(&sample(160, 1, Some(20)), t0 + Duration::from_secs(20)));
        assert!(probe.observe(&sample(160, 2, Some(20)), t0 + Duration::from_secs(21)));
    }

    #[test]
    fn probe_counts_an_activity_age_reset_as_progress() {
        let t0 = Instant::now();
        let mut probe = ProgressProbe::new(&sample(0, 0, Some(40)), t0);
        // Age grows while nothing happens: no progress.
        assert!(!probe.observe(&sample(0, 0, Some(46)), t0 + Duration::from_secs(6)));
        // A tool event landed: the age resets below the previous reading.
        assert!(probe.observe(&sample(0, 0, Some(1)), t0 + Duration::from_secs(12)));
        assert!(probe.ever_progressed());
    }

    #[test]
    fn probe_with_no_activity_ever_stays_idle() {
        let t0 = Instant::now();
        let mut probe = ProgressProbe::new(&sample(0, 0, None), t0);
        assert!(!probe.observe(&sample(0, 0, None), t0 + Duration::from_secs(30)));
        assert!(!probe.ever_progressed());
        assert_eq!(
            probe.idle_for(t0 + Duration::from_secs(30)),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn stall_config_parses_env_values_and_defaults() {
        let config = StallConfig::from_values(None, None);
        // Default exceeds the provider waits it supervises (header budget
        // and effort-scaled idle budget), instead of a fixed short budget
        // that aborted legitimately slow first tokens.
        assert_eq!(config.stall_after, default_stall_after());
        assert!(config.stall_after > crate::alphacode_base::provider::max_stream_idle_timeout());
        assert_eq!(
            derived_stall_after(Duration::from_secs(600), Duration::from_secs(1200)),
            Duration::from_secs(1260)
        );
        assert_eq!(
            derived_stall_after(Duration::from_secs(900), Duration::from_secs(300)),
            Duration::from_secs(960)
        );
        assert_eq!(config.turn_deadline, Duration::from_secs(3600));
        assert!(!config.disabled());
        let off = StallConfig::from_values(Some("0"), Some("0"));
        assert!(off.disabled());
        let custom = StallConfig::from_values(Some("45"), Some("junk"));
        assert_eq!(custom.stall_after, Duration::from_secs(45));
        assert_eq!(custom.turn_deadline, Duration::from_secs(3600));
    }

    #[test]
    fn run_record_writes_progress_and_never_overwrites_stalled() {
        let dir =
            std::env::temp_dir().join(format!("alphacode-run-record-test-{}", std::process::id()));
        let path = dir.join("sessions").join("sess-1.run.json");
        let mut record = RunRecord::create_at(path.clone(), "sess-1", "plain")
            .expect("record should be created in a writable temp dir");
        let written: RunRecord =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written.status, "running");
        assert_eq!(written.mode, "plain");

        record.touch(&sample(500, 2, Some(4)));
        let written: RunRecord =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written.turns_completed, 2);
        assert_eq!(written.cumulative_total_tokens, 500);

        record.finish("stalled", Some("no progress for 180s".to_string()));
        record.finish("completed", None);
        let written: RunRecord =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written.status, "stalled");
        assert_eq!(written.detail.as_deref(), Some("no progress for 180s"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_record_writes_only_on_change_and_terminal() {
        let dir = std::env::temp_dir().join(format!(
            "alphacode-run-record-change-test-{}",
            std::process::id()
        ));
        let path = dir.join("sessions").join("sess-2.run.json");
        let mut record = RunRecord::create_at(path.clone(), "sess-2", "plain")
            .expect("record should be created in a writable temp dir");

        // Unchanged counters (only the age moved): no rewrite.
        std::fs::write(&path, "sentinel").unwrap();
        record.touch(&sample(0, 0, Some(30)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "sentinel");

        // Changed counters: rewritten with the new values.
        record.touch(&sample(10, 1, Some(1)));
        let written: RunRecord =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written.cumulative_total_tokens, 10);
        assert_eq!(written.turns_completed, 1);

        // Terminal always writes, and no temp files are left behind.
        std::fs::write(&path, "sentinel").unwrap();
        record.finish("completed", None);
        let written: RunRecord =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written.status, "completed");
        let leftovers: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp leftovers: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stall_report_messages_distinguish_no_progress_from_late_stall() {
        let no_progress = StallReport {
            kind: StallKind::NoProgress,
            idle_for: Duration::from_secs(180),
            turns: 0,
            cumulative_tokens: 0,
        };
        let message = no_progress.message("sess-9", None);
        assert!(
            message.contains("transport appears unavailable"),
            "{message}"
        );
        assert!(message.contains("--resume sess-9"), "{message}");
        let late = StallReport {
            kind: StallKind::StalledAfterProgress,
            idle_for: Duration::from_secs(181),
            turns: 3,
            cumulative_tokens: 4200,
        };
        let message = late.message("sess-9", None);
        assert!(
            message.contains("after 3 turn(s), 4200 tokens"),
            "{message}"
        );
    }

    #[test]
    fn stall_error_is_typed_and_keeps_the_message_text() {
        let report = StallReport {
            kind: StallKind::NoProgress,
            idle_for: Duration::from_secs(180),
            turns: 0,
            cumulative_tokens: 0,
        };
        let message = report.message("sess-9", None);
        let err = anyhow::Error::new(StallError {
            report,
            message: message.clone(),
        });
        // The text is unchanged for anything matching on it…
        assert_eq!(err.to_string(), message);
        // …and the kind is recoverable without string matching.
        let typed = err
            .downcast_ref::<StallError>()
            .expect("stall errors are typed");
        assert_eq!(typed.kind(), StallKind::NoProgress);
    }

    fn progress_sample(turns: u64, tokens: u64) -> ProgressSample {
        ProgressSample {
            cumulative_tokens: tokens,
            turns,
            last_activity_age_secs: Some(0),
        }
    }

    #[test]
    fn auto_resume_policy_parses_bounds() {
        let policy = AutoResumePolicy::from_values(None, None);
        assert_eq!(policy.max_consecutive_no_progress, DEFAULT_MAX_AUTO_RESUMES);
        assert_eq!(policy.max_total_resumes, DEFAULT_MAX_TOTAL_AUTO_RESUMES);
        // Explicit values parse (with whitespace); junk falls back.
        assert_eq!(
            AutoResumePolicy::from_values(Some(" 5 "), None).max_consecutive_no_progress,
            5
        );
        assert_eq!(
            AutoResumePolicy::from_values(Some("soon"), None).max_consecutive_no_progress,
            DEFAULT_MAX_AUTO_RESUMES
        );
        let both = AutoResumePolicy::from_values(Some("2"), Some("9"));
        assert_eq!(both.max_consecutive_no_progress, 2);
        assert_eq!(both.max_total_resumes, 9);
        assert_eq!(
            AutoResumePolicy::from_values(None, Some("junk")).max_total_resumes,
            DEFAULT_MAX_TOTAL_AUTO_RESUMES
        );
    }

    #[test]
    fn resume_budget_rearms_on_progress() {
        // The hunt shape: a few productive turns, then a stall, over
        // and over. Every stall follows progress, so the budget never
        // exhausts — the flat pre-fix budget died after 3 of these.
        let policy = AutoResumePolicy::from_values(Some("3"), Some("60"));
        let mut budget = ResumeBudget::new(policy, &progress_sample(0, 0));
        for round in 1..=10u64 {
            assert!(
                budget.record_stall(
                    StallKind::StalledAfterProgress,
                    &progress_sample(round * 4, round * 1_000),
                ),
                "stall {round} after progress must resume"
            );
            assert_eq!(budget.consecutive_no_progress(), 0);
        }
        assert_eq!(budget.total_resumes(), 10);
    }

    #[test]
    fn resume_budget_exhausts_on_consecutive_no_progress() {
        // A genuinely dead session: counters never move. Exactly the
        // configured number of resumes is granted, then it stops.
        let policy = AutoResumePolicy::from_values(Some("3"), Some("60"));
        let mut budget = ResumeBudget::new(policy, &progress_sample(2, 500));
        let frozen = progress_sample(2, 500);
        assert!(budget.record_stall(StallKind::NoProgress, &frozen));
        assert!(budget.record_stall(StallKind::NoProgress, &frozen));
        assert!(budget.record_stall(StallKind::NoProgress, &frozen));
        assert!(!budget.record_stall(StallKind::NoProgress, &frozen));
        assert_eq!(budget.total_resumes(), 3);
        // Progress after exhaustion does not resurrect the invocation:
        // the run has already been handed back as failed by then, and
        // the budget is per-invocation state.
        let mut budget = ResumeBudget::new(policy, &progress_sample(0, 0));
        assert!(budget.record_stall(StallKind::NoProgress, &progress_sample(0, 0)));
        assert!(budget.record_stall(StallKind::NoProgress, &progress_sample(3, 10)));
        assert_eq!(budget.consecutive_no_progress(), 0);
    }

    #[test]
    fn resume_budget_total_cap_bounds_a_trickling_session() {
        // Progress every time, but the total cap still terminates the
        // invocation: each resume costs a full stall window.
        let policy = AutoResumePolicy::from_values(Some("3"), Some("2"));
        let mut budget = ResumeBudget::new(policy, &progress_sample(0, 0));
        assert!(budget.record_stall(StallKind::NoProgress, &progress_sample(1, 10)));
        assert!(budget.record_stall(StallKind::NoProgress, &progress_sample(2, 20)));
        assert!(!budget.record_stall(StallKind::NoProgress, &progress_sample(3, 30)));
    }

    #[test]
    fn resume_budget_never_resumes_deadlines_or_when_disabled() {
        let policy = AutoResumePolicy::from_values(None, None);
        let mut budget = ResumeBudget::new(policy, &progress_sample(0, 0));
        assert!(!budget.record_stall(StallKind::DeadlineExceeded, &progress_sample(9, 9)));
        let disabled = AutoResumePolicy::from_values(Some("0"), Some("60"));
        let mut budget = ResumeBudget::new(disabled, &progress_sample(0, 0));
        assert!(!budget.record_stall(StallKind::NoProgress, &progress_sample(9, 9)));
    }
    #[test]
    fn auto_resume_continuation_is_synthetic_and_keeps_the_brief() {
        assert!(is_auto_resume_continuation(
            AUTO_RESUME_CONTINUATION_MESSAGE
        ));
        assert!(!is_auto_resume_continuation("Hunt example.com for IDOR"));
        let continuation = auto_resume_continuation("Hunt example.com for IDOR");
        assert!(is_auto_resume_continuation(&continuation));
        // The original brief rides along so latest-task routing
        // cannot lose the hunt terms after a stall.
        assert!(continuation.contains("Hunt example.com for IDOR"));
        // Re-resuming does not nest continuations.
        assert_eq!(
            auto_resume_continuation(&continuation),
            AUTO_RESUME_CONTINUATION_MESSAGE
        );
    }

    #[test]
    fn run_record_preserves_stall_history_across_attempts() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("session.run.json");
        let mut first = RunRecord::create_at(path.clone(), "session-1", "plain").expect("record");
        first.finish("stalled", Some("no progress for 180s".to_string()));
        // Next attempt overwrites status, not history.
        let mut second = RunRecord::create_at(path.clone(), "session-1", "plain").expect("record");
        assert_eq!(second.stall_history.len(), 1);
        assert!(second.stall_history[0].contains("no progress"));
        second.finish("stalled", Some("stalled again".to_string()));
        let third = RunRecord::create_at(path, "session-1", "plain").expect("record");
        assert_eq!(third.stall_history.len(), 2);
    }
}
