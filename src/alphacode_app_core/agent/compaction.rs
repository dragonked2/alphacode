use super::*;

impl Agent {
    pub(super) fn note_compaction_applied(&mut self) {
        self.cache_tracker.reset();
        self.locked_tools = None;
        self.provider_session_id = None;
        self.session.provider_session_id = None;
    }

    pub fn poll_compaction_completion_event(&mut self) -> Option<CompactionEvent> {
        let compaction = self.registry.compaction();
        let event = match compaction.try_write() {
            Ok(mut manager) => {
                let event = manager.poll_compaction_event_with(self.session.provider_messages());
                if event.is_some() {
                    self.sync_session_compaction_state_from_manager(&manager);
                }
                event
            }
            Err(_) => {
                // Contended: the completion event stays queued in the
                // manager and the next poll picks it up. Count it so a
                // permanently wedged lock is visible in logs.
                self.compaction_lock_skips = self.compaction_lock_skips.saturating_add(1);
                if self.compaction_lock_skips == 1 || self.compaction_lock_skips.is_multiple_of(50)
                {
                    logging::warn(&format!(
                        "Compaction completion poll skipped {} time(s): manager lock contended",
                        self.compaction_lock_skips
                    ));
                }
                return None;
            }
        };
        self.compaction_lock_skips = 0;

        if event.is_some() {
            self.note_compaction_applied();
            // The summary that just landed is prose; pin the hunt's
            // accounting deterministically so resume cannot lose scope,
            // coverage, blocked items, or open hypotheses.
            self.pin_state_after_compaction();
            self.persist_session_best_effort("compaction completion");
        }

        event
    }

    pub fn request_manual_compaction(&mut self) -> (String, bool) {
        if !self.provider.supports_compaction() {
            return (
                "Manual compaction is not available for this provider.".to_string(),
                false,
            );
        }

        let provider = self.provider.fork();
        let compaction = self.registry.compaction();

        match compaction.try_write() {
            Ok(mut manager) => {
                let messages = self.session.provider_messages();
                let stats = manager.stats_with(messages);
                let status_msg = format!(
                    "**Context Status:**\n\
                    • Messages: {} (active), {} (total history)\n\
                    • Token usage: ~{}k (estimate ~{}k) / {}k ({:.1}%)\n\
                    • Has summary: {}\n\
                    • Compacting: {}",
                    stats.active_messages,
                    stats.total_turns,
                    stats.effective_tokens / 1000,
                    stats.token_estimate / 1000,
                    manager.token_budget() / 1000,
                    stats.context_usage * 100.0,
                    if stats.has_summary { "yes" } else { "no" },
                    if stats.is_compacting {
                        "in progress..."
                    } else {
                        "no"
                    }
                );

                match manager.force_compact_with(messages, provider) {
                    Ok(()) => (
                        format!(
                            "{}\n\n📦 **Compacting context** (manual) — summarizing older messages in the background to stay within the context window.\n\
                            The summary will be applied automatically when ready.",
                            status_msg
                        ),
                        true,
                    ),
                    Err(reason) => (
                        format!("{status_msg}\n\n⚠ **Cannot compact:** {reason}"),
                        false,
                    ),
                }
            }
            Err(_) => (
                "⚠ Cannot access compaction manager (lock held)".to_string(),
                false,
            ),
        }
    }

    fn is_context_limit_error(error: &str) -> bool {
        crate::alphacode_provider_core::error_classification::is_context_limit_error(error)
    }

    /// Best-effort emergency recovery after a context-limit error.
    ///
    /// Performs a synchronous hard compaction and resets provider session state,
    /// allowing the caller to retry the same turn immediately.
    pub(super) fn try_auto_compact_after_context_limit(&mut self, error: &str) -> bool {
        if crate::provider::openai_request::is_openai_encrypted_content_too_large_error(error)
            && self.try_recover_oversized_openai_native_compaction()
        {
            return true;
        }
        // A provider HTTP 413 ("request too large") is a *byte-size* failure
        // driven by inline base64 images, not a token-context overflow. Token
        // accounting deliberately undercounts images, so ordinary compaction
        // would not shrink the payload and the retry would 413 again. Strip
        // oversized images first.
        if self.try_recover_after_payload_too_large(error) {
            return true;
        }
        if !Self::is_context_limit_error(error) {
            return false;
        }
        if !self.provider.supports_compaction() {
            return false;
        }

        let context_limit = self.provider.context_window();
        let compaction = self.registry.compaction();

        let (dropped, usage_pct) = match compaction.try_write() {
            Ok(mut manager) => {
                // The model may have changed since the compaction manager was
                // seeded (for example, when the user switches from a cloud
                // model to a 16K local server). Keep both its budget and its
                // observed-token estimate aligned with the active provider.
                manager.set_budget(context_limit);
                manager.set_compaction_trigger_tokens(self.provider.compaction_trigger_tokens());
                let (dropped, usage_pct) = {
                    let all_messages = self.session.provider_messages();
                    // Do NOT fake the observed token count up to the limit
                    // here. `hard_compact_with` sizes its drop from a
                    // char-based estimate against `token_budget`, not from the
                    // observed count, so the fake buys nothing — but it *does*
                    // poison `effective_token_count_with` while the
                    // observation is fresh, which made the compaction
                    // event report `pre_tokens` as the entire context window
                    // (a 30k conversation was announced as
                    // "2,000,000,000->30,525 tokens" for providers whose
                    // unknown context window resolves to the 2e9 sentinel).
                    let usage_pct = manager.context_usage_with(all_messages) * 100.0;
                    let dropped = match manager.hard_compact_with(all_messages) {
                        Ok(dropped) => dropped,
                        Err(reason) => {
                            logging::warn(&format!(
                                "Context-limit auto-recovery failed: hard compact failed ({})",
                                reason
                            ));
                            return false;
                        }
                    };
                    (dropped, usage_pct)
                };
                self.sync_session_compaction_state_from_manager(&manager);
                (dropped, usage_pct)
            }
            Err(_) => {
                logging::warn("Context-limit auto-recovery skipped: compaction manager lock busy");
                return false;
            }
        };

        self.cache_tracker.reset();
        self.locked_tools = None;
        self.provider_session_id = None;
        self.session.provider_session_id = None;

        self.pin_state_after_compaction();
        logging::warn(&format!(
            "Context limit exceeded; auto-compacted and retrying (dropped {} messages, usage was {:.1}%)",
            dropped, usage_pct
        ));
        crate::runtime_memory_log::emit_event(
            crate::runtime_memory_log::RuntimeMemoryLogEvent::new(
                "auto_compaction_applied",
                "context_limit_auto_compaction",
            )
            .with_session_id(self.session.id.clone())
            .with_detail(format!(
                "dropped_messages={dropped},usage_pct={usage_pct:.1}"
            ))
            .force_attribution(),
        );

        true
    }

    /// Best-effort recovery after a provider HTTP 413 "request too large" error.
    ///
    /// This failure is caused by the serialized request body (dominated by inline
    /// base64 images) exceeding the provider's size cap, which is independent of
    /// the token context window. We strip oversized images from the persisted
    /// transcript, oldest-first, down to a conservative byte budget and reset the
    /// provider session/cache so the caller can retry the same turn immediately.
    fn try_recover_after_payload_too_large(&mut self, error: &str) -> bool {
        if !crate::compaction::is_request_payload_too_large_error(error) {
            return false;
        }

        let stripped = self
            .session
            .strip_oversized_images(crate::compaction::PAYLOAD_IMAGE_CHAR_BUDGET);
        if stripped == 0 {
            logging::warn(
                "Request-too-large recovery skipped: no oversized inline images to strip",
            );
            return false;
        }

        // The transcript changed; reseed compaction bookkeeping and reset
        // provider session/cache state so the retry sends the reduced payload.
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            let provider_messages = self.session.messages_for_provider();
            manager.reset();
            manager.sync_budget_for_provider(&*self.provider);
            if let Some(state) = self.session.compaction.as_ref() {
                manager.restore_persisted_state_with(state, &provider_messages);
            } else {
                manager.seed_restored_messages_with(&provider_messages);
            }
            self.sync_session_compaction_state_from_manager(&manager);
        }

