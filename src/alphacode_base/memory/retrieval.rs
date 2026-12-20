//! Retrieval.
use super::*;

impl MemoryManager {
    pub(super) fn query_embedding_for_candidates(
        backend: &dyn crate::embedding_backend::EmbeddingBackend,
        entries: &[MemoryEntry],
        text: &str,
    ) -> Result<Vec<f32>> {
        let model = backend.model_id();
        let dim = backend.dim();
        // An embedding cannot contribute to scoring without a comparable
        // stored vector. Keep lexical retrieval available without paying for
        // remote inference (or loading the local model) in that case.
        let has_dense_candidate = entries.iter().any(|entry| {
            entry.active
                && entry.effective_embedding_model() == model
                && entry
                    .embedding
                    .as_deref()
                    .is_some_and(|vector| vector.len() == dim && usable_vector(vector))
        });
        if !has_dense_candidate {
            return Ok(Vec::new());
        }
        backend.embed_query(text)
    }
}

impl MemoryManager {
    /// Find memories similar to the given text using embedding search
    /// Returns memories with similarity above threshold, sorted by similarity
    pub fn find_similar(
        &self,
        text: &str,
        threshold: f32,
        limit: usize,
    ) -> Result<Vec<(MemoryEntry, f32)>> {
        self.find_similar_scoped(text, threshold, limit, MemoryScope::All)
    }
}

impl MemoryManager {
    pub fn find_similar_scoped(
        &self,
        text: &str,
        threshold: f32,
        limit: usize,
        scope: MemoryScope,
    ) -> Result<Vec<(MemoryEntry, f32)>> {
        if limit == 0 || text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let entries = self.collect_memories_with_embeddings_scoped(scope)?;
        let backend = crate::embedding_backend::active_backend();
        let model = backend.model_id().to_string();
        let query_embedding = match Self::query_embedding_for_candidates(&*backend, &entries, text)
        {
            Ok(vector) => vector,
            Err(_) => {
                // This API promises cosine similarity, not lexical scores.
                // The hybrid retrieval path can recover with BM25.
                crate::logging::info("Dense memory search unavailable: query embedding failed");
                return Ok(Vec::new());
            }
        };
        Self::score_and_filter(entries, &query_embedding, "", &model, threshold, limit)
    }
}

impl MemoryManager {
    /// Find memories similar to the given embedding
    pub fn find_similar_with_embedding(
        &self,
        query_embedding: &[f32],
        threshold: f32,
        limit: usize,
    ) -> Result<Vec<(MemoryEntry, f32)>> {
        let entries_with_emb = self.collect_all_memories_with_embeddings()?;
        Self::score_and_filter(
            entries_with_emb,
            query_embedding,
            "",
            &crate::embedding_backend::active_model_id(),
            threshold,
            limit,
        )
    }
}

impl MemoryManager {
    pub fn find_similar_with_embedding_scoped(
        &self,
        query_embedding: &[f32],
        threshold: f32,
        limit: usize,
        scope: MemoryScope,
    ) -> Result<Vec<(MemoryEntry, f32)>> {
        let entries_with_emb = self.collect_memories_with_embeddings_scoped(scope)?;
        Self::score_and_filter(
            entries_with_emb,
            query_embedding,
            "",
            &crate::embedding_backend::active_model_id(),
            threshold,
            limit,
        )
    }
}

impl MemoryManager {
    /// Hybrid retrieval: fuse dense (embedding cosine) and sparse (BM25 over
    /// memory search text) rankings with Reciprocal Rank Fusion.
    ///
    /// This is the recall-oriented live retrieval path. Unlike
    /// `find_similar_with_embedding`, it does NOT apply a hard cosine floor
    /// (which benchmarking showed zeroes out recall): instead it pulls a
    /// generous candidate pool from each retriever and lets RRF + the
    /// downstream sidecar/rerank decide. Lexical signal is essential for the
    /// identifier/path/term-heavy memories agents store.
    pub fn find_similar_hybrid(
        &self,
        query_text: &str,
        query_embedding: &[f32],
        limit: usize,
    ) -> Result<Vec<(MemoryEntry, f32)>> {
        self.find_similar_hybrid_scoped(query_text, query_embedding, limit, MemoryScope::All)
    }
}

impl MemoryManager {
    pub fn find_similar_hybrid_scoped(
        &self,
        query_text: &str,
        query_embedding: &[f32],
        limit: usize,
        scope: MemoryScope,
    ) -> Result<Vec<(MemoryEntry, f32)>> {
        let entries = self.collect_memories_scoped(scope)?;
        Ok(Self::hybrid_fuse(
            entries,
            query_text,
            query_embedding,
            &crate::embedding_backend::active_model_id(),
            limit,
        ))
    }
}

