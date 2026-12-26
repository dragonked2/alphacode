use super::*;

#[tokio::test]
async fn workspace_download_returns_bounded_ranges_and_rejects_escape_paths() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let contents: Vec<u8> = (0..(2 * 1024 * 1024 + 37))
        .map(|index| (index % 251) as u8)
        .collect();
    std::fs::write(workspace.join("bundle.zip"), &contents).unwrap();
    let bridge = Bridge::default();

    let request_range = |offset, byte_count| BridgeRequest {
        action: "download_workspace_file".into(),
        path: Some("bundle.zip".into()),
        working_dir: Some(workspace.to_string_lossy().into_owned()),
        offset: Some(offset),
        byte_count: Some(byte_count),
        ..BridgeRequest::default()
    };
    let first = bridge.download_workspace_file(&request_range(0, 1)).await;
    assert_eq!(first["file_size"], contents.len());
    assert_eq!(
        STANDARD.decode(first["data"].as_str().unwrap()).unwrap(),
        contents[..1]
    );

    let middle = bridge
        .download_workspace_file(&request_range(1024 * 1024, 1024 * 1024 + 1))
        .await;
    assert_eq!(
        STANDARD.decode(middle["data"].as_str().unwrap()).unwrap(),
        contents[1024 * 1024..2 * 1024 * 1024]
    );
    let tail = bridge
        .download_workspace_file(&request_range((2 * 1024 * 1024) as u64, 1024))
        .await;
    assert_eq!(
        STANDARD.decode(tail["data"].as_str().unwrap()).unwrap(),
        contents[2 * 1024 * 1024..]
    );
    assert_eq!(
        bridge
            .download_workspace_file(&request_range(contents.len() as u64 + 1, 10))
            .await["ok"],
        false
    );
    let escape = BridgeRequest {
        path: Some("../outside.zip".into()),
        ..request_range(0, 10)
    };
    assert_eq!(bridge.download_workspace_file(&escape).await["ok"], false);
}

#[tokio::test]
async fn workspace_file_metadata_returns_size_without_contents_and_rejects_escape_paths() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("report.pdf"), b"sample file bytes").unwrap();
    let bridge = Bridge::default();
    let request = BridgeRequest {
        action: "workspace_file_metadata".into(),
        path: Some("report.pdf".into()),
        working_dir: Some(workspace.to_string_lossy().into_owned()),
        ..BridgeRequest::default()
    };

    let metadata = bridge.workspace_file_metadata(&request).await;
    assert_eq!(metadata["ok"], true);
    assert_eq!(metadata["file_size"], b"sample file bytes".len());
    assert!(metadata.get("data").is_none());

    let escape = BridgeRequest {
        path: Some("../outside.pdf".into()),
        ..request
    };
    assert_eq!(bridge.workspace_file_metadata(&escape).await["ok"], false);
}

/// The shortcut launcher is built and installed beside `alphacode.exe`.
/// That name also appears in `build.rs` (what gets compiled and staged) and
/// in `scripts/install.ps1` (what gets copied). If the three drift apart,
/// `alphacode gui` reports "host not found" for every packaged user while
/// the build stays green — so this test reads the other two files and fails
/// on divergence instead of restating the constant.
#[cfg(windows)]
#[test]
fn desktop_host_filename_matches_build_and_installer() {
    const DESKTOP_HOST_FILENAME: &str = "AlphaCode.Desktop.exe";
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let build_rs = std::fs::read_to_string(root.join("build.rs"))
        .expect("build.rs is part of the source tree");
    assert!(
        build_rs.contains(DESKTOP_HOST_FILENAME),
        "build.rs no longer produces {DESKTOP_HOST_FILENAME}; the GUI host \
             would not be staged beside the binary"
    );

    let installer = std::fs::read_to_string(root.join("scripts").join("install.ps1"))
        .expect("scripts/install.ps1 is part of the source tree");
    assert!(
        installer.contains(DESKTOP_HOST_FILENAME),
        "scripts/install.ps1 no longer installs {DESKTOP_HOST_FILENAME}; \
             an installed CLI would not find its GUI host"
    );

    // The release archive must include it too, or the packaged user hits the
    // same missing-host path.
    let workflow =
        std::fs::read_to_string(root.join(".github").join("workflows").join("release.yml"))
            .expect("release.yml is part of the source tree");
    assert!(
        workflow.contains(DESKTOP_HOST_FILENAME),
        "release.yml does not package {DESKTOP_HOST_FILENAME}"
    );
}

/// The GUI host is its own PE, so it needs its own structural checks.
///
/// The 1.1.21 host (`AlphaCode.Desktop.exe`, sha256 `f61b747a…`) was
/// reported malicious by 11 engines and tagged `overlay`: `build.rs`
/// appended a compiled VERSIONINFO `.res` after the last section, which left
/// a PE overlay *and* made Windows read ProductName/CompanyName/
/// LegalCopyright as empty. The guard that catches that shape —
/// `scripts/verify-pe-metadata.py` — plus the AV-trigger scan now have to run
/// against the host, not only the CLI. This test fails if either wiring is
/// dropped, so the check cannot silently regress to covering one binary.
#[cfg(windows)]
#[test]
fn release_guards_cover_the_gui_host_too() {
    const DESKTOP_HOST_FILENAME: &str = "AlphaCode.Desktop.exe";
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(
        root.join("scripts").join("verify-pe-metadata.py").is_file(),
        "scripts/verify-pe-metadata.py is missing; nothing enforces the \
             zero-overlay and complete-VERSIONINFO contract"
    );

    for entry in [
        root.join(".github").join("workflows").join("release.yml"),
        root.join("scripts").join("release-build.sh"),
    ] {
        let text = std::fs::read_to_string(&entry)
            .unwrap_or_else(|_| panic!("{} is part of the source tree", entry.display()));

        // `release.yml` names the host file literally; `release-build.sh`
        // assigns it to a shell variable (HOST=.../AlphaCode.Desktop.exe)
        // and passes "$HOST". Both are valid as long as the variable really
        // resolves to the host, so collect the variable names whose
        // assignment mentions the filename and accept either form.
        let mut host_tokens = vec![DESKTOP_HOST_FILENAME.to_string()];
        for line in text.lines() {
            let Some((name, value)) = line.split_once('=') else {
                continue;
            };
            let name = name.trim();
            if value.contains(DESKTOP_HOST_FILENAME)
                && !name.is_empty()
                && name.chars().all(|c| c.is_ascii_uppercase() || c == '_')
            {
                host_tokens.push(format!("${{{name}}}"));
                host_tokens.push(format!("${name}"));
            }
        }

        for script in ["verify-pe-metadata.py", "verify-no-av-triggers.py"] {
            // Each guard must be invoked against the host, not just the CLI:
            // the same line has to name both the script and the host file.
            let covered = text.lines().any(|line| {
                line.contains(script) && host_tokens.iter().any(|token| line.contains(token))
            });
            assert!(
                covered,
                "{} runs {} on alphacode.exe but not on {} (tokens: {:?})",
                entry.display(),
                script,
                DESKTOP_HOST_FILENAME,
                host_tokens
            );
        }
    }
}

/// Acceptance criterion from the GUI audit: no internal gateway name may
/// reach the desktop surfaces.
///
/// The concrete pool ids are deliberately obfuscated in the binary, so the
/// test drives the real resolver rather than hard-coding a name: whatever
/// the pool currently contains must present as the product label.
#[test]
fn gui_model_list_never_exposes_internal_gateway_names() {
    use crate::alphacode_app_core::agent::free_pool_rotation::effective_free_pool;

    let pool = effective_free_pool();
    assert!(!pool.is_empty(), "the curated free pool must not be empty");

    let mut models: Vec<String> = vec![
        "openai/gpt-5.5".to_string(),
        "anthropic/claude-sonnet-4".to_string(),
    ];
    models.extend(pool.iter().cloned());

    let display = hidden_pool_models_to_display_names(models);
    let joined = display.join(",");

    // No raw pool member may survive into the picker.
    for member in &pool {
        assert!(
            !display.contains(member),
            "internal pool id `{member}` reached the GUI: {joined}"
        );
    }
    let label =
        crate::alphacode_app_core::agent::free_pool_rotation::free_pool_display_name(&pool[0])
            .expect("a pool member must resolve to a display name");
    assert!(!label.is_empty());
    assert!(
        display.contains(&label.to_string()) || pool.len() > 1,
        "pool members should surface under the product label: {joined}"
    );

    // Real models keep their honest names.
    assert!(display.contains(&"openai/gpt-5.5".to_string()));
    // Pool members collapse to one product row, not duplicates.
    assert!(
        display.iter().filter(|m| m.as_str() == label).count() <= 1,
        "pool members must collapse to a single product label: {joined}"
    );
}

#[test]
fn gui_selected_model_is_mapped_and_round_trips() {
    use crate::alphacode_app_core::agent::free_pool_rotation::{
        effective_free_pool, resolve_free_pool_model_selection,
    };

    let pool = effective_free_pool();
    let alias = pool.first().cloned().expect("pool has a floor");

    // The selected model goes through the same mapping as the list, so the
    // picker's current row never shows the raw internal id.
    let selected = hidden_pool_models_to_display_names(vec![alias.clone()]);
    let label = selected.first().cloned().expect("one label");
    assert_ne!(label, alias, "the raw pool id must not be the shown label");

    // Feeding the shown label back — which is what the picker does on a
    // selection — must resolve to a routable id, not to the label itself.
    let resolved = resolve_free_pool_model_selection(&label)
        .expect("the product label must resolve back to a model id");
    assert_eq!(resolved, alias.as_str());
}

