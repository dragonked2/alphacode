//! Provider message cache.
use super::*;

impl Session {
    pub(super) fn reset_provider_messages_cache(&mut self) {
        self.provider_messages_cache.clear();
        self.provider_message_prefix_hashes_cache.clear();
        self.provider_messages_cache_len = 0;
        self.provider_messages_cache_mode = ProviderMessagesCacheMode::Full;
        self.memory_profile_cache.provider_cache_count = 0;
        self.memory_profile_cache.provider_cache_json_bytes = 0;
        self.memory_profile_cache.provider_cache_stats = ContentBlockMemoryStats::default();
    }
}

impl Session {
    /// Drop the derived provider-facing transcript once the current request has
    /// copied the messages it needs. The canonical [`StoredMessage`] history is
    /// still retained, so this cache can be rebuilt on the next provider call.
    ///
    /// Long-running server sessions otherwise keep two fully owned transcript
    /// copies while waiting on the network. Tool results and reasoning payloads
    /// can make that duplicate tens of MiB per active session.
    ///
    /// The **prefix hashes** are deliberately kept. They are one `u64` per
    /// message (a few hundred bytes for a long history) and they are what the
    /// client-side cache tracker compares against, so dropping them would
    /// produce spurious `CLIENT_CACHE_VIOLATION` reports on the next request.
    ///
    /// The message **bodies** are dropped, but the cache is left in `Bodies`
    /// mode rather than `Full`: the next [`Session::provider_messages`] call
    /// rebuilds all released bodies but reuses the existing prefix hashes,
    /// avoiding another JSON serialization and hash of unchanged messages.
    pub fn release_provider_messages_cache(&mut self) {
        self.provider_messages_cache.clear();
        self.provider_messages_cache.shrink_to(128);
        // Keep `provider_message_prefix_hashes_cache` intact.
        self.provider_messages_cache_len = 0;
        self.provider_messages_cache_mode = ProviderMessagesCacheMode::Bodies;
        self.memory_profile_cache.provider_cache_count = 0;
        self.memory_profile_cache.provider_cache_json_bytes = 0;
        self.memory_profile_cache.provider_cache_stats = ContentBlockMemoryStats::default();
    }
}

impl Session {
    pub(super) fn push_provider_message_cache_entry(&mut self, message: Message) {
        let message_hash = crate::message::stable_message_hash(&message);
        let prefix_hash = self
            .provider_message_prefix_hashes_cache
            .last()
            .copied()
            .map(|prev| crate::message::extend_stable_hash(prev, message_hash))
            .unwrap_or(message_hash);
        self.provider_messages_cache.push(message);
        self.provider_message_prefix_hashes_cache.push(prefix_hash);
        // Provider-message construction is on every model-call path. These
        // diagnostics serialize and scan the same full message again, so mark
        // the profile stale and rebuild it only if a profile is requested.
        self.mark_memory_profile_dirty();
    }
}

impl Session {
    /// Push a message body into the cache.
    ///
    /// The prefix hash is computed and appended only when one is not already
    /// present for this position. The `Bodies` rebuild path reuses the
    /// retained hash chain, so the hashes are already in the cache and must
    /// not be pushed a second time. A message *beyond* the retained chain
    /// (the history grew after the release) has no retained hash, so one is
    /// computed and appended.
    pub(super) fn push_provider_message_cache_body(
        &mut self,
        message: Message,
        prefix_hash: Option<u64>,
    ) {
        // Compute the hash before the body is moved into the cache.
        let computed_hash = match prefix_hash {
            Some(_) => None,
            None => {
                let message_hash = crate::message::stable_message_hash(&message);
                Some(
                    self.provider_message_prefix_hashes_cache
                        .last()
                        .copied()
                        .map(|prev| crate::message::extend_stable_hash(prev, message_hash))
                        .unwrap_or(message_hash),
                )
            }
        };
        self.provider_messages_cache.push(message);
        match computed_hash {
            Some(hash) => self.provider_message_prefix_hashes_cache.push(hash),
            None => {
                // The hash is already present in the retained chain; only the
                // body is being restored. The retained chain must cover every
                // body that has been pushed so far.
                debug_assert!(
                    self.provider_message_prefix_hashes_cache.len()
                        >= self.provider_messages_cache.len(),
                    "retained prefix hashes must cover every rebuilt body"
                );
            }
        }
        self.mark_memory_profile_dirty();
    }
}

