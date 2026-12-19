use super::Agent;

impl Agent {
    /// Surface the browser schema for this turn without changing the session's
    /// locked tool list or probing the user's browser during request assembly.
    pub(super) async fn include_task_browser(
        &self,
        tools: &mut std::sync::Arc<Vec<crate::message::ToolDefinition>>,
        task: &str,
    ) {
        // Security engagements surface the hunt set on the same request;
        // see include_security_tools. Runs first so the browser early
        // returns below cannot skip it.
        self.include_security_tools(tools, task).await;
        // A task with genuinely independent workstreams surfaces the `swarm`
        // schema on the same request; see include_delegation_tools.
        self.include_delegation_tools(tools, task).await;
        if self.provider.handles_tools_internally()
            || tools.iter().any(|tool| tool.name == "browser")
            || self.validate_tool_allowed("browser").is_err()
            || !task.split(|ch: char| !ch.is_alphanumeric()).any(|word| {
                ["browser", "firefox", "tabs"]
                    .iter()
                    .any(|name| word.eq_ignore_ascii_case(name))
            })
        {
            return;
        }
        let browser = self
            .registry
            .definitions_filtered(self.allowed_tools.as_ref(), |name| name == "browser")
            .await;
        if !browser.is_empty() {
            std::sync::Arc::make_mut(tools).extend(browser);
        }
    }


    /// Surface the `swarm` schema when the task has independent workstreams.
    ///
    /// `swarm` is disclosure tier `Extended`, so its schema is not advertised
    /// by default, and the capability brief can only *name* it. Naming is not
    /// enough: sessions that were plainly parallelizable still ran serially
    /// because the model never saw the tool's parameter shape and could not
    /// form a `spawn` call. This mirrors `include_security_tools` — add the
    /// missing definition for this turn without touching the session's locked
    /// tool list or the disclosed schema budget for ordinary tasks, and
    /// respect the allowlist.
    pub(super) async fn include_delegation_tools(
        &self,
        tools: &mut std::sync::Arc<Vec<crate::message::ToolDefinition>>,
        task: &str,
    ) {
        if self.provider.handles_tools_internally()
            || tools.iter().any(|tool| tool.name == "swarm")
            || self.validate_tool_allowed("swarm").is_err()
            || !super::prompting::delegation_request(task)
        {
            return;
        }
        let swarm = self
            .registry
            .definitions_filtered(self.allowed_tools.as_ref(), |name| name == "swarm")
            .await;
        if !swarm.is_empty() {
            std::sync::Arc::make_mut(tools).extend(swarm);
        }
    }

    /// Surface the hunt tool schemas for this request when the task
    /// declares a security engagement.
    ///
    /// Promotion recorded during prompt assembly (`routed_skill_context`)
    /// only reaches the *next* request build, and a locked tool list can
    /// defer it further — the measured result was a hunt whose prompt
    /// prescribed `investigation`/`httpflow` flows while their schemas
    /// were absent. This mirrors `include_task_browser`: add the missing
    /// definitions for this turn without touching the session's locked
    /// list, respecting the allowlist per tool.
    pub(super) async fn include_security_tools(
        &self,
        tools: &mut std::sync::Arc<Vec<crate::message::ToolDefinition>>,
        task: &str,
    ) {
        if self.provider.handles_tools_internally() || !super::prompting::security_request(task) {
            return;
        }
        let missing: Vec<&str> = crate::tool::disclosure::HUNT_TOOLS
            .iter()
            .copied()
            .filter(|name| !tools.iter().any(|tool| tool.name == *name))
            .filter(|name| self.validate_tool_allowed(name).is_ok())
            .collect();
        if missing.is_empty() {
            return;
        }
        let definitions = self
            .registry
            .definitions_filtered(self.allowed_tools.as_ref(), |name| missing.contains(&name))
            .await;
        if !definitions.is_empty() {
            std::sync::Arc::make_mut(tools).extend(definitions);
        }
    }

