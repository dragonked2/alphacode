//! Stream event application for a remote session.
use super::*;

pub(super) fn apply(
    app: &mut App,
    event: ServerEvent,
    remote: &mut impl RemoteEventState,
    eager_stream_redraw: bool,
    _had_remote_resume_activity: bool,
) -> bool {
    match event {
        ServerEvent::TextDelta { text } => {
            if let Some(thought_line) = App::extract_thought_line(&text) {
                let ops = app.stream_buffer.flush();
                app.apply_stream_ops(ops);
                app.insert_thought_line(thought_line);
                return eager_stream_redraw;
            }
            let entered_streaming = matches!(
                app.status,
                ProcessingStatus::Sending
                    | ProcessingStatus::Connecting(_)
                    | ProcessingStatus::Thinking(_)
            ) || (app.is_processing
                && matches!(app.status, ProcessingStatus::Idle));
            if entered_streaming {
                app.status = ProcessingStatus::Streaming;
            }
            app.note_streaming_tps_bytes(text.len());
            let had_visible_text = !app.streaming.streaming_text.is_empty();
            let ops = app.stream_buffer.push_text_owned(text);
            app.apply_stream_ops(ops);
            app.last_stream_activity = Some(Instant::now());
            // Paint the first visible output promptly. The streaming redraw
            // timer coalesces later deltas, leaving time for input and daemon reads.
            (!had_visible_text && !app.streaming.streaming_text.is_empty())
                || (eager_stream_redraw && entered_streaming)
        }
        ServerEvent::TextReplace { text } => {
            let ops = app.stream_buffer.flush();
            app.apply_stream_ops(ops);
            app.replace_streaming_text(text);
            app.resume_streaming_tps();
            true
        }
        ServerEvent::ReasoningDelta { text } => {
            // Reasoning streams live (dim+italic) before the answer, paced through
            // the same segment-aware StreamBuffer as normal text so provider
            // bursts trickle in smoothly and ordering is preserved without
            // flushing the backlog.
            // Surface active reasoning in the status line. The server emits a
            // `ConnectionPhase::Streaming` when reasoning starts (to kick off the
            // client TPS timer), so the status arrives here as `Streaming`; flip it
            // to `Thinking` while reasoning deltas flow. The next `TextDelta` moves
            // it back to `Streaming`.
            if !matches!(app.status, ProcessingStatus::RunningTool(_)) {
                let thinking_start = *app.thinking_start.get_or_insert_with(Instant::now);
                if !matches!(app.status, ProcessingStatus::Thinking(_)) {
                    app.status = ProcessingStatus::Thinking(thinking_start);
                }
            }
            app.note_streaming_tps_bytes(text.len());
            // The server always streams reasoning; whether to *render* it is
            // this client's choice (mirroring the local-turn path, which gates
            // on the same config). Hidden reasoning still drives the status
            // line and stall-guard activity above.
            if crate::config::config().display.reasoning_enabled() {
                let ops = app.stream_buffer.push_reasoning_owned(text);
                app.apply_stream_ops(ops);
            }
            app.last_stream_activity = Some(Instant::now());
            // Reasoning used to force an immediate full frame per delta. A
            // reasoning model emits those at hundreds of tokens per second, so
            // the loop spent its whole budget redrawing and the *visible*
            // stream crawled at a fraction of the model's real rate (measured:
            // ~450 tok/s produced by the server, ~15 tok/s reaching the
            // screen). The periodic redraw tick (`handle_tick` →
            // `periodic_redraw_required`, which reports "processing"/"streaming"
            // for exactly this state) already repaints while a turn is live, so
            // let it own the cadence. Reasoning *transitions* — `ReasoningDone`,
            // the first answer token — still return an eager redraw, so nothing
            // that a user would notice as a stall depends on this branch.
            false
        }
        ServerEvent::ReasoningDone { .. } => {
            app.thinking_start = None;
            // Queue the region close behind any still-buffered reasoning so it
            // lands exactly after the final reasoning character reveals.
            let ops = app.stream_buffer.push_close_reasoning();
            app.apply_stream_ops(ops);
            eager_stream_redraw
        }
        ServerEvent::TokenUsage {
            input,
            output,
            cache_read_input,
            cache_creation_input,
        } => {
            let previous_input = app.streaming.streaming_input_tokens;
            let previous_output = app.streaming.streaming_output_tokens;
            let previous_cache_read = app.streaming.streaming_cache_read_tokens;
            let previous_cache_creation = app.streaming.streaming_cache_creation_tokens;
            let was_recorded = app.kv_cache.current_api_usage_recorded;
            app.accumulate_streaming_output_tokens(output, remote.call_output_tokens_seen());
            // Per-call replace semantics for input/cache counters: a stale
            // cache-read figure from a previous call must not leak into this
            // call's context accounting (issue #441).
            app.apply_stream_usage_input_report(
                Some(input),
                cache_read_input,
                cache_creation_input,
            );
            app.streaming.streaming_output_tokens = output;
            if app.record_completed_stream_cache_usage() {
                app.token_accounting.total_input_tokens = app
                    .token_accounting
                    .total_input_tokens
                    .saturating_add(input);
                app.token_accounting.total_output_tokens = app
                    .token_accounting
                    .total_output_tokens
                    .saturating_add(output);
                // The server only reports tokens, never a dollar cost, so the
                // remote client prices each completed call itself. This is the
                // first usage snapshot for this call, so bill the full counts.
                app.accrue_remote_call_cost(
                    input,
                    output,
                    app.streaming.streaming_cache_read_tokens.unwrap_or(0),
                    app.streaming.streaming_cache_creation_tokens.unwrap_or(0),
                );
                app.last_api_completed = Some(Instant::now());
                app.last_api_completed_provider = Some(<App as TuiState>::provider_name(app));
                app.last_api_completed_model = Some(<App as TuiState>::provider_model(app));
                // Effective prompt (input + read + creation), matching the
                // local push_turn_footer path: this feeds the cache
                // countdown/cold indicators as "what gets resent".
                let effective = crate::alphacode_tui::tui::info_widget::effective_prompt_tokens(
                    input,
                    app.streaming.streaming_cache_read_tokens.unwrap_or(0),
                    app.streaming.streaming_cache_creation_tokens.unwrap_or(0),
                );
                app.last_turn_input_tokens = (effective > 0).then_some(effective);
            } else if was_recorded && app.kv_cache.current_api_usage_recorded {
                app.token_accounting.total_input_tokens = app
                    .token_accounting
                    .total_input_tokens
                    .saturating_add(input.saturating_sub(previous_input));
                app.token_accounting.total_output_tokens = app
                    .token_accounting
                    .total_output_tokens
                    .saturating_add(output.saturating_sub(previous_output));
                // Bill only the new tokens since the previous snapshot for this
                // same call, so a call that reports usage multiple times while
                // streaming is billed exactly once overall.
                app.accrue_remote_call_cost(
                    input.saturating_sub(previous_input),
                    output.saturating_sub(previous_output),
                    app.streaming
                        .streaming_cache_read_tokens
                        .unwrap_or(0)
                        .saturating_sub(previous_cache_read.unwrap_or(0)),
                    app.streaming
                        .streaming_cache_creation_tokens
                        .unwrap_or(0)
                        .saturating_sub(previous_cache_creation.unwrap_or(0)),
                );

                let had_cache_telemetry =
                    previous_cache_read.is_some() || previous_cache_creation.is_some();
                let has_cache_telemetry = app.streaming.streaming_cache_read_tokens.is_some()
                    || app.streaming.streaming_cache_creation_tokens.is_some();
                if has_cache_telemetry {
                    let reported_delta = if had_cache_telemetry {
                        input.saturating_sub(previous_input)
                    } else {
                        input
                    };
                    app.token_accounting.total_cache_reported_input_tokens = app
                        .token_accounting
                        .total_cache_reported_input_tokens
                        .saturating_add(reported_delta);
                    app.token_accounting.total_cache_read_tokens =
                        app.token_accounting.total_cache_read_tokens.saturating_add(
                            app.streaming
                                .streaming_cache_read_tokens
                                .unwrap_or(0)
                                .saturating_sub(previous_cache_read.unwrap_or(0)),
                        );
                    app.token_accounting.total_cache_creation_tokens = app
                        .token_accounting
                        .total_cache_creation_tokens
                        .saturating_add(
                            app.streaming
                                .streaming_cache_creation_tokens
                                .unwrap_or(0)
                                .saturating_sub(previous_cache_creation.unwrap_or(0)),
                        );
                    app.token_accounting.last_cache_reported_input_tokens = Some(input);
                    app.token_accounting.last_cache_read_tokens =
                        Some(app.streaming.streaming_cache_read_tokens.unwrap_or(0));
                    app.token_accounting.last_cache_creation_tokens =
                        Some(app.streaming.streaming_cache_creation_tokens.unwrap_or(0));
                }

                let effective_prompt_tokens =
                    crate::alphacode_tui::tui::info_widget::effective_prompt_tokens(
                        input,
                        app.streaming.streaming_cache_read_tokens.unwrap_or(0),
                        app.streaming.streaming_cache_creation_tokens.unwrap_or(0),
                    );
                if let Some(baseline) = app.kv_cache.kv_cache_baseline.as_mut() {
                    // Store the effective prompt (input + read + creation): for
                    // split-accounting providers bare `input` is only the
                    // uncached remainder, while the whole effective prompt is
                    // what gets resent when the cache goes cold.
                    baseline.input_tokens = effective_prompt_tokens;
                    baseline.completed_at = Instant::now();
                }
                app.token_accounting.cache_next_optimal_input_tokens =
                    Some(effective_prompt_tokens);
                app.last_api_completed = Some(Instant::now());
                app.last_api_completed_provider = Some(<App as TuiState>::provider_name(app));
                app.last_api_completed_model = Some(<App as TuiState>::provider_model(app));
                app.last_turn_input_tokens =
                    (effective_prompt_tokens > 0).then_some(effective_prompt_tokens);
            }
            eager_stream_redraw && matches!(app.status, ProcessingStatus::Streaming)
        }
        ServerEvent::KvCacheRequest {
            system_static_hash,
            tools_hash,
            messages_hash,
            message_hashes,
            message_count,
            tool_count,
            system_static_chars,
            tools_json_chars,
            messages_json_chars,
            ephemeral_hash,
            ephemeral_chars,
            ephemeral_message_count,
        } => {
            remote.reset_call_output_tokens_seen();
            app.begin_streaming_tps_request();
            app.begin_remote_kv_cache_request(app_mod::KvCacheRequestSignature {
                system_static_hash,
                tools_hash,
                messages_hash,
                message_hashes,
                message_count,
                tool_count,
                system_static_chars,
                tools_json_chars,
                messages_json_chars,
                ephemeral_hash,
                ephemeral_chars,
                ephemeral_message_count,
            });
            false
        }
        ServerEvent::ConnectionType { connection } => {
            app.connection_type = Some(connection);
            app.update_terminal_title();
            false
        }
        ServerEvent::ConnectionPhase { phase } => {
            let cp = match phase.as_str() {
                "authenticating" => crate::message::ConnectionPhase::Authenticating,
                "connecting" => crate::message::ConnectionPhase::Connecting,
                "sending request" => crate::message::ConnectionPhase::SendingRequest,
                "waiting for response" => crate::message::ConnectionPhase::WaitingForResponse,
                "streaming" => crate::message::ConnectionPhase::Streaming,
                _ if phase.starts_with("retrying (") && phase.ends_with(')') => {
                    let inner = &phase[10..phase.len() - 1];
                    let (attempt, max) = inner
                        .split_once('/')
                        .and_then(|(a, m)| Some((a.parse::<u32>().ok()?, m.parse::<u32>().ok()?)))
                        .unwrap_or((1, 1));
                    crate::message::ConnectionPhase::Retrying { attempt, max }
                }
                _ => crate::message::ConnectionPhase::Connecting,
            };
            app.status = if matches!(cp, crate::message::ConnectionPhase::Streaming) {
                app.resume_streaming_tps();
                app.connection_phase_started = None;
                ProcessingStatus::Streaming
            } else {
                // Start the "suspiciously long" timer when we first enter the
                // connecting group so later round-trips in a turn don't inherit
                // the whole-turn elapsed and immediately render yellow.
                if !matches!(app.status, ProcessingStatus::Connecting(_)) {
                    app.connection_phase_started = Some(Instant::now());
                }
                ProcessingStatus::Connecting(cp)
            };
            eager_stream_redraw
        }
        ServerEvent::StatusDetail { detail } => {
            app.status_detail = Some(detail);
            eager_stream_redraw
        }
        ServerEvent::MessageEnd { .. } => {
            app.pause_streaming_tps(true);
            app.stream_message_ended = true;
            // The model's response is complete. Any paced backlog left behind
            // (a fast provider delivers most of the answer in one final burst)
            // now drains with a bounded tail instead of dribbling at the
            // live-stream ceiling for seconds after the turn is done, which
            // also defers `Done` — and with it the composer — for that whole
            // time.
            app.stream_buffer.note_stream_ended();
            true
        }
        ServerEvent::RetryRollback { attempt, max } => {
            // A transient transport fault interrupted the provider mid-response
            // and the server is retrying the request from the top. The retry is
            // a fresh sample, not a deterministic replay, so all partial output
            // from the aborted attempt must be discarded: the live streaming
            // buffer, in-progress tool calls, and any assistant text already
            // committed to the transcript by a mid-stream ToolStart boundary.
            crate::logging::warn(&format!(
                "Retry rollback (attempt {}/{}): discarding partial streamed output",
                attempt, max
            ));
            app.rollback_streaming_attempt();
            remote.clear_pending();
            app.connection_phase_started = Some(Instant::now());
            app.status = ProcessingStatus::Connecting(crate::message::ConnectionPhase::Retrying {
                attempt,
                max,
            });
            true
        }
        ServerEvent::UpstreamProvider { provider } => {
            app.upstream_provider = Some(provider);
            false
        }
        _ => false,
    }
}
