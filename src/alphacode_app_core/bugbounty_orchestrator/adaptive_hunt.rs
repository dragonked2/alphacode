//! Evidence-ranked hypothesis scheduling.
//!
//! The hunt is a sequence of *questions*, not a list of jobs: rank the open
//! questions by expected value, run the best ones, let their evidence reshape
//! the ranking, repeat.
//!
//! What this module adds is that more than one question may be in flight at a
//! time. The loop used to be strictly serial — one task, await, next — which
//! left the whole target idle between waves: a single `httpx` sweep is one
//! process doing its own internal parallelism, so serializing at the
//! orchestration layer bought latency and nothing else. A hunt with ~40 planned
//! tasks at 30–900 s each spent most of its wall clock with zero work in flight.
//!
//! Concurrency is bounded and structured, not a `for_each_concurrent` over the
//! whole graph. Three invariants make the window safe and keep the ledger
//! honest:
//!
//! * **Dependencies are resolved inside the window.** A candidate whose
//!   prerequisite is also queued in this window is deferred one window: it
//!   would otherwise hydrate from a seed its prerequisite has not produced yet.
//! * **Governor budget is reserved before dispatch.** A class cannot slip extra
//!   attempts in by being bundled with other work; the window is capped by what
//!   each queued class still has left before its signal-less hard stop.
//! * **Outcomes are applied in dispatch order, not completion order.** Governor
//!   streaks, trial records and follow-ups are therefore a deterministic
//!   function of what ran, even though the wall-clock completion order is not.
//!
//! Signal attribution is per task, from that task's own result text. The serial
//! loop compared the global surface snapshot before and after its single task,
//! which worked only because nothing else could run concurrently. In a window,
//! that comparison would credit one task's discovery to every sibling and reset
//! governors for classes that found nothing — turning the anti-brute-force
//! credit into a rounding error. The global delta is therefore only used as
//! evidence when the window held a single task, where it is unambiguous.
use super::*;
use crate::alphacode_security_core::hunt_strategy::{
    HuntObservations, HypothesisTrial, TrialOutcome,
};
use crate::alphacode_security_core::sweep_governor::{DEFAULT_SIGNALLESS_LIMIT, SweepGovernor};
use futures::stream::{self, StreamExt};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU32, Ordering};

/// One ranked candidate considered for the next window.
struct Candidate {
    score: i64,
    task: BountyTask,
    class: String,
    fingerprint: String,
}

impl BugBountyOrchestrator {
    async fn hunt_observations(&self) -> HuntObservations {
        let mut urls: Vec<_> = self.urls.read().await.iter().cloned().collect();
        let mut services: Vec<_> = self.services.read().await.values().cloned().collect();
        urls.sort();
        services.sort();
        HuntObservations { urls, services }
    }

    /// How many hypothesis tasks may be in flight at once.
    pub fn max_in_flight_hypotheses(&self) -> usize {
        (self.max_in_flight.load(Ordering::SeqCst) as usize).max(1)
    }

    /// Set the in-flight ceiling. Zero clamps to one, so the scheduler degrades
    /// to the historical serial behaviour instead of deadlocking.
    pub fn set_max_in_flight_hypotheses(&self, value: u32) {
        self.max_in_flight.store(value.max(1), Ordering::SeqCst);
    }

    /// Peak number of hypothesis tasks observed in flight during this run.
    ///
    /// This is what turns "the scheduler overlaps work" into a measurement
    /// instead of a claim.
    pub fn peak_in_flight_hypotheses(&self) -> u32 {
        self.in_flight.peak()
    }

    /// Reset the peak counter so a caller can measure one phase at a time.
    pub fn reset_peak_in_flight_hypotheses(&self) {
        self.in_flight.reset_peak();
    }

    /// Form, rank, test and revise questions. New discoveries and follow-ups
    /// participate immediately; an unchanged dead end is not retried.
    ///
    /// The returned order is dispatch order — the order candidates were ranked
    /// and launched — not completion order, so it is reproducible across runs.
    pub async fn execute_hypothesis_tasks<F, Fut>(
        &self,
        executor: F,
    ) -> Vec<(String, Result<String>)>
    where
        F: Fn(&BountyTask) -> Fut,
        Fut: std::future::Future<Output = Result<String>>,
    {
        self.execute_hypothesis_tasks_checkpointed(executor, || async { Ok(()) })
            .await
    }

