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
        // Desktop control is an extended tool, so a request to operate a
        // native application must disclose its schema on this turn. Naming
        // the capability in the prompt alone leaves the model unable to form
        // the semantic observe → locate → act workflow.
        self.include_task_desktop(tools, task).await;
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

    /// Surface native desktop control when the user's task actually involves
    /// operating the computer. Keep it out of unrelated turns because its
    /// schema is comparatively large and asks for powerful interaction APIs.
    pub(super) async fn include_task_desktop(
        &self,
        tools: &mut std::sync::Arc<Vec<crate::message::ToolDefinition>>,
        task: &str,
    ) {
        if (self.provider.handles_tools_internally() && self.provider.name() != "claude")
            || tools.iter().any(|tool| tool.name == "desktop")
            || self.disabled_tools.contains("desktop")
            || self.validate_tool_allowed("desktop").is_err()
        {
            return;
        }

        let normalized = task.to_ascii_lowercase();
        let desktop_follow_up = [
            "with it",
            "use it",
            "try it",
            "test it",
            "do it",
            "that tool",
            "the same tool",
        ]
        .iter()
        .any(|phrase| normalized.contains(phrase))
            && recent_messages_mention_desktop(&self.session.messages);
        if !task_requests_desktop(task) && !desktop_follow_up {
            return;
        }

        let desktop = self
            .registry
            .definitions_filtered(self.allowed_tools.as_ref(), |name| name == "desktop")
            .await;
        if let Some(desktop) = desktop.into_iter().next() {
            let selected = std::sync::Arc::make_mut(tools);
            if self.uses_compact_context() && selected.len() >= 16 {
                selected.pop();
            }
            selected.push(if self.uses_compact_context() {
                super::turn_execution::compact_tool_definition(&desktop)
            } else {
                desktop
            });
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
        // Same explicit-signal bar as the hunt brief/scaffold: task
        // intent only, never an installed scope policy alone.
        if self.provider.handles_tools_internally()
            || !super::prompting::explicit_engagement_signal(task)
        {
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

/// Match computer tasks and generic app launch requests without relying on a
/// fixed list of application brands.
fn task_requests_desktop(task: &str) -> bool {
    let normalized = task.to_ascii_lowercase();
    let words: std::collections::HashSet<&str> = normalized
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let tokens: Vec<&str> = normalized
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let desktop_words = [
        "desktop",
        "computer",
        "gui",
        "screen",
        "mouse",
        "keyboard",
        "click",
        "window",
        "dialog",
        "screenshot",
        "cursor",
    ];
    let desktop_phrases = [
        "file picker",
        "native app",
        "native application",
        "use an app",
        "use the app",
        "open the app",
        "interact with the app",
        "operate the app",
        "control the app",
        "fill out the form",
        "fill in the form",
        "type into the form",
        "enter this into",
        "open settings",
        "launch settings",
        "open my calendar",
        "in the desktop app",
        "on my computer",
        "on my screen",
        "in the app",
        "in this app",
        "in the window",
        "in this window",
        "in another app",
        "open a file in",
        "save the file in",
        "save as in",
        "rename the file in",
        "move the file in",
        "create a folder in",
        "take a screenshot",
        "click on",
        "click the",
        "type in",
        "type into",
        "enter in",
        "enter into",
        "press the",
        "switch to the",
        "switch apps",
        "close the window",
        "maximize the",
        "minimize the",
        "resize the window",
        "drag the",
        "scroll the window",
        "open my browser",
        "switch to my browser",
        "use my browser",
        "launch spotify",
        "open spotify",
        "launch slack",
        "open slack",
    ];
    if desktop_words.iter().any(|word| words.contains(word))
        || desktop_phrases
            .iter()
            .any(|phrase| normalized.contains(phrase))
    {
        return true;
    }

    let app_noun_targeted = tokens.iter().enumerate().any(|(index, token)| {
        ["app", "application", "program", "software"].contains(token)
            && index > 0
            && ![
                "a", "an", "the", "my", "your", "this", "that", "another", "any",
            ]
            .contains(&tokens[index - 1])
    });
    let non_app_target = [
        "file",
        "folder",
        "link",
        "url",
        "website",
        "page",
        "document",
        "project",
        "tab",
        "email",
        "message",
        "connection",
        "socket",
        "port",
        "server",
        "code",
        "script",
        "test",
        "build",
        "command",
        "task",
        "job",
        "query",
        "search",
    ]
    .iter()
    .any(|noun| words.contains(noun));
    let launch_named_target = tokens.iter().enumerate().any(|(index, token)| {
        ["open", "launch", "start", "run"].contains(token)
            && tokens[index + 1..]
                .iter()
                .find(|target| {
                    !["my", "your", "new", "installed", "favorite", "default"].contains(target)
                })
                .is_some_and(|target| {
                    ![
                        "a", "an", "the", "my", "your", "this", "that", "another", "any", "file",
                        "folder", "link", "url", "website", "page", "document", "project", "tab",
                        "email", "message", "server", "code", "script", "test", "build", "command",
                        "task", "job", "query", "search",
                    ]
                    .contains(target)
                })
    });
    let switch_named_app = tokens.windows(3).any(|sequence| {
        if sequence[0] != "switch" || sequence[1] != "to" {
            return false;
        }
        ![
            "a",
            "an",
            "the",
            "my",
            "your",
            "this",
            "that",
            "another",
            "any",
            "other",
            "current",
            "next",
            "previous",
            "branch",
            "workspace",
            "model",
            "account",
            "provider",
            "mode",
            "theme",
            "language",
            "network",
            "directory",
            "folder",
            "file",
            "tab",
            "page",
            "server",
            "project",
            "repository",
            "repo",
            "task",
            "job",
            "test",
            "build",
            "script",
        ]
        .contains(&sequence[2])
    });
    let stop_named_target = tokens.iter().enumerate().any(|(index, token)| {
        if !["stop", "quit", "close", "terminate"].contains(token) {
            return false;
        }
        let Some(next) = tokens.get(index + 1).copied() else {
            return false;
        };
        let target = if ["a", "an", "the", "my", "your", "this", "that"].contains(&next) {
            tokens.get(index + 2).copied().unwrap_or(next)
        } else {
            next
        };
        ![
            "server",
            "job",
            "task",
            "test",
            "build",
            "script",
            "command",
            "file",
            "folder",
            "document",
            "page",
            "website",
            "email",
            "message",
            "chat",
            "conversation",
            "issue",
            "ticket",
            "branch",
            "commit",
            "project",
            "repo",
            "repository",
            "pull",
            "pr",
            "tab",
        ]
        .contains(&target)
    });
    // A brand-name target such as “play music in Spotify” does not contain
    // generic words like desktop/app. A verb plus app-context preposition is
    // enough even when the user lowercases the brand; reject common repository
    // targets so a code search does not get routed to the desktop.
    let app_interaction = [
        "play", "pause", "search", "click", "type", "change", "set", "create", "edit", "save",
        "send", "post", "upload", "download", "select", "rename", "close", "quit", "open",
        "launch", "start", "switch", "find", "fill", "enter", "use", "control", "interact",
    ]
    .iter()
    .any(|verb| words.contains(verb));
    let original_tokens: Vec<&str> = task
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let named_app_context = app_interaction
        && original_tokens.windows(2).any(|pair| {
            ["in", "inside", "on", "using", "through", "via"]
                .iter()
                .any(|preposition| pair[0].eq_ignore_ascii_case(preposition))
                && ![
                    "a",
                    "an",
                    "the",
                    "my",
                    "your",
                    "this",
                    "that",
                    "another",
                    "any",
                    "repo",
                    "repository",
                    "code",
                    "project",
                    "folder",
                    "file",
                    "files",
                    "document",
                    "documents",
                    "docs",
                    "documentation",
                    "terminal",
                    "shell",
                    "command",
                    "script",
                    "source",
                    "server",
                    "website",
                    "url",
                    "page",
                ]
                .iter()
                .any(|generic| pair[1].eq_ignore_ascii_case(generic))
        });
    let app_noun_index = original_tokens.iter().position(|token| {
        ["app", "application", "program", "software"]
            .iter()
            .any(|noun| token.eq_ignore_ascii_case(noun))
    });
    let named_app_interaction = app_interaction
        && app_noun_index.is_some_and(|index| {
            index > 0
                && ![
                    "a", "an", "the", "my", "your", "this", "that", "another", "any",
                ]
                .iter()
                .any(|generic| original_tokens[index - 1].eq_ignore_ascii_case(generic))
        });
    launch_named_target
        && (app_noun_targeted
            || (!non_app_target && !words.contains("up") && !words.contains("out")))
        || switch_named_app
        || stop_named_target
        || named_app_context
        || named_app_interaction
}

/// Preserve a recent explicit desktop-tool reference when the user follows up
/// with an anaphoric request such as "show me what you can do with it". Tool
/// admission otherwise sees only the latest task text and omits the schema the
/// user just asked to use.
fn recent_messages_mention_desktop(
    messages: &[crate::alphacode_session_types::StoredMessage],
) -> bool {
    use crate::alphacode_app_core::message::{ContentBlock, Role};

    messages
        .iter()
        .rev()
        .take(8)
        .filter(|message| {
            message.display_role.is_none() && matches!(&message.role, Role::User | Role::Assistant)
        })
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            ContentBlock::Text { text, .. } => Some(
                text.chars()
                    .take(4_096)
                    .collect::<String>()
                    .to_ascii_lowercase(),
            ),
            _ => None,
        })
        .any(|text| {
            text.contains("desktop tool")
                || text.contains("computer tool")
                || text.contains("use desktop")
                || text.contains("use the desktop")
                || text.contains("control the computer")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Message, StreamEvent, ToolDefinition};
    use crate::provider::{EventStream, Provider};
    use std::sync::{Arc, Mutex};

    #[test]
    fn desktop_admission_detects_arbitrary_app_launches_without_file_opens() {
        assert!(task_requests_desktop("Open Spotify"));
        assert!(task_requests_desktop("Please launch my new music player"));
        assert!(task_requests_desktop("I need you to open Spotify for me"));
        assert!(task_requests_desktop(
            "Could you please start the notes app?"
        ));
        assert!(task_requests_desktop("Start the notes application"));
        assert!(task_requests_desktop("Quit Spotify"));
        assert!(task_requests_desktop("Please close my music player"));
        assert!(!task_requests_desktop("Open the project file"));
        assert!(!task_requests_desktop(
            "Open https://example.com in a browser tab"
        ));
        assert!(!task_requests_desktop("Start the server"));
        assert!(!task_requests_desktop("Stop the test server"));
    }

    #[test]
    fn delegation_request_admits_enumerated_multi_item_work() {
        // A batch of independent defects is the ordinary phrasing; requiring
        // the literal word "parallel" left the swarm schema hidden and the
        // session ran four independent file-level fixes one after another.
        assert!(super::super::prompting::delegation_request(
            "fix these 5 bugs: path not found, streaming flicker, route label, desktop expand"
        ));
        assert!(super::super::prompting::delegation_request(
            "1. fix the artifact open path
2. fix the streaming flicker
3. hide internal route ids"
        ));
        assert!(super::super::prompting::delegation_request(
            "improve the desktop tool; fix the files tab; fix the chat flicker"
        ));
        // Breadth phrasing (this user's actual style) surfaces the schema.
        assert!(super::super::prompting::delegation_request(
            "read all sessions and fix these issues"
        ));
        assert!(super::super::prompting::delegation_request(
            "do a full audit and fix everything e2e, leave no stone unturned"
        ));
        // Ordinary single-purpose turns must not pay for the schema.
        assert!(!super::super::prompting::delegation_request(
            "Fix the typo in this function"
        ));
        assert!(!super::super::prompting::delegation_request(
            "Refactor the parser in src/parse.rs"
        ));
    }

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

    /// A trivial greeting advertises zero tools and skips the capability
    /// brief in both turn paths, without locking an empty tool set: the
    /// follow-up real request gets its tools and brief back.
    #[tokio::test]
    async fn greeting_turn_advertises_no_tools_and_skips_capability_brief() {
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
            // Keep one deferred capability in the live registry so the
            // follow-up request must rebuild the capability brief, not just
            // advertise the sole tool whose schema was already visible.
            registry
                .register(
                    "httpflow".into(),
                    Arc::new(crate::tool::tool_help::ToolHelpTool::for_registry(
                        &registry,
                    )),
                )
                .await;
            let mut agent = Agent::new(provider.clone(), registry);
            if streaming {
                let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
                agent
                    .run_once_streaming_mpsc("hello", Vec::new(), None, tx)
                    .await
                    .unwrap();
            } else {
                agent.run_once_capture("hello").await.unwrap();
            }
            {
                let requests = provider.requests.lock().unwrap();
                let request = requests.last().expect("provider request");
                assert!(
                    request.tools.is_empty(),
                    "greeting must advertise zero tools: {:?}",
                    request.tools
                );
                assert!(
                    !request.dynamic.contains("# Live session capabilities"),
                    "greeting must skip the capability brief: {}",
                    request.dynamic
                );
            }
            assert!(
                agent.locked_tools.is_none(),
                "greeting must not lock an empty tool set"
            );
            if streaming {
                let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
                agent
                    .run_once_streaming_mpsc(
                        "Inspect this session's available tool inventory",
                        Vec::new(),
                        None,
                        tx,
                    )
                    .await
                    .unwrap();
            } else {
                agent
                    .run_once_capture("Inspect this session's available tool inventory")
                    .await
                    .unwrap();
            }
            let requests = provider.requests.lock().unwrap();
            let request = requests.last().expect("provider request");
            assert!(
                request.tools.iter().any(|name| name == "tool_help"),
                "follow-up real request must restore tools: {:?}",
                request.tools
            );
            assert!(
                request.dynamic.contains("# Live session capabilities"),
                "follow-up real request must restore the capability brief"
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
