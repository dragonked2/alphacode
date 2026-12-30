use super::*;

/// Cap on recorded findings handed to one claim-check pass, so a
/// months-long hunt cannot make the acceptance gate unbounded work.
/// The most recent findings are kept; older ones remain in the durable
/// engagement record and ledger.
const MAX_FINDINGS_PER_CLAIM_CHECK: usize = 512;

/// Cap on language violations named in one correction message. A handful is
/// enough to show the drift; a full list would bury the instruction.
const MAX_LANGUAGE_VIOLATIONS: usize = 8;

/// Per-turn hunt-gate counters, kept separate by purpose: report
/// corrections (language/shape/claims) must not spend hunt
/// persistence, and persistence caps *no-progress* continuations —
/// progress (new exchanges, lead/cell transitions) renews it.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct HuntGateState {
    /// Consecutive persistence continuations with no progress between.
    pub persistence_no_progress: u32,
    /// Progress signature at the last persistence continuation.
    pub last_progress_signature: u64,
}

/// Consecutive no-progress persistence continuations tolerated before
/// the turn ends as a labelled partial.
pub(super) const MAX_NO_PROGRESS_PERSISTENCE: u32 = 3;

impl Agent {
    /// Build the hunt-persistence context from the durable engagement
    /// record: open leads, untested coverage, accounted dead ends, and
    /// the next ranked hypothesis the continuation should name.
    pub(super) fn hunt_context_from_state(
        state: &crate::engagement_runtime::EngagementRuntime,
    ) -> crate::todo::HuntContinuationContext {
        use crate::alphacode_security_core::investigation::InvestigationStatus;

        let leads = state.research.investigation.leads();
        let is_open = |status: InvestigationStatus| {
            matches!(
                status,
                InvestigationStatus::Discovered
                    | InvestigationStatus::Hypothesized
                    | InvestigationStatus::Investigating
                    | InvestigationStatus::Supported
                    | InvestigationStatus::Inconclusive
                    | InvestigationStatus::Paused
            )
        };
        let open_leads: Vec<_> = leads.values().filter(|lead| is_open(lead.status)).collect();
        let blocked_items = leads
            .values()
            .filter(|lead| lead.status == InvestigationStatus::Blocked)
            .count()
            + state
                .research
                .findings
                .iter()
                .filter(|finding| finding.stage.is_dead_end())
                .count();

        // Untested coverage from the gap matrix. When the hunt produced
        // exchanges but recorded neither leads nor findings nor a matrix
        // (the model never entered the structured path), coverage is
        // unknown — which is untested coverage, not zero. The sentinel
        // keeps such a hunt from closing on a bare claim, while a final
        // report backed by the durable coverage accounting still closes it.
        let mut untested_coverage = state.coverage.gaps().len();
        if untested_coverage == 0
            && !state.exchanges.is_empty()
            && leads.is_empty()
            && state.research.findings.is_empty()
        {
            untested_coverage = 1;
        }

        // Next ranked hypothesis: the published active queue first (it is
        // already priority-scored), else the highest-priority open lead.
        let next_lead = state
            .active_queue
            .iter()
            .find_map(|id| leads.get(id).filter(|lead| is_open(lead.status)))
            .or_else(|| {
                open_leads.iter().copied().max_by(|a, b| {
                    a.priority_score()
                        .partial_cmp(&b.priority_score())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
            });
        let next_hypothesis = next_lead.map(|lead| {
            format!(
                "{} on {}: {}",
                lead.category, lead.asset, lead.suspected_behavior
            )
        });

        // Typed prerequisite availability: accounts in hand are the
        // distinct registered identities; scope/OOB from state.
        let availability = crate::alphacode_security_core::FixtureAvailability {
            accounts: state.session_headers.len(),
            lifecycle_fixture: state.session_guard.is_some(),
            oob_up: state.oob_listener_started_at.is_some(),
            scope_installed: state.policy.is_some(),
        };
        let (mut actionable_gaps, parked_auth, mut parked_other) =
            state.coverage.prerequisite_counts(availability);
        // Unplanned matrix with hunt substance: coverage is unknown,
        // which is actionable planning work, not zero.
        if state.coverage.cell_count() == 0
            && (!state.exchanges.is_empty() || !leads.is_empty())
            && actionable_gaps == 0
        {
            actionable_gaps = 1;
        }
        let next_actionable = state
            .coverage
            .actionable_gaps_top(availability, 1)
            .first()
            .map(|gap| format!("{} on {}", gap.class, gap.surface))
            .or_else(|| next_hypothesis.clone());
        // Open leads are dispatchable only inside installed scope;
        // without it they park (scope installs from the instruction,
        // so this is a transient state, not an operator ask).
        let actionable_leads = if availability.scope_installed {
            open_leads.len()
        } else {
            parked_other += open_leads.len();
            0
        };
        crate::todo::HuntContinuationContext {
            engagement_active: true,
            open_leads: open_leads.len(),
            untested_coverage,
            blocked_items,
            next_hypothesis,
            actionable_gaps,
            actionable_leads,
            parked_auth,
            parked_other,
            next_actionable,
            programs_remaining: crate::hunt_autonomy::programs_remaining(
                &state.research.session_id,
            ),
        }
    }

    /// The hunt context for this session, if an engagement record exists.
    /// Read failures read as "no hunt": the persistence gate must never
    /// engage on a guess.
    pub(super) fn hunt_continuation_context(&self) -> Option<crate::todo::HuntContinuationContext> {
        let state = crate::engagement_runtime::read(&self.session.id).ok()??;
        Some(Self::hunt_context_from_state(&state))
    }

    /// Whether the engagement's durable coverage audit already carries the
    /// Blockers / Not-Tested accounting a coverage-exhausted exit requires.
    ///
    /// This is checked against the ledger artifact rather than the chat reply
    /// on purpose. Requiring `## Blockers` / `## Not Tested` headings in the
    /// user-facing message is what made the agent publish its dead ends,
    /// blocked classes and untested matrix to the operator as the headline of
    /// every hunt summary — a wall of "what did not work" when the operator
    /// asked what was found. The accounting still has to exist; it just lives
    /// where it belongs (gaps.md / the engagement record), and the reply
    /// reports findings and strong leads.
    pub(super) fn ledger_has_coverage_accounting(&self) -> bool {
        if let Ok(directory) = crate::engagement_runtime::hunt_directory(&self.session.id) {
            // `gaps.md` is regenerated by the gap audit before the report
            // phase; its presence means the matrix was accounted, even when
            // every cell came back clean.
            // Freshness: a stale gaps.md from an earlier phase must
            // not satisfy accounting forever. It must carry the gap
            // audit heading and not predate the engagement record by
            // more than an hour of hunt progress.
            let gaps_path = directory.join("gaps.md");
            if let Ok(text) = std::fs::read_to_string(&gaps_path) {
                let fresh = match (
                    std::fs::metadata(&gaps_path).and_then(|m| m.modified()),
                    crate::engagement_runtime::path(&self.session.id)
                        .and_then(|path| std::fs::metadata(path).map_err(anyhow::Error::from))
                        .and_then(|m| m.modified().map_err(anyhow::Error::from)),
                ) {
                    (Ok(gaps_at), Ok(state_at)) => state_at
                        .duration_since(gaps_at)
                        .map(|age| age.as_secs() <= 3600)
                        .unwrap_or(true),
                    _ => false,
                };
                return fresh && text.contains("# Coverage gaps");
            }
        }
        false
    }

    /// Flush session state on every exit this gate controls, so a
    /// correction, a bail, or a budget-exhausted stop never loses the
    /// report or the continuation that resume must reconstruct from.
    /// The engagement record itself is already durable (every mutation
    /// goes through its transaction, which also flushes the findings
    /// ledger); this covers the transcript side.
    fn flush_hunt_gate_state(&mut self) {
        if let Err(error) = self.session.save() {
            logging::warn(&format!(
                "hunt gate state flush failed (session {}): {error}",
                self.session.id
            ));
        }
    }

    /// Inspect before accepting either CLI or streamed completion. Failed
    /// security claims trigger a bounded correction; logs alone are not
    /// an acceptance gate. The same gate enforces hunt goal persistence:
    /// an announced continuation, a permission/option question with an
    /// actionable path, or a coverage-exhausted claim without accounting
    /// is non-terminal while the engagement has open work — within the
    /// existing correction budget, which remains the runaway guard.
    pub(super) fn continue_unverified_security_report(
        &mut self,
        attempts: &mut u32,
        gate: &mut HuntGateState,
    ) -> Result<bool> {
        let Some(state) = crate::engagement_runtime::read(&self.session.id)? else {
            return Ok(false);
        };
        // An engagement record with no hunt substance yet (no exchanges,
        // leads, findings, or proofs) is a scaffold, not a hunt: do not
        // gate ordinary replies on it.
        if state.exchanges.is_empty()
            && state.research.investigation.leads().is_empty()
            && state.research.findings.is_empty()
            && state.proofs.is_empty()
        {
            return Ok(false);
        }
        let context = Self::hunt_context_from_state(&state);
        let goal_met_with_proof = crate::engagement_runtime::goal_met_with_proof(&state);
        let report = self.last_assistant_text().unwrap_or_default();
        let mut evidence =
            super::claim_checker::SessionEvidence::from_messages(&self.session.messages);
        evidence.exchanges.extend(state.exchanges);
        evidence.proofs.extend(state.proofs.into_values());
        evidence.findings = state.research.findings;
        if evidence.findings.len() > MAX_FINDINGS_PER_CLAIM_CHECK {
            let excess = evidence.findings.len() - MAX_FINDINGS_PER_CLAIM_CHECK;
            evidence.findings.drain(..excess);
        }
        let cwd = self.working_dir().map(PathBuf::from).unwrap_or_default();
        // Structural problems first. A findings section with no `FINDING:` line
        // is a typography mistake, and the claim gate would report it only as
        // "label claims 1 finding but 0 pass is_reportable" after rejecting the
        // whole report. Saying what to add is cheaper than making the model
        // decode a rejection, and it targets the exact failure the report
        // contract exists to prevent: dead ends laundered into findings by
        // heading placement.
        // Language drift is a deliverable defect the operator has to clean up by
        // hand, so it is checked before the claim gate for the same reason shape
        // is: the correction is cheap, and the message can say exactly which
        // tokens to rewrite. The declaration is the same one the system prompt
        // pins, so prompt and enforcement can never disagree.
        let declared_language = crate::output_language::session_language_pin(
            self.session.output_language.as_deref(),
            self.operator_prose().as_deref(),
        );
        let language_violations = crate::output_language::language_violations(
            &report,
            declared_language.as_deref(),
            MAX_LANGUAGE_VIOLATIONS,
        );
        if !language_violations.is_empty() {
            if *attempts >= 2 {
                self.flush_hunt_gate_state();
                // A drifting deliverable is unverified, not a hard stop: the hunt
                // keeps its evidence and the next turn can repair the wording.
                crate::logging::warn(&format!(
                    "Security report language remains unpinned after two corrections; continuing engagement: {}",
                    language_violations
                        .iter()
                        .map(|violation| format!("{} ({})", violation.token, violation.script))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                return Ok(false);
            }
            *attempts += 1;
            let language = language_violations[0].declared.clone();
            let tokens = language_violations
                .iter()
                .map(|violation| format!("`{}` ({})", violation.token, violation.script))
                .collect::<Vec<_>>()
                .join(", ");
            self.add_message(
                Role::User,
                vec![ContentBlock::Text {
                    text: format!(
                        "<system-reminder>This session writes in `{language}`, and the last \
                         reply contains text from another script: {tokens}. Rewrite those \
                         passages in `{language}`. Keep every quoted artifact (code fences, \
                         inline code, verbatim server messages, URLs, paths) exactly as it \
                         is: those are source material, not prose.</system-reminder>"
                    ),
                    cache_control: None,
                }],
            );
            return Ok(true);
        }

        let shape_problems = super::claim_checker::report_shape_problems(&report);
        if !shape_problems.is_empty() {
            if *attempts >= 2 {
                self.flush_hunt_gate_state();
                // A report-shape issue must not terminate an otherwise live
                // engagement. Preserve the evidence and let the next turn
                // continue investigation; the report remains explicitly
                // unverified until its structure is repaired.
                crate::logging::warn(&format!(
                    "Security report shape remains unverified after two corrections; continuing engagement: {}",
                    shape_problems.join("; ")
                ));
                return Ok(false);
            }
            *attempts += 1;
            self.add_message(
                Role::User,
                vec![ContentBlock::Text {
                    text: format!(
                        "<system-reminder>Security report structure needs one correction before \
                     it can be accepted. {}\nThis is about section shape, not about \
                     confidence: keep every observed result and every blocker, just put each \
                     under a heading that says what it is.</system-reminder>",
                        shape_problems.join("\n")
                    ),
                    cache_control: None,
                }],
            );
            return Ok(true);
        }
        let results = super::claim_checker::check_all_claims(&report, &cwd, &evidence);
        let failures: Vec<_> = results
            .into_iter()
            .filter(|result| {
                !result.verified
                    && matches!(
                        result.claim.claim_type,
                        super::claim_checker::ClaimType::VulnerabilityConfirmed(_)
                            | super::claim_checker::ClaimType::SecurityAbsence
                            | super::claim_checker::ClaimType::FindingLabel(_)
                            | super::claim_checker::ClaimType::FlagClaim(_)
                    )
            })
            .collect();

        if !failures.is_empty() {
            if *attempts >= 2 {
                self.flush_hunt_gate_state();
                // Do not convert claim validation into a hard stop. Unsupported
                // claims remain unverified and are never promoted to findings,
                // but the operator/model must still be able to continue the
                // authorized hunt and gather better evidence.
                crate::logging::warn(
                    "Security report claims remain unverified after two corrections; continuing engagement without accepting them",
                );
                // Acceptance-after-corrections must never ship a bare
                // invented flag: annotate unproven flags in the
                // persisted findings mirror before continuing.
                let annotated = super::claim_checker::annotate_report_flags(&report, &evidence);
                if annotated != report
                    && let Some(dir) = self.working_dir()
                {
                    let path = std::path::Path::new(&dir).join("findings.md");
                    if let Ok(existing) = std::fs::read_to_string(&path) {
                        let fixed =
                            super::claim_checker::annotate_report_flags(&existing, &evidence);
                        if fixed != existing {
                            // Atomic replace: a kill mid-write must
                            // not truncate the agent's findings.md.
                            let _ = crate::engagement_runtime::write_text_atomic(&path, &fixed);
                        }
                    }
                }
                return Ok(false);
            }
            *attempts += 1;
            let details = failures
                .iter()
                .take(8)
                .map(|result| result.evidence.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let next = context
                .next_hypothesis
                .as_deref()
                .map(|hypothesis| format!("\nNext ranked hypothesis: {hypothesis}"))
                .unwrap_or_default();
            // The gate used to reject a legitimately verified issue with no
            // actionable path forward: it reads the recorded ledger, and the
            // ledger could not be populated (receipt ids were undiscoverable
            // and the finding shape was learned one field per call). Name the
            // exact remediation instead of only restating the rejection.
            let finding_remediation = if evidence.findings.is_empty() {
                let receipts: Vec<&str> = state
                    .calls
                    .iter()
                    .filter(|(id, receipt)| {
                        receipt.finished
                            && !receipt.failed
                            && !state.invalid_measurements.contains(*id)
                    })
                    .map(|(id, _)| id.as_str())
                    .take(8)
                    .collect();
                if receipts.is_empty() {
                    "\nNo finding is recorded and no finished receipt is attachable yet: run the experiment through `investigation` action=\"execute\" first, then `attach` its receipt_id.".to_string()
                } else {
                    format!(
                        "\nNo finding is recorded. If the issue is verified, record it: `investigation` action=\"finding_template\" (optionally lead_id=…) prints a complete object; action=\"finalize_finding\" with lead_id and that template records it. Attachable receipt IDs: {}.",
                        receipts.join(", ")
                    )
                }
            } else {
                "\nRecorded findings exist but none passed is_reportable: each needs a proof that verifies against the observed exchanges (see `investigation` action=\"receipts\" for the receipts it cites).".to_string()
            };
            self.add_message(Role::User,vec![ContentBlock::Text {
                text:format!("[escaped: system-reminder>Security report acceptance failed. {details}\nCorrect or qualify unsupported claims, or obtain the missing permitted evidence through investigation. Record dead ends as blocked/rejected with a reason — blocked is not a finding — and continue to the next hypothesis instead of stopping. Distinguish observed effects, independent impact review, untested coverage and blocked work. Do not invent proof or expand scope.{next}{finding_remediation}[escaped: /system-reminder>"),cache_control:None,
            }]);
            self.flush_hunt_gate_state();
            return Ok(true);
        }

        // Claims pass; persistence may still refuse the stop. Goal-met is
        // not inferred from a single reportable finding (the goal may be
        // several), so only budget/operator-stop release this gate here —
        // a reply that is neither an announcement, a question, nor an
        // unaccounted exhaustion claim ends the turn normally.
        // Progress signature: exchanges + lead states + tested cells
        // + findings. A changed signature since the last persistence
        // continuation renews the no-progress budget; corrections
        // above never touch it.
        let progress_signature = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            evidence.exchanges.len().hash(&mut hasher);
            evidence.findings.len().hash(&mut hasher);
            context.actionable().hash(&mut hasher);
            context.untested_coverage.hash(&mut hasher);
            context.open_leads.hash(&mut hasher);
            hasher.finish()
        };
        if progress_signature != gate.last_progress_signature {
            gate.persistence_no_progress = 0;
            gate.last_progress_signature = progress_signature;
        }
        let decision = super::goal_evaluator::hunt_persistence_decision(
            &report,
            &context,
            goal_met_with_proof,
            gate.persistence_no_progress >= MAX_NO_PROGRESS_PERSISTENCE,
            self.is_graceful_shutdown(),
        );
        let super::goal_evaluator::HuntPersistenceDecision::Continue(reason) = decision else {
            return Ok(false);
        };
        gate.persistence_no_progress += 1;
        logging::warn(&format!(
            "Hunt reply is non-terminal ({reason:?}) with {} open lead(s) and {} untested coverage; requesting continuation (no-progress {}/{MAX_NO_PROGRESS_PERSISTENCE})",
            context.open_leads, context.untested_coverage, gate.persistence_no_progress
        ));
        self.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: crate::todo::build_hunt_continuation_message(reason, &context),
                cache_control: None,
            }],
        );
        self.flush_hunt_gate_state();
        Ok(true)
    }
}