impl Session {
    pub(super) fn mark_memory_profile_dirty(&mut self) {
        self.memory_profile_dirty = true;
    }
}

impl Session {
    pub(super) fn rebuild_memory_profile_cache(&mut self) {
        let message_stats =
            summarize_message_content(self.messages.iter().map(|message| &message.content));
        let provider_cache_stats = summarize_message_content(
            self.provider_messages_cache
                .iter()
                .map(|message| &message.content),
        );

        self.memory_profile_cache = SessionMemoryProfileCache {
            messages_count: self.messages.len(),
            messages_json_bytes: self.messages.iter().map(estimate_json_bytes).sum(),
            message_stats,
            env_snapshots_count: self.env_snapshots.len(),
            env_snapshots_json_bytes: self.env_snapshots.iter().map(estimate_json_bytes).sum(),
            memory_injections_count: self.memory_injections.len(),
            memory_injections_json_bytes: self
                .memory_injections
                .iter()
                .map(estimate_json_bytes)
                .sum(),
            replay_events_count: self.replay_events.len(),
            replay_events_json_bytes: self.replay_events.iter().map(estimate_json_bytes).sum(),
            provider_cache_count: self.provider_messages_cache.len(),
            provider_cache_json_bytes: self
                .provider_messages_cache
                .iter()
                .map(estimate_json_bytes)
                .sum(),
            provider_cache_stats,
        };
        self.memory_profile_dirty = false;
    }
}

impl Session {
    pub(super) fn ensure_memory_profile_cache(&mut self) {
        if self.memory_profile_dirty {
            self.rebuild_memory_profile_cache();
        }
    }
}

impl Session {
    pub fn memory_profile_snapshot(&mut self) -> SessionMemoryProfileSnapshot {
        self.ensure_memory_profile_cache();
        let compaction_json_bytes = self
            .compaction
            .as_ref()
            .map(estimate_json_bytes)
            .unwrap_or(0);

        SessionMemoryProfileSnapshot {
            message_count: self.memory_profile_cache.messages_count,
            provider_cache_message_count: self.memory_profile_cache.provider_cache_count,
            env_snapshot_count: self.memory_profile_cache.env_snapshots_count,
            memory_injection_count: self.memory_profile_cache.memory_injections_count,
            replay_event_count: self.memory_profile_cache.replay_events_count,
            payload_text_bytes: self.memory_profile_cache.message_stats.payload_text_bytes(),
            total_json_bytes: self.memory_profile_cache.messages_json_bytes
                + self.memory_profile_cache.provider_cache_json_bytes
                + self.memory_profile_cache.env_snapshots_json_bytes
                + self.memory_profile_cache.memory_injections_json_bytes
                + self.memory_profile_cache.replay_events_json_bytes
                + compaction_json_bytes,
            provider_cache_json_bytes: self.memory_profile_cache.provider_cache_json_bytes,
            canonical_tool_result_bytes: self.memory_profile_cache.message_stats.tool_result_bytes,
            provider_cache_tool_result_bytes: self
                .memory_profile_cache
                .provider_cache_stats
                .tool_result_bytes,
            canonical_large_blob_bytes: self.memory_profile_cache.message_stats.large_block_bytes,
            provider_cache_large_blob_bytes: self
                .memory_profile_cache
                .provider_cache_stats
                .large_block_bytes,
        }
    }
}