    pub async fn execute_hypothesis_tasks_checkpointed<F, Fut, C, CFut>(
        &self,
        executor: F,
        checkpoint: C,
    ) -> Vec<(String, Result<String>)>
    where
        F: Fn(&BountyTask) -> Fut,
        Fut: std::future::Future<Output = Result<String>>,
        C: Fn() -> CFut,
        CFut: std::future::Future<Output = Result<()>>,
    {
        let mut results = Vec::new();
        // One brute-force governor per vulnerability class, keyed by
        // class name. A class whose trials keep producing zero
        // differential signal hard-stops after the governor's limit
        // (60) and is excluded from further candidate selection: the
        // measured failure was ~19,600 unanchored token-format
        // requests in a single session. The governor's anchor is the
        // class's differential question — the oracle that makes a
        // right guess distinguishable from a wrong one.
        let mut governors: HashMap<String, SweepGovernor> = HashMap::new();
        let mut stopped_classes: HashSet<String> = HashSet::new();
        // Per-task retry cooldowns, mirroring the phase loop: a failed
        // scanner task re-enters a window only after its error-class
        // backoff (`note_failed_attempts` returns the delays), while
        // independent ready tasks keep running. This path used to
        // discard the delays, so a rate-limited/timed-out scanner was
        // instantly requeued at full width — amplifying exactly the
        // failure being retried.
        let mut cooldown_until: HashMap<String, tokio::time::Instant> = HashMap::new();
        loop {
            self.replan_from_gaps().await;
            self.adapt_pending_priorities().await;
            let observations = self.hunt_observations().await;
            let rules = self.program_rules.read().await.clone();
            let evidence =
                serde_json::json!({"urls": observations.urls, "services": observations.services});
            let evidence_fingerprint = hex::encode(Sha256::digest(evidence.to_string().as_bytes()));

            cooldown_until.retain(|_, until| *until > tokio::time::Instant::now());
            let (chosen, deferred_dependency, deferred_governor, cooldown_wait) = self
                .select_window(
                    &observations,
                    &rules,
                    &evidence_fingerprint,
                    &governors,
                    &stopped_classes,
                    &cooldown_until,
                )
                .await;
            if chosen.is_empty() {
                // Everything otherwise-ready is cooling down: wait for
                // the earliest backoff to expire instead of declaring
                // the hunt finished with retries still owed.
                if let Some(wait) = cooldown_wait {
                    tokio::time::sleep(wait).await;
                    continue;
                }
                break;
            }
            if deferred_dependency > 0 || deferred_governor > 0 {
                crate::alphacode_logging::debug(&format!(
                    "hypothesis window: {} dispatched, {} deferred on an in-window dependency, \
                     {} deferred on governor budget",
                    chosen.len(),
                    deferred_dependency,
                    deferred_governor
                ));
            }

            // The surfaces this window started from. A task earns signal from
            // URLs its own result introduces relative to this snapshot.
            let pre_window_surface: HashSet<String> = observations
                .urls
                .iter()
                .chain(observations.services.iter())
                .cloned()
                .collect();
            *self.current_phase.write().await = chosen[0].task.phase;

            let batch = self.dispatch_window(chosen, &executor).await;

            // Outcome bookkeeping runs in dispatch order, so the ledger is a
            // deterministic function of what was dispatched.
            let single_task_window = batch.len() == 1;
            let mut wave: Vec<(String, Result<String>)> = Vec::with_capacity(batch.len());
            for (candidate, mut result) in batch {
                if let Ok(text) = &result {
                    let recording = if text.contains(PARTIAL_COVERAGE_MARKER) {
                        self.record_partial_task(&candidate.task.id, text.clone())
                            .await
                    } else {
                        self.complete_task(&candidate.task.id, text.clone()).await
                    };
                    if let Err(error) = recording {
                        result = Err(error);
                    }
                }
                let question = observations.question(&candidate.class, &candidate.task.description);
                // Does this trial carry differential signal?
                //
                // Primary evidence is the task's own output introducing a URL
                // the window had not seen. Fallback: when the window held one
                // task, any surface growth is unambiguously attributable to it,
                // which also covers executors that record surface directly
                // rather than through returned text.
                let introduced = result
                    .as_ref()
                    .map(|text| introduces_new_surface(text, &pre_window_surface))
                    .unwrap_or(false);
                let surface_grew = if single_task_window {
                    let now = self.hunt_observations().await;
                    now.urls != observations.urls || now.services != observations.services
                } else {
                    false
                };
                let outcome = if result.is_err() {
                    TrialOutcome::ExecutionFailed
                } else if introduced || surface_grew {
                    TrialOutcome::UsefulEvidence
                } else {
                    TrialOutcome::NoDiscriminatingEvidence
                };
                let summary = match &result {
                    Ok(text) => text.chars().take(500).collect(),
                    Err(error) => error.to_string(),
                };
                // Charge the class's brute-force governor: a trial counts
                // as signal only when it produced useful evidence. Sixty
                // consecutive signal-less trials hard-stop the class — the
                // mechanism is wrong, not the candidate list, and further
                // trials of that class are excluded from selection.
                let signal = outcome == TrialOutcome::UsefulEvidence;
                let governor = governors.entry(candidate.class.clone()).or_insert_with(|| {
                    let mut governor = SweepGovernor::new(candidate.class.clone());
                    governor.set_anchor(question.clone());
                    governor
                });
                if governor.record_attempt(signal)
                    == crate::alphacode_security_core::sweep_governor::GovernorVerdict::HardStop
                {
                    stopped_classes.insert(candidate.class.clone());
                    crate::alphacode_logging::warn(&format!(
                        "sweep governor hard-stopped class '{}' after {} signal-less trials; \
                         resuming it requires a new hypothesis, not more candidates",
                        candidate.class, governor.signalless_streak
                    ));
                }
                self.hypothesis_trials.write().await.insert(
                    candidate.fingerprint,
                    HypothesisTrial {
                        task_id: candidate.task.id.clone(),
                        question,
                        outcome,
                        evidence_fingerprint: evidence_fingerprint.clone(),
                        result_summary: summary,
                    },
                );
                wave.push((candidate.task.id, result));
            }

            self.record_task_outcomes(&wave).await;
            let retry_delays = self.note_failed_attempts(&wave).await;
            for (id, delay) in &retry_delays {
                cooldown_until.insert(id.clone(), tokio::time::Instant::now() + *delay);
            }
            self.plan_followup_tasks().await;

            results.extend(wave);
            if let Err(error) = checkpoint().await {
                results.push(("hypothesis_checkpoint".into(), Err(error)));
                break;
            }
        }
        final_results_by_task(results)
    }