impl MemoryManager {
    /// Pull pool, rank by dense and BM25 separately, fuse with RRF.
    pub(super) fn hybrid_fuse(
        entries: Vec<MemoryEntry>,
        query_text: &str,
        query_embedding: &[f32],
        query_model: &str,
        limit: usize,
    ) -> Vec<(MemoryEntry, f32)> {
        let entries: Vec<MemoryEntry> = entries.into_iter().filter(|e| e.active).collect();
        if entries.is_empty() || limit == 0 {
            return Vec::new();
        }

        // Generous per-retriever pool so fusion has signal to work with.
        let pool = limit
            .saturating_mul(5)
            .max(HYBRID_POOL_MIN)
            .min(entries.len());

        // Dense ranking (no hard threshold; just take the top by cosine).
        // Vector-space gate: only entries embedded by the ACTIVE backend share a
        // comparable space, so dense scores are computed over those only. Other
        // entries (different model, e.g. not-yet-re-embedded local memories when
        // OpenAI is active) still participate via the BM25 lexical half below, so
        // they remain reachable rather than disappearing on a backend switch.
        let valid_query = usable_vector(query_embedding);
        let dense_eligible: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                valid_query
                    && e.effective_embedding_model() == query_model
                    && e.embedding
                        .as_deref()
                        .is_some_and(|vector| comparable_vectors(query_embedding, vector))
            })
            .map(|(i, _)| i)
            .collect();
        let emb_refs: Vec<&[f32]> = dense_eligible
            .iter()
            .filter_map(|&i| entries[i].embedding.as_deref())
            .collect();
        let dense_scores = if emb_refs.is_empty() {
            Vec::new()
        } else {
            crate::embedding::batch_cosine_similarity(query_embedding, &emb_refs)
        };
        let mut dense: Vec<(usize, f32)> = dense_eligible
            .iter()
            .copied()
            .zip(dense_scores)
            .filter(|(_, score)| score.is_finite() && *score > 0.0)
            .collect();
        // Select the strongest candidates in linear time. Sort only the retained
        // pool, with ID as a deterministic tie break independent of HashMap order.
        if dense.len() > pool {
            dense.select_nth_unstable_by(pool, |a, b| {
                b.1.total_cmp(&a.1)
                    .then_with(|| entries[a.0].id.cmp(&entries[b.0].id))
            });
            dense.truncate(pool);
        }
        dense.sort_unstable_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| entries[a.0].id.cmp(&entries[b.0].id))
        });

        // Sparse (BM25) ranking over memory search text.
        let sparse = bm25_rank(&entries, query_text, pool);

        // RRF fusion.
        const RRF_K: f32 = 60.0;
        let mut fused: std::collections::HashMap<usize, f32> = std::collections::HashMap::new();
        for (rank, (idx, _)) in dense.iter().enumerate() {
            *fused.entry(*idx).or_insert(0.0) += 1.0 / (RRF_K + rank as f32 + 1.0);
        }
        for (rank, (idx, _)) in sparse.iter().enumerate() {
            *fused.entry(*idx).or_insert(0.0) += 1.0 / (RRF_K + rank as f32 + 1.0);
        }

        let mut ranked: Vec<_> = fused.into_iter().collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut entries: Vec<Option<MemoryEntry>> = entries.into_iter().map(Some).collect();
        ranked
            .into_iter()
            .take(limit)
            .filter_map(|(idx, score)| entries[idx].take().map(|entry| (entry, score)))
            .collect()
    }
}

impl MemoryManager {
    pub(super) fn collect_all_memories_with_embeddings(&self) -> Result<Vec<MemoryEntry>> {
        self.collect_memories_with_embeddings_scoped(MemoryScope::All)
    }
}

impl MemoryManager {
    pub(super) fn collect_memories_with_embeddings_scoped(
        &self,
        scope: MemoryScope,
    ) -> Result<Vec<MemoryEntry>> {
        let mut entries: Vec<MemoryEntry> = Vec::new();
        if scope.includes_project() {
            let project = self.load_project_graph_shared()?;
            entries.extend(
                project
                    .active_memories()
                    .filter(|m| m.embedding.is_some())
                    .cloned(),
            );
        }
        if scope.includes_global() {
            let global = self.load_global_graph_shared()?;
            entries.extend(
                global
                    .active_memories()
                    .filter(|m| m.embedding.is_some())
                    .cloned(),
            );
        }
        Ok(entries)
    }
}

impl MemoryManager {
    pub(super) fn collect_memories_scoped(&self, scope: MemoryScope) -> Result<Vec<MemoryEntry>> {
        let mut entries = Vec::new();
        if scope.includes_project() {
            let project = self.load_project_graph_shared()?;
            entries.extend(project.all_memories().cloned());
        }
        if scope.includes_global() {
            let global = self.load_global_graph_shared()?;
            entries.extend(global.all_memories().cloned());
        }
        Ok(entries)
    }
}

impl MemoryManager {
    pub(super) fn synthetic_skill_entries(&self) -> Vec<MemoryEntry> {
        if !self.include_skills {
            return Vec::new();
        }

        collect_synthetic_entries()
    }
}