impl Session {
    pub(super) fn mark_messages_append_dirty(&mut self) {
        if self.persist_state.messages_mode != PersistVectorMode::Full {
            self.persist_state.messages_mode = PersistVectorMode::Append;
        }
        // `Bodies` means "the bodies were released, the prefix hashes are
        // still valid". Appending a message keeps that property: the retained
        // hashes still cover the prefix, and the new message's hash is
        // computed during the rebuild. Switching to `Append` here would
        // instead assume the cached bodies are present, which they are not.
        if self.provider_messages_cache_mode != ProviderMessagesCacheMode::Full
            && self.provider_messages_cache_mode != ProviderMessagesCacheMode::Bodies
        {
            self.provider_messages_cache_mode = ProviderMessagesCacheMode::Append;
        }
    }
}

impl Session {
    pub(super) fn mark_messages_full_dirty(&mut self) {
        self.persist_state.messages_mode = PersistVectorMode::Full;
        self.provider_messages_cache_mode = ProviderMessagesCacheMode::Full;
        // A full rebuild recomputes the whole prefix-hash chain, so the
        // retained hashes from a previous build are no longer valid.
        self.provider_message_prefix_hashes_cache.clear();
    }
}

impl Session {
    pub(super) fn mark_env_snapshots_append_dirty(&mut self) {
        if self.persist_state.env_snapshots_mode != PersistVectorMode::Full {
            self.persist_state.env_snapshots_mode = PersistVectorMode::Append;
        }
    }
}

impl Session {
    pub(super) fn mark_env_snapshots_full_dirty(&mut self) {
        self.persist_state.env_snapshots_mode = PersistVectorMode::Full;
    }
}

impl Session {
    pub(super) fn mark_memory_injections_append_dirty(&mut self) {
        if self.persist_state.memory_injections_mode != PersistVectorMode::Full {
            self.persist_state.memory_injections_mode = PersistVectorMode::Append;
        }
    }
}

impl Session {
    pub(super) fn mark_replay_events_append_dirty(&mut self) {
        if self.persist_state.replay_events_mode != PersistVectorMode::Full {
            self.persist_state.replay_events_mode = PersistVectorMode::Append;
        }
    }
}

impl Session {
    pub(super) fn mark_memory_injections_full_dirty(&mut self) {
        self.persist_state.memory_injections_mode = PersistVectorMode::Full;
    }

    pub(super) fn mark_replay_events_full_dirty(&mut self) {
        self.persist_state.replay_events_mode = PersistVectorMode::Full;
    }
}

