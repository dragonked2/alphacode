use super::*;

/// Cap on recorded findings handed to one claim-check pass, so a
/// months-long hunt cannot make the acceptance gate unbounded work.
/// The most recent findings are kept; older ones remain in the durable
/// engagement record and ledger.
const MAX_FINDINGS_PER_CLAIM_CHECK: usize = 512;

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
        // keeps a trailing question from ending such a hunt, while a
        // plain final report with Blockers/Not-Tested accounting still
        // closes it.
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

        crate::todo::HuntContinuationContext {
            engagement_active: true,
            open_leads: open_leads.len(),
            untested_coverage,
            blocked_items,
            next_hypothesis,
        }
    }

    /// The hunt context for this session, if an engagement record exists.
    /// Read failures read as "no hunt": the persistence gate must never
    /// engage on a guess.
    pub(super) fn hunt_continuation_context(&self) -> Option<crate::todo::HuntContinuationContext> {
        let state = crate::engagement_runtime::read(&self.session.id).ok()??;
        Some(Self::hunt_context_from_state(&state))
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
                    )
            })
            .collect();

        if !failures.is_empty() {
            if *attempts >= 2 {
                self.flush_hunt_gate_state();
                anyhow::bail!(
                    "Security report rejected: unsupported vulnerability, finding-label, or class-wide absence claims remain after two correction attempts. Findings are not verified; inspect the engagement evidence."
                );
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
            self.add_message(Role::User,vec![ContentBlock::Text {
                text:format!("[escaped: system-reminder>Security report acceptance failed. {details}\nCorrect or qualify unsupported claims, or obtain the missing permitted evidence through investigation. Record dead ends as blocked/rejected with a reason — blocked is not a finding — and continue to the next hypothesis instead of stopping. Distinguish observed effects, independent impact review, untested coverage and blocked work. Do not invent proof or expand scope.{next}[escaped: /system-reminder>"),cache_control:None,
            }]);
            self.flush_hunt_gate_state();
            return Ok(true);
        }

        // Claims pass; persistence may still refuse the stop. Goal-met is
        // not inferred from a single reportable finding (the goal may be
        // several), so only budget/operator-stop release this gate here —
        // a reply that is neither an announcement, a question, nor an
        // unaccounted exhaustion claim ends the turn normally.
        let decision = super::goal_evaluator::hunt_persistence_decision(
            &report,
            &context,
            false,
            *attempts >= 2,
            self.is_graceful_shutdown(),
        );
        let super::goal_evaluator::HuntPersistenceDecision::Continue(reason) = decision else {
            return Ok(false);
        };
        *attempts += 1;
        logging::warn(&format!(
            "Hunt reply is non-terminal ({reason:?}) with {} open lead(s) and {} untested coverage; requesting continuation (attempt {attempts}/2)",
            context.open_leads, context.untested_coverage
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
