//! Sequential evidence updates for the next best hunting hypothesis.
use super::*;
use crate::alphacode_security_core::hunt_strategy::{
    HuntObservations, HypothesisTrial, TrialOutcome,
};
use sha2::{Digest, Sha256};

impl BugBountyOrchestrator {
    async fn hunt_observations(&self) -> HuntObservations {
        let mut urls: Vec<_> = self.urls.read().await.iter().cloned().collect();
        let mut services: Vec<_> = self.services.read().await.values().cloned().collect();
        urls.sort();
        services.sort();
        HuntObservations { urls, services }
    }

    /// Form, rank, test and revise one question at a time. New discoveries and
    /// follow-ups participate immediately; an unchanged dead end is not retried.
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
        loop {
            self.replan_from_gaps().await;
            self.adapt_pending_priorities().await;
            let observations = self.hunt_observations().await;
            let rules = self.program_rules.read().await.clone();
            let evidence =
                serde_json::json!({"urls": observations.urls, "services": observations.services});
            let evidence_fingerprint =
                format!("{:x}", Sha256::digest(evidence.to_string().as_bytes()));
            let history = self.hypothesis_trials.read().await;
            let mut candidates = Vec::new();
            for task in self.get_ready_tasks().await {
                let class = vuln_class_for_task(&task.id).unwrap_or_else(|| task.tool.clone());
                let fingerprint = format!(
                    "{:x}",
                    Sha256::digest(
                        format!(
                            "{}:{}:{}:{}",
                            task.id, task.params, task.retry_count, evidence_fingerprint
                        )
                        .as_bytes()
                    )
                );
                if history.contains_key(&fingerprint) {
                    continue;
                }
                let score = observations.payoff(&class, &task.tool)
                    + rules.priority_adjustment(&class)
                    - i64::from(task.priority);
                candidates.push((score, task, class, fingerprint));
            }
            drop(history);
            candidates.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.estimated_duration.cmp(&b.1.estimated_duration))
                    .then_with(|| a.1.id.cmp(&b.1.id))
            });
            let Some((_, task, class, fingerprint)) = candidates.into_iter().next() else {
                break;
            };
            *self.current_phase.write().await = task.phase;
            let question = observations.question(&class, &task.description);
            let mut result = executor(&task).await;
            if let Ok(text) = &result {
                let recording = if text.contains(PARTIAL_COVERAGE_MARKER) {
                    self.record_partial_task(&task.id, text.clone()).await
                } else {
                    self.complete_task(&task.id, text.clone()).await
                };
                if let Err(error) = recording {
                    result = Err(error);
                }
            }
            let wave = vec![(task.id.clone(), result)];
            self.record_task_outcomes(&wave).await;
            let _retry_ids = self.note_failed_attempts(&wave).await;
            self.plan_followup_tasks().await;
            let updated = self.hunt_observations().await;
            let outcome = if wave[0].1.is_err() {
                TrialOutcome::ExecutionFailed
            } else if updated.urls != observations.urls || updated.services != observations.services
            {
                TrialOutcome::UsefulEvidence
            } else {
                TrialOutcome::NoDiscriminatingEvidence
            };
            let summary = match &wave[0].1 {
                Ok(text) => text.chars().take(500).collect(),
                Err(error) => error.to_string(),
            };
            self.hypothesis_trials.write().await.insert(
                fingerprint,
                HypothesisTrial {
                    task_id: task.id,
                    question,
                    outcome,
                    evidence_fingerprint,
                    result_summary: summary,
                },
            );
            results.extend(wave);
            if let Err(error) = checkpoint().await {
                results.push(("hypothesis_checkpoint".into(), Err(error)));
                break;
            }
        }
        final_results_by_task(results)
    }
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
}