impl Session {
    pub fn provider_messages(&mut self) -> &[Message] {
        // `Bodies`: the message bodies were released to free memory, but the
        // per-message prefix hashes were retained. Rebuild the bodies and
        // reuse the retained hashes instead of recomputing the whole hash
        // chain (one JSON serialization + hash per message) from scratch.
        if self.provider_messages_cache_mode == ProviderMessagesCacheMode::Bodies {
            // The retained hash chain covers the canonical history as of the
            // last build. If the history has since been rewritten, the
            // retained hashes are stale — `mark_messages_full_dirty` clears
            // them, and a rewrite that grew the history keeps them valid only
            // for the prefix they cover.
            //
            // The cache may still hold the *active tail* bodies (see
            // `take_active_messages_for_provider_untracked`): when it does,
            // `provider_messages_cache_len` is the history length those
            // bodies end at and they cover the suffix
            // `[cache_len - cache.len() .. cache_len]`. Only the compacted
            // prefix before that suffix and any delta appended since are
            // re-derived; the tail bodies move across without being cloned
            // again. After a plain release the cache is empty with
            // `cache_len == 0`, which degenerates to rebuilding everything.
            let covered = self.provider_messages_cache_len.min(self.messages.len());
            let tail_bodies = if self.provider_messages_cache.len() <= covered {
                std::mem::take(&mut self.provider_messages_cache)
            } else {
                // More bodies than the covered length claims: the history
                // shrank without a dirty marking, so no cached body can be
                // trusted to sit at its recorded index. Drop them all.
                self.provider_messages_cache.clear();
                Vec::new()
            };
            let tail_start = covered - tail_bodies.len();
            self.memory_profile_cache.provider_cache_count = 0;
            self.memory_profile_cache.provider_cache_json_bytes = 0;
            self.memory_profile_cache.provider_cache_stats = ContentBlockMemoryStats::default();
            self.provider_messages_cache.reserve(self.messages.len());
            for index in 0..tail_start {
                let message = self.messages[index].to_message();
                // Reuse the retained hash for this position when it exists.
                // The hash chain is *not* re-pushed: the retained entries are
                // already in place and are in the same order as the rebuilt
                // bodies. Positions beyond the retained chain (a gap left by
                // a tail take that started past it) get a freshly chained
                // hash from `push_provider_message_cache_body`.
                let prefix_hash = self
                    .provider_message_prefix_hashes_cache
                    .get(index)
                    .copied();
                self.push_provider_message_cache_body(message, prefix_hash);
            }
            for (offset, message) in tail_bodies.into_iter().enumerate() {
                let prefix_hash = self
                    .provider_message_prefix_hashes_cache
                    .get(tail_start + offset)
                    .copied();
                self.push_provider_message_cache_body(message, prefix_hash);
            }
            for index in covered..self.messages.len() {
                let message = self.messages[index].to_message();
                let prefix_hash = self
                    .provider_message_prefix_hashes_cache
                    .get(index)
                    .copied();
                self.push_provider_message_cache_body(message, prefix_hash);
            }
            // Drop any retained hashes that no longer correspond to a message.
            self.provider_message_prefix_hashes_cache
                .truncate(self.messages.len());
            self.provider_messages_cache_len = self.messages.len();
            self.provider_messages_cache_mode = ProviderMessagesCacheMode::Clean;
            return &self.provider_messages_cache;
        }

        let needs_full_rebuild = self.provider_messages_cache_mode
            == ProviderMessagesCacheMode::Full
            || self.provider_messages_cache_len > self.messages.len();

        if needs_full_rebuild {
            self.reset_provider_messages_cache();
            self.provider_messages_cache.reserve(self.messages.len());
            self.provider_message_prefix_hashes_cache
                .reserve(self.messages.len());
            for index in 0..self.messages.len() {
                let message = self.messages[index].to_message();
                self.push_provider_message_cache_entry(message);
            }
            self.provider_messages_cache_len = self.messages.len();
            self.provider_messages_cache_mode = ProviderMessagesCacheMode::Clean;
            return &self.provider_messages_cache;
        }

        if self.provider_messages_cache_mode == ProviderMessagesCacheMode::Append
            && self.provider_messages_cache_len < self.messages.len()
        {
            let appended_len = self.messages.len() - self.provider_messages_cache_len;
            self.provider_messages_cache.reserve(appended_len);
            self.provider_message_prefix_hashes_cache
                .reserve(appended_len);
            for index in self.provider_messages_cache_len..self.messages.len() {
                let message = self.messages[index].to_message();
                self.push_provider_message_cache_entry(message);
            }
            self.provider_messages_cache_len = self.messages.len();
            self.provider_messages_cache_mode = ProviderMessagesCacheMode::Clean;
        }

        &self.provider_messages_cache
    }
}

impl Session {
    pub fn provider_message_prefix_hashes(&mut self) -> &[u64] {
        let _ = self.provider_messages();
        &self.provider_message_prefix_hashes_cache
    }
}

impl Session {
    pub fn messages_for_provider_uncached(&self) -> Vec<Message> {
        stored_messages_to_messages(&self.messages)
    }
}

impl Session {
    pub fn messages_for_provider(&mut self) -> Vec<Message> {
        self.provider_messages().to_vec()
    }
}