impl MemoryManager {
    pub(super) fn collect_retrieval_candidates_scoped(
        &self,
        scope: MemoryScope,
    ) -> Result<Vec<MemoryEntry>> {
        let mut entries = self.collect_memories_scoped(scope)?;
        if scope.includes_global() {
            entries.extend(self.synthetic_skill_entries());
        }
        Ok(entries)
    }
}

impl MemoryManager {
    pub(super) fn find_retrieval_candidates_similar_scoped(
        &self,
        text: &str,
        threshold: f32,
        limit: usize,
        scope: MemoryScope,
    ) -> Result<Vec<(MemoryEntry, f32)>> {
        if limit == 0 || text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let mut entries = if memory_sidecar_enabled() {
            self.collect_retrieval_candidates_scoped(scope)?
        } else {
            let mut entries = self.collect_memories_scoped(scope)?;
            if scope.includes_global() {
                entries.extend(self.synthetic_skill_entries().into_iter().filter_map(
                    |mut entry| {
                        if entry.embedding.is_none()
                            && self.should_generate_embedding_for_entry(&entry)
                        {
                            entry.ensure_embedding();
                        }
                        entry.embedding.is_some().then_some(entry)
                    },
                ));
            }
            entries
        };
        entries.retain(|entry| entry.active);
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        // In judge mode, do not re-embed every synthetic skill on every lookup.
        // Lexical ranking can retrieve skills and unembedded memories directly.
        let backend = crate::embedding_backend::active_backend();
        let model = backend.model_id().to_string();
        let query = match Self::query_embedding_for_candidates(&*backend, &entries, text) {
            Ok(vector) => vector,
            Err(_) => {
                crate::logging::info("Query embedding unavailable");
                Vec::new()
            }
        };
        if memory_sidecar_enabled() {
            // RRF is a rank score, not cosine. The judge verifies these candidates.
            return Ok(Self::hybrid_fuse(entries, text, &query, &model, limit));
        }

        // Without the judge, retain the existing conservative cosine floor.
        // Unembedded entries remain available to explicit keyword/hybrid searches.
        Self::score_and_filter(entries, &query, text, &model, threshold, limit)
    }
}

impl MemoryManager {
    pub(super) fn score_and_filter(
        entries: Vec<MemoryEntry>,
        query_embedding: &[f32],
        query_text: &str,
        query_model: &str,
        threshold: f32,
        limit: usize,
    ) -> Result<Vec<(MemoryEntry, f32)>> {
        anyhow::ensure!(
            threshold.is_finite() && (-1.0..=1.0).contains(&threshold),
            "Invalid cosine threshold"
        );
        if entries.is_empty() || limit == 0 || !usable_vector(query_embedding) {
            return Ok(Vec::new());
        }

        let mut filtered_entries = Vec::with_capacity(entries.len());
        let mut skipped_missing_embeddings = 0usize;
        // Vector-space gate: only compare embeddings produced by the ACTIVE
        // backend (same model id). When the active backend differs from an
        // entry's stored model (e.g. user switched to OpenAI but this memory was
        // embedded with local MiniLM, not yet re-embedded), the cosine would be
        // meaningless, so we exclude it from dense scoring. Such memories remain
        // reachable via the lexical/BM25 path in hybrid retrieval.
        let mut skipped_model_mismatch = 0usize;
        for entry in entries {
            if !entry.active {
                continue;
            }
            if !entry
                .embedding
                .as_deref()
                .is_some_and(|vector| comparable_vectors(query_embedding, vector))
            {
                skipped_missing_embeddings += 1;
            } else if entry.effective_embedding_model() != query_model {
                skipped_model_mismatch += 1;
            } else {
                filtered_entries.push(entry);
            }
        }
        if skipped_missing_embeddings > 0 {
            crate::logging::warn(&format!(
                "Skipped {} retrieval candidate(s) without embeddings during similarity scoring",
                skipped_missing_embeddings
            ));
        }
        if skipped_model_mismatch > 0 {
            crate::logging::info(&format!(
                "Skipped {} retrieval candidate(s) embedded with a different model than the active backend ({})",
                skipped_model_mismatch, query_model
            ));
        }
        if filtered_entries.is_empty() {
            return Ok(Vec::new());
        }
        let emb_refs: Vec<&[f32]> = filtered_entries
            .iter()
            .filter_map(|entry| entry.embedding.as_deref())
            .collect();
        let scores = crate::embedding::batch_cosine_similarity(query_embedding, &emb_refs);
        let skill_query_terms = collect_skill_query_terms(query_text);

        let scored = top_k_by_score(
            filtered_entries
                .into_iter()
                .zip(scores)
                .filter(|(_, sim)| sim.is_finite() && *sim >= threshold)
                .map(|(entry, sim)| {
                    let adjusted =
                        (sim + skill_retrieval_bonus(&entry, &skill_query_terms)).min(1.0);
                    (entry, adjusted)
                }),
            limit,
        );

        let scored = if query_text.is_empty() {
            scored
        } else {
            Self::apply_gap_filter(scored, threshold)
        };

        Ok(scored)
    }
}

