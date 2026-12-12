//! 运行中的工具和子代理。工具按条目编号更新，子代理则跨多次调用沿用同一线程编号。

use winc_config::Json;

use crate::chat::{Event, Handled, OUTPUT_LIMIT, ToolAction, ToolOutcome, clip_output};

fn field<'a>(value: &'a Json, key: &str) -> &'a str {
    value.get(key).and_then(Json::as_str).unwrap_or_default()
}

pub(super) fn command_delta(params: &Json, out: &mut Handled) {
    let id = field(params, "itemId");
    let delta = field(params, "delta");
    if !id.is_empty() && !delta.is_empty() {
        out.events.push(Event::CommandDelta {
            id: id.to_owned(),
            delta: clip_output(delta),
        });
    }
}

pub(super) fn tool(item: &Json, id: String, done: bool, out: &mut Handled) {
    if id.is_empty() && !done {
        return;
    }
    let text = |key| field(item, key);
    let action = match text("type") {
        "commandExecution" => ToolAction::Command(text("command").to_owned()),
        "mcpToolCall" => ToolAction::Mcp {
            server: text("server").to_owned(),
            tool: text("tool").to_owned(),
        },
        "imageView" => ToolAction::ImageView(text("path").to_owned()),
        "imageGeneration" => ToolAction::ImageGeneration(text("savedPath").to_owned()),
        "hookPrompt" => ToolAction::HookPrompt,
        "dynamicToolCall" => ToolAction::Dynamic(text("tool").to_owned()),
        "sleep" => ToolAction::Sleep(
            item.get("durationMs")
                .and_then(Json::as_number)
                .unwrap_or_default() as u64,
        ),
        "webSearch" => {
            let action = item.get("action").unwrap_or(&Json::Null);
            let query = [text("query"), field(action, "query"), field(action, "url")]
                .into_iter()
                .find(|s| !s.trim().is_empty())
                .map_or_else(
                    || {
                        action
                            .get("queries")
                            .and_then(Json::as_array)
                            .unwrap_or(&[])
                            .iter()
                            .filter_map(Json::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    },
                    str::to_owned,
                );
            ToolAction::WebSearch(query)
        }
        _ => return,
    };
    let outcome = done.then(|| {
        let status = match text("status") {
            _ if item.get("success") == Some(&Json::Bool(false))
                || item.get("failure").is_some_and(|f| *f != Json::Null) =>
            {
                "failed"
            }
            "" if item.get("error").is_some_and(|e| *e != Json::Null) => "failed",
            "" => "completed",
            status => status,
        };
        let output = match &action {
            ToolAction::Command(_) => clip_output(text("aggregatedOutput")),
            ToolAction::Mcp { .. } => mcp_output(item),
            _ => String::new(),
        };
        ToolOutcome {
            exit: item
                .get("exitCode")
                .and_then(Json::as_number)
                .map(|n| n as i64),
            status: status.to_owned(),
            output,
        }
    });
    out.events.push(Event::ToolActivity {
        id,
        action,
        outcome,
    });
}

/// 只取供阅读的文本，不把二进制内容、工具参数或元数据写进对话。
fn mcp_output(item: &Json) -> String {
    if let Some(error) = item
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Json::as_str)
    {
        return clip_output(error);
    }
    let content = item
        .get("result")
        .and_then(|r| r.get("content"))
        .and_then(Json::as_array)
        .unwrap_or(&[]);
    let output: String = content
        .iter()
        .map(|part| field(part, "text"))
        .filter(|text| !text.is_empty())
        .enumerate()
        .flat_map(|(i, text)| (i > 0).then_some('\n').into_iter().chain(text.chars()))
        .take(OUTPUT_LIMIT + 1)
        .collect();
    clip_output(&output)
}