impl Session {
    /// Transfer the derived provider transcript to a request that owns its
    /// snapshot for the duration of the call. Prefix hashes remain available
    /// for later cache tracking, while the heavyweight message bodies are
    /// rebuilt lazily if the session needs them again.
    pub fn take_messages_for_provider(&mut self) -> Vec<Message> {
        let _ = self.provider_messages();
        let messages = std::mem::take(&mut self.provider_messages_cache);
        self.release_provider_messages_cache();
        messages
    }

    /// Build a request snapshot without rebuilding provider-cache bookkeeping.
    ///
    /// Use this when client-cache auditing is disabled. The canonical stored
    /// messages still need conversion into provider-facing messages, but
    /// serializing each one again for memory-profile byte counts and rebuilding
    /// cache-only statistics provides no value to this request path.
    pub fn take_messages_for_provider_untracked(&mut self) -> Vec<Message> {
        let messages = if self.provider_messages_cache_mode == ProviderMessagesCacheMode::Clean
            && self.provider_messages_cache_len == self.messages.len()
        {
            std::mem::take(&mut self.provider_messages_cache)
        } else {
            stored_messages_to_messages(&self.messages)
        };
        self.release_provider_messages_cache();
        messages
    }

    /// Snapshot only the active tail (`messages[floor..]`) for a request,
    /// slicing *before* any conversion or cloning.
    ///
    /// `floor` is the compaction manager's `compacted_count`: everything
    /// before it is covered by the summary and is dropped from the request
    /// payload, so converting or cloning it on every turn-loop iteration
    /// made each iteration cost O(total history ever) no matter how much
    /// compaction had shrunk the live context. The untracked take above
    /// compounded it by releasing all bodies, defeating the `Append` delta
    /// path on the next iteration.
    ///
    /// This take instead leaves the cache holding exactly the active tail
    /// bodies in `Bodies` mode (`provider_messages_cache_len` records the
    /// history length they end at; the prefix hashes are retained
    /// untouched). The next iteration therefore converts only messages
    /// appended since, and clones only the tail for the request snapshot.
    /// A caller that still needs the full history goes through
    /// [`Session::provider_messages`], which re-derives the compacted
    /// prefix bodies on demand and moves the cached tail across without
    /// re-cloning it.
    pub fn take_active_messages_for_provider_untracked(&mut self, floor: usize) -> Vec<Message> {
        let floor = floor.min(self.messages.len());
        match self.provider_messages_cache_mode {
            ProviderMessagesCacheMode::Clean
                if self.provider_messages_cache_len == self.messages.len()
                    && self.provider_messages_cache.len() == self.messages.len() =>
            {
                // Full bodies cached: drop the compacted prefix bodies,
                // keep the tail. Hashes stay as they are.
                self.provider_messages_cache.drain(..floor);
            }
            ProviderMessagesCacheMode::Append
                if self.provider_messages_cache.len() == self.provider_messages_cache_len
                    && self.provider_messages_cache_len <= self.messages.len() =>
            {
                // Bodies cover `[0..cache_len]`; the rest is unconverted
                // delta. Keep the cached part of the tail, convert only
                // the delta (extending the hash chain as we go).
                let covered = self.provider_messages_cache_len;
                if floor <= covered {
                    self.provider_messages_cache.drain(..floor);
                    for index in covered..self.messages.len() {
                        let message = self.messages[index].to_message();
                        self.push_tail_cache_body(message, index);
                    }
                } else {
                    self.rebuild_tail_cache_from_stored(floor);
                }
            }
            ProviderMessagesCacheMode::Bodies
                if self.provider_messages_cache.len() <= self.provider_messages_cache_len
                    && self.provider_messages_cache_len <= self.messages.len() =>
            {
                // Bodies cover the suffix ending at `cache_len` (empty
                // after a plain release, the active tail after a previous
                // tail take).
                let covered = self.provider_messages_cache_len;
                let tail_start = covered - self.provider_messages_cache.len();
                if floor >= tail_start && floor <= covered {
                    self.provider_messages_cache.drain(..floor - tail_start);
                    for index in covered..self.messages.len() {
                        let message = self.messages[index].to_message();
                        self.push_tail_cache_body(message, index);
                    }
                } else if floor < tail_start {
                    // The floor moved backwards (compaction reset): the
                    // cached tail is missing its new head. Convert only
                    // the missing slice and keep the cached bodies.
                    let tail_bodies = std::mem::take(&mut self.provider_messages_cache);
                    self.provider_messages_cache
                        .reserve(self.messages.len() - floor);
                    for index in floor..tail_start {
                        let message = self.messages[index].to_message();
                        self.push_tail_cache_body(message, index);
                    }
                    for (offset, message) in tail_bodies.into_iter().enumerate() {
                        self.push_tail_cache_body(message, tail_start + offset);
                    }
                    for index in covered..self.messages.len() {
                        let message = self.messages[index].to_message();
                        self.push_tail_cache_body(message, index);
                    }
                } else {
                    // Floor past everything cached: the whole cache is
                    // compacted prefix now.
                    self.rebuild_tail_cache_from_stored(floor);
                }
            }
            _ => {
                // `Full` (history rewritten) or inconsistent bookkeeping:
                // convert only the tail from canonical history. The hash
                // chain is left as-is; the next full rebuild re-derives
                // any missing links in order.
                self.rebuild_tail_cache_from_stored(floor);
            }
        }
        self.provider_messages_cache_len = self.messages.len();
        self.provider_messages_cache_mode = ProviderMessagesCacheMode::Bodies;
        self.mark_memory_profile_dirty();
        debug_assert_eq!(
            self.provider_messages_cache.len(),
            self.messages.len() - floor,
            "tail cache must hold exactly the active tail"
        );
        self.provider_messages_cache.clone()
    }