impl MemoryManager {
    /// Drop trailing low-relevance results by detecting natural gaps in the
    /// score distribution. If the top hit is 0.85 and the next cluster is
    /// 0.40-0.42, the 0.15+ gap tells us those lower results are noise.
    ///
    /// Algorithm: walk the sorted scores and cut when the drop from one score
    /// to the next exceeds `GAP_FACTOR` of the range (top - floor_threshold).
    pub(super) fn apply_gap_filter(
        scored: Vec<(MemoryEntry, f32)>,
        threshold: f32,
    ) -> Vec<(MemoryEntry, f32)> {
        if scored.len() <= 1 {
            return scored;
        }

        const GAP_FACTOR: f32 = 0.25;
        const MIN_KEEP: usize = 1;

        let top_score = scored[0].1;
        let range = (top_score - threshold).max(0.01);
        let max_gap = range * GAP_FACTOR;

        let mut keep = scored.len();
        for i in 1..scored.len() {
            let drop = scored[i - 1].1 - scored[i].1;
            if drop > max_gap && i >= MIN_KEEP {
                keep = i;
                break;
            }
        }

        scored.into_iter().take(keep).collect()
    }
}

impl MemoryManager {
    /// Ensure all memories have embeddings (backfill for existing memories)
    pub fn backfill_embeddings(&self) -> Result<(usize, usize)> {
        let _guard = memory_mutation_guard()?;
        let mut generated = 0;
        let mut failed = 0;

        // Process project memories
        {
            let mut graph = self.load_project_graph()?;
            let mut changed = false;
            for entry in graph.memories.values_mut() {
                if entry.active
                    && entry.embedding.is_none()
                    && self.should_generate_embedding_for_entry(entry)
                {
                    if entry.ensure_embedding() {
                        generated += 1;
                        changed = true;
                    } else {
                        failed += 1;
                    }
                }
            }
            if changed {
                self.save_project_graph(&graph)?;
            }
        }

        // Process global memories
        {
            let mut graph = self.load_global_graph()?;
            let mut changed = false;
            for entry in graph.memories.values_mut() {
                if entry.active
                    && entry.embedding.is_none()
                    && self.should_generate_embedding_for_entry(entry)
                {
                    if entry.ensure_embedding() {
                        generated += 1;
                        changed = true;
                    } else {
                        failed += 1;
                    }
                }
            }
            if changed {
                self.save_global_graph(&graph)?;
            }
        }

        Ok((generated, failed))
    }
}

impl MemoryManager {
    pub fn get_prompt_memories(&self, limit: usize) -> Option<String> {
        self.get_prompt_memories_scoped(limit, MemoryScope::All)
    }
}

impl MemoryManager {
    pub fn get_prompt_memories_scoped(&self, limit: usize, scope: MemoryScope) -> Option<String> {
        let all_entries: Vec<_> = top_k_by_ord(
            self.collect_memories_scoped(scope)
                .ok()?
                .into_iter()
                .filter(|entry| entry.active)
                .map(|entry| {
                    let updated_at = entry.updated_at.timestamp_millis();
                    (entry, updated_at)
                }),
            limit,
        )
        .into_iter()
        .map(|(entry, _)| entry)
        .collect();

        if all_entries.is_empty() {
            return None;
        }

        format_entries_for_prompt(&all_entries, limit)
    }
}

impl MemoryManager {
    pub async fn relevant_prompt_for_messages(
        &self,
        messages: &[crate::message::Message],
    ) -> Result<Option<String>> {
        let context = format_context_for_relevance(messages);
        if context.is_empty() || !memory_runtime_active() {
            return Ok(None);
        }
        self.relevant_prompt_for_context(
            &context,
            MEMORY_RELEVANCE_MAX_CANDIDATES,
            MEMORY_RELEVANCE_MAX_RESULTS,
        )
        .await
    }
}

impl MemoryManager {
    pub async fn relevant_prompt_for_context(
        &self,
        context: &str,
        max_candidates: usize,
        limit: usize,
    ) -> Result<Option<String>> {
        let relevant = self
            .get_relevant_for_context(context, max_candidates)
            .await?;
        if relevant.is_empty() {
            return Ok(None);
        }
        Ok(format_relevant_prompt(&relevant, limit))
    }
}

impl MemoryManager {
    pub fn search(&self, query: &str) -> Result<Vec<MemoryEntry>> {
        self.search_scoped(query, MemoryScope::All)
    }
}

impl MemoryManager {
    pub fn search_scoped(&self, query: &str, scope: MemoryScope) -> Result<Vec<MemoryEntry>> {
        let query_lower = normalize_search_text(query);
        if query_lower.is_empty() {
            return Ok(Vec::new());
        }

        let mut results = Vec::new();

        for memory in self.collect_memories_scoped(scope)? {
            if memory_matches_search(&memory, &query_lower) {
                results.push(memory);
            }
        }

        Ok(results)
    }
}

