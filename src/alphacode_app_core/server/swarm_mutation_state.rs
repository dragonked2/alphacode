use crate::alphacode_app_core::protocol::ServerEvent;
use crate::alphacode_app_core::server::durable_state::{
    elapsed_exceeds, hashed_request_key, load_json_state, now_unix_ms, save_json_state,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::{RwLock, mpsc};

const SWARM_MUTATION_DIR: &str = "alphacode-swarm-mutations";
const FINAL_STATE_TTL: Duration = Duration::from_secs(30);
const PENDING_STATE_TTL: Duration = Duration::from_secs(30 * 60);
/// Bound duplicate waiters per mutation key. The executor itself occupies
/// one slot; beyond this, duplicates get an immediate error instead of
/// accumulating unbounded sender handles behind a stuck executor.
const MAX_WAITERS_PER_KEY: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum PersistedSwarmMutationResponse {
    Done,
    AssignTask {
        task_id: String,
        target_session: String,
    },
    Error {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_after_secs: Option<u64>,
    },
    Spawn {
        new_session_id: String,
    },
}

impl PersistedSwarmMutationResponse {
    fn into_server_event(self, id: u64, session_id: &str) -> ServerEvent {
        match self {
            Self::Done => ServerEvent::Done { id },
            Self::AssignTask {
                task_id,
                target_session,
            } => ServerEvent::CommAssignTaskResponse {
                id,
                task_id,
                target_session,
            },
            Self::Error {
                message,
                retry_after_secs,
            } => ServerEvent::Error {
                id,
                message,
                retry_after_secs,
            },
            Self::Spawn { new_session_id } => ServerEvent::CommSpawnResponse {
                id,
                session_id: session_id.to_string(),
                new_session_id,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PersistedSwarmMutationState {
    pub key: String,
    pub action: String,
    pub session_id: String,
    pub created_at_unix_ms: u64,
    /// When the final response was persisted. The final-state TTL runs from
    /// completion, not creation: a mutation that itself took longer than
    /// the TTL (slow spawn/assign) must still replay for a full TTL window
    /// after finishing, or the next duplicate re-executes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_unix_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_response: Option<PersistedSwarmMutationResponse>,
}

#[derive(Clone)]
struct SwarmMutationWaiter {
    request_id: u64,
    client_event_tx: mpsc::UnboundedSender<ServerEvent>,
}

/// In-memory coordination for in-flight swarm mutations.
///
/// A single lock guards both the active-key set and the waiter map so the
/// persisted-final check, waiter registration, and active-claim in
/// [`begin_or_replay`] form one atomic step with respect to
/// [`finish_request`] draining waiters and releasing the claim. Splitting
/// these across separate locks allowed a TOCTOU where a duplicate request
/// could observe "no final state" before the original finished, then
/// register itself after the finisher had already drained waiters and
/// cleared the active claim, re-executing the whole mutation (double
/// assign/spawn).
#[derive(Default)]
struct SwarmMutationSync {
    active_keys: HashSet<String>,
    waiters: HashMap<String, Vec<SwarmMutationWaiter>>,
}

#[derive(Clone, Default)]
pub(crate) struct SwarmMutationRuntime {
    sync: Arc<RwLock<SwarmMutationSync>>,
}

/// RAII claim on an in-flight mutation. Derefs to the persisted state so
/// existing call sites keep working. If the executor future is cancelled
/// or panics before [`finish_request`], dropping the claim releases the
/// active key and answers waiters with an error instead of leaking the
/// claim for the life of the process (every later duplicate would join
/// as a waiter and never be answered).
pub(crate) struct SwarmMutationClaim {
    state: PersistedSwarmMutationState,
    runtime: SwarmMutationRuntime,
    finished: AtomicBool,
}

impl std::ops::Deref for SwarmMutationClaim {
    type Target = PersistedSwarmMutationState;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl Drop for SwarmMutationClaim {
    fn drop(&mut self) {
        if self.finished.load(Ordering::SeqCst) {
            return;
        }
        let runtime = self.runtime.clone();
        let key = self.state.key.clone();
        let release = async move {
            let waiters = {
                let mut sync = runtime.sync.write().await;
                // Only release if we still own the claim; a finisher that
                // already drained waiters removed the key itself.
                if !sync.active_keys.remove(&key) {
                    return;
                }
                sync.waiters.remove(&key).unwrap_or_default()
            };
            for waiter in waiters {
                let _ = waiter.client_event_tx.send(ServerEvent::Error {
                    id: waiter.request_id,
                    message: "Swarm mutation executor was interrupted before completing; the mutation may not have been applied. Retry the request."
                        .to_string(),
                    retry_after_secs: Some(1),
                });
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(release);
            }
            Err(_) => {
                // No runtime to release on (shutdown): the process is going
                // away, so the in-memory claim dies with it.
            }
        }
    }
}

fn is_stale(state: &PersistedSwarmMutationState) -> bool {
    if state.final_response.is_some() {
        elapsed_exceeds(
            state
                .finished_at_unix_ms
                .unwrap_or(state.created_at_unix_ms),
            FINAL_STATE_TTL,
        )
    } else {
        elapsed_exceeds(state.created_at_unix_ms, PENDING_STATE_TTL)
    }
}

pub(super) fn request_key(session_id: &str, action: &str, components: &[String]) -> String {
    hashed_request_key(session_id, action, components)
}

pub(super) fn load_state(key: &str) -> Option<PersistedSwarmMutationState> {
    load_json_state(SWARM_MUTATION_DIR, key, is_stale)
}

pub(super) fn save_state(state: &PersistedSwarmMutationState) {
    save_json_state(
        SWARM_MUTATION_DIR,
        &state.key,
        state,
        "swarm mutation state",
    )
}

pub(super) fn ensure_pending_state(
    key: &str,
    action: &str,
    session_id: &str,
) -> PersistedSwarmMutationState {
    if let Some(existing) = load_state(key) {
        return existing;
    }

    let state = PersistedSwarmMutationState {
        key: key.to_string(),
        action: action.to_string(),
        session_id: session_id.to_string(),
        created_at_unix_ms: now_unix_ms(),
        finished_at_unix_ms: None,
        final_response: None,
    };
    save_state(&state);
    state
}

pub(super) fn persist_final_response(
    state: &PersistedSwarmMutationState,
    response: PersistedSwarmMutationResponse,
) -> PersistedSwarmMutationState {
    let mut next = state.clone();
    next.finished_at_unix_ms = Some(now_unix_ms());
    next.final_response = Some(response);
    save_state(&next);
    next
}

pub(super) async fn begin_or_replay(
    runtime: &SwarmMutationRuntime,
    key: &str,
    action: &str,
    session_id: &str,
    request_id: u64,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) -> Option<SwarmMutationClaim> {
    begin_with_mode(
        runtime,
        key,
        action,
        session_id,
        request_id,
        client_event_tx,
        true,
    )
    .await
}

/// Like [`begin_or_replay`], but never replays a persisted final response.
///
/// Explicit control-driven mutations (retry/reassign/replace/salvage) must
/// re-dispatch even when an identical mutation finished moments ago: a worker
/// that fails within `FINAL_STATE_TTL` would otherwise turn the coordinator's
/// follow-up retry into a silent no-op replay. Concurrent in-flight duplicates
/// still join the active execution as waiters.
pub(super) async fn begin_or_join_in_flight(
    runtime: &SwarmMutationRuntime,
    key: &str,
    action: &str,
    session_id: &str,
    request_id: u64,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) -> Option<SwarmMutationClaim> {
    begin_with_mode(
        runtime,
        key,
        action,
        session_id,
        request_id,
        client_event_tx,
        false,
    )
    .await
}

async fn begin_with_mode(
    runtime: &SwarmMutationRuntime,
    key: &str,
    action: &str,
    session_id: &str,
    request_id: u64,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
    replay_final: bool,
) -> Option<SwarmMutationClaim> {
    {
        // Hold the sync lock across the persisted-final check, waiter
        // registration, and active-claim. If the original executor finishes
        // concurrently it either persisted the final response before we
        // loaded (we replay it here) or still holds the active claim (we
        // become a waiter that its finish drains). It can never slip fully
        // between the check and the claim, because finish drains/clears
        // under this same lock only after persisting the final state.
        let mut sync = runtime.sync.write().await;
        if replay_final
            && let Some(final_response) = load_state(key).and_then(|state| state.final_response)
        {
            let _ = client_event_tx.send(final_response.into_server_event(request_id, session_id));
            return None;
        }
        let waiters = sync.waiters.entry(key.to_string()).or_default();
        if waiters.len() >= MAX_WAITERS_PER_KEY {
            let _ = client_event_tx.send(ServerEvent::Error {
                id: request_id,
                message: format!(
                    "Too many duplicate swarm mutation requests are already waiting on this operation (max {MAX_WAITERS_PER_KEY}); retry shortly."
                ),
                retry_after_secs: Some(1),
            });
            return None;
        }
        waiters.push(SwarmMutationWaiter {
            request_id,
            client_event_tx: client_event_tx.clone(),
        });
        if !sync.active_keys.insert(key.to_string()) {
            return None;
        }
    }

    let state = if replay_final {
        ensure_pending_state(key, action, session_id)
    } else {
        // A control-driven mutation is a fresh attempt: never resurrect a
        // stale persisted final response as this attempt's state.
        let state = PersistedSwarmMutationState {
            key: key.to_string(),
            action: action.to_string(),
            session_id: session_id.to_string(),
            created_at_unix_ms: now_unix_ms(),
            finished_at_unix_ms: None,
            final_response: None,
        };
        save_state(&state);
        state
    };
    Some(SwarmMutationClaim {
        state,
        runtime: runtime.clone(),
        finished: AtomicBool::new(false),
    })
}

pub(super) async fn finish_request(
    runtime: &SwarmMutationRuntime,
    state: &SwarmMutationClaim,
    response: PersistedSwarmMutationResponse,
) {
    state.finished.store(true, Ordering::SeqCst);
    // Persist the final response BEFORE draining waiters/releasing the
    // active claim: a duplicate request that misses the drain below must be
    // able to observe the persisted final state and replay it instead of
    // re-executing the mutation.
    let persisted = persist_final_response(state, response.clone());
    let waiters = {
        let mut sync = runtime.sync.write().await;
        let waiters = sync.waiters.remove(&persisted.key).unwrap_or_default();
        sync.active_keys.remove(&persisted.key);
        waiters
    };
    for waiter in waiters {
        let _ = waiter.client_event_tx.send(
            response
                .clone()
                .into_server_event(waiter.request_id, &persisted.session_id),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(created_ms: u64, finished_ms: Option<u64>) -> PersistedSwarmMutationState {
        PersistedSwarmMutationState {
            key: "k".into(),
            action: "spawn".into(),
            session_id: "s".into(),
            created_at_unix_ms: created_ms,
            finished_at_unix_ms: finished_ms,
            final_response: finished_ms.map(|_| PersistedSwarmMutationResponse::Done),
        }
    }

    #[test]
    fn final_ttl_runs_from_completion_not_creation() {
        let now = now_unix_ms();
        // Created 10 minutes ago, finished just now: still replayable.
        assert!(!is_stale(&state(now - 600_000, Some(now))));
        // Finished 31s ago: stale even though creation was recent-ish.
        assert!(is_stale(&state(now - 40_000, Some(now - 31_000))));
        // Legacy file without finished stamp falls back to creation.
        let mut legacy = state(now - 31_000, None);
        legacy.final_response = Some(PersistedSwarmMutationResponse::Done);
        assert!(is_stale(&legacy));
    }

    #[tokio::test]
    async fn dropped_claim_releases_key_and_answers_waiters() {
        let runtime = SwarmMutationRuntime::default();
        let (tx, mut rx) = mpsc::unbounded_channel::<ServerEvent>();
        let key = format!("test-claim-{}", now_unix_ms());
        let claim = begin_or_replay(&runtime, &key, "spawn", "sess", 1, &tx)
            .await
            .expect("executor claim");
        // Duplicate joins as waiter.
        assert!(
            begin_or_replay(&runtime, &key, "spawn", "sess", 2, &tx)
                .await
                .is_none()
        );
        drop(claim);
        // Executor + waiter both answered with an error, not left hanging.
        for expected_id in [1, 2] {
            let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .expect("waiter answered")
                .expect("event present");
            match event {
                ServerEvent::Error { id, .. } => assert_eq!(id, expected_id),
                other => panic!("expected error event, got {other:?}"),
            }
        }
        // Key is free: a fresh duplicate executes instead of joining a leak.
        let claim = begin_or_replay(&runtime, &key, "spawn", "sess", 3, &tx)
            .await
            .expect("fresh claim after release");
        finish_request(&runtime, &claim, PersistedSwarmMutationResponse::Done).await;
        drop(claim);
        // Finished claim drop must not send an interruption error; the
        // finish drain already delivered Done to request 3.
        let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("done delivered")
            .expect("event present");
        assert!(matches!(event, ServerEvent::Done { id: 3 }));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), rx.recv())
                .await
                .is_err(),
            "no extra event after finished claim drop"
        );
    }
}