        self.cache_tracker.reset();
        self.locked_tools = None;
        self.provider_session_id = None;
        self.session.provider_session_id = None;

        logging::warn(&format!(
            "Request body exceeded provider size limit; stripped {} oversized inline image(s) and retrying",
            stripped
        ));
        crate::runtime_memory_log::emit_event(
            crate::runtime_memory_log::RuntimeMemoryLogEvent::new(
                "payload_too_large_recovered",
                "request_payload_too_large",
            )
            .with_session_id(self.session.id.clone())
            .with_detail(format!("images_stripped={stripped}"))
            .force_attribution(),
        );

        true
    }

    fn try_recover_oversized_openai_native_compaction(&mut self) -> bool {
        let compaction = self.registry.compaction();
        let recovered = match compaction.try_write() {
            Ok(mut manager) => {
                if !manager.discard_oversized_openai_native_compaction() {
                    return false;
                }
                self.sync_session_compaction_state_from_manager(&manager);
                true
            }
            Err(_) => {
                logging::warn(
                    "OpenAI native compaction recovery skipped: compaction manager lock busy",
                );
                false
            }
        };

        if !recovered {
            return false;
        }

        self.cache_tracker.reset();
        self.locked_tools = None;
        self.provider_session_id = None;
        self.session.provider_session_id = None;

        logging::warn(
            "OpenAI native compaction payload exceeded provider size limit; discarded native state and retrying with text fallback",
        );
        crate::runtime_memory_log::emit_event(
            crate::runtime_memory_log::RuntimeMemoryLogEvent::new(
                "native_compaction_payload_recovered",
                "openai_encrypted_content_too_large",
            )
            .with_session_id(self.session.id.clone())
            .force_attribution(),
        );

        true
    }

    fn effective_context_tokens_from_usage(
        &self,
        input_tokens: u64,
        cache_read_input_tokens: Option<u64>,
        cache_creation_input_tokens: Option<u64>,
    ) -> u64 {
        // Shared heuristic (alphacode-compaction-core): keeps the compaction
        // manager's observed-token feed consistent with the client-side
        // context display.
        crate::compaction::effective_context_tokens_from_usage(
            self.provider.name(),
            input_tokens,
            cache_read_input_tokens,
            cache_creation_input_tokens,
        )
    }

    pub(super) fn update_compaction_usage_from_stream(
        &mut self,
        input_tokens: u64,
        cache_read_input_tokens: Option<u64>,
        cache_creation_input_tokens: Option<u64>,
    ) {
        if !self.provider.uses_alphacode_compaction() || input_tokens == 0 {
            return;
        }
        let observed = self.effective_context_tokens_from_usage(
            input_tokens,
            cache_read_input_tokens,
            cache_creation_input_tokens,
        );
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            manager.update_observed_input_tokens(observed);
            manager.push_token_snapshot(observed);
        };
    }

    /// Proactively compact context when usage exceeds the threshold.
    /// Called during long turns to prevent hitting the hard context limit.
    /// Returns true if compaction was triggered.
    pub(super) fn maybe_proactive_compact(&mut self) -> bool {
        let budget = self.provider.context_window();
        if budget == 0 {
            return false;
        }
        let compaction = self.registry.compaction();
        // Decide against the *active* model's window and trigger, not
        // whatever the manager was seeded with: a model can change without
        // reseeding (provider-internal switches, forked providers), and a
        // stale pair silently disables the trigger — e.g. a 256k working-set
        // trigger evaluated against a previous model's budget, or vice
        // versa. The context-limit recovery path already syncs for exactly
        // this reason; the proactive path must not be the one place that
        // forgets.
        if let Ok(mut manager) = compaction.try_write() {
            manager.sync_budget_for_provider(&*self.provider);
        }
        // Bounded retry on lock contention: this is the pre-request path,
        // not latency-critical streaming, and silently skipping here sends
        // an over-context request that pays a context-limit error plus
        // emergency compaction instead. ~50ms worst case, then warn+count.
        let mut read_guard = compaction.try_read();
        for _ in 0..25 {
            if read_guard.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
            read_guard = compaction.try_read();
        }
        let should_compact = match read_guard {
            Ok(manager) => {
                // Count-only first: the rolling active-char cache answers
                // this per-iteration threshold check without re-deriving
                // every provider message body. Only a dirty/mismatched
                // cache falls back to materializing the history.
                let effective_tokens =
                    match manager.effective_token_count_cached(self.session.messages.len()) {
                        Some(tokens) => tokens,
                        None => {
                            let messages = self.session.provider_messages();
                            manager.effective_token_count_with(messages)
                        }
                    };
                // The absolute threshold is the actual proactive trigger. The
                // manager's model-specific soft threshold remains an additional
                // safety net for models whose configured working set is lower.
                effective_tokens >= Self::PROACTIVE_COMPACTION_TOKEN_LIMIT
                    || manager.soft_compaction_threshold_reached_at(effective_tokens)
            }
            Err(_) => {
                self.compaction_lock_skips = self.compaction_lock_skips.saturating_add(1);
                logging::warn(&format!(
                    "Proactive compaction skipped ({} consecutive): manager lock contended;                      request may exceed the working-set trigger",
                    self.compaction_lock_skips
                ));
                return false;
            }
        };
        self.compaction_lock_skips = 0;
        if !should_compact {
            return false;
        }
        // Apply a local checkpoint so the proactive guard does not add a
        // summary request to the provider's request count.
        let mut write_guard = compaction.try_write();
        for _ in 0..25 {
            if write_guard.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
            write_guard = compaction.try_write();
        }
        let dropped = match write_guard {
            Ok(mut manager) => {
                // Minimum-delta hysteresis: when the kept tail alone
                // exceeds the target, folding a few messages every
                // cooldown churns the summary and the prompt-cache
                // prefix for no lasting saving. Wait for a meaningful
                // batch; the request projection holds the working set
                // meanwhile, and critical usage is never deferred.
                // One materialization shared by the defer check and the
                // compaction itself.
                let messages = self.session.provider_messages();
                if manager.proactive_local_defer_for_min_delta(
                    messages,
                    Self::PROACTIVE_COMPACTION_TOKEN_LIMIT,
                ) {
                    return false;
                }
                match manager.force_proactive_compact_locally_with(
                    messages,
                    Self::PROACTIVE_COMPACTION_TOKEN_LIMIT,
                ) {
                    Ok(dropped) => {
                        self.sync_session_compaction_state_from_manager(&manager);
                        Some(dropped)
                    }
                    Err(reason) => {
                        // Already-in-progress / cooldown are the guard
                        // working as designed, not failures: info, throttled.
                        if reason.contains("already in progress") || reason.contains("in cooldown")
                        {
                            logging::info_throttled(
                                "proactive-compaction-benign-skip",
                                &format!("Proactive compaction skipped: {reason}"),
                            );
                        } else {
                            logging::warn(&format!("Proactive compaction skipped: {reason}"));
                        }
                        None
                    }
                }
            }
            Err(_) => {
                self.compaction_lock_skips = self.compaction_lock_skips.saturating_add(1);
                logging::warn(&format!(
                    "Proactive compaction apply skipped ({} consecutive): manager lock contended",
                    self.compaction_lock_skips
                ));
                None
            }
        };
        match dropped {
            Some(dropped) => {
                logging::info(&format!(
                    "Proactive local compaction applied: dropped {} messages into a checkpoint",
                    dropped
                ));
                // Same post-compaction bookkeeping as the background
                // completion and context-limit paths: this is the common
                // compaction path during long turns, and without the pin
                // the hunt state the summary prose dropped is lost.
                self.note_compaction_applied();
                self.pin_state_after_compaction();
                self.persist_session_best_effort("proactive local compaction");
                true
            }
            None => false,
        }
    }

    /// Push an embedding snapshot for the semantic compaction mode.
    /// Called after each assistant turn with a short text snippet.
    /// No-op if the embedding model is unavailable or mode is not semantic.
    pub(super) fn push_embedding_snapshot_if_semantic(&mut self, text: &str) {
        use crate::alphacode_app_core::config::CompactionMode;
        let is_semantic = {
            let compaction = self.registry.compaction();
            compaction
                .try_read()
                .map(|m| m.mode() == CompactionMode::Semantic)
                .unwrap_or(false)
        };
        if !is_semantic {
            return;
        }
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            manager.push_embedding_snapshot(text);
        };
    }
}