    /// Rank the open questions and choose the next window to dispatch.
    ///
    /// Walks the ranked list once, taking a candidate when the window is not
    /// full, its dependencies are satisfied *and* not also queued in this
    /// window, and its class still has signal-less budget left after everything
    /// already queued for that class. Candidates still in retry cooldown
    /// are excluded; the earliest remaining cooldown is returned so the
    /// caller can wait it out when nothing else is ready. Returns the
    /// chosen candidates with the counts deferred for each reason, so a
    /// caller can report why work is waiting instead of showing it as
    /// unscheduled.
    async fn select_window(
        &self,
        observations: &HuntObservations,
        rules: &crate::alphacode_security_core::hunt_strategy::ProgramRules,
        evidence_fingerprint: &str,
        governors: &HashMap<String, SweepGovernor>,
        stopped_classes: &HashSet<String>,
        cooldown_until: &HashMap<String, tokio::time::Instant>,
    ) -> (Vec<Candidate>, usize, usize, Option<std::time::Duration>) {
        let history = self.hypothesis_trials.read().await;
        // Payoff/priority are pure functions of (observations, rules,
        // class, tool) — fixed for this whole selection — but each
        // call re-joins and lowercases every observed URL/service
        // and rebuilds the rule word sets. Memoize per window:
        // candidates sharing a class/tool (the common case) pay once.
        let mut payoff_cache: HashMap<(String, String), i64> = HashMap::new();
        let mut adjustment_cache: HashMap<String, i64> = HashMap::new();
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut cooldown_wait: Option<std::time::Duration> = None;
        let now = tokio::time::Instant::now();
        for task in self.get_ready_tasks().await {
            let class = vuln_class_for_task(&task.id).unwrap_or_else(|| task.tool.clone());
            if stopped_classes.contains(&class) {
                continue;
            }
            if let Some(until) = cooldown_until.get(&task.id)
                && *until > now
            {
                let wait = until.saturating_duration_since(now);
                cooldown_wait = Some(cooldown_wait.map_or(wait, |earliest| earliest.min(wait)));
                continue;
            }
            let fingerprint = hex::encode(Sha256::digest(
                format!(
                    "{}:{}:{}:{}",
                    task.id, task.params, task.retry_count, evidence_fingerprint
                )
                .as_bytes(),
            ));
            if history.contains_key(&fingerprint) {
                continue;
            }
            let payoff = *payoff_cache
                .entry((class.clone(), task.tool.clone()))
                .or_insert_with(|| observations.payoff(&class, &task.tool));
            let adjustment = *adjustment_cache
                .entry(class.clone())
                .or_insert_with(|| rules.priority_adjustment(&class));
            let score = payoff + adjustment - i64::from(task.priority);
            candidates.push(Candidate {
                score,
                task,
                class,
                fingerprint,
            });
        }
        drop(history);
        candidates.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.task.estimated_duration.cmp(&b.task.estimated_duration))
                .then_with(|| a.task.id.cmp(&b.task.id))
        });

        let width = self.max_in_flight_hypotheses();
        let mut chosen: Vec<Candidate> = Vec::new();
        let mut queued_ids: HashSet<String> = HashSet::new();
        let mut queued_per_class: HashMap<String, usize> = HashMap::new();
        let mut deferred_dependency = 0usize;
        let mut deferred_governor = 0usize;
        for candidate in candidates {
            if chosen.len() >= width {
                break;
            }
            if candidate
                .task
                .dependencies
                .iter()
                .any(|dep| queued_ids.contains(dep))
            {
                deferred_dependency += 1;
                continue;
            }
            let already_queued = queued_per_class.get(&candidate.class).copied().unwrap_or(0);
            let budget = governors
                .get(&candidate.class)
                .map(SweepGovernor::attempts_remaining)
                .unwrap_or(DEFAULT_SIGNALLESS_LIMIT);
            if already_queued >= budget {
                deferred_governor += 1;
                continue;
            }
            queued_per_class.insert(candidate.class.clone(), already_queued + 1);
            queued_ids.insert(candidate.task.id.clone());
            chosen.push(candidate);
        }
        (
            chosen,
            deferred_dependency,
            deferred_governor,
            cooldown_wait,
        )
    }

    /// Run the window concurrently, returning results in dispatch order.
    ///
    /// `buffer_unordered` keeps at most `max_in_flight_hypotheses()` futures
    /// alive and yields each as it finishes; the dispatch index travels with
    /// the future so the pairing can be restored deterministically.
    async fn dispatch_window<F, Fut>(
        &self,
        chosen: Vec<Candidate>,
        executor: &F,
    ) -> Vec<(Candidate, Result<String>)>
    where
        F: Fn(&BountyTask) -> Fut,
        Fut: std::future::Future<Output = Result<String>>,
    {
        let width = self.max_in_flight_hypotheses();
        let meter = &self.in_flight;
        let indexed: Vec<(usize, BountyTask)> = chosen
            .iter()
            .enumerate()
            .map(|(index, candidate)| (index, candidate.task.clone()))
            .collect();
        let total = indexed.len();
        let completed: Vec<(usize, Result<String>)> = stream::iter(indexed)
            .map(|(index, task)| async move {
                let _guard = meter.guard();
                // Panic boundary: one task panicking must fail that
                // task, not unwind the whole hunt window (and every
                // sibling result with it). The checkpoint after the
                // window then still runs.
                let result = match crate::alphacode_core::panic_util::catch_unwind_suppressed(
                    executor(&task),
                )
                .await
                {
                    Ok(result) => result,
                    Err(payload) => Err(anyhow::anyhow!(
                        "task {} panicked and was isolated: {}",
                        task.id,
                        crate::alphacode_core::panic_util::panic_payload_to_string(
                            payload.as_ref()
                        )
                    )),
                };
                (index, result)
            })
            .buffer_unordered(width)
            .collect()
            .await;

        let mut by_index: std::collections::BTreeMap<usize, Result<String>> =
            completed.into_iter().collect();
        debug_assert_eq!(by_index.len(), total);
        chosen
            .into_iter()
            .enumerate()
            .map(|(index, candidate)| {
                let result = by_index.remove(&index).unwrap_or_else(|| {
                    Err(anyhow::anyhow!(
                        "window dispatch produced no result for task {}",
                        candidate.task.id
                    ))
                });
                (candidate, result)
            })
            .collect()
    }
}