/// 完成的是协作调用（如 spawn 或 wait），并不代表子代理的任务已经完成。
pub(super) fn collab(item: &Json, done: bool, out: &mut Handled) {
    let tool = field(item, "tool");
    let states = item.get("agentsStates").and_then(Json::as_object);
    let receivers = item
        .get("receiverThreadIds")
        .and_then(Json::as_array)
        .unwrap_or(&[]);
    let title = if tool == "spawnAgent" {
        field(item, "prompt")
    } else {
        ""
    };
    let mut report = |id: &str, done| {
        if !id.is_empty() {
            out.events.push(Event::SubAgent {
                id: id.to_owned(),
                title: title.chars().take(160).collect(),
                done,
            });
        }
    };
    for (id, state) in states.into_iter().flatten() {
        let done = match field(state, "status") {
            "pendingInit" | "running" => None,
            "completed" => Some(true),
            "interrupted" | "errored" | "shutdown" | "notFound" => Some(false),
            _ => continue,
        };
        report(id, done);
    }
    for id in receivers.iter().filter_map(Json::as_str) {
        if states.is_some_and(|s| s.contains_key(id)) {
            continue;
        }
        match tool {
            "spawnAgent" | "resumeAgent" | "followupTask" => {
                let failed = done && matches!(field(item, "status"), "failed" | "interrupted");
                report(id, failed.then_some(false));
            }
            "interruptAgent" | "closeAgent" if done && field(item, "status") == "completed" => {
                report(id, Some(false));
            }
            _ => {}
        }
    }
}

pub(super) fn sub_agent(item: &Json, out: &mut Handled) {
    let id = field(item, "agentThreadId");
    if id.is_empty() {
        return;
    }
    let (title, done) = match field(item, "kind") {
        "started" => (field(item, "agentPath"), None),
        "completed" => ("", Some(true)),
        "interrupted" => ("", Some(false)),
        _ => return,
    };
    out.events.push(Event::SubAgent {
        id: id.to_owned(),
        title: title.to_owned(),
        done,
    });
}

#[cfg(test)]
mod tests {
    use crate::chat::{Event, ToolAction, ToolOutcome};
    use crate::codex::Session;

    #[test]
    fn command_output_is_forwarded_while_running() {
        let mut session = Session::default();
        let out = session.handle(
            r#"{"method":"item/commandExecution/outputDelta","params":{"threadId":"t","turnId":"u","itemId":"b","delta":"行\n"}}"#,
        );
        assert_eq!(
            out.events,
            [Event::CommandDelta {
                id: "b".into(),
                delta: "行\n".into()
            }]
        );
        for line in [
            r#"{"method":"item/commandExecution/outputDelta","params":{"itemId":"b","delta":""}}"#,
            r#"{"method":"item/commandExecution/outputDelta","params":{"delta":"unknown"}}"#,
        ] {
            assert!(session.handle(line).events.is_empty());
        }
    }

    #[test]
    fn spawning_and_waiting_report_each_agent_by_thread_not_call() {
        let mut session = Session::default();
        let spawned = session.handle(
            r#"{"method":"item/completed","params":{"item":{"id":"s","type":"collabAgentToolCall","tool":"spawnAgent","status":"completed","prompt":"查接口","receiverThreadIds":["a"],"agentsStates":{"a":{"status":"running","message":null}}}}}"#,
        );
        assert_eq!(
            spawned.events,
            [Event::SubAgent {
                id: "a".into(),
                title: "查接口".into(),
                done: None,
            }]
        );
        let waited = session.handle(
            r#"{"method":"item/completed","params":{"item":{"id":"w","type":"collabAgentToolCall","tool":"wait","status":"completed","receiverThreadIds":["a","b"],"agentsStates":{"a":{"status":"completed","message":"OK"},"b":{"status":"errored","message":"oops"}}}}}"#,
        );
        assert_eq!(
            waited.events,
            [
                Event::SubAgent {
                    id: "a".into(),
                    title: String::new(),
                    done: Some(true)
                },
                Event::SubAgent {
                    id: "b".into(),
                    title: String::new(),
                    done: Some(false)
                },
            ]
        );
    }

    #[test]
    fn agent_activity_kind_is_independent_of_item_completion() {
        let mut session = Session::default();
        let out = session.handle(
            r#"{"method":"item/completed","params":{"item":{"id":"i","type":"subAgentActivity","agentThreadId":"worker","agentPath":"/root/check","kind":"started"}}}"#,
        );
        assert_eq!(
            out.events,
            [Event::SubAgent {
                id: "worker".into(),
                title: "/root/check".into(),
                done: None,
            }]
        );
    }

