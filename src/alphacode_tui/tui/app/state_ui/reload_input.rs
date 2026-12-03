//! Reload input.
use super::*;

pub(in crate::alphacode_tui::tui::app) struct RestoredReloadInput {
    pub input: String,
    pub cursor: usize,
    pub pending_images: Vec<(String, String)>,
    pub submit_on_restore: bool,
    pub queued_messages: Vec<String>,
    pub hidden_queued_system_messages: Vec<String>,
    pub startup_status_notice: Option<String>,
    pub startup_display_message: Option<(String, String)>,
    // These fields are part of the saved snapshot contract and are re-queued
    // (not auto-dispatched) by `apply_restored_reload_input` so a reconnect
    // cannot silently lose client-only user input.
    pub interleave_message: Option<String>,
    pub pending_soft_interrupts: Vec<String>,
    pub pending_soft_interrupt_resend: Option<Vec<String>>,
    pub rate_limit_pending_message: Option<super::super::PendingRemoteMessage>,
    pub rate_limit_reset: Option<Instant>,
    pub observe_mode_enabled: bool,
    pub observe_page_markdown: String,
    pub observe_page_updated_at_ms: u64,
    pub split_view_enabled: bool,
    pub todos_view_enabled: bool,
    pub auto_poke_enabled: Option<bool>,
    pub todo_confidence_spike_challenged: bool,
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn save_input_for_reload(&self, session_id: &str) {
        let resume_prompt = self.rate_limit_pending_message.as_ref().filter(|pending| {
            !pending.auto_retry
                && !pending.is_system
                && (!pending.content.trim().is_empty() || !pending.images.is_empty())
        });
        // A queued follow-up that was dequeued and is currently in flight lives
        // only in `rate_limit_pending_message` (is_system). Without a scheduled
        // retry reset, that shape has no dispatch path after a restore (the
        // tick resend requires `rate_limit_reset`), so persist it back into
        // the queued/hidden lists instead; the restored queue re-sends it once
        // the turn is proven idle (issue #391).
        let inflight_continuation = self.rate_limit_pending_message.as_ref().filter(|pending| {
            pending.is_system
                && self.rate_limit_reset.is_none()
                && (!pending.content.trim().is_empty() || pending.system_reminder.is_some())
        });
        if self.input.is_empty()
            && self.pending_images.is_empty()
            && self.queued_messages.is_empty()
            && self.hidden_queued_system_messages.is_empty()
            && self.interleave_message.is_none()
            && self.pending_soft_interrupts.is_empty()
            && self.pending_soft_interrupt_requests.is_empty()
            && self.rate_limit_pending_message.is_none()
            && resume_prompt.is_none()
            && !self.observe_mode_enabled
            && !self.split_view_enabled
            && !self.todos_view_enabled
            && self.auto_poke_incomplete_todos == crate::config::config().features.auto_poke
            && !self.todo_confidence_spike_challenged
        {
            // Nothing to save, but a stale file from an earlier run could
            // still hold old queued messages/input. Leaving it behind would
            // resurrect that stale state on the next restore. Only remove
            // clearly stale files: another client attached to the same session
            // may have just saved ITS queued messages during the same reload
            // handoff, and deleting a fresh file here would drop them.
            if let Ok(alphacode_dir) = crate::storage::alphacode_dir() {
                let path = alphacode_dir.join(format!("client-input-{}", session_id));
                let is_stale = std::fs::metadata(&path)
                    .and_then(|meta| meta.modified())
                    .ok()
                    .and_then(|mtime| mtime.elapsed().ok())
                    .is_some_and(|age| age > Duration::from_secs(300));
                if is_stale {
                    let _ = std::fs::remove_file(&path);
                }
            }
            return;
        }
        if let Ok(alphacode_dir) = crate::storage::alphacode_dir() {
            let path = alphacode_dir.join(format!("client-input-{}", session_id));
            let rate_limit_reset_in_ms =
                if resume_prompt.is_some() || inflight_continuation.is_some() {
                    None
                } else {
                    self.rate_limit_reset.map(|reset| {
                        let now = Instant::now();
                        if reset <= now {
                            0
                        } else {
                            (reset - now).as_millis().min(u64::MAX as u128) as u64
                        }
                    })
                };
            let rate_limit_pending_message =
                if resume_prompt.is_some() || inflight_continuation.is_some() {
                    None
                } else {
                    self.rate_limit_pending_message.as_ref().map(|pending| {
                        serde_json::json!({
                            "content": pending.content,
                            "images": pending.images,
                            "is_system": pending.is_system,
                            "system_reminder": pending.system_reminder,
                            "auto_retry": pending.auto_retry,
                            "retry_attempts": pending.retry_attempts,
                        })
                    })
                };
            let mut queued_messages = self.queued_messages.clone();
            let mut hidden_queued_system_messages = self.hidden_queued_system_messages.clone();
            if let Some(pending) = inflight_continuation {
                if !pending.content.trim().is_empty() {
                    queued_messages.insert(0, pending.content.clone());
                }
                if let Some(reminder) = pending.system_reminder.clone() {
                    hidden_queued_system_messages.insert(0, reminder);
                }
            }
            let resume_input = resume_prompt.map(|pending| pending.content.as_str());
            let resume_images = resume_prompt.map(|pending| pending.images.as_slice());
            let rate_limit_reset_in_ms =
                rate_limit_reset_in_ms.or_else(|| resume_prompt.map(|_| 0));
            let pending_soft_interrupt_resend = self
                .pending_soft_interrupt_requests
                .iter()
                .map(|(_, content)| content.clone())
                .collect::<Vec<_>>();
            let data = serde_json::json!({
                "cursor": resume_input.map(|input| input.len()).unwrap_or(self.cursor_pos),
                "input": resume_input.unwrap_or(self.input.as_str()),
                "pending_images": resume_images.unwrap_or(self.pending_images.as_slice()).iter().map(|(media_type, data)| serde_json::json!({
                    "media_type": media_type,
                    "data": data,
                })).collect::<Vec<_>>(),
                "submit_on_restore": resume_prompt.is_some(),
                "queued_messages": queued_messages,
                "hidden_queued_system_messages": hidden_queued_system_messages,
                "interleave_message": self.interleave_message,
                "pending_soft_interrupts": self.pending_soft_interrupts,
                "pending_soft_interrupt_resend": pending_soft_interrupt_resend,
                "rate_limit_pending_message": rate_limit_pending_message,
                "rate_limit_reset_in_ms": rate_limit_reset_in_ms,
                "observe_mode_enabled": self.observe_mode_enabled,
                "observe_page_markdown": self.observe_page_markdown,
                "observe_page_updated_at_ms": self.observe_page_updated_at_ms,
                "split_view_enabled": self.split_view_enabled,
                "todos_view_enabled": self.todos_view_enabled,
                "auto_poke_enabled": self.auto_poke_incomplete_todos,
                "todo_confidence_spike_challenged": self.todo_confidence_spike_challenged,
            });
            let _ = std::fs::write(&path, data.to_string());
        }
    }
}