impl MemoryManager {
    pub fn list_all(&self) -> Result<Vec<MemoryEntry>> {
        self.list_all_scoped(MemoryScope::All)
    }
}

impl MemoryManager {
    pub fn list_all_scoped(&self, scope: MemoryScope) -> Result<Vec<MemoryEntry>> {
        let mut all = self.collect_memories_scoped(scope)?;
        all.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(all)
    }
}

impl MemoryManager {
    /// Check if stored memories are relevant to the current context
    /// Returns memories that the sidecar deems relevant
    pub async fn get_relevant_for_context(
        &self,
        context: &str,
        max_candidates: usize,
    ) -> Result<Vec<MemoryEntry>> {
        if max_candidates == 0 || context.trim().is_empty() || !memory_runtime_active() {
            return Ok(Vec::new());
        }
        let manager = self.clone();
        let query = context.to_owned();
        let candidates: Vec<_> = tokio::task::spawn_blocking(move || {
            manager.find_retrieval_candidates_similar_scoped(
                &query,
                EMBEDDING_SIMILARITY_THRESHOLD,
                max_candidates.min(MEMORY_RELEVANCE_MAX_CANDIDATES),
                MemoryScope::All,
            )
        })
        .await??
        .into_iter()
        .map(|(entry, _)| entry)
        .collect();
        if !memory_sidecar_enabled() {
            return Ok(candidates);
        }

        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        // Update activity state - checking memories
        set_state(MemoryState::SidecarChecking {
            count: candidates.len(),
        });
        add_event(MemoryEventKind::SidecarStarted);

        let sidecar = Sidecar::new();
        let mut relevant = Vec::new();
        let mut relevant_ids = Vec::new();
        let total_candidates = candidates.len();
        let mut failed_checks = 0usize;

        for memory in candidates {
            let start = Instant::now();
            match sidecar.check_relevance(&memory.content, context).await {
                Ok((is_relevant, _reason)) => {
                    let latency_ms = start.elapsed().as_millis() as u64;
                    add_event(MemoryEventKind::SidecarComplete { latency_ms });

                    if is_relevant {
                        let preview = "Relevant memory".to_string();
                        add_event(MemoryEventKind::SidecarRelevant {
                            memory_preview: preview,
                        });
                        relevant_ids.push(memory.id.clone());
                        relevant.push(memory);
                    } else {
                        add_event(MemoryEventKind::SidecarNotRelevant);
                    }
                }
                Err(_) => {
                    failed_checks += 1;
                    add_event(MemoryEventKind::Error {
                        message: "Sidecar relevance check failed".to_string(),
                    });
                    crate::logging::error("Sidecar relevance check failed");
                }
            }
        }

        let _ = self.touch_entries(&relevant_ids);

        if failed_checks == total_candidates {
            set_state(MemoryState::Idle);
            anyhow::bail!("All memory relevance checks failed");
        }

        // Update final state
        if relevant.is_empty() {
            set_state(MemoryState::Idle);
        } else {
            set_state(MemoryState::FoundRelevant {
                count: relevant.len(),
            });
        }

        Ok(relevant)
    }
}

impl MemoryManager {
    /// Simple relevance check without sidecar (keyword-based)
    /// Use this for quick checks when sidecar is not needed
    pub fn get_relevant_keywords(
        &self,
        keywords: &[&str],
        limit: usize,
    ) -> Result<Vec<MemoryEntry>> {
        let normalized_keywords: Vec<String> = keywords
            .iter()
            .map(|keyword| normalize_search_text(keyword))
            .filter(|keyword| !keyword.is_empty())
            .collect();
        if normalized_keywords.is_empty() {
            return Ok(Vec::new());
        }

        let matches: Vec<_> = top_k_by_ord(
            self.collect_memories_scoped(MemoryScope::All)?
                .into_iter()
                .filter(|entry| entry.active)
                .filter(|entry| {
                    let content_lower = normalize_search_text(&entry.content);
                    normalized_keywords
                        .iter()
                        .any(|kw| content_lower.contains(kw))
                })
                .map(|entry| {
                    let updated_at = entry.updated_at.timestamp_millis();
                    (entry, updated_at)
                }),
            limit,
        )
        .into_iter()
        .map(|(entry, _)| entry)
        .collect();

        Ok(matches)
    }
}

impl MemoryManager {
    // === Async Memory Checking ===