    #[test]
    fn mcp_and_web_search_items_are_visible() {
        let mut session = Session::default();
        let lines = [
            r#"{"method":"item/started","params":{"item":{"id":"m","type":"mcpToolCall","server":"docs","tool":"read","status":"inProgress"}}}"#,
            r#"{"method":"item/completed","params":{"item":{"id":"m","type":"mcpToolCall","server":"docs","tool":"read","status":"failed","error":{"message":"timeout"}}}}"#,
            r#"{"method":"item/completed","params":{"item":{"id":"w","type":"webSearch","query":"rust std","action":null}}}"#,
        ];
        let events: Vec<_> = lines
            .iter()
            .flat_map(|line| session.handle(line).events)
            .collect();
        let action = ToolAction::Mcp {
            server: "docs".into(),
            tool: "read".into(),
        };
        assert_eq!(
            events,
            [
                Event::ToolActivity {
                    id: "m".into(),
                    action: action.clone(),
                    outcome: None
                },
                Event::ToolActivity {
                    id: "m".into(),
                    action,
                    outcome: Some(ToolOutcome {
                        exit: None,
                        status: "failed".into(),
                        output: "timeout".into(),
                    })
                },
                Event::ToolActivity {
                    id: "w".into(),
                    action: ToolAction::WebSearch("rust std".into()),
                    outcome: Some(ToolOutcome {
                        exit: None,
                        status: "completed".into(),
                        output: String::new(),
                    })
                },
            ]
        );
    }

    #[test]
    fn mcp_results_only_include_text_not_embedded_binary_data() {
        let mut session = Session::default();
        let out = session.handle(
            r#"{"method":"item/completed","params":{"item":{"id":"m","type":"mcpToolCall","server":"docs","tool":"read","status":"completed","result":{"content":[{"type":"text","text":"one"},{"type":"image","data":"base64"},{"type":"text","text":"two"}],"_meta":{"private":true}}}}}"#,
        );
        assert!(
            matches!(&out.events[..], [Event::ToolActivity { outcome: Some(result), .. }] if result.output == "one\ntwo")
        );
    }

    #[test]
    fn web_search_uses_the_action_when_the_query_is_empty() {
        let mut session = Session::default();
        let out = session.handle(
            r#"{"method":"item/completed","params":{"item":{"id":"w","type":"webSearch","query":"","action":{"type":"search","query":null,"queries":["rust","std"]}}}}"#,
        );
        assert!(
            matches!(&out.events[..], [Event::ToolActivity { action: ToolAction::WebSearch(query), .. }] if query == "rust, std")
        );
    }

    #[test]
    fn a_child_cannot_append_to_the_parent_command() {
        let mut session = Session::default();
        session.opening(std::path::Path::new("."), None);
        session.handle(r#"{"id":2,"result":{"thread":{"id":"parent"}}}"#);
        let out = session.handle(
            r#"{"method":"item/commandExecution/outputDelta","params":{"threadId":"child","turnId":"u","itemId":"a","delta":"wrong thread"}}"#,
        );
        assert!(out.events.is_empty());
    }

    #[test]
    fn a_missing_state_does_not_complete_a_spawn_or_restart_an_agent_on_wait() {
        let mut session = Session::default();
        let out = session.handle(
            r#"{"method":"item/completed","params":{"item":{"id":"s","type":"collabAgentToolCall","tool":"spawnAgent","status":"completed","receiverThreadIds":["c"],"agentsStates":{}}}}"#,
        );
        assert!(matches!(&out.events[..], [Event::SubAgent { id, done: None, .. }] if id == "c"));
        let out = session.handle(
            r#"{"method":"item/started","params":{"item":{"id":"w","type":"collabAgentToolCall","tool":"wait","status":"inProgress","receiverThreadIds":["c"],"agentsStates":{}}}}"#,
        );
        assert!(out.events.is_empty());
    }
}
