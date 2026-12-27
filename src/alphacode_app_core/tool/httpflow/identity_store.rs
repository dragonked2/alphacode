//! Durable hunt identities for httpflow.
//!
//! Cookie jars, domain cookies, stored auth headers and cached
//! session identities used to be process-local: a restart silently
//! dropped every named session, and the next request went out
//! unauthenticated — read downstream as an authorization answer
//! instead of identity drift. That is the false-authz-conclusion
//! machine this module removes.
//!
//! Storage contract:
//! - One file per owner (agent session id), named by its SHA-256 so
//!   the id itself never becomes a path. Resuming the same session
//!   restores its identities; a new session starts clean — isolation
//!   is preserved, not widened.
//! - Written with `write_json_secret` (owner-only file and directory,
//!   atomic rename, hardened backup). Values are credentials: they
//!   are never logged, and load/persist failures log only a reason,
//!   never content.
//! - Bounded and validated on load (counts, name/value lengths,
//!   owner match, schema version). A corrupt or foreign file is
//!   ignored, not trusted and not deleted.
//! - Snapshots expire after 30 days: credentials at rest must not
//!   outlive the engagement by default. `clear_session` deletes the
//!   persisted copy immediately (via an empty snapshot).
//! - Opt out with `ALPHACODE_HTTPFLOW_PERSIST=0`.
//! - Concurrent processes sharing one owner: last writer wins.
//!   File locking across processes is deferred; the daemon is the
//!   normal single writer.

use super::*;
use std::path::PathBuf;

const IDENTITY_SCHEMA_VERSION: u32 = 1;
const IDENTITY_TTL_SECS: u64 = 30 * 24 * 60 * 60;
const MAX_IDENTITY_FILE_BYTES: u64 = 8 * 1024 * 1024;
const PERSIST_ENV: &str = "ALPHACODE_HTTPFLOW_PERSIST";

#[derive(Serialize, Deserialize)]
struct PersistedIdentities {
    version: u32,
    owner: String,
    saved_at_unix: u64,
    #[serde(default)]
    jars: Vec<PersistedJar>,
    #[serde(default)]
    domain_cookies: Vec<PersistedDomainCookies>,
    #[serde(default)]
    auth_headers: Vec<PersistedAuth>,
    #[serde(default)]
    observations: Vec<PersistedObservation>,
}

#[derive(Serialize, Deserialize)]
struct PersistedJar {
    session: String,
    origin: String,
    cookies: Vec<(String, String)>,
}

#[derive(Serialize, Deserialize)]
struct PersistedDomainCookies {
    session: String,
    cookies: Vec<DomainCookie>,
}

#[derive(Serialize, Deserialize)]
struct PersistedAuth {
    session: String,
    origin: String,
    header: String,
    value: String,
}

#[derive(Serialize, Deserialize)]
struct PersistedObservation {
    session: String,
    origin: String,
    observation: SessionObservation,
}

fn persist_enabled() -> bool {
    // Hermetic tests: in test builds persistence only engages when a
    // test explicitly scopes ALPHACODE_HOME (or forces the env on),
    // so fixture sessions never restore each other's jars from the
    // shared test home across runs.
    #[cfg(test)]
    if std::env::var_os("ALPHACODE_HOME").is_none() && std::env::var(PERSIST_ENV).is_err() {
        return false;
    }
    std::env::var(PERSIST_ENV)
        .map(|value| {
            !matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no"
            )
        })
        .unwrap_or(true)
}

fn identity_path(owner: &str) -> Option<PathBuf> {
    use sha2::{Digest, Sha256};
    let digest = hex::encode(Sha256::digest(owner.as_bytes()));
    crate::storage::alphacode_dir().ok().map(|dir| {
        dir.join("httpflow-identities")
            .join(format!("{digest}.json"))
    })
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|now| now.as_secs())
        .unwrap_or(0)
}

/// Human age for the restored-identity notice in `show_cookies`.
pub(super) fn format_age(age_secs: u64) -> String {
    match age_secs {
        0..=90 => "just now".to_string(),
        91..=5400 => format!("{}m", age_secs / 60),
        5401..=129_600 => format!("{}h", age_secs / 3600),
        _ => format!("{}d", age_secs / 86_400),
    }
}