    /// Spawn a background task to check memory relevance for a specific session.
    /// Results are stored in PENDING_MEMORY keyed by session_id and can be retrieved
    /// with take_pending_memory(session_id).
    /// This method returns immediately and never blocks the caller.
    /// Only ONE memory check runs at a time per session - additional calls are ignored.
    pub fn spawn_relevance_check(
        &self,
        session_id: &str,
        messages: std::sync::Arc<[crate::message::Message]>,
        event_tx: Option<MemoryEventSink>,
    ) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            crate::logging::warn("Memory relevance check requires an active async runtime");
            return;
        };
        if !memory_runtime_active() {
            return;
        }
        let sid = session_id.to_string();

        let Some(generation) = begin_memory_check_generation(&sid) else {
            return;
        };

        let manager = self.clone();

        let check_guard = MemoryCheckGuard(sid.clone(), generation);
        runtime.spawn(async move {
            let _check_guard = check_guard;
            match manager
                .get_relevant_parallel(&sid, &messages, event_tx.clone())
                .await
            {
                Ok((Some(prompt), memory_ids, display_prompt)) => {
                    let count = memory_ids.len();
                    if !publish_memory_check(
                        &sid,
                        generation,
                        prompt,
                        count,
                        memory_ids,
                        display_prompt,
                    ) {
                        return;
                    }
                    emit_memory_activity(event_tx.as_ref());
                }
                Ok((None, _, _)) => {
                    set_state(MemoryState::Idle);
                    emit_memory_activity(event_tx.as_ref());
                }
                Err(_) => {
                    crate::logging::error("Background memory check failed");
                    add_event(MemoryEventKind::Error {
                        message: "Background memory check failed".to_string(),
                    });
                    set_state(MemoryState::Idle);
                    emit_memory_activity(event_tx.as_ref());
                }
            }
        });
    }
}