#[test]
fn gui_model_list_preserves_order_and_deduplicates() {
    let display = hidden_pool_models_to_display_names(vec![
        "b/model".to_string(),
        "a/model".to_string(),
        "b/model".to_string(),
    ]);
    assert_eq!(display, vec!["b/model".to_string(), "a/model".to_string()]);
}

#[test]
fn gui_distinguishes_busy_attention_and_idle() {
    assert_eq!(session_state(true, "running"), "working");
    assert_eq!(session_state(false, "waiting"), "attention");
    assert_eq!(session_state(false, "ready"), "ready");
    assert_eq!(session_state(true, "error"), "attention");
    // Terminal failure / interruption states from the server must never
    // collapse into the success-like "ready" state.
    assert_eq!(session_state(false, "crashed"), "attention");
    assert_eq!(session_state(false, "interrupted"), "attention");
    assert_eq!(session_state(false, "failed"), "attention");
    assert_eq!(session_state(false, "stopped"), "attention");
    // Live-but-not-yet-streaming states are working, not idle.
    assert_eq!(session_state(false, "running_stale"), "working");
    assert_eq!(session_state(false, "queued"), "working");
    assert_eq!(session_state(false, "busy"), "working");
    // A genuinely finished session is idle.
    assert_eq!(session_state(false, "completed"), "ready");
}

#[test]
fn session_bookmark_from_another_client_updates_owned_saved_state() {
    let state = Arc::new(Mutex::new(OwnedChat {
        session_id: Some("sess-1".to_string()),
        saved: false,
        ..Default::default()
    }));
    let returned = apply_owned_server_event(
        &state,
        ServerEvent::SessionBookmark {
            session_id: "sess-1".to_string(),
            saved: true,
            label: None,
        },
    );
    assert!(returned.is_none());
    assert!(state.lock().unwrap().saved);
    // A bookmark for a different session must not touch this chat.
    let returned = apply_owned_server_event(
        &state,
        ServerEvent::SessionBookmark {
            session_id: "sess-2".to_string(),
            saved: false,
            label: None,
        },
    );
    assert!(returned.is_none());
    assert!(state.lock().unwrap().saved);
}

#[test]
fn terminal_turn_events_reach_settlement_and_pause_generation_rate() {
    let completed = Arc::new(Mutex::new(OwnedChat {
        busy: true,
        reply: "Hi! What can I help you with?".into(),
        generation_started_at: Some(Instant::now() - Duration::from_secs(2)),
        generation_output_tokens: 20,
        ..Default::default()
    }));
    completed.lock().unwrap().mark_turn_started();
    let returned = apply_owned_server_event(&completed, ServerEvent::Done { id: 7 });
    assert!(
        matches!(returned, Some(ServerEvent::Done { id: 7 })),
        "Done was swallowed before the run loop could finish the turn"
    );
    {
        let guard = completed.lock().unwrap();
        assert!(guard.generation_started_at.is_none());
        assert!(guard.busy);
    }
    completed.lock().unwrap().finish_response();
    {
        let guard = completed.lock().unwrap();
        assert!(!guard.busy);
        assert_eq!(guard.detail, "Response ready");
        assert_eq!(guard.last_turn_outcome, Some("finished"));
        assert_eq!(guard.reply, "Hi! What can I help you with?");
    }

    let cancelled = Arc::new(Mutex::new(OwnedChat {
        busy: true,
        reply: "Partial answer".into(),
        generation_started_at: Some(Instant::now() - Duration::from_secs(2)),
        generation_output_tokens: 20,
        ..Default::default()
    }));
    cancelled.lock().unwrap().mark_turn_started();
    let returned = apply_owned_server_event(&cancelled, ServerEvent::Interrupted);
    assert!(
        matches!(returned, Some(ServerEvent::Interrupted)),
        "Interrupted was swallowed before the run loop could finish the turn"
    );
    {
        let guard = cancelled.lock().unwrap();
        assert!(guard.generation_started_at.is_none());
        assert!(guard.busy);
    }
    cancelled.lock().unwrap().finish_turn(
        "Interrupted",
        Some("The response was interrupted before it finished.".into()),
    );
    {
        let guard = cancelled.lock().unwrap();
        assert!(!guard.busy);
        assert_eq!(guard.last_turn_outcome, Some("cancelled"));
        assert_eq!(guard.reply, "Partial answer");
    }
}

#[test]
fn injected_steer_retires_the_oldest_matching_queue_entry() {
    let state = Arc::new(Mutex::new(OwnedChat {
        queued_steers: vec!["first".into(), "second".into(), "first".into()],
        ..Default::default()
    }));
    let returned = apply_owned_server_event(
        &state,
        ServerEvent::SoftInterruptInjected {
            content: "first".into(),
            display_role: None,
            point: "C".into(),
            tools_skipped: None,
        },
    );
    assert!(returned.is_none());
    let state = state.lock().unwrap();
    assert_eq!(state.queued_steers, vec!["second", "first"]);
    assert_eq!(state.injected_steers, vec!["first"]);
}

#[tokio::test]
async fn queue_steer_validates_before_touching_the_session() {
    let mut bridge = Bridge::default();
    assert!(bridge.queue_steer(None, "  ", Vec::new()).await.is_err());
    assert!(
        bridge
            .queue_steer(Some("missing-session"), "Redirect the work", Vec::new())
            .await
            .is_err()
    );
    assert!(bridge.clear_steers(Some("missing-session")).await.is_err());
}

#[test]
fn bounded_reply_keeps_unicode_and_latest_result() {
    let mut reply = "ç•Œ".repeat(MAX_REPLY_BYTES);
    append_reply(&mut reply, "\nLatest result");
    assert!(reply.len() <= MAX_REPLY_BYTES);
    assert!(reply.ends_with("Latest result"));
    assert_eq!(display_text("\x1b[31mfailed\x1b[0m\x07", 100), "failed");
}

#[test]
fn gui_display_limits_are_bytes_and_preserve_valid_unicode() {
    for limit in 0..=20 {
        let output = display_text("\x1b[31m界éhello\x07\nworld\x1b[0m", limit);
        assert!(output.len() <= limit);
        assert!(!output.contains('\x1b'));
        assert!(!output.contains('\x07'));
    }
    assert_eq!(display_text("界é", 4), "界");
    assert_eq!(display_text("界é", 5), "界é");
}

#[tokio::test]
async fn rename_rejects_overlong_titles_before_any_io() {
    let mut bridge = Bridge::default();
    // An over-long title is rejected locally, so no socket is ever opened.
    assert!(
        bridge
            .submit_rename(Some("missing-session"), Some(&"t".repeat(121)))
            .await
            .is_err()
    );
    // A 120-character title passes validation and then fails for a real
    // reason: the target session does not exist.
    assert!(
        bridge
            .submit_rename(Some("missing-session"), Some(&"t".repeat(120)))
            .await
            .is_err()
    );
}

/// Restores `ALPHACODE_HOME` on drop so a panicking test cannot leak a temp
/// directory path to later tests. Declare after `lock_test_env()` and
/// `tempdir()` so it drops before either.
struct AlphacodeHomeGuard {
    prev: Option<std::ffi::OsString>,
}

impl AlphacodeHomeGuard {
    fn set(path: &std::path::Path) -> Self {
        let prev = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", path);
        Self { prev }
    }
}

impl Drop for AlphacodeHomeGuard {
    fn drop(&mut self) {
        if let Some(prev) = self.prev.take() {
            crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev);
        } else {
            crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
        }
    }
}

#[tokio::test]
async fn new_chat_resets_the_owned_chat_and_parks_a_live_predecessor() {
    let _lock = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let _home = AlphacodeHomeGuard::set(temp.path());
    let mut bridge = Bridge::default();
    {
        let mut state = bridge.owned.lock().unwrap();
        state.session_id = Some("session_stale".to_string());
        state.reply = "previous answer".to_string();
        state.transcript = "previous chat".to_string();
        state.error = Some("previous failure".to_string());
    }
    let value = bridge.submit_new_chat(Some("C:/work")).await.unwrap();
    assert_eq!(value["ok"], true);
    assert_eq!(value["new_chat"], true);
    assert_eq!(value["working_dir"], "C:/work");
    {
        let state = bridge.owned.lock().unwrap();
        assert!(state.session_id.is_none());
        assert!(state.reply.is_empty());
        assert!(state.transcript.is_empty());
        assert!(state.error.is_none());
        assert_eq!(state.working_dir.as_deref(), Some("C:/work"));
    }
    // The previous chat was attached to a session, so it is parked in the
    // background instead of being discarded.
    assert_eq!(bridge.parked_chat_busy("session_stale"), Some(false));
}