impl App {
    pub(crate) fn save_startup_message_for_session(session_id: &str, message: String) {
        if message.trim().is_empty() {
            return;
        }
        if let Ok(alphacode_dir) = crate::storage::alphacode_dir() {
            let path = alphacode_dir.join(format!("client-input-{}", session_id));
            let inferred_hints = infer_spawned_session_startup_hints(&message);
            let data = serde_json::json!({
                "cursor": 0,
                "input": "",
                "pending_images": [],
                "submit_on_restore": false,
                "queued_messages": [],
                "hidden_queued_system_messages": [message],
                "startup_status_notice": inferred_hints.as_ref().map(|(status, _)| status.clone()),
                "startup_display_message_title": inferred_hints.as_ref().map(|(_, (title, _))| title.clone()),
                "startup_display_message": inferred_hints.as_ref().map(|(_, (_, body))| body.clone()),
                "interleave_message": serde_json::Value::Null,
                "pending_soft_interrupts": [],
                "pending_soft_interrupt_resend": [],
                "rate_limit_pending_message": serde_json::Value::Null,
                "rate_limit_reset_in_ms": serde_json::Value::Null,
                "observe_mode_enabled": false,
                "observe_page_markdown": "",
                "observe_page_updated_at_ms": 0,
                "split_view_enabled": false,
                "todos_view_enabled": false,
            });
            let _ = std::fs::write(&path, data.to_string());
        }
    }
}