    /// Push a tail body for history position `index`, extending the prefix
    /// hash chain only when the chain is contiguous up to that position.
    /// With a gap in the chain (a tail take that started past its end),
    /// appending a hash here would store it at the wrong position; the
    /// next full rebuild re-derives the missing links in index order.
    fn push_tail_cache_body(&mut self, message: Message, index: usize) {
        let chain_len = self.provider_message_prefix_hashes_cache.len();
        if chain_len > index {
            let hash = self.provider_message_prefix_hashes_cache[index];
            self.push_provider_message_cache_body(message, Some(hash));
        } else if chain_len == index {
            self.push_provider_message_cache_body(message, None);
        } else {
            self.provider_messages_cache.push(message);
            self.mark_memory_profile_dirty();
        }
    }

    /// Replace the cache with conversions of `messages[floor..]` only.
    fn rebuild_tail_cache_from_stored(&mut self, floor: usize) {
        self.provider_messages_cache.clear();
        self.provider_messages_cache
            .reserve(self.messages.len() - floor);
        self.provider_messages_cache
            .extend(self.messages[floor..].iter().map(StoredMessage::to_message));
    }
}

impl Session {
    /// Drop heavyweight transcript vectors after remote startup has rendered the
    /// optimistic local history. The authoritative transcript comes from the
    /// server once the connection is established, so keeping another owned copy
    /// in the client only inflates memory during idle remote sessions.
    pub fn strip_transcript_for_remote_client(&mut self) {
        self.messages.clear();
        self.compaction = None;
        self.env_snapshots.clear();
        self.memory_injections.clear();
        self.replay_events.clear();
        self.rebuild_memory_profile_cache();
        self.reset_provider_messages_cache();
        self.reset_persist_state(true);
    }
}

impl Session {
    /// Replace one stored message's content in place, marking the
    /// transcript fully dirty so the change is journaled.
    ///
    /// Mutating `messages[index].content` directly bypasses every dirty
    /// flag: persistence sees an unchanged length in `Clean`/`Append`
    /// mode, writes an empty delta, and the old content resurrects on
    /// resume. The provider cache is likewise stale from this index on
    /// (body and prefix-hash chain), so this takes the same full-dirty
    /// path as the other transcript rewrites. Returns `false` when the
    /// index is out of range.
    pub fn replace_message_content(&mut self, index: usize, content: Vec<ContentBlock>) -> bool {
        let Some(message) = self.messages.get_mut(index) else {
            return false;
        };
        message.content = content;
        self.mark_memory_profile_dirty();
        self.mark_messages_full_dirty();
        true
    }

