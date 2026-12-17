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
        self.memory_profile_cache.provider_cache_count += 1;
        self.memory_profile_cache.provider_cache_json_bytes += estimate_json_bytes(&message);
        self.memory_profile_cache
            .provider_cache_stats
            .merge_from(&summarize_blocks(&message.content));
        self.provider_messages_cache.push(message);
        self.provider_message_prefix_hashes_cache.push(prefix_hash);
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
        self.memory_profile_cache.provider_cache_count += 1;
        self.memory_profile_cache.provider_cache_json_bytes += estimate_json_bytes(&message);
        self.memory_profile_cache
            .provider_cache_stats
            .merge_from(&summarize_blocks(&message.content));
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
            self.provider_messages_cache.clear();
            self.memory_profile_cache.provider_cache_count = 0;
            self.memory_profile_cache.provider_cache_json_bytes = 0;
            self.memory_profile_cache.provider_cache_stats = ContentBlockMemoryStats::default();
            self.provider_messages_cache.reserve(self.messages.len());
            for index in 0..self.messages.len() {
                let message = self.messages[index].to_message();
                // Reuse the retained hash for this position when it exists.
                // The hash chain is *not* re-pushed: the retained entries are
                // already in place and are in the same order as the rebuilt
                // bodies.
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