/// Marker opening the pinned hunt-state message. Exactly one such
/// message exists per session: each compaction replaces it in place, so
/// weeks of compactions cannot accumulate stale pins.
pub(super) const HUNT_STATE_PIN_MARKER: &str = "[hunt-state-pin]";

/// Bounds for the pin: a summary must retain hunt state without the pin
/// itself becoming the context problem.
const HUNT_PIN_MAX_CHARS: usize = 6_000;
const HUNT_PIN_MAX_ITEMS_PER_SECTION: usize = 20;
const HUNT_PIN_MAX_ITEM_CHARS: usize = 200;

fn pin_line(value: &str) -> String {
    let flat: String = value
        .chars()
        .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
        .collect();
    let trimmed = flat.trim();
    if trimmed.chars().count() > HUNT_PIN_MAX_ITEM_CHARS {
        let kept: String = trimmed.chars().take(HUNT_PIN_MAX_ITEM_CHARS).collect();
        format!("{kept}…")
    } else {
        trimmed.to_string()
    }
}

fn pin_section(out: &mut String, title: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    out.push_str(&format!("\n{title}:\n"));
    for item in items.iter().take(HUNT_PIN_MAX_ITEMS_PER_SECTION) {
        out.push_str(&format!("- {}\n", pin_line(item)));
    }
    if items.len() > HUNT_PIN_MAX_ITEMS_PER_SECTION {
        out.push_str(&format!(
            "- …and {} more in the durable state record\n",
            items.len() - HUNT_PIN_MAX_ITEMS_PER_SECTION
        ));
    }
}

/// Render the hunt state a compaction summary must not lose: scope,
/// coverage tried/untried, findings with stage, blocked items with
/// reasons, open hypotheses/leads, rejected hypotheses, next actions.
///
/// Compaction summaries are model-written prose over a truncated
/// transcript; nothing in them is guaranteed to retain the hunt's
/// accounting, and a resumed hunt that forgets blocked items re-probes
/// dead ends while one that forgets coverage re-walks tested classes.
/// This pin is rendered deterministically from the durable engagement
/// record instead, bounded in size, and replaced (never appended) on
/// each compaction. Returns `None` when there is no hunt substance.
pub(super) fn render_hunt_state_pin(
    state: &crate::engagement_runtime::EngagementRuntime,
) -> Option<String> {
    render_hunt_state_pin_from(
        &state.research,
        state.policy.as_ref(),
        &state.coverage.gaps(),
        !state.exchanges.is_empty(),
        &credential_wall_surfaces(&state.exchanges),
    )
}

/// Surfaces where recent exchanges hit a credential wall: the target
/// is asking for a one-time code / second factor the agent may not be
/// able to produce. Mirrors the engagement runtime's summary
/// derivation (same markers, same last-200 window, origin+path only —
/// never query, body, or header values) because the wall is not
/// stored as its own state; without it in the pin, a resumed hunt
/// re-discovers the wall by submitting codes it cannot complete.
/// A wall is a prerequisite statement, not a finding and not a
/// negative.
fn credential_wall_surfaces(
    exchanges: &[crate::alphacode_security_core::HttpExchange],
) -> Vec<String> {
    const MAX_WALLS: usize = 8;
    let mut walls: Vec<String> = Vec::new();
    for exchange in exchanges.iter().rev().take(200) {
        let Some(body) = exchange.response_body.as_deref() else {
            continue;
        };
        let body = body.to_ascii_lowercase();
        let asks_for_code = [
            "otp",
            "one-time code",
            "one time code",
            "verification code",
            "two-factor",
            "two factor",
            "2fa",
            "mfa",
            "authenticator code",
        ]
        .iter()
        .any(|marker| body.contains(marker));
        let is_a_wall = ["required", "enter", "sent", "verify", "pending"]
            .iter()
            .any(|marker| body.contains(marker));
        if !(asks_for_code && is_a_wall) {
            continue;
        }
        let Ok(parsed) = url::Url::parse(&exchange.url) else {
            continue;
        };
        let Some(host) = parsed.host_str() else {
            continue;
        };
        let surface = format!(
            "{}://{}{}",
            parsed.scheme(),
            host.to_ascii_lowercase(),
            parsed.path()
        );
        if !walls.contains(&surface) {
            walls.push(surface);
            if walls.len() >= MAX_WALLS {
                break;
            }
        }
    }
    walls
}