#[tokio::test]
async fn new_chat_parks_a_busy_chat_and_resume_reactivates_it() {
    // `resume_stored_chat` persists `last_session_id` to `alphacode.db`; hold
    // the env lock and point `ALPHACODE_HOME` at a tempdir so this test never
    // races with parallel SQLite GUI tests or writes to the real config dir.
    let _lock = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let _home = AlphacodeHomeGuard::set(temp.path());
    let mut bridge = Bridge::default();
    // Keep the receiver alive so the parked worker counts as still running.
    let (prompt_tx, _prompt_rx) = mpsc::channel(1);
    bridge.prompt_tx = Some(prompt_tx);
    {
        let mut state = bridge.owned.lock().unwrap();
        state.session_id = Some("session_busy".to_string());
        state.busy = true;
        state.reply = "streaming answer".to_string();
    }
    // "New chat" must not refuse, and must not kill the running turn: the
    // busy chat is parked with its connection and live state intact.
    let value = bridge.submit_new_chat(None).await.unwrap();
    assert_eq!(value["ok"], true);
    {
        let state = bridge.owned.lock().unwrap();
        assert!(state.session_id.is_none());
        assert!(!state.busy);
    }
    assert_eq!(bridge.parked_chat_busy("session_busy"), Some(true));

    // Resuming the parked chat re-activates it instead of reloading it:
    // the turn is still marked running and its streamed reply is intact.
    let value = bridge.resume_stored_chat("session_busy").await.unwrap();
    assert_eq!(value["resumed_live"], true);
    let state = bridge.owned.lock().unwrap();
    assert_eq!(state.session_id.as_deref(), Some("session_busy"));
    assert!(state.busy);
    assert_eq!(state.reply, "streaming answer");
}

#[tokio::test]
async fn parking_evicts_the_oldest_idle_chat_and_refuses_when_all_are_busy() {
    let mut bridge = Bridge::default();
    for index in 0..MAX_PARKED_CHATS {
        bridge.owned.lock().unwrap().session_id = Some(format!("session_{index}"));
        bridge.park_current_chat(None).unwrap();
        bridge.replace_owned_chat(OwnedChat::default());
    }
    assert_eq!(bridge.parked_chats.len(), MAX_PARKED_CHATS);
    // One more idle chat evicts the oldest parked one (its session persists
    // on disk), keeping the background set bounded.
    bridge.owned.lock().unwrap().session_id = Some("session_new".to_string());
    bridge.park_current_chat(None).unwrap();
    assert_eq!(bridge.parked_chats.len(), MAX_PARKED_CHATS);
    assert_eq!(bridge.parked_chat_busy("session_0"), None);
    assert_eq!(bridge.parked_chat_busy("session_new"), Some(false));

    // When every parked chat is still working there is nothing to evict:
    // parking one more busy chat is refused honestly instead of killing a
    // running turn.
    let mut bridge = Bridge::default();
    for index in 0..MAX_PARKED_CHATS {
        {
            let mut state = bridge.owned.lock().unwrap();
            state.session_id = Some(format!("busy_{index}"));
            state.busy = true;
        }
        bridge.park_current_chat(None).unwrap();
        bridge.replace_owned_chat(OwnedChat::default());
    }
    bridge.owned.lock().unwrap().session_id = Some("busy_extra".to_string());
    bridge.owned.lock().unwrap().busy = true;
    assert!(bridge.park_current_chat(None).is_err());
}