    /// Remove one stored message, marking the transcript fully dirty so
    /// the removal is journaled (see [`Session::replace_message_content`]).
    /// Returns `false` when the index is out of range.
    pub fn remove_message_at(&mut self, index: usize) -> bool {
        if index >= self.messages.len() {
            return false;
        }
        self.messages.remove(index);
        self.mark_memory_profile_dirty();
        self.mark_messages_full_dirty();
        true
    }
}

impl Session {
    /// Remove all ToolUse content blocks from a specific message.
    /// Used when tool calls are discarded (e.g. due to truncated output / max_tokens).
    pub fn remove_tool_use_blocks(&mut self, message_id: &str) {
        for msg in &mut self.messages {
            if msg.id == *message_id {
                msg.content
                    .retain(|block| !matches!(block, ContentBlock::ToolUse { .. }));
                self.mark_memory_profile_dirty();
                self.mark_messages_full_dirty();
                break;
            }
        }
    }
}

#[cfg(test)]
mod tail_cache_tests {
    use super::*;

    fn session_with_messages(count: usize) -> Session {
        let mut session = Session::create_with_id("tail-cache-test".to_string(), None, None);
        for index in 0..count {
            session.add_message(
                Role::User,
                vec![ContentBlock::Text {
                    text: format!("message-{index}"),
                    cache_control: None,
                }],
            );
        }
        session
    }

    fn texts(messages: &[Message]) -> Vec<String> {
        messages
            .iter()
            .map(|message| match &message.content[0] {
                ContentBlock::Text { text, .. } => text.clone(),
                other => panic!("unexpected block: {other:?}"),
            })
            .collect()
    }