/// Parts-based core of [`render_hunt_state_pin`], so the rendering is
/// testable without constructing the whole engagement record.
pub(super) fn render_hunt_state_pin_from(
    research: &crate::alphacode_security_core::ResearchSession,
    policy: Option<&crate::alphacode_security_core::ScopePolicy>,
    coverage_gaps: &[crate::alphacode_security_core::gap_audit::Gap],
    has_exchanges: bool,
    credential_walls: &[String],
) -> Option<String> {
    use crate::alphacode_security_core::investigation::InvestigationStatus;

    let leads = research.investigation.leads();
    if !has_exchanges
        && leads.is_empty()
        && research.findings.is_empty()
        && research.rejected_hypotheses.is_empty()
    {
        return None;
    }

    let mut out = format!(
        "{HUNT_STATE_PIN_MARKER} Durable hunt state (rendered from the engagement record at \
         compaction; trust this over summary prose). Resume from here: do not re-probe blocked \
         or rejected items without new evidence, and do not re-test covered classes.\nObjective: {}",
        pin_line(&research.objective)
    );

    let mut scope: Vec<String> = research.scope.clone();
    if let Some(policy) = policy {
        scope.extend(
            policy
                .in_scope
                .iter()
                .map(|pattern| format!("in scope: {}", pattern.describe())),
        );
        scope.extend(
            policy
                .out_of_scope
                .iter()
                .map(|pattern| format!("out of scope: {}", pattern.describe())),
        );
        if !policy.excluded_vuln_classes.is_empty() {
            scope.push(format!(
                "excluded classes: {}",
                policy.excluded_vuln_classes.join(", ")
            ));
        }
    }
    pin_section(&mut out, "Scope", &scope);

    // Coverage tried (ledger entries with techniques) and untried (gap
    // matrix cells that do not count as coverage).
    let tried: Vec<String> = research
        .coverage
        .entries
        .values()
        .map(|entry| {
            format!(
                "{}@{} [{}] techniques: {}",
                entry.component.component,
                entry.revision,
                entry.component.repository,
                entry
                    .techniques
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
        .collect();
    pin_section(&mut out, "Coverage tried", &tried);
    let untried: Vec<String> = coverage_gaps
        .iter()
        .map(|gap| {
            format!(
                "{} / {} ({}){}",
                gap.surface,
                gap.class,
                gap.state.as_str(),
                gap.blocker
                    .as_deref()
                    .map(|blocker| format!(" — blocked: {blocker}"))
                    .unwrap_or_default()
            )
        })
        .collect();
    pin_section(&mut out, "Coverage untried (gaps)", &untried);

    let findings: Vec<String> = research
        .findings
        .iter()
        .map(|finding| {
            // Evidence pointer: where the proof lives, so a resumed
            // hunt re-reads the recorded exchange instead of
            // re-probing to reconstruct it. The proof exchange is the
            // strongest pointer; the endpoint is the fallback; with
            // neither, nothing is invented.
            let evidence = finding
                .proof
                .as_ref()
                .and_then(|proof| proof.test_exchange.as_ref())
                .map(|exchange| {
                    // Origin+path only: a query string can carry
                    // tokens, and method+path+status already identify
                    // the recorded exchange in the durable record.
                    let surface = url::Url::parse(&exchange.url)
                        .map(|mut parsed| {
                            parsed.set_query(None);
                            parsed.set_fragment(None);
                            parsed.to_string()
                        })
                        .unwrap_or_else(|_| exchange.url.clone());
                    format!(
                        " — evidence: proof exchange {} {} -> {}",
                        exchange.method, surface, exchange.status
                    )
                })
                .or_else(|| {
                    finding
                        .endpoint
                        .as_deref()
                        .map(|endpoint| format!(" — evidence: endpoint {endpoint}"))
                })
                .unwrap_or_default();
            format!(
                "{} [{}] {}{}{}",
                finding.id,
                finding.stage.as_str(),
                finding.title,
                evidence,
                finding
                    .terminal_reason
                    .as_deref()
                    .map(|reason| format!(" — reason: {reason}"))
                    .unwrap_or_default()
            )
        })
        .collect();
    pin_section(&mut out, "Findings by stage", &findings);

    // Credential walls before open leads and next actions: under the
    // pin's size cap, truncation eats from the end, and a wall lost
    // to truncation costs re-submitted codes on resume while a lost
    // next-action line costs only a re-plan.
    let walls: Vec<String> = credential_walls
        .iter()
        .map(|surface| {
            format!(
                "{surface} — needs operator fixture (deliverable code channel, TOTP seed, \
                 or second owned account); do not submit codes without one"
            )
        })
        .collect();
    pin_section(&mut out, "Credential walls (blocked prerequisites)", &walls);

    let status_name = |status: InvestigationStatus| match status {
        InvestigationStatus::Discovered => "discovered",
        InvestigationStatus::Hypothesized => "hypothesized",
        InvestigationStatus::Investigating => "investigating",
        InvestigationStatus::Validated => "validated",
        InvestigationStatus::Rejected => "rejected",
        InvestigationStatus::Blocked => "blocked",
        InvestigationStatus::Supported => "supported",
        InvestigationStatus::Inconclusive => "inconclusive",
        InvestigationStatus::Paused => "paused",
    };
    let open: Vec<String> = leads
        .values()
        .filter(|lead| {
            matches!(
                lead.status,
                InvestigationStatus::Discovered
                    | InvestigationStatus::Hypothesized
                    | InvestigationStatus::Investigating
                    | InvestigationStatus::Supported
                    | InvestigationStatus::Inconclusive
                    | InvestigationStatus::Paused
            )
        })
        .map(|lead| {
            format!(
                "{} [{}] {} on {}: {}",
                lead.id,
                status_name(lead.status),
                lead.category,
                lead.asset,
                lead.suspected_behavior
            )
        })
        .collect();
    pin_section(&mut out, "Open hypotheses/leads", &open);

    let blocked: Vec<String> = leads
        .values()
        .filter(|lead| lead.status == InvestigationStatus::Blocked)
        .map(|lead| {
            format!(
                "{} {} on {} — blocked: {}",
                lead.id,
                lead.category,
                lead.asset,
                lead.blocker
                    .as_deref()
                    .or(lead.disposition.as_deref())
                    .unwrap_or("reason not recorded")
            )
        })
        .chain(
            research
                .findings
                .iter()
                .filter(|finding| finding.stage.is_dead_end())
                .map(|finding| {
                    format!(
                        "{} [{}] {} — {}",
                        finding.id,
                        finding.stage.as_str(),
                        finding.title,
                        finding
                            .terminal_reason
                            .as_deref()
                            .unwrap_or("reason not recorded")
                    )
                }),
        )
        .collect();
    pin_section(&mut out, "Blocked/rejected (do not re-probe)", &blocked);

    let rejected: Vec<String> = research
        .rejected_hypotheses
        .iter()
        .map(|record| {
            format!(
                "{} — {} (gaps: {})",
                record.hypothesis,
                record.rationale,
                if record.coverage_gaps.is_empty() {
                    "none".to_string()
                } else {
                    record.coverage_gaps.join("; ")
                }
            )
        })
        .collect();
    pin_section(&mut out, "Rejected hypotheses", &rejected);
    pin_section(&mut out, "Next actions", &research.next_actions);

    if out.chars().count() > HUNT_PIN_MAX_CHARS {
        out = out.chars().take(HUNT_PIN_MAX_CHARS).collect();
        out.push_str("\n…pin truncated; full state in the durable engagement record");
    }
    Some(out)
}

/// Marker opening the pinned general working-state message. Exactly one
/// such message exists per session, replaced in place like the hunt pin.
pub(super) const WORKING_STATE_PIN_MARKER: &str = "[working-state-pin]";

/// Coding context the working-state pin carries through compaction:
/// branch, the last verification command and its outcome, and the
/// exact first error line when that verification failed.
///
/// The pin was hunt-shaped and todo-shaped but coding-thin: a resumed
/// coding session knew its todos yet not which branch it was on,
/// whether tests last passed, or what the compiler actually said —
/// so it re-ran builds to rediscover state, or worse, assumed green.
/// All three fields are deterministic: branch from `.git/HEAD` (a
/// file read, never a subprocess in the compaction path), verification
/// from transcript bash calls and their recorded exit codes. Outcome
/// is only claimed when an exit code (or error flag) proves it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct CodingPinContext {
    pub branch: Option<String>,
    /// e.g. "`cargo test --lib` — FAILED (exit 101)" / "— passed".
    pub last_verification: Option<String>,
    /// Exact first error line of the last failed verification.
    pub last_error: Option<String>,
}

impl CodingPinContext {
    fn is_empty(&self) -> bool {
        self.branch.is_none() && self.last_verification.is_none()
    }
}

const VERIFICATION_MARKERS: &[&str] = &[
    "cargo test",
    "cargo check",
    "cargo clippy",
    "cargo build",
    "cargo fmt",
    "npm test",
    "npm run build",
    "npm run test",
    "pnpm test",
    "yarn test",
    "pytest",
    "python -m pytest",
    "python -m unittest",
    "go test",
    "go build",
    "go vet",
    "make test",
    "make check",
    "make clippy",
    "tsc",
    "mvn test",
    "gradle test",
    "gradlew test",
    "dotnet test",
    "dotnet build",
];

/// Extract branch-independent coding context from transcript tool
/// calls paired with their results, oldest first. The *last*
/// verification wins; a later pass clears the earlier error line.
pub(super) fn coding_context_from_tool_calls<'a>(
    calls: impl Iterator<Item = (&'a str, &'a serde_json::Value, Option<(&'a str, bool)>)>,
) -> CodingPinContext {
    let mut context = CodingPinContext::default();
    for (name, input, result) in calls {
        if name != "bash" {
            continue;
        }
        let Some(command) = input.get("command").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let lowered = command.to_ascii_lowercase();
        if !VERIFICATION_MARKERS
            .iter()
            .any(|marker| lowered.contains(marker))
        {
            continue;
        }
        let command_line = command.lines().next().unwrap_or(command).trim();
        let (outcome, error_line) = match result {
            Some((text, is_error)) => {
                let exit = text
                    .rsplit("Exit code: ")
                    .next()
                    .and_then(|tail| {
                        tail.trim_start()
                            .split(|ch: char| !ch.is_ascii_digit() && ch != '-')
                            .next()
                    })
                    .and_then(|code| code.parse::<i64>().ok());
                match exit {
                    Some(0) => ("passed".to_string(), None),
                    Some(code) => (format!("FAILED (exit {code})"), first_error_line(text)),
                    None if is_error => ("FAILED".to_string(), first_error_line(text)),
                    None => ("outcome not recorded".to_string(), None),
                }
            }
            None => ("outcome not recorded".to_string(), None),
        };
        context.last_verification = Some(format!("`{command_line}` — {outcome}"));
        context.last_error = error_line;
    }
    context
}

/// First line that looks like the actual failure, verbatim. Compiler
/// and test-runner first error lines are the highest-value 200 chars
/// in a transcript; summary prose paraphrasing them is how a resumed
/// session chases the wrong error.
fn first_error_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| {
            let lower = line.to_ascii_lowercase();
            lower.starts_with("error")
                || lower.contains("error[")
                || lower.contains("error:")
                || lower.starts_with("failed")
                || lower.contains("panicked at")
                || lower.contains("assertionerror")
                || lower.starts_with("fail:")
        })
        .map(str::to_string)
}

/// Current branch from `.git/HEAD`, walking up from `start` (bounded).
/// Handles worktrees (`.git` file with `gitdir:`). Detached HEAD
/// renders as the short commit. `None` outside a repo — never guessed.
pub(super) fn git_branch_from(start: &std::path::Path) -> Option<String> {
    let mut dir = Some(start);
    for _ in 0..12 {
        let current = dir?;
        let git = current.join(".git");
        let head_path = if git.is_dir() {
            git.join("HEAD")
        } else if git.is_file() {
            let pointer = std::fs::read_to_string(&git).ok()?;
            let gitdir = pointer.trim().strip_prefix("gitdir:")?.trim();
            let gitdir = std::path::Path::new(gitdir);
            let gitdir = if gitdir.is_absolute() {
                gitdir.to_path_buf()
            } else {
                current.join(gitdir)
            };
            gitdir.join("HEAD")
        } else {
            dir = current.parent();
            continue;
        };
        let head = std::fs::read_to_string(head_path).ok()?;
        let head = head.trim();
        return Some(match head.strip_prefix("ref: refs/heads/") {
            Some(branch) => branch.to_string(),
            None if head.len() >= 7 && head.bytes().all(|b| b.is_ascii_hexdigit()) => {
                format!("detached at {}", &head[..7])
            }
            None => return None,
        });
    }
    None
}

/// Render the general (non-hunt) working state a compaction summary must
/// not lose: goal, open/blocked todos with ids, key/changed files,
/// blockers with reopen conditions, and the next step.
///
/// Same rationale as the hunt pin: summary prose over a truncated
/// transcript routinely drops todo ids, which files were already
/// changed, and what a blocked item is waiting on, so a resumed session
/// re-plans from scratch or re-edits finished work. Rendered
/// deterministically from the goal contract / persisted todo state /
/// transcript tool calls, bounded like the hunt pin. Returns `None`
/// when there is no goal, no open or blocked todo, and no coding
/// context — a bare file list is not working state worth pinning,
/// but branch + last verification outcome is, even without todos.
pub(super) fn render_working_state_pin_from(
    goal: Option<&str>,
    goal_criteria: &[String],
    todos: &[crate::alphacode_task_types::TodoItem],
    key_files: &[String],
    coding: &CodingPinContext,
) -> Option<String> {
    let completed = crate::alphacode_task_types::completed_todo_ids(todos.iter());
    let is_blocked = |todo: &crate::alphacode_task_types::TodoItem| {
        crate::alphacode_task_types::todo_still_blocked(todo, &completed)
    };
    let open: Vec<&crate::alphacode_task_types::TodoItem> = todos
        .iter()
        .filter(|todo| matches!(todo.status.as_str(), "pending" | "in_progress"))
        .filter(|todo| !is_blocked(todo))
        .collect();
    let blocked: Vec<&crate::alphacode_task_types::TodoItem> =
        todos.iter().filter(|todo| is_blocked(todo)).collect();

    let goal = goal.map(str::trim).filter(|goal| !goal.is_empty());
    if goal.is_none() && open.is_empty() && blocked.is_empty() && coding.is_empty() {
        return None;
    }

    let mut out = format!(
        "{WORKING_STATE_PIN_MARKER} Durable working state (rendered from the goal/todo records \
         at compaction; trust this over summary prose). Resume from the next step; do not \
         redo completed todos or re-edit changed files without checking them first."
    );
    if let Some(goal) = goal {
        out.push_str(&format!("\nGoal: {}", pin_line(goal)));
    }
    pin_section(&mut out, "Goal criteria", goal_criteria);

    // Coding context early: branch and last verification outcome are
    // what a resumed session acts on first, and truncation eats the
    // end of the pin, not the start. Changed files below are the
    // session's edits; the full dirty set still needs `git status`.
    if let Some(branch) = &coding.branch {
        out.push_str(&format!("\nBranch: {}", pin_line(branch)));
    }
    if let Some(verification) = &coding.last_verification {
        out.push_str(&format!("\nLast verification: {}", pin_line(verification)));
    }
    if let Some(error) = &coding.last_error {
        out.push_str(&format!("\nLast error (exact): {}", pin_line(error)));
    }

    let open_lines: Vec<String> = open
        .iter()
        .map(|todo| format!("{} [{}] {}", todo.id, todo.status, todo.content))
        .collect();
    pin_section(&mut out, "Open todos", &open_lines);

    // Blockers before files/next step: under the size cap truncation
    // eats from the end, and a lost reopen condition strands the item.
    let blocked_lines: Vec<String> = blocked
        .iter()
        .map(|todo| {
            let waiting_on: Vec<&str> = todo
                .blocked_by
                .iter()
                .map(String::as_str)
                .filter(|blocker| !completed.contains(blocker))
                .collect();
            if waiting_on.is_empty() {
                format!(
                    "{} [blocked] {} — reopen when the recorded blocker clears",
                    todo.id, todo.content
                )
            } else {
                format!(
                    "{} [blocked] {} — blocked by: {}; reopen when those todos complete",
                    todo.id,
                    todo.content,
                    waiting_on.join(", ")
                )
            }
        })
        .collect();
    pin_section(
        &mut out,
        "Blocked todos (blockers/reopen conditions)",
        &blocked_lines,
    );

    pin_section(&mut out, "Key/changed files (most recent first)", key_files);

    let next_step = open
        .iter()
        .find(|todo| todo.status == "in_progress")
        .or_else(|| open.first())
        .map(|todo| format!("{} {}", todo.id, todo.content))
        .or_else(|| {
            blocked
                .first()
                .map(|todo| format!("unblock {} {} (see blockers above)", todo.id, todo.content))
        });
    if let Some(next_step) = next_step {
        out.push_str(&format!("\nNext step: {}", pin_line(&next_step)));
    }

    if out.chars().count() > HUNT_PIN_MAX_CHARS {
        out = out.chars().take(HUNT_PIN_MAX_CHARS).collect();
        out.push_str("\n…pin truncated; full state in the goal/todo records");
    }
    Some(out)
}

/// Key/changed file paths from transcript tool calls, most recently
/// touched first, deduplicated. Edits/writes outrank reads for the same
/// path (a file read then edited is a changed file). Bounded by the
/// pin's per-section item cap at render time; collection itself stops
/// at a small multiple so a huge transcript stays cheap to scan.
pub(super) fn key_files_from_tool_calls<'a>(
    calls: impl Iterator<Item = (&'a str, &'a serde_json::Value)>,
) -> Vec<String> {
    const MAX_KEY_FILES: usize = HUNT_PIN_MAX_ITEMS_PER_SECTION;
    // path -> (last touch order, ever edited)
    let mut files: std::collections::HashMap<String, (usize, bool)> =
        std::collections::HashMap::new();
    for (order, (name, input)) in calls.enumerate() {
        let edited = matches!(name, "write" | "edit" | "apply_patch");
        if !edited && name != "read" {
            continue;
        }
        let Some(path) = input
            .get("file_path")
            .or_else(|| input.get("path"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
        else {
            continue;
        };
        let entry = files.entry(path.to_string()).or_insert((order, false));
        entry.0 = order;
        entry.1 |= edited;
    }
    let mut files: Vec<(String, (usize, bool))> = files.into_iter().collect();
    files.sort_by_key(|(_, (order, _))| std::cmp::Reverse(*order));
    files.truncate(MAX_KEY_FILES);
    files
        .into_iter()
        .map(|(path, (_, edited))| {
            if edited {
                format!("{path} (changed)")
            } else {
                format!("{path} (read)")
            }
        })
        .collect()
}

/// Where a state pin goes on a compaction, given any existing
/// pin's index and the manager's compacted count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HuntPinAction {
    /// No pin yet: append one at the end of the active tail.
    Append,
    /// Pin is still in the active tail: replace it in place.
    ReplaceInPlace(usize),
    /// Pin has been compacted over: it sits in the summarized prefix
    /// the model no longer sees, so move it to the end of the tail.
    MoveToEnd(usize),
}

pub(super) fn hunt_pin_action(existing: Option<usize>, compacted_count: usize) -> HuntPinAction {
    match existing {
        None => HuntPinAction::Append,
        Some(index) if index < compacted_count => HuntPinAction::MoveToEnd(index),
        Some(index) => HuntPinAction::ReplaceInPlace(index),
    }
}

impl Agent {
    /// Pin durable state into the transcript after a compaction is
    /// applied: hunt state (when an engagement exists) and general
    /// working state (goal/todos/files). Each pin is single-instance
    /// and replaced in place. Best-effort: a pin failure must never
    /// fail the compaction that triggered it. Every compaction path
    /// that applied a summary calls this — background completion,
    /// context-limit recovery, proactive local compaction, and the
    /// provider-message path in `agent.rs`.
    pub(super) fn pin_state_after_compaction(&mut self) {
        let guard_pin = self.session_guard.note_compaction();
        self.upsert_state_pin(
            "SESSION_GUARD_PIN_MARKER",
            guard_pin,
            "session guard pin after compaction",
        );
        self.pin_hunt_state_after_compaction();
        self.pin_working_state_after_compaction();
    }

    fn pin_hunt_state_after_compaction(&mut self) {
        let Ok(Some(state)) = crate::engagement_runtime::read(&self.session.id) else {
            return;
        };
        let Some(pin) = render_hunt_state_pin(&state) else {
            return;
        };
        self.upsert_state_pin(
            HUNT_STATE_PIN_MARKER,
            pin,
            "hunt state pin after compaction",
        );
    }

    fn pin_working_state_after_compaction(&mut self) {
        let todo_state = crate::todo::load_session_state(&self.session.id).unwrap_or_default();
        let (goal, criteria): (Option<String>, Vec<String>) = match &self.goal_contract {
            Some(contract) => (
                Some(contract.objective.clone()),
                contract
                    .success_criteria
                    .iter()
                    .map(|criterion| criterion.statement.clone())
                    .collect(),
            ),
            None => (todo_state.plan.user_intention.clone(), Vec::new()),
        };
        let key_files =
            key_files_from_tool_calls(self.session.messages.iter().flat_map(|message| {
                message.content.iter().filter_map(|block| match block {
                    ContentBlock::ToolUse { name, input, .. } => Some((name.as_str(), input)),
                    _ => None,
                })
            }));
        // Pair tool calls with their results for the coding pin.
        let results: std::collections::HashMap<&str, (&str, bool)> = self
            .session
            .messages
            .iter()
            .flat_map(|message| message.content.iter())
            .filter_map(|block| match block {
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => Some((
                    tool_use_id.as_str(),
                    (content.as_str(), is_error.unwrap_or(false)),
                )),
                _ => None,
            })
            .collect();
        let mut coding =
            coding_context_from_tool_calls(self.session.messages.iter().flat_map(|message| {
                message.content.iter().filter_map(|block| match block {
                    ContentBlock::ToolUse {
                        id, name, input, ..
                    } => Some((name.as_str(), input, results.get(id.as_str()).copied())),
                    _ => None,
                })
            }));
        coding.branch = self
            .session
            .working_dir
            .as_deref()
            .and_then(|dir| git_branch_from(std::path::Path::new(dir)));
        let Some(pin) = render_working_state_pin_from(
            goal.as_deref(),
            &criteria,
            &todo_state.todos,
            &key_files,
            &coding,
        ) else {
            return;
        };
        self.upsert_state_pin(
            WORKING_STATE_PIN_MARKER,
            pin,
            "working state pin after compaction",
        );
    }

    /// Insert or replace the single pin message identified by `marker`,
    /// keeping it in the active tail the model actually sees.
    fn upsert_state_pin(&mut self, marker: &str, pin: String, persist_label: &str) {
        // Index first: holding a &mut into the transcript across the
        // add_message call in the None arm would not borrow-check.
        let existing = self.session.messages.iter().position(|message| {
            message.content.iter().any(|block| {
                matches!(block, ContentBlock::Text { text, .. } if text.starts_with(marker))
            })
        });
        let compacted_count = {
            let compaction = self.registry.compaction();
            compaction
                .try_read()
                .map(|manager| manager.compacted_count())
                .unwrap_or(0)
        };
        let pin_content = vec![ContentBlock::Text {
            text: pin.clone(),
            cache_control: None,
        }];
        match hunt_pin_action(existing, compacted_count) {
            HuntPinAction::ReplaceInPlace(index) => {
                // Skip the rewrite (and its full-dirty snapshot) when
                // the pin is unchanged. When it does change, go through
                // `replace_message_content`: mutating the stored message
                // directly is not journaled, so persistence wrote an
                // empty delta and the old pin resurrected on resume.
                let unchanged = self.session.messages[index]
                    .content
                    .iter()
                    .any(|block| matches!(block, ContentBlock::Text { text, .. } if text == &pin));
                if !unchanged {
                    self.session.replace_message_content(index, pin_content);
                    let compaction = self.registry.compaction();
                    if let Ok(mut manager) = compaction.try_write() {
                        manager.note_transcript_rewritten();
                    }
                }
            }
            HuntPinAction::MoveToEnd(index) => {
                if self.session.remove_message_at(index) {
                    let compaction = self.registry.compaction();
                    if let Ok(mut manager) = compaction.try_write() {
                        manager.notify_message_removed_at(index);
                    }
                }
                self.add_message(Role::User, pin_content);
            }
            HuntPinAction::Append => {
                self.add_message(Role::User, pin_content);
            }
        }
        self.persist_session_best_effort(persist_label);
    }
}

#[cfg(test)]
mod tests {
    use super::Agent;

    #[test]
    fn regression_1094_provider_diagnostics_do_not_trigger_compaction() {
        let error = "OpenAI Responses request failed\n  endpoint: https://agentrouter.org/v1/responses\n  model: gpt-6-astra\n  context_estimate: ~11780 tokens\n  status: 400 Bad Request\n  response: {\"error\":{\"message\":\"The requested item was created under a different OpenAI resource. Use the same resource that created the item to access it.\",\"type\":\"invalid_request_error\"}}\nHint: The prompt may exceed this model's context window — try /compact.";
        assert!(!Agent::is_context_limit_error(error));
        assert!(!Agent::is_context_limit_error(
            "Failed to send request\n  context_estimate: ~3000 tokens\nconnection refused"
        ));
        assert!(!Agent::is_context_limit_error(
            "max_output_tokens exceeds the output token limit"
        ));
    }

    #[test]
    fn recognizes_openai_compatible_preflight_context_errors() {
        assert!(Agent::is_context_limit_error(
            "OpenAI-compatible request exceeds context\n  context_window: 8192 tokens"
        ));
        assert!(Agent::is_context_limit_error(
            "provider response: context_length_exceeded"
        ));
        assert!(!Agent::is_context_limit_error("connection refused"));
    }
    /// Compaction must pin hunt state deterministically: scope, coverage
    /// tried, findings with stage, blocked items with reasons, and open
    /// hypotheses all survive in the rendered pin, bounded in size.
    #[test]
    fn hunt_state_pin_retains_scope_coverage_findings_blocked_and_open_leads() {
        use crate::alphacode_security_core::ResearchSession;
        use crate::alphacode_security_core::finding::{Finding, VulnerabilityClass};
        use crate::alphacode_security_core::research_session::{
            ComponentRef, RejectedHypothesisRecord, ReviewDepth,
        };

        let mut research = ResearchSession::new("session-1", "find cross-actor access flaws");
        research.scope = vec!["example.com only".to_string()];
        research.next_actions = vec!["test upload extension bypass".to_string()];

        let mut blocked = Finding::new(
            "f-blocked".to_string(),
            "Cross-actor object access".to_string(),
            VulnerabilityClass::IdorBola,
            "https://example.com".to_string(),
        );
        blocked
            .mark_blocked("needs a second controlled identity")
            .unwrap();
        research.findings.push(blocked);

        research.rejected_hypotheses.push(RejectedHypothesisRecord {
            hypothesis: "Reflected XSS in search".to_string(),
            attack_surface: "/search".to_string(),
            repository: "target".to_string(),
            revision: "live".to_string(),
            code_examined: Vec::new(),
            experiments: vec!["payload reflected encoded".to_string()],
            rationale: "output encoding held".to_string(),
            coverage_gaps: vec!["DOM sinks untested".to_string()],
            rejected_at: chrono::Utc::now(),
        });

        research.coverage.record_review(
            ComponentRef {
                repository: "target".to_string(),
                component: "authz".to_string(),
            },
            "live",
            "authz_path_trace",
            ReviewDepth::Validated,
            &[],
            chrono::Utc::now(),
        );

        research
            .investigation
            .discover("https://example.com/api/files", "recon");
        research
            .investigation
            .propose(
                "https://example.com/api/files",
                "idor",
                "file ids are enumerable across actors",
            )
            .unwrap();

        let pin = super::render_hunt_state_pin_from(&research, None, &[], false, &[])
            .expect("hunt substance renders a pin");
        for expected in [
            super::HUNT_STATE_PIN_MARKER,
            "find cross-actor access flaws",
            "example.com only",
            "authz@live",
            "authz_path_trace",
            "f-blocked [blocked] Cross-actor object access",
            "needs a second controlled identity",
            "file ids are enumerable across actors",
            "Reflected XSS in search",
            "DOM sinks untested",
            "test upload extension bypass",
            "do not re-probe",
        ] {
            assert!(pin.contains(expected), "pin missing {expected:?}:\n{pin}");
        }
        assert!(pin.chars().count() <= super::HUNT_PIN_MAX_CHARS + 128);
    }

    /// Findings carry an evidence pointer and credential walls render
    /// ahead of next actions, so the pin's size cap truncates
    /// re-plannable lines before it truncates a blocked prerequisite.
    #[test]
    fn hunt_state_pin_carries_evidence_pointer_and_credential_walls() {
        use crate::alphacode_security_core::finding::{Finding, VulnerabilityClass};
        use crate::alphacode_security_core::{HttpExchange, ProofObject, ResearchSession};

        let mut research = ResearchSession::new("session-2", "find access flaws");
        // Bloated next actions: truncation must eat these, not the wall.
        research.next_actions = (0..20)
            .map(|i| format!("next action {i} {}", "x".repeat(180)))
            .collect();

        let mut finding = Finding::new(
            "f-1".to_string(),
            "Cross-actor object access".to_string(),
            VulnerabilityClass::IdorBola,
            "https://example.com".to_string(),
        );
        finding.attach_proof(ProofObject {
            finding_id: "f-1".to_string(),
            test_exchange: Some(HttpExchange {
                method: "GET".to_string(),
                url: "https://example.com/api/files/42".to_string(),
                request_body: None,
                status: 200,
                response_headers: Vec::new(),
                response_body: Some("{}".to_string()),
                source_tool: "httpflow".to_string(),
                request_header_names: Vec::new(),
            }),
            reproduction: Vec::new(),
            expected_behavior: "403".to_string(),
            observed_behavior: "200".to_string(),
            baseline: None,
            effect: None,
        });
        research.findings.push(finding);

        let exchanges = vec![
            HttpExchange {
                method: "POST".to_string(),
                url: "https://example.com/login/verify?next=/home".to_string(),
                request_body: None,
                status: 200,
                response_headers: Vec::new(),
                response_body: Some("Enter the verification code we sent".to_string()),
                source_tool: "httpflow".to_string(),
                request_header_names: Vec::new(),
            },
            HttpExchange {
                method: "GET".to_string(),
                url: "https://example.com/about".to_string(),
                request_body: None,
                status: 200,
                response_headers: Vec::new(),
                response_body: Some("About us".to_string()),
                source_tool: "httpflow".to_string(),
                request_header_names: Vec::new(),
            },
        ];
        let walls = super::credential_wall_surfaces(&exchanges);
        assert_eq!(walls, vec!["https://example.com/login/verify".to_string()]);

        let pin = super::render_hunt_state_pin_from(&research, None, &[], true, &walls)
            .expect("hunt substance renders a pin");
        assert!(
            pin.contains("evidence: proof exchange GET https://example.com/api/files/42 -> 200"),
            "pin missing evidence pointer:\n{pin}"
        );
        assert!(pin.contains("Credential walls (blocked prerequisites)"));
        assert!(pin.contains("https://example.com/login/verify"));
        assert!(pin.contains("do not submit codes without one"));
        let wall_at = pin.find("Credential walls").unwrap();
        let next_at = pin.find("Next actions").unwrap();
        assert!(wall_at < next_at, "walls must render before next actions");
        assert!(pin.chars().count() <= super::HUNT_PIN_MAX_CHARS + 128);
    }

    #[test]
    fn hunt_state_pin_is_none_without_hunt_substance() {
        let research = crate::alphacode_security_core::ResearchSession::new("s", "objective");
        assert!(super::render_hunt_state_pin_from(&research, None, &[], false, &[]).is_none());
    }

    /// The pin must stay in the active tail the model actually sees:
    /// appended when absent, replaced in place while active, and moved
    /// to the end once compaction has covered its old position.
    #[test]
    fn hunt_pin_action_keeps_pin_in_active_tail() {
        use super::{HuntPinAction, hunt_pin_action};
        assert_eq!(hunt_pin_action(None, 0), HuntPinAction::Append);
        assert_eq!(hunt_pin_action(None, 25), HuntPinAction::Append);
        assert_eq!(
            hunt_pin_action(Some(25), 25),
            HuntPinAction::ReplaceInPlace(25),
            "first active message is still visible"
        );
        assert_eq!(
            hunt_pin_action(Some(28), 25),
            HuntPinAction::ReplaceInPlace(28)
        );
        assert_eq!(
            hunt_pin_action(Some(24), 25),
            HuntPinAction::MoveToEnd(24),
            "pin inside the summarized prefix must move to the tail"
        );
        assert_eq!(hunt_pin_action(Some(0), 1), HuntPinAction::MoveToEnd(0));
    }

    fn todo(
        id: &str,
        content: &str,
        status: &str,
        blocked_by: &[&str],
    ) -> crate::alphacode_task_types::TodoItem {
        crate::alphacode_task_types::TodoItem {
            id: id.to_string(),
            content: content.to_string(),
            status: status.to_string(),
            priority: "medium".to_string(),
            blocked_by: blocked_by.iter().map(|id| id.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn working_state_pin_retains_goal_todos_blockers_files_and_next_step() {
        let todos = vec![
            todo("t-1", "ship the parser", "completed", &[]),
            todo("t-2", "wire the parser into the CLI", "in_progress", &[]),
            todo("t-3", "document the flag", "pending", &[]),
            todo("t-4", "publish release notes", "pending", &["t-2"]),
            todo("t-5", "waiting on fixture", "blocked", &[]),
        ];
        let files = vec![
            "src/parser.rs (changed)".to_string(),
            "src/cli.rs (read)".to_string(),
        ];
        let pin = super::render_working_state_pin_from(
            Some("ship parser v2"),
            &["parser tests pass".to_string()],
            &todos,
            &files,
            &super::CodingPinContext::default(),
        )
        .expect("working state renders a pin");
        for expected in [
            super::WORKING_STATE_PIN_MARKER,
            "Goal: ship parser v2",
            "parser tests pass",
            "t-2 [in_progress] wire the parser into the CLI",
            "t-3 [pending] document the flag",
            "t-4 [blocked] publish release notes — blocked by: t-2; reopen when those todos complete",
            "t-5 [blocked] waiting on fixture — reopen when the recorded blocker clears",
            "src/parser.rs (changed)",
            "Next step: t-2 wire the parser into the CLI",
        ] {
            assert!(pin.contains(expected), "pin missing {expected:?}:\n{pin}");
        }
        assert!(
            !pin.contains("t-1"),
            "completed todos are not working state:\n{pin}"
        );
        assert!(pin.chars().count() <= super::HUNT_PIN_MAX_CHARS + 128);
    }

    #[test]
    fn working_state_pin_is_none_without_goal_or_open_todos() {
        assert!(
            super::render_working_state_pin_from(
                None,
                &[],
                &[],
                &[],
                &super::CodingPinContext::default()
            )
            .is_none()
        );
        let done = vec![todo("t-1", "finished", "completed", &[])];
        assert!(
            super::render_working_state_pin_from(
                None,
                &[],
                &done,
                &["src/a.rs (changed)".to_string()],
                &super::CodingPinContext::default(),
            )
            .is_none(),
            "a bare file list is not working state"
        );
    }

    #[test]
    fn coding_pin_carries_branch_last_verification_and_exact_error() {
        let calls = [
            (
                "bash",
                serde_json::json!({"command": "cargo test --lib"}),
                Some(("test result: ok\nExit code: 0", false)),
            ),
            (
                "bash",
                serde_json::json!({"command": "ls -la"}),
                Some(("Exit code: 0", false)),
            ),
            (
                "bash",
                serde_json::json!({"command": "cargo check --workspace"}),
                Some((
                    "error[E0308]: mismatched types\n  --> src/lib.rs:1:1\nExit code: 101",
                    true,
                )),
            ),
        ];
        let mut coding = super::coding_context_from_tool_calls(
            calls
                .iter()
                .map(|(name, input, result)| (*name, input, *result)),
        );
        coding.branch = Some("feature/parser".to_string());
        assert_eq!(
            coding.last_verification.as_deref(),
            Some("`cargo check --workspace` — FAILED (exit 101)")
        );
        assert_eq!(
            coding.last_error.as_deref(),
            Some("error[E0308]: mismatched types")
        );
        // Coding context alone (no goal/todos) is worth pinning.
        let pin = super::render_working_state_pin_from(
            None,
            &[],
            &[],
            &["src/lib.rs (changed)".to_string()],
            &coding,
        )
        .expect("coding context renders a pin");
        for expected in [
            "Branch: feature/parser",
            "Last verification: `cargo check --workspace` — FAILED (exit 101)",
            "Last error (exact): error[E0308]: mismatched types",
        ] {
            assert!(pin.contains(expected), "pin missing {expected:?}:\n{pin}");
        }
        // A later pass clears the stale error and outcome is proven,
        // never assumed from a missing exit code.
        let passing = [(
            "bash",
            serde_json::json!({"command": "cargo test --lib"}),
            Some(("all green", false)),
        )];
        let coding = super::coding_context_from_tool_calls(
            passing
                .iter()
                .map(|(name, input, result)| (*name, input, *result)),
        );
        assert_eq!(
            coding.last_verification.as_deref(),
            Some("`cargo test --lib` — outcome not recorded")
        );
        assert!(coding.last_error.is_none());
    }

    #[test]
    fn git_branch_reads_head_without_subprocess() {
        let dir = tempfile::tempdir().unwrap();
        // Stop the upward search here even when the temporary root itself
        // lives beneath a checkout (as it can on developer machines).
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        assert!(super::git_branch_from(dir.path()).is_none());
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let nested = dir.path().join("src/deep");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(super::git_branch_from(&nested).as_deref(), Some("main"));
        std::fs::write(
            dir.path().join(".git/HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        assert_eq!(
            super::git_branch_from(dir.path()).as_deref(),
            Some("detached at 0123456")
        );
    }

    #[test]
    fn key_files_are_most_recent_first_and_edits_outrank_reads() {
        let calls = [
            ("read", serde_json::json!({"file_path": "src/a.rs"})),
            ("edit", serde_json::json!({"file_path": "src/b.rs"})),
            ("read", serde_json::json!({"file_path": "src/b.rs"})),
            ("bash", serde_json::json!({"command": "ls"})),
            ("write", serde_json::json!({"file_path": "src/a.rs"})),
        ];
        let files =
            super::key_files_from_tool_calls(calls.iter().map(|(name, input)| (*name, input)));
        assert_eq!(
            files,
            vec![
                "src/a.rs (changed)".to_string(),
                "src/b.rs (changed)".to_string(),
            ]
        );
    }
}