/// Validate a loaded snapshot before any of it enters live state.
/// Anything out of bounds rejects the whole file: partial trust in a
/// credential store is how a tampered jar becomes a session.
fn validate_snapshot(snapshot: &PersistedIdentities, owner: &str, now: u64) -> Result<(), String> {
    if snapshot.version != IDENTITY_SCHEMA_VERSION {
        return Err(format!("unsupported schema version {}", snapshot.version));
    }
    if snapshot.owner != owner {
        return Err("owner mismatch".to_string());
    }
    if snapshot.saved_at_unix > now.saturating_add(86_400) {
        return Err("saved_at is in the future".to_string());
    }
    if now.saturating_sub(snapshot.saved_at_unix) > IDENTITY_TTL_SECS {
        return Err("expired".to_string());
    }
    if snapshot.jars.len() > MAX_HTTPFLOW_SESSION_ORIGINS
        || snapshot.domain_cookies.len() > MAX_HTTPFLOW_SESSION_ORIGINS
        || snapshot.auth_headers.len() > MAX_HTTPFLOW_SESSION_ORIGINS
        || snapshot.observations.len() > MAX_HTTPFLOW_SESSION_ORIGINS
    {
        return Err("too many entries".to_string());
    }
    for jar in &snapshot.jars {
        if jar.cookies.len() > MAX_SESSION_COOKIES {
            return Err("jar over cookie limit".to_string());
        }
        for (name, value) in &jar.cookies {
            validate_imported_cookie(name, value).map_err(|_| "invalid cookie".to_string())?;
        }
    }
    for domain in &snapshot.domain_cookies {
        if domain.cookies.len() > MAX_SESSION_COOKIES {
            return Err("domain jar over cookie limit".to_string());
        }
        for cookie in &domain.cookies {
            validate_imported_cookie(&cookie.name, &cookie.value)
                .map_err(|_| "invalid domain cookie".to_string())?;
            if cookie.domain.is_empty() || cookie.domain.contains(['/', ':', ' ', '\t']) {
                return Err("invalid cookie domain".to_string());
            }
        }
    }
    for auth in &snapshot.auth_headers {
        if auth.header.is_empty()
            || auth.header.len() > 256
            || auth.value.is_empty()
            || auth.value.len() > MAX_AUTH_TOKEN_BYTES
            || auth.value.contains(['\r', '\n'])
        {
            return Err("invalid stored auth".to_string());
        }
    }
    Ok(())
}

impl HttpFlowTool {
    pub(super) async fn mark_identities_dirty(&self, owner: &str) {
        if persist_enabled() {
            self.dirty_owners.write().await.insert(owner.to_string());
        }
    }