#[tokio::test]
async fn archive_requires_a_live_or_owned_session_and_a_short_label() {
    let mut bridge = Bridge::default();
    // No owned session yet, so there is nothing to archive.
    assert!(bridge.submit_archive(None, None, true).await.is_err());
    assert!(
        bridge
            .submit_archive(Some("missing-session"), Some(&"l".repeat(61)), true)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn failed_probe_after_switching_chats_keeps_the_last_good_catalog() {
    let mut bridge = Bridge::default();
    bridge
        .owned
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .session_id = Some("session_probe".to_string());
    // A catalog probed successfully for the previously selected chat.
    let epoch = provider_connections::auth_completed_epoch();
    bridge.runtime_for = Some("other_session".to_string());
    bridge.runtime_available = true;
    bridge.runtime_catalog_known = true;
    bridge.last_auth_epoch = epoch;
    bridge.model = "model-a".to_string();
    bridge.provider = "provider-a".to_string();
    bridge.effort = "medium".to_string();
    bridge.models = vec!["model-a".to_string()];
    bridge.model_options = vec![json!({"id": "model-a", "provider": "provider-a"})];
    bridge.last_good_catalog = Some(GoodCatalog {
        auth_epoch: epoch,
        model: "model-a".to_string(),
        provider: "provider-a".to_string(),
        effort: "medium".to_string(),
        efforts: None,
        models: vec!["model-a".to_string()],
        model_options: vec![json!({"id": "model-a", "provider": "provider-a"})],
    });
    // Switching the selection clears the catalog and re-probes. No daemon
    // is reachable in this test, so the probe fails — and the last good
    // catalog must come back instead of a definitive "unavailable", which
    // is what used to paint "Model service unavailable" over a chat whose
    // agent was in fact running fine.
    bridge.refresh_runtime_context(Some(OWN_CHAT)).await;
    assert_eq!(bridge.model, "model-a");
    assert!(bridge.runtime_available);
    assert_eq!(bridge.model_catalog_available_value(), json!(true));
}

#[tokio::test]
async fn catalog_availability_is_unknown_until_a_probe_answers() {
    let bridge = Bridge::default();
    assert_eq!(bridge.model_catalog_available_value(), Value::Null);
}

#[tokio::test]
async fn cancel_without_an_owned_session_reports_nothing_to_cancel() {
    let mut bridge = Bridge::default();
    let value = bridge.submit_cancel(Some(OWN_CHAT)).await.unwrap();
    assert_eq!(value["ok"], true);
    assert_eq!(value["cancelled"], false);
}

#[tokio::test]
async fn transcript_is_only_available_for_server_sessions() {
    let bridge = Bridge::default();
    let value = bridge.transcript(Some(OWN_CHAT)).await;
    assert_eq!(value["ok"], false);
    assert_eq!(
        value["error"],
        "Transcript is only available for server sessions"
    );
}

#[tokio::test]
async fn gui_rejects_empty_oversized_and_unknown_targets_without_connecting() {
    let mut bridge = Bridge::default();
    assert!(bridge.submit(OWN_CHAT, " ", None).await.is_err());
    assert!(
        bridge
            .submit(OWN_CHAT, &"x".repeat(MAX_SUBMIT_PROMPT_BYTES + 1), None)
            .await
            .is_err()
    );
    assert!(
        bridge
            .submit("missing-session", "hello", None)
            .await
            .is_err()
    );
    assert!(!bridge.owned.lock().unwrap().busy);
}

#[tokio::test]
async fn command_input_accepts_empty_line_without_replacing_chat_draft_or_reply() {
    let mut bridge = Bridge::default();
    let (tx, mut rx) = mpsc::channel(1);
    bridge.input_tx = Some(tx);
    {
        let mut state = bridge.owned.lock().unwrap();
        state.busy = true;
        state.reply = "Previous response".into();
        state.input_request = Some(CommandInput {
            request_id: "input-1".into(),
            prompt: "Press Enter".into(),
            is_password: false,
        });
    }
    assert!(
        bridge
            .submit_input("expired", "do not reinterpret as a prompt")
            .await
            .is_err()
    );
    let receiver = tokio::spawn(async move {
        let input: DesktopCommandAnswer = rx.recv().await.unwrap();
        assert_eq!(input.request_id, "input-1");
        assert_eq!(input.content, "");
        let _ = input.accepted.send(Ok(()));
        assert!(rx.try_recv().is_err());
    });
    bridge.submit_input("input-1", "").await.unwrap();
    receiver.await.unwrap();
    assert!(
        bridge
            .submit_input("input-1", "do not duplicate")
            .await
            .is_err()
    );
    assert_eq!(bridge.owned.lock().unwrap().reply, "Previous response");
}

#[tokio::test]
async fn gui_reports_missing_external_sessions() {
    let mut bridge = Bridge::default();
    assert!(bridge.submit("other-session", "hello", None).await.is_err());
}

#[test]
fn workspace_path_sandbox_blocks_traversal_on_write_create_delete_and_rename() {
    let outer = tempfile::tempdir().unwrap();
    let workspace = outer.path().join("workspace");
    let outside = outer.path().join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let secret = outside.join("secret.txt");
    std::fs::write(&secret, "top secret").unwrap();

    // Direct parent traversal & nested non-existent ancestor traversal
    assert!(write_file_in_workspace(&workspace, "../outside/secret.txt", "pwn", None).is_err());
    assert!(
        write_file_in_workspace(
            &workspace,
            "sub/missing/../../../outside/pwn.txt",
            "pwn",
            None
        )
        .is_err()
    );
    assert!(create_file_in_workspace(&workspace, "../outside/new.txt", "pwn").is_err());
    assert!(create_dir_in_workspace(&workspace, "../outside/evil_dir").is_err());
    assert!(delete_path_in_workspace(&workspace, "../outside/secret.txt").is_err());
    assert!(delete_path_in_workspace(&workspace, ".").is_err());
    assert!(rename_path_in_workspace(&workspace, "../outside/secret.txt", "stolen.txt").is_err());
    // Valid inside-workspace file operations succeed and respect boundaries
    let created = create_file_in_workspace(&workspace, "src/main.rs", "fn main() {}\n").unwrap();
    assert_eq!(created["ok"], true);
    // Creating an already existing file fails
    assert!(create_file_in_workspace(&workspace, "src/main.rs", "dup").is_err());
    // Cannot move inside-workspace file outside workspace
    assert!(rename_path_in_workspace(&workspace, "src/main.rs", "../outside/escaped.rs").is_err());
    assert!(workspace.join("src/main.rs").is_file());
    // Valid write, rename, create_dir, and delete
    let written =
        write_file_in_workspace(&workspace, "src/main.rs", "fn main() { 1; }\n", None).unwrap();
    assert_eq!(written["ok"], true);
    let dir_res = create_dir_in_workspace(&workspace, "nested/dir").unwrap();
    assert_eq!(dir_res["ok"], true);
    assert!(workspace.join("nested/dir").is_dir());
    let renamed = rename_path_in_workspace(&workspace, "src/main.rs", "nested/dir/app.rs").unwrap();
    assert_eq!(renamed["ok"], true);
    assert!(!workspace.join("src/main.rs").exists());
    assert!(workspace.join("nested/dir/app.rs").is_file());
    let deleted = delete_path_in_workspace(&workspace, "nested/dir/app.rs").unwrap();
    assert_eq!(deleted["kind"], "file");
    assert!(!workspace.join("nested/dir/app.rs").exists());

    // Absolute outside path & NUL byte are blocked
    assert!(
        write_file_in_workspace(&workspace, &secret.to_string_lossy(), "overwrite", None).is_err()
    );
    assert!(write_file_in_workspace(&workspace, "bad\0name.txt", "x", None).is_err());
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "top secret");
}

#[test]
fn editor_save_checks_the_reviewed_contents_and_accepts_a_retry() {
    let workspace = tempfile::tempdir().unwrap();
    let file = workspace.path().join("note.txt");
    std::fs::write(&file, "on disk").unwrap();
    let conflict =
        write_file_in_workspace(workspace.path(), "note.txt", "my changes", Some("old text"));
    assert!(
        conflict
            .unwrap_err()
            .to_string()
            .contains("changed on disk")
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "on disk");

    for _ in 0..2 {
        write_file_in_workspace(workspace.path(), "note.txt", "my changes", Some("on disk"))
            .unwrap();
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "my changes");
}

#[tokio::test]
async fn shell_exec_respects_workspace_bounds_output_cap_and_timeout() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path();

    assert!(
        shell_exec_in_workspace(workspace, "   ", None, None)
            .await
            .is_err()
    );
    assert!(
        shell_exec_in_workspace(workspace, &"a".repeat(32 * 1024 + 1), None, None)
            .await
            .is_err()
    );

    let res = shell_exec_in_workspace(workspace, "echo hello-bridge", None, None)
        .await
        .unwrap();
    assert_eq!(res["ok"], true);
    assert_eq!(res["exit_code"], 0);
    assert!(
        res["stdout"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("hello-bridge")
    );

    // Output cap truncation
    #[cfg(windows)]
    let spam_cmd = "1..400 | ForEach-Object { '0123456789ABCDEF' }";
    #[cfg(not(windows))]
    let spam_cmd = "i=0; while [ $i -lt 400 ]; do echo 0123456789ABCDEF; i=$((i+1)); done";
    let capped = shell_exec_in_workspace(workspace, spam_cmd, Some(10_000), Some(1024))
        .await
        .unwrap();
    assert_eq!(capped["truncated"], true);
    assert!(capped["stdout"].as_str().unwrap().len() <= 1100);

    // Timeout enforcement (clamped floor 500ms)
    #[cfg(windows)]
    let sleep_cmd = "Start-Sleep -Seconds 3";
    #[cfg(not(windows))]
    let sleep_cmd = "sleep 3";
    let timed_out = shell_exec_in_workspace(workspace, sleep_cmd, Some(500), None)
        .await
        .unwrap();
    assert_eq!(timed_out["timed_out"], true);
    assert_eq!(timed_out["ok"], false);
}

/// A grandchild that inherits stdout must not keep shell_exec alive past
/// its timeout: the whole process group is killed and the pipe drain is
/// bounded, while output already produced is still returned.
#[cfg(unix)]
#[tokio::test]
async fn shell_exec_timeout_kills_grandchild_holding_stdout() {
    let temp = tempfile::tempdir().unwrap();
    let started = std::time::Instant::now();
    let res = shell_exec_in_workspace(
        temp.path(),
        "(sleep 10; echo late) & echo early; sleep 10",
        Some(500),
        None,
    )
    .await
    .unwrap();
    assert_eq!(res["timed_out"], true);
    assert!(
        res["stdout"].as_str().unwrap_or("").contains("early"),
        "buffered output survives the kill: {res}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "grandchild held the call for {:?}",
        started.elapsed()
    );
}

#[test]
fn real_metrics_and_structured_live_events_are_tracked_without_fakes() {
    assert_eq!(compute_tokens_per_sec(0, Duration::from_secs(2)), 0.0);
    assert_eq!(compute_tokens_per_sec(100, Duration::from_millis(0)), 0.0);
    let rate = compute_tokens_per_sec(125, Duration::from_millis(2500));
    assert!((rate - 50.0).abs() < 0.01);

    assert_eq!(
        resolve_context_max("claude-opus-4-8", "claude"),
        Some(1_000_000)
    );
    assert_eq!(resolve_context_max("gpt-5.4", "openai"), Some(1_000_000));
    assert_eq!(resolve_context_max("", ""), None);

    let state = Arc::new(Mutex::new(OwnedChat {
        turn_started_at: Some(Instant::now() - Duration::from_secs(2)),
        api_call_started_at: Some(Instant::now() - Duration::from_secs(2)),
        ..OwnedChat::default()
    }));

    apply_owned_server_event(
        &state,
        ServerEvent::ReasoningDelta {
            text: "Checking files".into(),
        },
    );
    assert!(state.lock().unwrap().live_thinking.active);
    assert_eq!(state.lock().unwrap().live_thinking.text, "Checking files");

    apply_owned_server_event(
        &state,
        ServerEvent::ReasoningDone {
            duration_secs: Some(1.2),
        },
    );
    assert!(!state.lock().unwrap().live_thinking.active);
    assert_eq!(state.lock().unwrap().live_thinking.duration_secs, Some(1.2));

    apply_owned_server_event(
        &state,
        ServerEvent::ToolStart {
            id: "call_1".into(),
            name: "read".into(),
        },
    );
    apply_owned_server_event(
        &state,
        ServerEvent::ToolInput {
            delta: "{\"path\":\"src/lib.rs\"}".into(),
        },
    );
    apply_owned_server_event(
        &state,
        ServerEvent::ToolExec {
            id: "call_1".into(),
            name: "read".into(),
        },
    );
    assert_eq!(state.lock().unwrap().live_tools[0].status, "running");
    assert_eq!(
        state.lock().unwrap().live_tools[0]
            .args
            .as_ref()
            .and_then(|v| v.get("path"))
            .and_then(Value::as_str),
        Some("src/lib.rs")
    );

    apply_owned_server_event(
        &state,
        ServerEvent::ToolDone {
            id: "call_1".into(),
            name: "read".into(),
            output: "pub fn run()".into(),
            error: None,
            metadata: None,
        },
    );
    assert_eq!(state.lock().unwrap().live_tools[0].status, "done");
    assert_eq!(state.lock().unwrap().live_tools[0].output, "pub fn run()");

    apply_owned_server_event(
        &state,
        ServerEvent::GeneratedImage {
            id: "img_1".into(),
            path: "/tmp/out.png".into(),
            metadata_path: None,
            output_format: "png".into(),
            revised_prompt: Some("diagram".into()),
        },
    );
    assert_eq!(state.lock().unwrap().generated_images.len(), 1);

    apply_owned_server_event(
        &state,
        ServerEvent::TokenUsage {
            input: 1200,
            output: 100,
            cache_read_input: Some(300),
            cache_creation_input: None,
        },
    );
    {
        let guard = state.lock().unwrap();
        assert_eq!(guard.session_input_tokens, 1200);
        assert_eq!(guard.session_output_tokens, 100);
        assert_eq!(guard.session_cache_read_tokens, 300);
        assert_eq!(guard.last_context_tokens, 1600);
        assert!(guard.tokens_per_sec > 0.0);
    }
}

#[test]
fn gui_generation_rate_excludes_first_token_wait_and_tool_time() {
    let state = Arc::new(Mutex::new(OwnedChat {
        turn_started_at: Some(Instant::now() - Duration::from_secs(30)),
        api_call_started_at: Some(Instant::now() - Duration::from_secs(30)),
        ..OwnedChat::default()
    }));

    apply_owned_server_event(
        &state,
        ServerEvent::TextDelta {
            text: "x".repeat(400),
        },
    );
    {
        let guard = state.lock().unwrap();
        assert!(guard.generation_rate_estimated);
        assert!(guard.tokens_per_sec > 0.0);
        assert!(
            guard.tokens_per_sec > 100.0,
            "first-token wait leaked into rate"
        );
    }

    apply_owned_server_event(
        &state,
        ServerEvent::ToolStart {
            id: "t".into(),
            name: "read".into(),
        },
    );
    assert!(state.lock().unwrap().generation_started_at.is_none());
    apply_owned_server_event(
        &state,
        ServerEvent::KvCacheRequest {
            system_static_hash: 0,
            tools_hash: 0,
            messages_hash: 0,
            message_hashes: Vec::new(),
            message_count: 0,
            tool_count: 0,
            system_static_chars: 0,
            tools_json_chars: 0,
            messages_json_chars: 0,
            ephemeral_hash: None,
            ephemeral_chars: 0,
            ephemeral_message_count: 0,
        },
    );
    apply_owned_server_event(
        &state,
        ServerEvent::TokenUsage {
            input: 10,
            output: 20,
            cache_read_input: None,
            cache_creation_input: None,
        },
    );
    apply_owned_server_event(
        &state,
        ServerEvent::TokenUsage {
            input: 10,
            output: 25,
            cache_read_input: None,
            cache_creation_input: None,
        },
    );
    let guard = state.lock().unwrap();
    assert_eq!(guard.generation_output_tokens, 125);
    assert!(!guard.generation_rate_estimated);
}

#[test]
fn live_reply_segments_split_after_tool_calls() {
    let state = Arc::new(Mutex::new(OwnedChat {
        busy: true,
        ..OwnedChat::default()
    }));
    apply_owned_server_event(
        &state,
        ServerEvent::TextDelta {
            text: "Checking files.".into(),
        },
    );
    assert_eq!(
        state.lock().unwrap().visible_reply_segments(),
        strings(["Checking files."])
    );
    apply_owned_server_event(
        &state,
        ServerEvent::ToolStart {
            id: "call_1".into(),
            name: "read".into(),
        },
    );
    apply_owned_server_event(
        &state,
        ServerEvent::ToolDone {
            id: "call_1".into(),
            name: "read".into(),
            output: "ok".into(),
            error: None,
            metadata: None,
        },
    );
    apply_owned_server_event(
        &state,
        ServerEvent::TextDelta {
            text: "All fixed.".into(),
        },
    );
    let owned = state.lock().unwrap();
    assert_eq!(
        owned.visible_reply_segments(),
        strings(["Checking files.", "All fixed."])
    );
    assert_eq!(owned.reply, "Checking files.\n\nAll fixed.");
    let update = owned.live_update();
    assert_eq!(
        update["live_replies"],
        json!(["Checking files.", "All fixed."])
    );
    // Dedup: segments carry the text, so the flat copy is omitted
    // from the 25 Hz live update (status snapshots keep both).
    assert!(update.get("live_reply").is_none(), "{update}");
}

#[test]
fn live_update_keeps_flat_reply_when_segments_empty_and_dedups_tool_args() {
    let mut owned = OwnedChat {
        busy: true,
        ..OwnedChat::default()
    };
    // Explicit-clear signal survives: no segments, flat form sent.
    let update = owned.live_update();
    assert_eq!(update["live_reply"], "");
    assert_eq!(update["live_replies"], json!([]));

    owned.live_tools.push(LiveToolCall {
        id: "call_1".into(),
        name: "read".into(),
        args_raw: "{\"path\":\"x.rs\"}".into(),
        args: Some(json!({"path": "x.rs"})),
        output: String::new(),
        error: None,
        metadata: None,
        status: "running".into(),
    });
    owned.live_tools.push(LiveToolCall {
        id: "call_2".into(),
        name: "bash".into(),
        args_raw: "{\"command\":\"ls\"}".into(),
        args: None,
        output: String::new(),
        error: None,
        metadata: None,
        status: "pending".into(),
    });
    let update = owned.live_update();
    // Parsed args present: raw duplicate omitted. Absent: raw kept
    // as the frontend's fallback.
    assert!(
        update["live_tools"][0].get("args_raw").is_none(),
        "{update}"
    );
    assert_eq!(update["live_tools"][0]["args"]["path"], "x.rs");
    assert_eq!(update["live_tools"][1]["args_raw"], "{\"command\":\"ls\"}");
}

fn strings<const N: usize>(values: [&str; N]) -> Vec<String> {
    values.into_iter().map(str::to_string).collect()
}

#[test]
fn git_pathspec_rejects_flag_injection_and_slash_commands_list_populated() {
    let temp = tempfile::tempdir().unwrap();
    assert!(validate_git_pathspec(temp.path(), "--exec=evil").is_err());
    assert!(validate_git_pathspec(temp.path(), "../outside").is_err());
    let bridge = Bridge::default();
    let list = bridge.slash_commands_list();
    assert_eq!(list["ok"], true);
    let cmds = list["commands"].as_array().unwrap();
    assert!(cmds.iter().any(|c| c["name"] == "/compact"));
    assert!(cmds.iter().any(|c| c["name"] == "/doctor"));
}

#[tokio::test]
async fn snapshot_exposes_owned_error_when_set() {
    let mut bridge = Bridge::default();
    {
        let mut state = bridge.owned.lock().unwrap();
        state.error = Some("HTTP 400: invalid request".to_string());
    }
    let snap = bridge.snapshot(Some(OWN_CHAT)).await;
    assert_eq!(snap["owned_error"], "HTTP 400: invalid request");
    assert_eq!(snap["sessions"][0]["state"], "attention");

    {
        let mut state = bridge.owned.lock().unwrap();
        state.error = None;
    }
    let cleared = bridge.snapshot(Some(OWN_CHAT)).await;
    assert!(cleared["owned_error"].is_null());
}

#[tokio::test]
async fn gui_state_persists_preferences_workspaces_and_deletes_stored_chat() {
    let _lock = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("my_project");
    std::fs::create_dir_all(&workspace).unwrap();
    let prev = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let mut bridge = Bridge::default();
    let ws_str = workspace.to_string_lossy().into_owned();
    let req = BridgeRequest {
        action: "gui_state_set".into(),
        provider: None,
        auth_method: None,
        api_key: None,
        api_base: None,
        setup_value: None,
        request_id: None,
        session_id: None,
        prompt: None,
        model: None,
        effort: None,
        title: None,
        working_dir: None,
        saved: None,
        limit: None,
        include_workflow: false,
        path: None,
        new_path: None,
        content: None,
        git_op: None,
        message: None,
        command: None,
        timeout_ms: None,
        max_output_bytes: None,
        tool: None,
        args: None,
        target: None,
        op: None,
        id: None,
        category: None,
        tags: None,
        scope: None,
        key: None,
        value: None,
        updates: Some(json!({
            "last_working_dir": ws_str,
            "theme": "light",
            "lang": "ar",
            "font_size": 16,
            "sidebar_open": false,
            "pinned_workspaces": [workspace.to_string_lossy()],
        })),
        ..BridgeRequest::default()
    };
    let saved_resp = bridge.gui_state_set(&req);
    assert_eq!(saved_resp["ok"], true);
    let reloaded = super::workspace_state::load_gui_state();
    assert_eq!(reloaded.theme.as_deref(), Some("light"));
    assert_eq!(reloaded.lang.as_deref(), Some("ar"));
    assert_eq!(reloaded.font_size, Some(16));
    assert_eq!(reloaded.sidebar_open, Some(false));
    assert!(resolve_default_startup_working_dir(&reloaded, None).is_some());

    let fake_session_id = "test_delete_session_123";
    let spath = crate::session::session_path(fake_session_id).unwrap();
    std::fs::create_dir_all(spath.parent().unwrap()).unwrap();
    std::fs::write(&spath, "{}").unwrap();
    assert!(spath.exists());
    let del_resp = bridge.delete_stored_chat(fake_session_id).await.unwrap();
    assert_eq!(del_resp["ok"], true);
    assert_eq!(del_resp["deleted"], true);
    assert!(!spath.exists());

    let mut sess = crate::session::Session::create(None, Some("Thinking Test".into()));
    sess.add_message(
        crate::message::Role::User,
        vec![crate::message::ContentBlock::Text {
            text: "Solve 2+2".into(),
            cache_control: None,
        }],
    );
    sess.add_message(
        crate::message::Role::Assistant,
        vec![
            crate::message::ContentBlock::ReasoningTrace {
                text: "Step 1: add 2 and 2".into(),
            },
            crate::message::ContentBlock::Text {
                text: "4".into(),
                cache_control: None,
            },
        ],
    );
    let transcript = build_stored_transcript_json(&sess);
    let msgs = transcript["messages"].as_array().unwrap();
    let last = msgs.last().unwrap();
    assert_eq!(last["text"], "4");
    assert_eq!(last["thinking"], "Step 1: add 2 and 2");

    sess.save().unwrap();
    let sess_id = sess.id.clone();
    bridge
        .submit_rename(Some(&sess_id), Some("Smart Renamed Chat"))
        .await
        .unwrap();
    bridge
        .submit_archive(Some(&sess_id), None, true)
        .await
        .unwrap();
    let reloaded_sess = crate::session::Session::load(&sess_id).unwrap();
    assert_eq!(reloaded_sess.display_title_or_name(), "Smart Renamed Chat");
    assert!(reloaded_sess.saved);
    let _ = bridge.delete_stored_chat(&sess_id).await;

    if let Some(prev) = prev {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[tokio::test]
async fn owned_turns_rotate_reply_immediately_and_match_resumed_session_id() {
    let temp_ws = tempfile::tempdir().unwrap();
    let mut bridge = Bridge::default();
    let (prompt_tx, mut prompt_rx) = mpsc::channel(4);
    bridge.prompt_tx = Some(prompt_tx);
    {
        let mut state = bridge.owned.lock().unwrap();
        state.session_id = Some("resumed-session-uuid".to_string());
        state.working_dir = Some(temp_ws.path().to_string_lossy().into_owned());
        state.reply = "First turn answer".to_string();
        state.transcript = "You\nFirst prompt\n\nAlphaCode\n".to_string();
    }
    assert!(bridge.is_owned_selected(Some(OWN_CHAT)));
    assert!(bridge.is_owned_selected(Some("resumed-session-uuid")));
    assert!(!bridge.is_owned_selected(Some("other-session-uuid")));

    let responder = tokio::spawn(async move {
        if let Some(input) = prompt_rx.recv().await {
            assert_eq!(input.content, "Second prompt");
            let _ = input.accepted.send(Ok(()));
        }
    });

    bridge
        .submit("resumed-session-uuid", "Second prompt", None)
        .await
        .unwrap();
    responder.await.unwrap();

    let state = bridge.owned.lock().unwrap();
    assert!(state.busy);
    assert!(state.reply.is_empty());
    assert_eq!(state.turn_seq, 1);
    assert!(state.prompt_pre_recorded);
    assert!(state.transcript.contains("First turn answer"));
    assert!(
        state
            .transcript
            .ends_with("You\nSecond prompt\n\nAlphaCode\n")
    );
    assert_eq!(display_text_tail("abcdef", 3), "def");
}

#[test]
fn startup_prefers_launch_folder_and_skips_stale_saved_workspace() {
    let launch = tempfile::tempdir().unwrap();
    let saved = tempfile::tempdir().unwrap();
    let state = GuiPersistentState {
        active_workspace: Some(saved.path().join("missing").display().to_string()),
        last_working_dir: Some(saved.path().display().to_string()),
        ..GuiPersistentState::default()
    };
    assert_eq!(
        resolve_default_startup_working_dir(&state, Some(launch.path())),
        normalize_existing_dir(launch.path().to_str().unwrap())
    );
    assert_eq!(
        resolve_default_startup_working_dir(&state, None),
        normalize_existing_dir(saved.path().to_str().unwrap())
    );
}

#[tokio::test]
async fn startup_uses_the_launch_folder_and_defaults_dark_theme() {
    let _lock = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    let prev_cwd = std::env::current_dir().unwrap();
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    // The process launch folder is the GUI's startup workspace, including
    // when Explorer or a terminal launched the app from the home directory.
    let home_dir = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|p| p.is_dir());
    if let Some(ref home) = home_dir {
        let _ = std::env::set_current_dir(home);
    }

    let bridge = Bridge::with_saved_state();
    assert_eq!(bridge.gui_state.theme.as_deref(), Some("dark"));
    if let Some(home_dir) = home_dir.as_ref() {
        let expected = normalize_existing_dir(home_dir.to_str().unwrap());
        assert_eq!(bridge.owned.lock().unwrap().working_dir, expected.clone());
        assert_eq!(bridge.gui_state.active_workspace, expected);
    }
    let state_resp = bridge.gui_state_get();
    assert_eq!(state_resp["ok"], true);
    assert_eq!(state_resp["state"]["theme"], "dark");
    if home_dir.is_some() {
        assert_eq!(
            state_resp["state"]["workspaces"].as_array().unwrap().len(),
            1
        );
    }

    let _ = std::env::set_current_dir(prev_cwd);
    if let Some(prev) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[tokio::test]
async fn workspace_actions_and_new_chat_turn_isolation_work_with_sqlite() {
    let _lock = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let ws_a = temp.path().join("project_a");
    let ws_b = temp.path().join("project_b");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();
    let ws_a_str = normalize_existing_dir(&ws_a.to_string_lossy()).unwrap();
    let ws_b_str = normalize_existing_dir(&ws_b.to_string_lossy()).unwrap();

    let mut bridge = Bridge::with_saved_state();

    // Add workspaces
    let add_a = bridge.workspace_add(&BridgeRequest {
        action: "workspace_add".into(),
        working_dir: Some(ws_a_str.clone()),
        ..BridgeRequest::default()
    });
    assert_eq!(add_a["ok"], true);
    let add_b = bridge.workspace_add(&BridgeRequest {
        action: "workspace_add".into(),
        working_dir: Some(ws_b_str.clone()),
        ..BridgeRequest::default()
    });
    assert_eq!(add_b["ok"], true);

    // Select workspace_a without creating or resetting a chat
    {
        let mut owned = bridge.owned.lock().unwrap();
        owned.session_id = Some("existing-sess".into());
        owned.transcript = "keep me".into();
        owned.working_dir = Some(ws_b_str.clone());
    }
    let sel = bridge.workspace_select(&BridgeRequest {
        action: "workspace_select".into(),
        working_dir: Some(ws_a_str.clone()),
        ..BridgeRequest::default()
    });
    assert_eq!(sel["ok"], true);
    assert_eq!(sel["active_workspace"], ws_a_str);
    assert_eq!(
        bridge.owned.lock().unwrap().session_id.as_deref(),
        Some("existing-sess")
    );
    assert_eq!(bridge.owned.lock().unwrap().transcript, "keep me");
    // The open chat has history, so it stays in the folder it was started in.
    assert_eq!(
        bridge.owned.lock().unwrap().working_dir.as_deref(),
        Some(ws_b_str.as_str())
    );

    // Pin & collapse
    let pin = bridge.workspace_pin(&BridgeRequest {
        action: "workspace_pin".into(),
        working_dir: Some(ws_a_str.clone()),
        pinned: Some(true),
        ..BridgeRequest::default()
    });
    assert_eq!(pin["ok"], true);
    assert_eq!(pin["pinned"], true);

    let col = bridge.workspace_collapse(&BridgeRequest {
        action: "workspace_collapse".into(),
        working_dir: Some(ws_b_str.clone()),
        collapsed: Some(true),
        ..BridgeRequest::default()
    });
    assert_eq!(col["ok"], true);
    assert_eq!(col["collapsed"], true);

    // Remove workspace_b
    let rem = bridge.workspace_remove(&BridgeRequest {
        action: "workspace_remove".into(),
        working_dir: Some(ws_b_str.clone()),
        ..BridgeRequest::default()
    });
    assert_eq!(rem["ok"], true);
    assert_eq!(rem["removed"], true);
    assert!(!bridge.gui_state.workspaces.iter().any(|w| w == &ws_b_str));

    // new_chat returns __companion__ and preserves active workspace when working_dir is None
    let nc = bridge.submit_new_chat(None).await.unwrap();
    assert_eq!(nc["ok"], true);
    assert_eq!(nc["action"], "new_chat");
    assert_eq!(nc["new_chat"], true);
    assert_eq!(nc["session_id"], OWN_CHAT);
    assert_eq!(nc["working_dir"], ws_a_str);

    // Turn isolation: new_chat -> submit -> reply -> next submit -> snapshot live_reply
    let (prompt_tx, mut prompt_rx) = mpsc::channel(4);
    bridge.prompt_tx = Some(prompt_tx);
    let owned_ref = Arc::clone(&bridge.owned);
    // Completion signal for turn 1: polling `busy` with yield_now
    // spun the executor and hung forever if the responder died;
    // awaiting the signal is the deterministic rendezvous.
    let (turn1_done_tx, turn1_done_rx) = tokio::sync::oneshot::channel();
    let responder = tokio::spawn(async move {
        let p1 = prompt_rx.recv().await.unwrap();
        assert_eq!(p1.content, "Turn 1");
        let _ = p1.accepted.send(Ok(()));
        {
            let mut g = owned_ref.lock().unwrap();
            g.reply = "Answer 1".into();
            g.busy = false;
        }
        let _ = turn1_done_tx.send(());
        let p2 = prompt_rx.recv().await.unwrap();
        assert_eq!(p2.content, "Turn 2");
        let _ = p2.accepted.send(Ok(()));
    });

    bridge.submit(OWN_CHAT, "Turn 1", None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), turn1_done_rx)
        .await
        .expect("turn 1 responder finished")
        .expect("turn 1 completion signalled");
    assert!(!bridge.owned.lock().unwrap().busy);
    let snap1 = bridge.snapshot(Some(OWN_CHAT)).await;
    assert_eq!(snap1["live_reply"], "Answer 1");

    bridge.submit(OWN_CHAT, "Turn 2", None).await.unwrap();
    let snap2 = bridge.snapshot(Some(OWN_CHAT)).await;
    // live_reply must be current turn only (empty before Turn 2 streams), never "Answer 1"
    assert_eq!(snap2["live_reply"], "");
    assert!(snap2["reply"].as_str().unwrap().contains("Answer 1"));
    responder.await.unwrap();

    if let Some(prev) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[tokio::test]
async fn submit_requires_open_workspace_folder_and_new_chat_keeps_none_without_workspace() {
    let mut bridge = Bridge::default();
    // No workspace opened yet -> new_chat(None) keeps working_dir as None
    let nc = bridge.submit_new_chat(None).await.unwrap();
    assert!(nc["working_dir"].is_null());
    assert!(bridge.owned.lock().unwrap().working_dir.is_none());

    // submit without open workspace fails with exact message
    let err_none = bridge.submit(OWN_CHAT, "Fix bug", None).await.unwrap_err();
    assert!(
        err_none
            .to_string()
            .contains("Open a project folder first before sending a message"),
        "unexpected error: {err_none:#}"
    );

    // Non-existent directory also rejected
    bridge.owned.lock().unwrap().working_dir = Some("Z:/does_not_exist_12345".into());
    let err_missing = bridge.submit(OWN_CHAT, "Fix bug", None).await.unwrap_err();
    assert!(
        err_missing
            .to_string()
            .contains("Open a project folder first before sending a message"),
        "unexpected error: {err_missing:#}"
    );

    // ensure_owned_chat and new_chat without a valid workspace must not spawn a daemon session
    bridge.owned.lock().unwrap().working_dir = None;
    bridge.ensure_owned_chat();
    assert!(bridge.prompt_tx.is_none());
    let nc_resp = bridge
        .handle_bridge_request(BridgeRequest {
            action: "new_chat".into(),
            ..BridgeRequest::default()
        })
        .await;
    assert_eq!(nc_resp["ok"], true);
    assert!(nc_resp["working_dir"].is_null());
    assert!(bridge.prompt_tx.is_none());
    assert!(connect_owned_chat(None, None).await.is_err());
}

#[tokio::test]
async fn transcript_loads_stored_session_fast_from_disk_and_session_renamed_syncs_db() {
    let _lock = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let ws = temp.path().join("demo_ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ws_norm = db::normalize_workspace_path(&ws.to_string_lossy()).unwrap();

    let mut sess =
        crate::session::Session::create_with_id("sess_fast_load_1".to_string(), None, None);
    sess.working_dir = Some(ws_norm.clone());
    sess.add_message(
        crate::message::Role::User,
        vec![crate::message::ContentBlock::Text {
            text: "Explain WAL mode".into(),
            cache_control: None,
        }],
    );
    sess.add_message(
        crate::message::Role::Assistant,
        vec![crate::message::ContentBlock::Text {
            text: "WAL keeps readers non-blocking.".into(),
            cache_control: None,
        }],
    );
    sess.save().unwrap();

    // Even before `sessions` or `resume_chat`, `transcript` loads directly from disk
    let mut bridge = Bridge::default();
    let tr = bridge.transcript(Some("sess_fast_load_1")).await;
    assert_eq!(tr["ok"], true);
    assert_eq!(tr["transcript"]["message_count"], 2);
    assert_eq!(
        tr["transcript"]["messages"][1]["text"],
        "WAL keeps readers non-blocking."
    );

    // SessionRenamed updates owned.title, snapshot sessions[0].title, and alphacode.db
    {
        let mut owned = bridge.owned.lock().unwrap();
        owned.session_id = Some("sess_fast_load_1".into());
    }
    apply_owned_server_event(
        &bridge.owned,
        ServerEvent::SessionRenamed {
            session_id: "sess_fast_load_1".into(),
            title: None,
            display_title: "SQLite WAL Mode".into(),
        },
    );
    assert_eq!(
        bridge.owned.lock().unwrap().title.as_deref(),
        Some("SQLite WAL Mode")
    );
    let snap = bridge.snapshot(Some(OWN_CHAT)).await;
    assert_eq!(snap["sessions"][0]["title"], "SQLite WAL Mode");

    let db = db::GuiDb::open_default().unwrap();
    let row = db.get_chat("sess_fast_load_1").unwrap().unwrap();
    assert_eq!(row.title.as_deref(), Some("SQLite WAL Mode"));
    assert_eq!(row.workspace_path.as_deref(), Some(ws_norm.as_str()));

    if let Some(prev) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

fn upload_b64(bytes: &[u8]) -> String {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    STANDARD.encode(bytes)
}

#[test]
fn save_upload_assembles_chunks_into_the_session_upload_dir() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let first = vec![0xABu8; UPLOAD_CHUNK_BYTES];
    let tail = b"solid tail".to_vec();

    let part = save_upload_chunk(
        root,
        "session_1",
        "up-1",
        "model.stl",
        0,
        2,
        &upload_b64(&first),
        u64::MAX,
    )
    .unwrap();
    assert_eq!(part["complete"], false);
    assert_eq!(part["received_bytes"], UPLOAD_CHUNK_BYTES as u64);

    let done = save_upload_chunk(
        root,
        "session_1",
        "up-1",
        "model.stl",
        1,
        2,
        &upload_b64(&tail),
        u64::MAX,
    )
    .unwrap();
    assert_eq!(done["complete"], true);
    assert_eq!(
        done["bytes_written"],
        (UPLOAD_CHUNK_BYTES + tail.len()) as u64
    );
    let saved = root.join("session_1").join("model.stl");
    assert_eq!(done["path"], saved.to_string_lossy().replace('\\', "/"));
    let mut expected = first.clone();
    expected.extend_from_slice(&tail);
    assert_eq!(std::fs::read(&saved).unwrap(), expected);
    // The assembly file is gone once the upload completes.
    assert!(!root.join("session_1").join("up-1.part").exists());

    // A re-sent final chunk (lost response) replays the same answer.
    let replay = save_upload_chunk(
        root,
        "session_1",
        "up-1",
        "model.stl",
        1,
        2,
        &upload_b64(&tail),
        u64::MAX,
    )
    .unwrap();
    assert_eq!(replay["path"], done["path"]);

    // A second upload under the same name never overwrites the first.
    let again = save_upload_chunk(
        root,
        "session_1",
        "up-2",
        "model.stl",
        0,
        1,
        &upload_b64(b"x"),
        u64::MAX,
    )
    .unwrap();
    assert!(
        again["path"].as_str().unwrap().ends_with("model-1.stl"),
        "unexpected path: {}",
        again["path"]
    );
}

#[test]
fn save_upload_rejects_out_of_order_and_duplicate_chunks_safely() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let first = vec![7u8; UPLOAD_CHUNK_BYTES];

    // A non-zero chunk for an unknown upload is refused.
    assert!(
        save_upload_chunk(
            root,
            "session_1",
            "up-x",
            "plan.dxf",
            1,
            2,
            &upload_b64(b"zz"),
            u64::MAX
        )
        .is_err()
    );

    save_upload_chunk(
        root,
        "session_1",
        "up-x",
        "plan.dxf",
        0,
        2,
        &upload_b64(&first),
        u64::MAX,
    )
    .unwrap();
    // Re-sending the chunk that was just applied is an idempotent no-op.
    let duplicate = save_upload_chunk(
        root,
        "session_1",
        "up-x",
        "plan.dxf",
        0,
        2,
        &upload_b64(&first),
        u64::MAX,
    )
    .unwrap();
    assert_eq!(duplicate["received_bytes"], UPLOAD_CHUNK_BYTES as u64);
    // A different chunk under the same index corrupts nothing: it errors.
    let mut altered = first.clone();
    altered[0] = 9;
    assert!(
        save_upload_chunk(
            root,
            "session_1",
            "up-x",
            "plan.dxf",
            0,
            2,
            &upload_b64(&altered),
            u64::MAX
        )
        .is_err()
    );
    // Skipping ahead is refused.
    assert!(
        save_upload_chunk(
            root,
            "session_1",
            "up-x",
            "plan.dxf",
            5,
            6,
            &upload_b64(&first),
            u64::MAX
        )
        .is_err()
    );
}

#[test]
fn save_upload_enforces_cap_and_validates_names_and_ids() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let cap = (UPLOAD_CHUNK_BYTES + 10) as u64;
    let first = vec![3u8; UPLOAD_CHUNK_BYTES];
    save_upload_chunk(
        root,
        "session_1",
        "up-cap",
        "big.ifc",
        0,
        2,
        &upload_b64(&first),
        cap,
    )
    .unwrap();
    // The final chunk would cross the cap: refused, assembly cleaned up.
    let err = save_upload_chunk(
        root,
        "session_1",
        "up-cap",
        "big.ifc",
        1,
        2,
        &upload_b64(&[3u8; 20]),
        cap,
    );
    assert!(err.is_err());
    assert!(!root.join("session_1").join("up-cap.part").exists());
    assert!(!root.join("session_1").join("up-cap.meta").exists());

    // Traversal in the session or upload id is refused outright.
    assert!(
        save_upload_chunk(
            root,
            "../evil",
            "up-1",
            "plan.dxf",
            0,
            1,
            &upload_b64(b"x"),
            cap
        )
        .is_err()
    );
    assert!(
        save_upload_chunk(
            root,
            "session_1",
            "../evil",
            "plan.dxf",
            0,
            1,
            &upload_b64(b"x"),
            cap
        )
        .is_err()
    );
    // Unapproved extensions are refused; traversal in the file name is
    // stripped to a bare name inside the session directory.
    assert!(
        save_upload_chunk(
            root,
            "session_1",
            "up-2",
            "evil.exe",
            0,
            1,
            &upload_b64(b"x"),
            cap
        )
        .is_err()
    );
    let stripped = save_upload_chunk(
        root,
        "session_1",
        "up-3",
        "../../evil.dxf",
        0,
        1,
        &upload_b64(b"x"),
        cap,
    )
    .unwrap();
    assert!(
        stripped["path"]
            .as_str()
            .unwrap()
            .ends_with("session_1/evil.dxf"),
        "unexpected path: {}",
        stripped["path"]
    );
    let preserved_archive = save_upload_chunk(
        root,
        "session_1",
        "up-archive",
        "bundle.7z",
        0,
        1,
        &upload_b64(b"archive bytes"),
        cap,
    )
    .unwrap();
    assert!(
        preserved_archive["path"]
            .as_str()
            .unwrap()
            .ends_with("session_1/bundle.7z")
    );
    for (index, name) in [
        "bundle.zip",
        "bundle.tar",
        "bundle.gz",
        "bundle.tgz",
        "bundle.tar.bz2",
        "bundle.tar.xz",
        "bundle.tar.zst",
    ]
    .iter()
    .enumerate()
    {
        let result = save_upload_chunk(
            root,
            "session_1",
            &format!("up-compressed-{index}"),
            name,
            0,
            1,
            &upload_b64(b"compressed archive bytes"),
            cap,
        )
        .unwrap();
        assert!(
            result["path"]
                .as_str()
                .unwrap()
                .ends_with(&format!("session_1/{name}"))
        );
    }
    // Malformed chunks are refused: bad base64, short non-final chunk,
    // and an index outside the declared count.
    assert!(
        save_upload_chunk(
            root,
            "session_1",
            "up-4",
            "plan.dxf",
            0,
            1,
            "not base64!",
            cap
        )
        .is_err()
    );
    assert!(
        save_upload_chunk(
            root,
            "session_1",
            "up-5",
            "plan.dxf",
            0,
            2,
            &upload_b64(b"short"),
            cap
        )
        .is_err()
    );
    assert!(
        save_upload_chunk(
            root,
            "session_1",
            "up-6",
            "plan.dxf",
            1,
            1,
            &upload_b64(b"x"),
            cap
        )
        .is_err()
    );
}

#[test]
fn stored_transcript_folds_tool_output_into_the_calling_turn() {
    let mut sess = crate::session::Session::create(None, Some("Tools".into()));
    sess.add_message(
        crate::message::Role::User,
        vec![crate::message::ContentBlock::Text {
            text: "make a page".into(),
            cache_control: None,
        }],
    );
    sess.add_message(
        crate::message::Role::Assistant,
        vec![
            crate::message::ContentBlock::Text {
                text: "Creating it.".into(),
                cache_control: None,
            },
            crate::message::ContentBlock::ToolUse {
                id: "call-1".into(),
                name: "write".into(),
                input: json!({"file_path": "index.html"}),
                thought_signature: None,
            },
        ],
    );
    sess.add_message(
        crate::message::Role::User,
        vec![crate::message::ContentBlock::ToolResult {
            tool_use_id: "call-1".into(),
            content: "Created index.html (3 lines)".into(),
            is_error: None,
        }],
    );
    let transcript = build_stored_transcript_json(&sess);
    let msgs = transcript["messages"].as_array().unwrap();
    // The tool output is not a row of its own, so it can never read as something the user sent.
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["role"], "user");
    assert_eq!(msgs[1]["role"], "assistant");
    let tool = &msgs[1]["tools"][0];
    assert_eq!(tool["id"], "call-1");
    assert_eq!(tool["name"], "write");
    assert_eq!(tool["args"]["file_path"], "index.html");
    assert_eq!(tool["result"], "Created index.html (3 lines)");
    assert_eq!(tool["status"], "done");
}

#[tokio::test]
async fn last_chat_by_workspace_persists_and_cleans_up_on_workspace_remove() {
    let _lock = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let ws_a = temp.path().join("alpha");
    let ws_b = temp.path().join("beta");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();
    let ws_a_str = normalize_existing_dir(&ws_a.to_string_lossy()).unwrap();
    let ws_b_str = normalize_existing_dir(&ws_b.to_string_lossy()).unwrap();

    let mut bridge = Bridge::with_saved_state();
    let res = bridge.gui_state_set(&BridgeRequest {
        action: "gui_state_set".into(),
        updates: Some(json!({
            "workspaces": [ws_a_str, ws_b_str],
            "last_chat_by_workspace": {
                &ws_a_str: "chat_alpha_1",
                &ws_b_str: "chat_beta_2",
            }
        })),
        ..BridgeRequest::default()
    });
    assert_eq!(res["ok"], true);

    // Reload from SQLite and verify workspace_select reports each folder's last chat.
    let mut reloaded = Bridge::with_saved_state();
    let sel_a = reloaded.workspace_select(&BridgeRequest {
        action: "workspace_select".into(),
        working_dir: Some(ws_a_str.clone()),
        ..BridgeRequest::default()
    });
    assert_eq!(sel_a["ok"], true);
    assert_eq!(sel_a["last_chat_id"], "chat_alpha_1");

    let sel_b = reloaded.workspace_select(&BridgeRequest {
        action: "workspace_select".into(),
        working_dir: Some(ws_b_str.clone()),
        ..BridgeRequest::default()
    });
    assert_eq!(sel_b["ok"], true);
    assert_eq!(sel_b["last_chat_id"], "chat_beta_2");

    // Removing ws_b also removes its remembered last_chat_id entry.
    let rem = reloaded.workspace_remove(&BridgeRequest {
        action: "workspace_remove".into(),
        working_dir: Some(ws_b_str.clone()),
        ..BridgeRequest::default()
    });
    assert_eq!(rem["ok"], true);
    assert_eq!(reloaded.last_chat_for_workspace(&ws_b_str), None);
    assert_eq!(
        reloaded.last_chat_for_workspace(&ws_a_str).as_deref(),
        Some("chat_alpha_1")
    );

    if let Some(prev) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[tokio::test]
async fn resuming_parked_chat_syncs_active_workspace_and_returns_working_dir() {
    let _lock = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let ws_a = temp.path().join("repo_a");
    let ws_b = temp.path().join("repo_b");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();
    let ws_a_str = normalize_existing_dir(&ws_a.to_string_lossy()).unwrap();
    let ws_b_str = normalize_existing_dir(&ws_b.to_string_lossy()).unwrap();

    let mut bridge = Bridge::with_saved_state();
    // Simulate a live chat in ws_a, then park it by starting a new chat in ws_b.
    let (_prompt_tx, _prompt_rx) = mpsc::channel(4);
    bridge.prompt_tx = Some(_prompt_tx);
    {
        let mut owned = bridge.owned.lock().unwrap();
        owned.session_id = Some("sess_a".into());
        owned.working_dir = Some(ws_a_str.clone());
        owned.transcript = "You\nhello from A\n\n".into();
        owned.busy = true;
    }
    let nc = bridge.submit_new_chat(Some(&ws_b_str)).await.unwrap();
    assert_eq!(nc["working_dir"], ws_b_str);
    assert_eq!(
        bridge.gui_state.active_workspace.as_deref(),
        Some(ws_b_str.as_str())
    );
    assert_eq!(bridge.parked_chat_busy("sess_a"), Some(true));

    // Resuming the parked chat from ws_a must sync active_workspace back to ws_a
    // and include working_dir so the frontend updates Sidebar/Explorer/Terminal.
    let resumed = bridge.resume_stored_chat("sess_a").await.unwrap();
    assert_eq!(resumed["ok"], true);
    assert_eq!(resumed["resumed_live"], true);
    assert_eq!(resumed["working_dir"], ws_a_str);
    assert_eq!(
        bridge.gui_state.active_workspace.as_deref(),
        Some(ws_a_str.as_str())
    );
    assert_eq!(
        bridge.last_chat_for_workspace(&ws_a_str).as_deref(),
        Some("sess_a")
    );

    if let Some(prev) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[test]
fn live_retry_status_detail_publishes_and_clears_on_output_or_finish() {
    let state = Arc::new(Mutex::new(OwnedChat {
        busy: true,
        ..OwnedChat::default()
    }));
    apply_owned_server_event(
        &state,
        ServerEvent::StatusDetail {
            detail: "Connection failed — retrying (2/4) in 2s…".into(),
        },
    );
    {
        let owned = state.lock().unwrap();
        let update = owned.live_update();
        assert_eq!(
            update["live_status_detail"],
            "Connection failed — retrying (2/4) in 2s…"
        );
    }

    // Once assistant text arrives, the retry status clears automatically.
    apply_owned_server_event(
        &state,
        ServerEvent::TextDelta {
            text: "Hello!".into(),
        },
    );
    assert_eq!(state.lock().unwrap().live_status_detail, None);

    // Retry rollback sets status detail again, and finish_turn clears it.
    apply_owned_server_event(&state, ServerEvent::RetryRollback { attempt: 3, max: 4 });
    assert_eq!(
        state.lock().unwrap().live_status_detail.as_deref(),
        Some("Retrying attempt 3/4…")
    );
    state
        .lock()
        .unwrap()
        .finish_turn("Response failed", Some("boom".into()));
    assert_eq!(state.lock().unwrap().live_status_detail, None);
}