impl MemoryManager {
    /// Get relevant memories using embedding search + sidecar verification.
    ///
    /// 1. Rank candidates using the configured embedding and lexical paths.
    /// 2. Exclude previously injected session memories and bound the candidate set.
    /// 3. Verify candidates with the configured judge, when enabled.
    ///
    /// Returns `(formatted_prompt, memory_ids, display_prompt)` on success.
    pub async fn get_relevant_parallel(
        &self,
        session_id: &str,
        messages: &[crate::message::Message],
        event_tx: Option<MemoryEventSink>,
    ) -> Result<(Option<String>, Vec<String>, Option<String>)> {
        let context = format_context_for_relevance(messages);
        if context.is_empty() || !memory_runtime_active() {
            return Ok((None, Vec::new(), None));
        }

        // Start pipeline tracking
        pipeline_start();

        // Step 1: Candidate retrieval (dense and/or lexical)
        set_state(MemoryState::Embedding);
        add_event(MemoryEventKind::EmbeddingStarted);
        pipeline_update(|p| p.search = StepStatus::Running);
        emit_memory_activity(event_tx.as_ref());

        let embedding_start = Instant::now();
        let manager = self.clone();
        let query = format_focused_query_for_relevance(messages);
        let search_result = tokio::task::spawn_blocking(move || {
            manager.find_retrieval_candidates_similar_scoped(
                &query,
                EMBEDDING_SIMILARITY_THRESHOLD,
                MEMORY_RELEVANCE_MAX_CANDIDATES,
                MemoryScope::All,
            )
        })
        .await
        .map_err(anyhow::Error::from)
        .and_then(|result| result);
        let candidates = match search_result {
            Ok(hits) => {
                let latency_ms = embedding_start.elapsed().as_millis() as u64;
                if hits.is_empty() {
                    add_event(MemoryEventKind::EmbeddingComplete {
                        latency_ms,
                        hits: 0,
                    });
                    pipeline_update(|p| {
                        p.search = StepStatus::Done;
                        p.search_result = Some(StepResult {
                            summary: "0 hits".to_string(),
                            latency_ms,
                        });
                        p.verify = StepStatus::Skipped;
                        p.inject = StepStatus::Skipped;
                        p.maintain = StepStatus::Skipped;
                    });
                    set_state(MemoryState::Idle);
                    emit_memory_activity(event_tx.as_ref());
                    return Ok((None, Vec::new(), None));
                }
                pipeline_update(|p| {
                    p.search = StepStatus::Done;
                    p.search_result = Some(StepResult {
                        summary: format!("{} hits", hits.len()),
                        latency_ms,
                    });
                });
                add_event(MemoryEventKind::EmbeddingComplete {
                    latency_ms,
                    hits: hits.len(),
                });
                hits
            }
            Err(error) => {
                add_event(MemoryEventKind::Error {
                    message: "Memory search failed".to_string(),
                });
                pipeline_update(|p| {
                    p.search = StepStatus::Error;
                    p.verify = StepStatus::Skipped;
                    p.inject = StepStatus::Skipped;
                    p.maintain = StepStatus::Skipped;
                });
                set_state(MemoryState::Idle);
                emit_memory_activity(event_tx.as_ref());
                return Err(error);
            }
        };

        // Filter out memories that have already been injected in this session
        let pre_filter_count = candidates.len();
        let mut seen_ids = std::collections::HashSet::new();
        let candidates: Vec<_> = candidates
            .into_iter()
            .filter(|(entry, _)| !is_memory_injected(session_id, &entry.id))
            .filter(|(entry, _)| seen_ids.insert(entry.id.clone()))
            .take(EMBEDDING_MAX_HITS)
            .collect();
        if candidates.len() < pre_filter_count {
            crate::logging::info(&format!(
                "Filtered out {} already-injected memories ({} -> {} candidates)",
                pre_filter_count - candidates.len(),
                pre_filter_count,
                candidates.len()
            ));
        }

        if candidates.is_empty() {
            pipeline_update(|p| {
                p.verify = StepStatus::Skipped;
                p.inject = StepStatus::Skipped;
                p.maintain = StepStatus::Skipped;
            });
            set_state(MemoryState::Idle);
            emit_memory_activity(event_tx.as_ref());
            return Ok((None, Vec::new(), None));
        }

        if !memory_sidecar_enabled() {
            let relevant: Vec<_> = candidates
                .into_iter()
                .take(MEMORY_RELEVANCE_MAX_RESULTS)
                .map(|(entry, _)| entry)
                .collect();
            let relevant_ids: Vec<String> = relevant.iter().map(|entry| entry.id.clone()).collect();
            let _ = self.touch_entries(&relevant_ids);

            if relevant.is_empty() {
                pipeline_update(|p| {
                    p.verify = StepStatus::Skipped;
                    p.verify_result = Some(StepResult {
                        summary: "semantic only".to_string(),
                        latency_ms: 0,
                    });
                    p.inject = StepStatus::Skipped;
                    p.maintain = StepStatus::Skipped;
                });
                set_state(MemoryState::Idle);
                emit_memory_activity(event_tx.as_ref());
                return Ok((None, Vec::new(), None));
            }

            pipeline_update(|p| {
                p.verify = StepStatus::Skipped;
                p.verify_result = Some(StepResult {
                    summary: format!("semantic {}", relevant.len()),
                    latency_ms: 0,
                });
                p.inject = StepStatus::Running;
            });

            set_state(MemoryState::FoundRelevant {
                count: relevant.len(),
            });
            emit_memory_activity(event_tx.as_ref());

            let prompt = format_relevant_prompt(&relevant, MEMORY_RELEVANCE_MAX_RESULTS);
            let display_prompt =
                format_relevant_display_prompt(&relevant, MEMORY_RELEVANCE_MAX_RESULTS);

            pipeline_update(|p| {
                p.inject = StepStatus::Done;
                p.maintain = StepStatus::Skipped;
                p.inject_result = Some(StepResult {
                    summary: format!("{} memories", relevant.len()),
                    latency_ms: 0,
                });
            });
            emit_memory_activity(event_tx.as_ref());

            return Ok((prompt, relevant_ids, display_prompt));
        }

        // Step 2: Sidecar verification (only for embedding hits - much fewer calls!)
        let total_candidates = candidates.len();
        set_state(MemoryState::SidecarChecking {
            count: total_candidates,
        });
        add_event(MemoryEventKind::SidecarStarted);
        pipeline_update(|p| {
            p.verify = StepStatus::Running;
            p.verify_progress = Some((0, total_candidates));
        });
        emit_memory_activity(event_tx.as_ref());

        let sidecar = Sidecar::new();
        let mut relevant = Vec::new();
        let mut relevant_ids = Vec::new();

        let verify_start = Instant::now();
        let mut checked = 0usize;
        let mut failed_checks = 0usize;
        // Process in parallel batches
        const BATCH_SIZE: usize = 5;
        for batch in candidates.chunks(BATCH_SIZE) {
            let futures: Vec<_> = batch
                .iter()
                .map(|(memory, _sim)| {
                    let sidecar = sidecar.clone();
                    let content = memory.content.clone();
                    let ctx = context.clone();
                    async move {
                        let start = Instant::now();
                        let result = sidecar.check_relevance(&content, &ctx).await;
                        (result, start.elapsed())
                    }
                })
                .collect();

            let results = futures::future::join_all(futures).await;

            for ((memory, _), (result, elapsed)) in batch.iter().zip(results) {
                match result {
                    Ok((is_relevant, _reason)) => {
                        add_event(MemoryEventKind::SidecarComplete {
                            latency_ms: elapsed.as_millis() as u64,
                        });

                        if is_relevant {
                            let preview = "Relevant memory".to_string();
                            add_event(MemoryEventKind::SidecarRelevant {
                                memory_preview: preview,
                            });
                            relevant_ids.push(memory.id.clone());
                            relevant.push(memory.clone());
                        } else {
                            add_event(MemoryEventKind::SidecarNotRelevant);
                        }
                    }
                    Err(_) => {
                        failed_checks += 1;
                        add_event(MemoryEventKind::Error {
                            message: "Sidecar relevance check failed".to_string(),
                        });
                    }
                }
                checked += 1;
            }
            pipeline_update(|p| {
                p.verify_progress = Some((checked, total_candidates));
            });
            emit_memory_activity(event_tx.as_ref());
        }

        let verify_latency_ms = verify_start.elapsed().as_millis() as u64;
        let verification_status = if failed_checks == 0 {
            StepStatus::Done
        } else {
            StepStatus::Error
        };
        relevant.truncate(MEMORY_RELEVANCE_MAX_RESULTS);
        relevant_ids.truncate(MEMORY_RELEVANCE_MAX_RESULTS);
        let _ = self.touch_entries(&relevant_ids);

        if relevant.is_empty() {
            pipeline_update(|p| {
                p.verify = verification_status;
                p.verify_result = Some(StepResult {
                    summary: format!("0 relevant; {failed_checks} failed checks"),
                    latency_ms: verify_latency_ms,
                });
                p.inject = StepStatus::Skipped;
                p.maintain = StepStatus::Skipped;
            });
            set_state(MemoryState::Idle);
            emit_memory_activity(event_tx.as_ref());
            if failed_checks == total_candidates {
                anyhow::bail!("All memory relevance checks failed");
            }
            return Ok((None, Vec::new(), None));
        }

        pipeline_update(|p| {
            p.verify = verification_status;
            p.verify_result = Some(StepResult {
                summary: format!("{} relevant; {failed_checks} failed checks", relevant.len()),
                latency_ms: verify_latency_ms,
            });
            p.inject = StepStatus::Running;
        });

        set_state(MemoryState::FoundRelevant {
            count: relevant.len(),
        });
        emit_memory_activity(event_tx.as_ref());

        let prompt = format_relevant_prompt(&relevant, MEMORY_RELEVANCE_MAX_RESULTS);
        let display_prompt =
            format_relevant_display_prompt(&relevant, MEMORY_RELEVANCE_MAX_RESULTS);

        // Mark inject as done - the prompt is ready for injection
        pipeline_update(|p| {
            p.inject = StepStatus::Done;
            p.maintain = StepStatus::Skipped;
            p.inject_result = Some(StepResult {
                summary: format!("{} memories", relevant.len()),
                latency_ms: 0,
            });
        });
        emit_memory_activity(event_tx.as_ref());

        Ok((prompt, relevant_ids, display_prompt))
    }
}