    /// Load this owner's persisted identities once per process.
    /// In-memory state wins on conflict (a load racing a live
    /// mutation must not roll the jar back).
    pub(super) async fn ensure_identities_loaded(&self, owner: &str) {
        if !persist_enabled() {
            return;
        }
        {
            let mut loaded = self.loaded_owners.write().await;
            if !loaded.insert(owner.to_string()) {
                return;
            }
        }
        let Some(path) = identity_path(owner) else {
            return;
        };
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => return, // no snapshot: the common first run
        };
        if !metadata.file_type().is_file() || metadata.len() > MAX_IDENTITY_FILE_BYTES {
            crate::logging::warn(
                "httpflow: persisted identity file is not a bounded regular file; ignoring it",
            );
            return;
        }
        let snapshot: PersistedIdentities = match std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        {
            Some(snapshot) => snapshot,
            None => {
                crate::logging::warn(
                    "httpflow: persisted identity file is unreadable/corrupt; starting clean",
                );
                return;
            }
        };
        if let Err(reason) = validate_snapshot(&snapshot, owner, now_unix()) {
            if reason == "expired" {
                let _ = std::fs::remove_file(&path);
                let _ = crate::storage::prune_backup(&path);
                crate::logging::info(
                    "httpflow: persisted identities expired (30d); deleted, starting clean",
                );
            } else {
                crate::logging::warn(&format!(
                    "httpflow: persisted identities rejected ({reason}); starting clean"
                ));
            }
            return;
        }
        let saved_at = snapshot.saved_at_unix;
        let mut restored = 0usize;
        {
            let mut sessions = self.sessions.write().await;
            for jar in snapshot.jars {
                if jar.cookies.is_empty() {
                    continue;
                }
                let key = (owner.to_string(), jar.session, jar.origin);
                if !sessions.contains_key(&key) && sessions.len() < MAX_HTTPFLOW_SESSION_ORIGINS {
                    restored += jar.cookies.len();
                    sessions.insert(
                        key,
                        Arc::new(RwLock::new(jar.cookies.into_iter().collect())),
                    );
                }
            }
        }
        {
            let mut domain = self.domain_cookies.write().await;
            for entry in snapshot.domain_cookies {
                domain
                    .entry((owner.to_string(), entry.session))
                    .or_insert(entry.cookies);
            }
        }
        {
            let mut auth = self.auth_headers.write().await;
            for entry in snapshot.auth_headers {
                auth.entry((owner.to_string(), entry.session, entry.origin))
                    .or_insert((entry.header, entry.value));
            }
        }
        {
            let mut observations = self.observations.write().await;
            for entry in snapshot.observations {
                observations
                    .entry((owner.to_string(), entry.session, entry.origin))
                    .or_insert(entry.observation);
            }
        }
        if restored > 0 {
            self.restored_at
                .write()
                .await
                .insert(owner.to_string(), saved_at);
            crate::logging::info(&format!(
                "httpflow: restored {restored} persisted cookie(s) for this session \
                 (saved {} ago); verify identity before authz conclusions",
                format_age(now_unix().saturating_sub(saved_at))
            ));
        }
    }

    /// Snapshot this owner's identities if anything changed since the
    /// last persist. Best-effort: a failed write logs and keeps the
    /// in-memory state authoritative for this process.
    pub(super) async fn persist_identities_if_dirty(&self, owner: &str) {
        if !persist_enabled() {
            return;
        }
        if !self.dirty_owners.write().await.remove(owner) {
            return;
        }
        let Some(path) = identity_path(owner) else {
            return;
        };
        let snapshot = self.snapshot_identities(owner).await;
        let empty = snapshot.jars.iter().all(|jar| jar.cookies.is_empty())
            && snapshot.domain_cookies.is_empty()
            && snapshot.auth_headers.is_empty();
        if empty {
            // clear_session (or everything cleared): the persisted
            // copy and its backup go too, or the identity resurrects.
            let _ = std::fs::remove_file(&path);
            let _ = crate::storage::prune_backup(&path);
            self.restored_at.write().await.remove(owner);
            return;
        }
        match serde_json::to_vec(&snapshot) {
            Ok(bytes) if bytes.len() as u64 <= MAX_IDENTITY_FILE_BYTES => {
                if let Err(error) = crate::storage::write_json_secret(&path, &snapshot) {
                    crate::logging::warn(&format!(
                        "httpflow: could not persist identities ({error}); \
                         they will not survive a restart"
                    ));
                }
            }
            _ => crate::logging::warn(
                "httpflow: identity snapshot exceeds the persistence size cap; not persisted",
            ),
        }
    }

    async fn snapshot_identities(&self, owner: &str) -> PersistedIdentities {
        let mut jars = Vec::new();
        {
            let sessions = self.sessions.read().await;
            let matching: Vec<_> = sessions
                .iter()
                .filter(|((session_owner, _, _), _)| session_owner == owner)
                .map(|((_, session, origin), jar)| {
                    (session.clone(), origin.clone(), Arc::clone(jar))
                })
                .collect();
            drop(sessions);
            for (session, origin, jar) in matching {
                let cookies: Vec<(String, String)> = jar
                    .read()
                    .await
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                if !cookies.is_empty() {
                    jars.push(PersistedJar {
                        session,
                        origin,
                        cookies,
                    });
                }
            }
        }
        let domain_cookies = self
            .domain_cookies
            .read()
            .await
            .iter()
            .filter(|((session_owner, _), _)| session_owner == owner)
            .map(|((_, session), cookies)| PersistedDomainCookies {
                session: session.clone(),
                cookies: cookies.clone(),
            })
            .collect();
        let auth_headers = self
            .auth_headers
            .read()
            .await
            .iter()
            .filter(|((session_owner, _, _), _)| session_owner == owner)
            .map(|((_, session, origin), (header, value))| PersistedAuth {
                session: session.clone(),
                origin: origin.clone(),
                header: header.clone(),
                value: value.clone(),
            })
            .collect();
        let observations = self
            .observations
            .read()
            .await
            .iter()
            .filter(|((session_owner, _, _), _)| session_owner == owner)
            .map(|((_, session, origin), observation)| PersistedObservation {
                session: session.clone(),
                origin: origin.clone(),
                observation: observation.clone(),
            })
            .collect();
        PersistedIdentities {
            version: IDENTITY_SCHEMA_VERSION,
            owner: owner.to_string(),
            saved_at_unix: now_unix(),
            jars,
            domain_cookies,
            auth_headers,
            observations,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(owner: &str, saved_at: u64) -> PersistedIdentities {
        PersistedIdentities {
            version: IDENTITY_SCHEMA_VERSION,
            owner: owner.to_string(),
            saved_at_unix: saved_at,
            jars: vec![PersistedJar {
                session: "actor-a".into(),
                origin: "https://example.test".into(),
                cookies: vec![("sid".into(), "abc123".into())],
            }],
            domain_cookies: Vec::new(),
            auth_headers: vec![PersistedAuth {
                session: "actor-a".into(),
                origin: "https://example.test".into(),
                header: "Authorization".into(),
                value: "Bearer token".into(),
            }],
            observations: Vec::new(),
        }
    }

    #[test]
    fn snapshot_validation_rejects_foreign_expired_and_invalid() {
        let now = 2_000_000_000;
        assert!(validate_snapshot(&snapshot("owner-1", now - 60), "owner-1", now).is_ok());
        assert!(validate_snapshot(&snapshot("owner-1", now - 60), "owner-2", now).is_err());
        assert_eq!(
            validate_snapshot(
                &snapshot("owner-1", now - IDENTITY_TTL_SECS - 1),
                "owner-1",
                now
            ),
            Err("expired".to_string())
        );
        let mut bad = snapshot("owner-1", now);
        bad.jars[0].cookies.push(("bad name".into(), "x".into()));
        assert!(validate_snapshot(&bad, "owner-1", now).is_err());
        let mut bad = snapshot("owner-1", now);
        bad.auth_headers[0].value = "Bearer x\r\nInjected: 1".into();
        assert!(validate_snapshot(&bad, "owner-1", now).is_err());
    }

    #[test]
    fn snapshot_round_trips_through_json() {
        let original = snapshot("owner-1", 1_700_000_000);
        let bytes = serde_json::to_vec(&original).unwrap();
        let restored: PersistedIdentities = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(restored.jars[0].cookies[0].0, "sid");
        assert_eq!(restored.auth_headers[0].header, "Authorization");
        assert_eq!(format_age(30), "just now");
        assert_eq!(format_age(3 * 3600), "3h");
        assert_eq!(format_age(5 * 86_400), "5d");
    }

    /// End-to-end restart survival against a temp ALPHACODE_HOME:
    /// import + set_auth in one tool instance, a fresh instance (the
    /// restart) sees the same jar/auth, clear deletes the file.
    #[tokio::test]
    async fn identities_survive_a_fresh_tool_instance_and_clear_deletes() {
        let _guard = crate::storage::lock_test_env();
        let home = tempfile::tempdir().unwrap();
        let prior = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", home.path());
        let owner = format!("identity-test-{}", uuid::Uuid::new_v4());
        let ctx = ToolContext {
            session_id: owner.clone(),
            message_id: "test".into(),
            tool_call_id: "test".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::super::ToolExecutionMode::Direct,
        };
        let tool = HttpFlowTool::new();
        tool.execute(
            json!({
                "action": "import_cookies",
                "session": "actor-a",
                "url": "https://example.test/login",
                "import_cookies": [{"name": "sid", "value": "abc123"}]
            }),
            ctx.clone(),
        )
        .await
        .unwrap();
        tool.execute(
            json!({
                "action": "set_auth",
                "session": "actor-a",
                "url": "https://example.test/",
                "auth_token": "token-value"
            }),
            ctx.clone(),
        )
        .await
        .unwrap();
        let path = identity_path(&owner).unwrap();
        assert!(path.exists(), "snapshot written");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "identity file must be owner-only");
        }

        // The restart: a brand-new tool instance, same owner session.
        let restarted = HttpFlowTool::new();
        let shown = restarted
            .execute(
                json!({"action": "show_cookies", "session": "actor-a"}),
                ctx.clone(),
            )
            .await
            .unwrap();
        assert!(shown.output.contains("sid"), "{}", shown.output);
        assert!(
            shown.output.contains("identity_restored"),
            "restored state must be announced: {}",
            shown.output
        );
        assert!(
            !shown.output.contains("abc123"),
            "values stay redacted: {}",
            shown.output
        );
        assert!(
            restarted.auth_headers.read().await.contains_key(&(
                owner.clone(),
                "actor-a".into(),
                "https://example.test".into()
            )),
            "stored auth restored"
        );

        restarted
            .execute(
                json!({"action": "clear_session", "session": "actor-a"}),
                ctx,
            )
            .await
            .unwrap();
        assert!(!path.exists(), "clear deletes the persisted copy");
        assert!(
            !crate::storage::backup_path(&path).exists(),
            "and its backup"
        );

        match prior {
            Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_HOME", value),
            None => crate::alphacode_core::env::remove_var("ALPHACODE_HOME"),
        }
    }
}