impl App {
    pub(crate) fn save_startup_submission_for_session(
        session_id: &str,
        input: String,
        pending_images: Vec<(String, String)>,
    ) {
        crate::client_input::save_startup_submission_for_session(session_id, input, pending_images);
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn restore_input_for_reload(
        session_id: &str,
    ) -> Option<RestoredReloadInput> {
        let alphacode_dir = crate::storage::alphacode_dir().ok()?;
        let path = alphacode_dir.join(format!("client-input-{}", session_id));
        if !path.exists() {
            return None;
        }
        let data = std::fs::read_to_string(&path).ok()?;
        let _ = std::fs::remove_file(&path);

        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&data) {
            let input = value
                .get("input")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let cursor = value.get("cursor").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let pending_images = value
                .get("pending_images")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| {
                            Some((
                                item.get("media_type")?.as_str()?.to_string(),
                                item.get("data")?.as_str()?.to_string(),
                            ))
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let submit_on_restore = value
                .get("submit_on_restore")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let queued_messages = value
                .get("queued_messages")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(|s| s.to_string()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let hidden_queued_system_messages = value
                .get("hidden_queued_system_messages")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(|s| s.to_string()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let startup_status_notice = value
                .get("startup_status_notice")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty());
            let startup_display_message = value
                .get("startup_display_message")
                .and_then(|v| v.as_str())
                .map(|body| {
                    let title = value
                        .get("startup_display_message_title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Launch")
                        .to_string();
                    (title, body.to_string())
                })
                .filter(|(_, body)| !body.is_empty());
            let interleave_message = value
                .get("interleave_message")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty());
            let pending_soft_interrupts = value
                .get("pending_soft_interrupts")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(|s| s.to_string()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let pending_soft_interrupt_resend =
                value.get("pending_soft_interrupt_resend").map(|v| {
                    v.as_array()
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| item.as_str().map(|s| s.to_string()))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default()
                });
            let rate_limit_pending_message = value
                .get("rate_limit_pending_message")
                .and_then(|pending| pending.as_object())
                .map(|pending| super::super::PendingRemoteMessage {
                    content: pending
                        .get("content")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    images: pending
                        .get("images")
                        .and_then(|v| v.as_array())
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| {
                                    let pair = item.as_array()?;
                                    let first = pair.first()?.as_str()?;
                                    let second = pair.get(1)?.as_str()?;
                                    Some((first.to_string(), second.to_string()))
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default(),
                    is_system: pending
                        .get("is_system")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    system_reminder: pending
                        .get("system_reminder")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    auto_retry: pending
                        .get("auto_retry")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    retry_attempts: pending
                        .get("retry_attempts")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0) as u8,
                    retry_at: None,
                });
            let rate_limit_reset = value
                .get("rate_limit_reset_in_ms")
                .and_then(|v| v.as_u64())
                .map(|delay_ms| Instant::now() + Duration::from_millis(delay_ms));
            let mut rate_limit_pending_message = rate_limit_pending_message;
            if let (Some(pending), Some(reset)) =
                (&mut rate_limit_pending_message, rate_limit_reset)
            {
                pending.retry_at = Some(reset);
            }
            let observe_mode_enabled = value
                .get("observe_mode_enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let observe_page_markdown = value
                .get("observe_page_markdown")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let observe_page_updated_at_ms = value
                .get("observe_page_updated_at_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let split_view_enabled = value
                .get("split_view_enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let todos_view_enabled = value
                .get("todos_view_enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let todo_confidence_spike_challenged = value
                .get("todo_confidence_spike_challenged")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let auto_poke_enabled = value.get("auto_poke_enabled").and_then(|v| v.as_bool());
            let cursor = cursor.min(input.len());
            return Some(RestoredReloadInput {
                input,
                cursor,
                pending_images,
                submit_on_restore,
                queued_messages,
                hidden_queued_system_messages,
                startup_status_notice,
                startup_display_message,
                interleave_message,
                pending_soft_interrupts,
                pending_soft_interrupt_resend,
                rate_limit_pending_message,
                rate_limit_reset,
                observe_mode_enabled,
                observe_page_markdown,
                observe_page_updated_at_ms,
                split_view_enabled,
                todos_view_enabled,
                auto_poke_enabled,
                todo_confidence_spike_challenged,
            });
        }

        let (cursor_str, input) = data.split_once('\n')?;
        let cursor = cursor_str.parse::<usize>().unwrap_or(0);
        let cursor = cursor.min(input.len());
        Some(RestoredReloadInput {
            input: input.to_string(),
            cursor,
            pending_images: Vec::new(),
            submit_on_restore: false,
            queued_messages: Vec::new(),
            hidden_queued_system_messages: Vec::new(),
            startup_status_notice: None,
            startup_display_message: None,
            interleave_message: None,
            pending_soft_interrupts: Vec::new(),
            pending_soft_interrupt_resend: None,
            rate_limit_pending_message: None,
            rate_limit_reset: None,
            observe_mode_enabled: false,
            observe_page_markdown: String::new(),
            observe_page_updated_at_ms: 0,
            split_view_enabled: false,
            todos_view_enabled: false,
            auto_poke_enabled: None,
            todo_confidence_spike_challenged: false,
        })
    }
}