impl MemoryManager {
    /// Find similar memories with cascade retrieval through the graph
    ///
    /// This extends the basic embedding search by also traversing through
    /// tags to find related memories that might not have direct embedding similarity.
    pub fn find_similar_with_cascade(
        &self,
        text: &str,
        threshold: f32,
        limit: usize,
    ) -> Result<Vec<(MemoryEntry, f32)>> {
        self.find_similar_with_cascade_scoped(text, threshold, limit, MemoryScope::All)
    }
}

impl MemoryManager {
    pub fn find_similar_with_cascade_scoped(
        &self,
        text: &str,
        threshold: f32,
        limit: usize,
        scope: MemoryScope,
    ) -> Result<Vec<(MemoryEntry, f32)>> {
        // First, do basic embedding search
        let embedding_hits = self.find_similar_scoped(text, threshold, limit, scope)?;

        if embedding_hits.is_empty() {
            return Ok(Vec::new());
        }

        // Get seed IDs and scores
        let seed_ids: Vec<String> = embedding_hits.iter().map(|(e, _)| e.id.clone()).collect();
        let seed_scores: Vec<f32> = embedding_hits.iter().map(|(_, s)| *s).collect();

        // Load graphs and perform cascade retrieval
        let project_graph = if scope.includes_project() {
            Some(self.load_project_graph_shared()?)
        } else {
            None
        };
        let global_graph = if scope.includes_global() {
            Some(self.load_global_graph_shared()?)
        } else {
            None
        };

        // Cascade through project graph
        let project_cascade = project_graph
            .as_ref()
            .map(|graph| {
                graph.cascade_retrieve_readonly(
                    &seed_ids,
                    &seed_scores,
                    2,
                    limit.saturating_mul(2),
                )
            })
            .unwrap_or_default();

        // Cascade through global graph
        let global_cascade = global_graph
            .as_ref()
            .map(|graph| {
                graph.cascade_retrieve_readonly(
                    &seed_ids,
                    &seed_scores,
                    2,
                    limit.saturating_mul(2),
                )
            })
            .unwrap_or_default();

        // Merge results, keeping highest score for each memory
        let mut merged: std::collections::HashMap<String, f32> = std::collections::HashMap::new();

        for (id, score) in embedding_hits.iter() {
            merged.insert(id.id.clone(), *score);
        }
        for (id, score) in project_cascade {
            let existing = merged.get(&id).copied().unwrap_or(0.0);
            if score > existing {
                merged.insert(id, score);
            }
        }
        for (id, score) in global_cascade {
            let existing = merged.get(&id).copied().unwrap_or(0.0);
            if score > existing {
                merged.insert(id, score);
            }
        }

        // Look up entries and keep only the top-scoring results
        let results: Vec<(MemoryEntry, f32)> = top_k_by_score(
            merged.into_iter().filter_map(|(id, score)| {
                project_graph
                    .as_ref()
                    .and_then(|graph| graph.get_memory(&id))
                    .or_else(|| {
                        global_graph
                            .as_ref()
                            .and_then(|graph| graph.get_memory(&id))
                    })
                    .filter(|entry| entry.active && score.is_finite())
                    .cloned()
                    .map(|entry| (entry, score))
            }),
            limit,
        );

        Ok(results)
    }
}