    /// The compacted prefix must not be re-cloned on the request path:
    /// the take returns exactly the active tail, the cache retains only
    /// tail bodies, and the prefix-hash chain is untouched.
    #[test]
    fn active_tail_take_slices_before_cloning_and_keeps_hash_chain() {
        let mut session = session_with_messages(30);
        let full_before = session.provider_messages().to_vec();
        let hashes_before = session.provider_message_prefix_hashes().to_vec();
        assert_eq!(hashes_before.len(), 30);

        let tail = session.take_active_messages_for_provider_untracked(25);
        assert_eq!(tail.len(), 5, "only the active tail is snapshotted");
        assert_eq!(texts(&tail), texts(&full_before[25..]));
        assert_eq!(
            session.provider_messages_cache.len(),
            5,
            "compacted prefix bodies are dropped, tail bodies retained"
        );
        assert_eq!(
            session.provider_message_prefix_hashes_cache, hashes_before,
            "hash chain must be preserved verbatim"
        );

        // A second iteration appends only the delta: the retained tail
        // is reused, not rebuilt from the compacted prefix.
        session.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: "message-30".to_string(),
                cache_control: None,
            }],
        );
        let tail = session.take_active_messages_for_provider_untracked(25);
        assert_eq!(tail.len(), 6);
        assert_eq!(texts(&tail)[5], "message-30");
        assert_eq!(session.provider_messages_cache.len(), 6);
        assert_eq!(session.provider_message_prefix_hashes_cache.len(), 31);
        assert_eq!(
            &session.provider_message_prefix_hashes_cache[..30],
            &hashes_before[..],
            "existing hash links must not move when the delta is appended"
        );

        // The full-history contract still holds for other callers: the
        // prefix is re-derived on demand and content is identical.
        let rebuilt = session.provider_messages().to_vec();
        assert_eq!(rebuilt.len(), 31);
        assert_eq!(texts(&rebuilt[..30]), texts(&full_before));
        assert_eq!(
            &session.provider_message_prefix_hashes_cache[..30],
            &hashes_before[..]
        );
    }

    /// After a plain release (bodies gone, hashes retained) the tail
    /// take converts only the tail slice, not the whole history.
    #[test]
    fn active_tail_take_after_release_converts_only_the_tail() {
        let mut session = session_with_messages(30);
        let hashes_before = session.provider_message_prefix_hashes().to_vec();
        session.release_provider_messages_cache();

        let tail = session.take_active_messages_for_provider_untracked(25);
        assert_eq!(tail.len(), 5);
        assert_eq!(texts(&tail)[0], "message-25");
        assert_eq!(session.provider_messages_cache.len(), 5);
        assert_eq!(session.provider_message_prefix_hashes_cache, hashes_before);
    }

    /// A floor that advances past the cached tail (compaction landed
    /// between iterations) drops the newly compacted bodies without
    /// touching the hash chain.
    #[test]
    fn active_tail_take_with_advanced_floor_drops_newly_compacted_bodies() {
        let mut session = session_with_messages(30);
        let hashes_before = session.provider_message_prefix_hashes().to_vec();

        let tail = session.take_active_messages_for_provider_untracked(20);
        assert_eq!(tail.len(), 10);
        let tail = session.take_active_messages_for_provider_untracked(28);
        assert_eq!(tail.len(), 2);
        assert_eq!(texts(&tail), vec!["message-28", "message-29"]);
        assert_eq!(session.provider_messages_cache.len(), 2);
        assert_eq!(session.provider_message_prefix_hashes_cache, hashes_before);
    }

    /// Turn-loop iterations must not release the cache between the
    /// snapshot and the next iteration: the retained tail bodies and
    /// their recorded coverage survive an append, so the next snapshot
    /// converts only the delta. This pins the state the request path
    /// now relies on (no per-iteration release call).
    #[test]
    fn active_tail_cache_survives_across_iterations() {
        let mut session = session_with_messages(30);
        let _ = session.provider_messages();

        for round in 0..3 {
            let tail = session.take_active_messages_for_provider_untracked(25);
            assert_eq!(tail.len(), 5 + round);
            // Cache still holds exactly the tail, in Bodies mode, with
            // coverage ending at the current history length.
            assert_eq!(session.provider_messages_cache.len(), 5 + round);
            assert_eq!(session.provider_messages_cache_len, 30 + round);
            assert_eq!(
                session.provider_messages_cache_mode,
                ProviderMessagesCacheMode::Bodies
            );
            session.add_message(
                Role::User,
                vec![ContentBlock::Text {
                    text: format!("message-{}", 30 + round),
                    cache_control: None,
                }],
            );
            // The append does not clear the retained bodies.
            assert_eq!(session.provider_messages_cache.len(), 5 + round);
        }
    }

    /// In-place content replacement and removal must mark the transcript
    /// fully dirty; otherwise persistence writes an empty delta and the
    /// old content resurrects on resume.
    #[test]
    fn replace_and_remove_message_mark_transcript_fully_dirty() {
        let mut session = session_with_messages(3);
        let _ = session.provider_messages();
        session.persist_state.messages_mode = PersistVectorMode::Clean;

        assert!(session.replace_message_content(
            1,
            vec![ContentBlock::Text {
                text: "replaced".to_string(),
                cache_control: None,
            }],
        ));
        assert_eq!(session.persist_state.messages_mode, PersistVectorMode::Full);
        assert_eq!(
            session.provider_messages_cache_mode,
            ProviderMessagesCacheMode::Full
        );
        assert_eq!(texts(session.provider_messages())[1], "replaced");

        session.persist_state.messages_mode = PersistVectorMode::Clean;
        assert!(session.remove_message_at(0));
        assert_eq!(session.persist_state.messages_mode, PersistVectorMode::Full);
        assert_eq!(session.messages.len(), 2);
        assert!(!session.remove_message_at(99));
        assert!(!session.replace_message_content(99, Vec::new()));
    }
}