/// Live in-flight counter plus its high-water mark.
///
/// `current` is decremented when a dispatched future completes; `peak` is never
/// decremented, so it records the widest window the scheduler actually reached.
/// That number is what makes "the scheduler overlaps work" a measurement rather
/// than a claim — [`BugBountyOrchestrator::peak_in_flight_hypotheses`] exposes it.
#[derive(Debug, Default)]
pub(super) struct InFlightMeter {
    current: AtomicU32,
    peak: AtomicU32,
}

impl InFlightMeter {
    /// Enter the window, returning a guard that leaves it on drop.
    pub(super) fn guard(&self) -> InFlightGuard<'_> {
        let now = self.current.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        InFlightGuard { meter: self }
    }

    pub(super) fn peak(&self) -> u32 {
        self.peak.load(Ordering::SeqCst)
    }

    pub(super) fn reset_peak(&self) {
        self.peak.store(0, Ordering::SeqCst);
    }
}

/// Leaves the in-flight window when the dispatched future finishes.
pub(super) struct InFlightGuard<'a> {
    meter: &'a InFlightMeter,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.meter.current.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Does this result text name a URL the window had not seen?
fn introduces_new_surface(result_text: &str, pre_window_surface: &HashSet<String>) -> bool {
    for token in result_text.split_whitespace() {
        let token = token.trim_matches(|c: char| {
            matches!(
                c,
                ',' | ';' | '"' | '\'' | ')' | '(' | '[' | ']' | '<' | '>'
            )
        });
        if (token.starts_with("http://") || token.starts_with("https://"))
            && !pre_window_surface.contains(token)
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    fn task(id: &str, phase: BountyPhase) -> BountyTask {
        BountyTask {
            id: id.into(),
            name: id.into(),
            description: "Test ownership across identities".into(),
            tool: "skill_manage".into(),
            params: serde_json::json!({}),
            phase,
            completed: false,
            result: None,
            dependencies: vec![],
            priority: 100,
            estimated_duration: 1,
            retry_count: 0,
            max_retries: 0,
        }
    }

    #[tokio::test]
    async fn payoff_can_select_later_phase_before_low_value_recon() {
        let hunt = BugBountyOrchestrator::new("local.test");
        hunt.record_url("https://local.test/api/orders/2?user_id=2")
            .await;
        {
            let mut tasks = hunt.tasks.write().await;
            tasks.insert(
                "scan_idor".into(),
                task("scan_idor", BountyPhase::Exploitation),
            );
            tasks.insert("recon".into(), task("recon", BountyPhase::Reconnaissance));
        }
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = calls.clone();
        hunt.execute_hypothesis_tasks(move |task| {
            recorded.lock().unwrap().push(task.id.clone());
            async { Ok("No differential effect observed".into()) }
        })
        .await;
        assert_eq!(calls.lock().unwrap()[0], "scan_idor");
        assert_eq!(hunt.hypothesis_trials.read().await.len(), 2);
    }

    #[tokio::test]
    async fn a_terminally_failed_dependency_releases_its_dependents() {
        // Regression (v1.1.36 Juice Shop benchmark): five recon tasks
        // failed permanently and all fifteen downstream tasks starved —
        // a dependency that can never complete must release its
        // dependents, which then run on seed-built inputs and fail
        // honestly only if even those are impossible.
        let hunt = BugBountyOrchestrator::new("http://127.0.0.1:3000");
        {
            let mut tasks = hunt.tasks.write().await;
            let mut recon = task("recon_subfinder", BountyPhase::Reconnaissance);
            recon.tool = "subfinder".into();
            tasks.insert("recon_subfinder".into(), recon);
            let mut surface = task("surface_httpx", BountyPhase::AttackSurfaceMapping);
            surface.tool = "httpx".into();
            surface.dependencies = vec!["recon_subfinder".into()];
            tasks.insert("surface_httpx".into(), surface);
        }
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = calls.clone();
        hunt.execute_hypothesis_tasks(move |task| {
            recorded.lock().unwrap().push(task.id.clone());
            let id = task.id.clone();
            async move {
                if id == "recon_subfinder" {
                    Err(anyhow::anyhow!(
                        "invalid domain `http://127.0.0.1:3000`: only letters, digits, `.`, `-`, `_` and `*` are allowed"
                    ))
                } else {
                    Ok("http://127.0.0.1:3000".to_string())
                }
            }
        })
        .await;
        let calls = calls.lock().unwrap();
        assert!(
            calls.contains(&"surface_httpx".to_string()),
            "dependent must run after its dependency fails terminally; calls: {calls:?}"
        );
    }

    #[tokio::test]
    async fn governor_hard_stops_a_class_after_sixty_signalless_trials() {
        // Measured failure (AlphaBench post-mortem, 2026-12-08):
        // ~19,600 unanchored token-format requests with zero signal.
        // Sixty consecutive no-signal trials of one class must stop
        // that class; a trial that produces evidence resets the count.
        let hunt = BugBountyOrchestrator::new("local.test");
        {
            let mut tasks = hunt.tasks.write().await;
            for n in 0..61 {
                tasks.insert(
                    format!("sweep_{n:02}"),
                    task(&format!("sweep_{n:02}"), BountyPhase::Exploitation),
                );
            }
        }
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = calls.clone();
        hunt.execute_hypothesis_tasks(move |task| {
            recorded.lock().unwrap().push(task.id.clone());
            async { Ok("No differential effect observed".into()) }
        })
        .await;
        let calls_len = calls.lock().unwrap().len();
        let calls_snapshot = calls.lock().unwrap().clone();
        assert_eq!(
            calls_len, 60,
            "the 61st signal-less trial of the class must never run: {calls_snapshot:?}"
        );
        assert_eq!(hunt.hypothesis_trials.read().await.len(), 60);
    }

    #[tokio::test]
    async fn signal_resets_a_class_governor_streak() {
        let hunt = std::sync::Arc::new(BugBountyOrchestrator::new("local.test"));
        {
            let mut tasks = hunt.tasks.write().await;
            for n in 0..3 {
                tasks.insert(
                    format!("sweep_{n:02}"),
                    task(&format!("sweep_{n:02}"), BountyPhase::Exploitation),
                );
            }
        }
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = calls.clone();
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter2 = counter.clone();
        let hunt2 = hunt.clone();
        hunt.execute_hypothesis_tasks(move |task| {
            recorded.lock().unwrap().push(task.id.clone());
            let n = counter2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let hunt = hunt2.clone();
            async move {
                // The second trial discovers a URL: useful evidence,
                // which resets the class governor's streak.
                if n == 1 {
                    hunt.record_url("https://local.test/api/orders/2?user_id=2")
                        .await;
                }
                Ok("No differential effect observed".into())
            }
        })
        .await;
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 3, "all three trials run: {calls:?}");
    }

    #[tokio::test]
    async fn an_unchanged_failed_experiment_is_not_replayed() {
        let hunt = BugBountyOrchestrator::new("local.test");
        hunt.tasks.write().await.insert(
            "scan_idor".into(),
            task("scan_idor", BountyPhase::Exploitation),
        );
        let first = hunt
            .execute_hypothesis_tasks(|_| async {
                Err(anyhow::anyhow!("no valid differential oracle"))
            })
            .await;
        assert_eq!(first.len(), 1);
        let second = hunt
            .execute_hypothesis_tasks(|_| async { Err(anyhow::anyhow!("dead end replayed")) })
            .await;
        assert!(second.is_empty());
        assert_eq!(hunt.hypothesis_trials.read().await.len(), 1);
    }

    #[tokio::test]
    async fn a_panicking_task_fails_alone_and_the_window_survives() {
        let hunt = BugBountyOrchestrator::new("local.test");
        {
            let mut tasks = hunt.tasks.write().await;
            tasks.insert("boom".into(), task("boom", BountyPhase::Exploitation));
            tasks.insert("fine".into(), task("fine", BountyPhase::Exploitation));
        }
        let results = hunt
            .execute_hypothesis_tasks(|task| {
                let id = task.id.clone();
                async move {
                    if id == "boom" {
                        panic!("synthetic task panic");
                    }
                    Ok("https://local.test/found".to_string())
                }
            })
            .await;
        let boom = results
            .iter()
            .find(|(id, _)| id == "boom")
            .expect("boom result recorded, not unwound");
        let error = boom.1.as_ref().expect_err("panicking task fails");
        assert!(
            error.to_string().contains("panicked and was isolated"),
            "{error}"
        );
        assert!(
            results
                .iter()
                .any(|(id, result)| id == "fine" && result.is_ok()),
            "sibling task still completes: {results:?}"
        );
    }

    #[tokio::test]
    async fn a_failed_scanner_waits_out_its_backoff_before_retrying() {
        // Regression: the adaptive loop discarded the retry delays
        // `note_failed_attempts` returned, instantly requeueing a
        // timed-out scanner. The retry must wait out its backoff
        // (5 test-units for a timeout) while independent work runs.
        let hunt = BugBountyOrchestrator::new("local.test");
        {
            let mut tasks = hunt.tasks.write().await;
            let mut flaky = task("flaky_httpx", BountyPhase::Reconnaissance);
            flaky.tool = "httpx".into();
            flaky.priority = 1;
            flaky.max_retries = 3;
            tasks.insert("flaky_httpx".into(), flaky);
            tasks.insert(
                "independent".into(),
                task("independent", BountyPhase::Reconnaissance),
            );
        }
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = calls.clone();
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts2 = attempts.clone();
        let results = hunt
            .execute_hypothesis_tasks(move |task| {
                recorded
                    .lock()
                    .unwrap()
                    .push((task.id.clone(), std::time::Instant::now()));
                let id = task.id.clone();
                let attempt = if id == "flaky_httpx" {
                    attempts2.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                } else {
                    usize::MAX
                };
                async move {
                    if id == "flaky_httpx" && attempt == 0 {
                        Err(anyhow::anyhow!("httpx timed out after 60s"))
                    } else {
                        Ok("No differential effect observed".into())
                    }
                }
            })
            .await;
        let calls = calls.lock().unwrap();
        let flaky_starts: Vec<std::time::Instant> = calls
            .iter()
            .filter(|(id, _)| id == "flaky_httpx")
            .map(|(_, at)| *at)
            .collect();
        assert_eq!(flaky_starts.len(), 2, "one retry: {calls:?}");
        assert!(
            calls.iter().any(|(id, _)| id == "independent"),
            "independent work still runs: {calls:?}"
        );
        let gap = flaky_starts[1].duration_since(flaky_starts[0]);
        assert!(
            gap >= std::time::Duration::from_millis(4),
            "retry must wait out its backoff, gap was {gap:?}"
        );
        assert!(
            results
                .iter()
                .any(|(id, result)| id == "flaky_httpx" && result.is_ok()),
            "retry eventually succeeds: {results:?}"
        );
    }
}