    /// Read names only; capability awareness must not construct every schema.
    pub(super) async fn session_capability_names(&self) -> Vec<String> {
        crate::tool::capabilities::eligible_names(
            self.registry.tool_names().await,
            self.allowed_tools.as_ref(),
            &self.disabled_tools,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Message, StreamEvent, ToolDefinition};
    use crate::provider::{EventStream, Provider};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Request {
        dynamic: String,
        tools: Vec<String>,
    }

    #[derive(Default, Clone)]
    struct RecordingProvider {
        requests: Arc<Mutex<Vec<Request>>>,
        tool_once: Arc<std::sync::atomic::AtomicBool>,
    }

    #[async_trait::async_trait]
    impl Provider for RecordingProvider {
        async fn complete(
            &self,
            _messages: &[Message],
            _tools: &[ToolDefinition],
            _system: &str,
            _resume: Option<&str>,
        ) -> anyhow::Result<EventStream> {
            if self
                .tool_once
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                return Ok(Box::pin(tokio_stream::iter([
                    Ok(StreamEvent::ToolUseStart {
                        id: "denied-write".into(),
                        name: "write".into(),
                    }),
                    Ok(StreamEvent::ToolInputDelta(
                        r#"{"file_path":"must-not-exist","content":"denied"}"#.into(),
                    )),
                    Ok(StreamEvent::ToolUseEnd),
                    Ok(StreamEvent::MessageEnd { stop_reason: None }),
                ])));
            }
            Ok(Box::pin(tokio_stream::iter([
                Ok(StreamEvent::TextDelta("Inventory checked.".into())),
                Ok(StreamEvent::MessageEnd { stop_reason: None }),
            ])))
        }
        async fn complete_split(
            &self,
            messages: &[Message],
            tools: &[ToolDefinition],
            system_static: &str,
            system_dynamic: &str,
            resume: Option<&str>,
        ) -> anyhow::Result<EventStream> {
            self.requests.lock().unwrap().push(Request {
                dynamic: system_dynamic.to_string(),
                tools: tools.iter().map(|tool| tool.name.clone()).collect(),
            });
            self.complete(messages, tools, system_static, resume).await
        }
        fn name(&self) -> &str {
            "test"
        }
        fn fork(&self) -> Arc<dyn Provider> {
            Arc::new(self.clone())
        }
    }

    #[tokio::test]
    async fn denied_tool_records_policy_result_in_both_turn_paths() {
        let _guard = crate::storage::lock_test_env();
        for streaming in [false, true] {
            let provider = Arc::new(RecordingProvider::default());
            provider
                .tool_once
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let mut agent = Agent::new(provider, crate::tool::Registry::empty());
            agent.allowed_tools = Some(["read".into()].into_iter().collect());
            if streaming {
                let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
                agent
                    .run_once_streaming_mpsc("Try writing", Vec::new(), None, tx)
                    .await
                    .unwrap();
            } else {
                agent.run_once_capture("Try writing").await.unwrap();
            }
            assert!(agent.session.messages.iter().flat_map(|m| &m.content).any(|block| matches!(block,
                crate::message::ContentBlock::ToolResult { tool_use_id, content, is_error: Some(true) }
                if tool_use_id == "denied-write" && content.contains("session tool allowlist") && !content.contains("session interrupted")
            )));
        }
    }

    /// A parallelizable task must see the `swarm` schema on the same request.
    /// `swarm` is `Extended` tier and never advertised by default; before this
    /// path existed the model only saw the name in the capability brief, never
    /// the parameter shape, so it worked serially instead of delegating.
    #[tokio::test]
    async fn parallel_task_surfaces_the_swarm_schema_on_the_same_request() {
        let _guard = crate::storage::lock_test_env();
        let provider = Arc::new(RecordingProvider::default());
        let registry = crate::tool::Registry::empty();
        for name in ["tool_help", "swarm"] {
            registry
                .register(
                    name.into(),
                    Arc::new(crate::tool::tool_help::ToolHelpTool::for_registry(
                        &registry,
                    )),
                )
                .await;
        }
        let mut agent = Agent::new(provider.clone(), registry);
        // An ordinary task must not pay for the swarm schema.
        agent
            .run_once_capture("Fix the typo in this function")
            .await
            .unwrap();
        {
            let requests = provider.requests.lock().unwrap();
            let request = requests.last().expect("provider request");
            assert!(
                !request.tools.iter().any(|name| name == "swarm"),
                "ordinary turns must not pay for the swarm schema: {:?}",
                request.tools
            );
        }
        // A task naming parallel workstreams must advertise it immediately.
        agent
            .run_once_capture("Review these three modules in parallel and report findings")
            .await
            .unwrap();
        let requests = provider.requests.lock().unwrap();
        let request = requests.last().expect("provider request");
        assert!(
            request.tools.iter().any(|tool| tool == "swarm"),
            "swarm schema must be advertised on the parallel request: {:?}",
            request.tools
        );
    }

    #[tokio::test]
    async fn security_task_surfaces_hunt_tool_schemas_on_the_same_request() {
        let _guard = crate::storage::lock_test_env();
        let provider = Arc::new(RecordingProvider::default());
        let registry = crate::tool::Registry::empty();
        for name in ["tool_help", "httpflow", "investigation", "jwt"] {
            registry
                .register(
                    name.into(),
                    Arc::new(crate::tool::tool_help::ToolHelpTool::for_registry(
                        &registry,
                    )),
                )
                .await;
        }
        let mut agent = Agent::new(provider.clone(), registry);
        agent
            .run_once_capture("Inspect this session's available tool inventory")
            .await
            .unwrap();
        {
            let requests = provider.requests.lock().unwrap();
            let request = requests.last().expect("provider request");
            assert!(
                !request.tools.iter().any(|name| name == "httpflow"),
                "ordinary turns must not pay for hunt schemas: {:?}",
                request.tools
            );
        }
        agent
            .run_once_capture(
                "Run an authorized security assessment of https://lab.example — bug bounty hunt",
            )
            .await
            .unwrap();
        let requests = provider.requests.lock().unwrap();
        let request = requests.last().expect("provider request");
        for name in ["httpflow", "investigation", "jwt"] {
            assert!(
                request.tools.iter().any(|tool| tool == name),
                "{name} schema must be advertised on the security request: {:?}",
                request.tools
            );
        }
    }

    #[tokio::test]
    async fn cli_and_tui_requests_receive_current_inventory_without_loading_hidden_schemas() {
        let _guard = crate::storage::lock_test_env();
        for streaming in [false, true] {
            let provider = Arc::new(RecordingProvider::default());
            let registry = crate::tool::Registry::empty();
            registry
                .register(
                    "tool_help".into(),
                    Arc::new(crate::tool::tool_help::ToolHelpTool::for_registry(
                        &registry,
                    )),
                )
                .await;
            registry
                .register(
                    "browser".into(),
                    Arc::new(crate::tool::tool_help::ToolHelpTool::new()),
                )
                .await;
            registry
                .register(
                    "scrapling".into(),
                    Arc::new(crate::tool::tool_help::ToolHelpTool::new()),
                )
                .await;
            let mut agent = Agent::new(provider.clone(), registry.clone());
            for step in 0..6 {
                if step == 1 {
                    registry
                        .register(
                            "ghidra".into(),
                            Arc::new(crate::tool::tool_help::ToolHelpTool::new()),
                        )
                        .await;
                } else if step == 2 {
                    registry.unregister("ghidra").await;
                }
                if step == 5 {
                    agent.disabled_tools.insert("browser".into());
                }
                let task = if matches!(step, 3 | 5) {
                    "Can you see my browser tabs?"
                } else {
                    "Inspect this session's available tool inventory"
                };
                if streaming {
                    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
                    agent
                        .run_once_streaming_mpsc(task, Vec::new(), None, tx)
                        .await
                        .unwrap();
                } else {
                    agent.run_once_capture(task).await.unwrap();
                }
                let requests = provider.requests.lock().unwrap();
                let request = requests.last().expect("provider request");
                assert!(request.dynamic.contains("# Live session capabilities"));
                let inventory = request
                    .dynamic
                    .rsplit("# Live session capabilities")
                    .next()
                    .unwrap();
                assert_eq!(inventory.contains("ghidra"), step == 1);
                assert_eq!(
                    inventory.contains("browser: interactive pages"),
                    !matches!(step, 3 | 5)
                );
                assert_eq!(
                    request.tools.iter().any(|name| name == "browser"),
                    step == 3
                );
                assert!(inventory.contains("scrapling: page extraction"));
                assert!(!request.tools.iter().any(|name| name == "ghidra"));
                assert!(request.tools.iter().any(|name| name == "tool_help"));
            }
        }
    }
}
