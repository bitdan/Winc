//! 运行中的工具块始终留在开始时的位置，保留用户的展开状态。

use winc_agent::chat::{OUTPUT_LIMIT, ToolAction, ToolOutcome};
use winc_i18n::t;

use super::{COMMAND_LIMIT, ChatState, Tool, short_command, tools::clip_lines};

#[derive(Debug)]
pub(super) struct LiveCommand {
    index: usize,
    // 展示时会去掉行尾的空白、截短行数，不能直接往展示的文本上追加。
    output: String,
    chars: usize,
}

fn title(action: &ToolAction) -> String {
    let text = match action {
        ToolAction::Command(command) => return format!("$ {}", short_command(command)),
        ToolAction::Mcp { server, tool } => format!("MCP · {server} / {tool}"),
        ToolAction::ImageView(path) => format!("{} {path}", t!("agent-chat-image-view")),
        ToolAction::ImageGeneration(path) => {
            format!("{} {path}", t!("agent-chat-image-generation"))
        }
        ToolAction::HookPrompt => t!("agent-chat-hook-prompt").to_owned(),
        ToolAction::Dynamic(tool) => format!("{} {tool}", t!("agent-chat-dynamic-tool")),
        ToolAction::Sleep(ms) => t!("agent-chat-sleep", ms = ms),
        ToolAction::WebSearch(query) => format!("{} {query}", t!("agent-chat-web-search")),
    };
    text.trim_end().chars().take(COMMAND_LIMIT).collect()
}

impl ChatState {
    pub(super) fn tool_activity(
        &mut self,
        id: String,
        action: ToolAction,
        outcome: Option<ToolOutcome>,
    ) {
        let Some(outcome) = outcome else {
            if !self.live_commands.contains_key(&id) {
                let index = self.entries.len();
                self.push_tool(Tool::running(title(&action)));
                self.live_commands.insert(
                    id,
                    LiveCommand {
                        index,
                        output: String::new(),
                        chars: 0,
                    },
                );
            }
            return;
        };

        let title = title(&action);
        if let Some(live) = self.live_commands.remove(&id)
            && let Some(entry) = self.entries.get_mut(live.index)
            && let Some(tool) = entry.tool.as_mut()
        {
            // 搜索词有时在开始通知里还是空的，最终条目才有。
            if matches!(&action, ToolAction::WebSearch(s) | ToolAction::ImageGeneration(s) if !s.is_empty())
            {
                entry.text.clone_from(&title);
                tool.title = title;
            }
            tool.finish(outcome);
            self.next_revision += 1;
            entry.revision = self.next_revision;
        } else {
            // Claude 和没有开始通知的命令只收到结果。
            let mut tool = Tool::running(title);
            tool.finish(outcome);
            self.push_tool(tool);
        }
    }

    pub(super) fn command_delta(&mut self, id: &str, delta: &str) {
        let Some(live) = self.live_commands.get_mut(id) else {
            return;
        };
        if live.chars > OUTPUT_LIMIT {
            return;
        }
        for ch in delta.chars() {
            live.chars += 1;
            if live.chars > OUTPUT_LIMIT {
                live.output.push_str("\n…");
                break;
            }
            live.output.push(ch);
        }
        if let Some(entry) = self.entries.get_mut(live.index)
            && let Some(tool) = entry.tool.as_mut()
        {
            tool.detail = clip_lines(&live.output);
            self.next_revision += 1;
            entry.revision = self.next_revision;
        }
    }

    /// 中断、进程退出等情况可能缺少结束通知，保留已经收到的输出。
    pub(super) fn finish_commands(&mut self) {
        for (_, live) in self.live_commands.drain() {
            if let Some(entry) = self.entries.get_mut(live.index)
                && let Some(tool) = entry.tool.as_mut()
            {
                tool.ok = false;
                tool.result = t!("agent-chat-interrupted").to_owned();
                self.next_revision += 1;
                entry.revision = self.next_revision;
            }
        }
    }
}

impl Tool {
    fn running(title: String) -> Self {
        Self {
            title,
            result: t!("agent-chat-running").to_owned(),
            ok: true,
            detail: String::new(),
            diff: false,
            file: None,
            open: false,
            thinking: false,
        }
    }

    fn finish(&mut self, outcome: ToolOutcome) {
        let ToolOutcome {
            exit,
            status,
            output,
        } = outcome;
        self.ok = status == "completed" && exit.is_none_or(|code| code == 0);
        self.result = match (status.as_str(), exit) {
            ("declined", _) => t!("agent-chat-declined").to_owned(),
            ("interrupted", _) => t!("agent-chat-interrupted").to_owned(),
            (_, Some(code)) => t!("agent-chat-exit-code", code = code),
            _ if !self.ok => t!("agent-chat-failed").to_owned(),
            _ => String::new(),
        };
        if !output.is_empty() {
            self.detail = clip_lines(&output);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::app::App;
    use winc_agent::chat::{Event, ToolAction, ToolOutcome};
    use winc_i18n::t;

    fn command(id: &str, outcome: Option<ToolOutcome>) -> Event {
        Event::ToolActivity {
            id: id.into(),
            action: ToolAction::Command("echo".into()),
            outcome,
        }
    }

    fn delta(id: &str, text: &str) -> Event {
        Event::CommandDelta {
            id: id.into(),
            delta: text.into(),
        }
    }

    #[test]
    fn identical_commands_have_distinct_live_blocks() {
        let mut app = App::for_test(Default::default(), Default::default());
        app.agent_chat_event(command("a", None));
        app.agent_chat_event(command("b", None));
        assert_eq!(app.agent.chat.entries.len(), 2);
        let first = &mut app.agent.chat.entries[0];
        first.tool.as_mut().unwrap().open = true;
        let revision = first.revision;
        app.agent_chat_event(delta("a", "abc \n"));
        app.agent_chat_event(delta("b", "第二个"));
        app.agent_chat_event(delta("a", "def"));
        let entries = &app.agent.chat.entries;
        assert!(entries[0].revision > revision);
        assert_eq!(entries[0].tool.as_ref().unwrap().detail, "abc \ndef");
        assert_eq!(entries[1].tool.as_ref().unwrap().detail, "第二个");
        app.agent_chat_event(command(
            "b",
            Some(ToolOutcome {
                exit: Some(1),
                status: "failed".into(),
                output: String::new(),
            }),
        ));
        app.agent_chat_event(command(
            "a",
            Some(ToolOutcome {
                exit: Some(0),
                status: "completed".into(),
                output: "最终输出".into(),
            }),
        ));
        app.agent_chat_event(delta("a", "late"));
        let entries = &app.agent.chat.entries;
        assert_eq!(entries.len(), 2);
        let a = entries[0].tool.as_ref().unwrap();
        let b = entries[1].tool.as_ref().unwrap();
        assert!(a.ok && a.open && !b.ok);
        assert_eq!(a.detail, "最终输出");
        assert_eq!(b.detail, "第二个");
        assert_eq!(b.result, t!("agent-chat-exit-code", code = 1));
    }

    #[test]
    fn interrupted_commands_keep_bounded_output_and_ignore_stale_deltas() {
        let mut app = App::for_test(Default::default(), Default::default());
        app.agent_chat_event(command("a", None));
        app.agent_chat_event(delta("a", &"界".repeat(19_999)));
        app.agent_chat_event(delta("a", "文多"));
        app.agent_chat_event(command("b", None));
        app.agent_chat_event(delta("b", &"x\n".repeat(201)));
        app.agent.chat.finish_commands();
        app.agent_chat_event(delta("a", "late"));
        let entries = &app.agent.chat.entries;
        let a = entries[0].tool.as_ref().unwrap();
        assert_eq!(a.detail.chars().count(), 20_002);
        assert!(a.detail.ends_with("文\n…"));
        assert!(!a.ok);
        assert_eq!(a.result, t!("agent-chat-interrupted"));
        let b = entries[1].tool.as_ref().unwrap();
        assert_eq!(b.detail.lines().count(), 201);
        assert!(b.detail.ends_with(&t!("agent-chat-more-lines", count = 1)));
    }

    #[test]
    fn a_completion_without_a_start_still_shows_the_command() {
        let mut app = App::for_test(Default::default(), Default::default());
        app.agent_chat_event(command(
            "c",
            Some(ToolOutcome {
                exit: None,
                status: "declined".into(),
                output: String::new(),
            }),
        ));
        app.agent_chat_event(Event::CommandDone {
            command: "pwd".into(),
            exit: None,
            status: "completed".into(),
            output: "src".into(),
        });
        let entries = &app.agent.chat.entries;
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries[0].tool.as_ref().unwrap().result,
            t!("agent-chat-declined")
        );
        assert_eq!(entries[1].text, "$ pwd");
        assert_eq!(entries[1].tool.as_ref().unwrap().detail, "src");
    }

    #[test]
    fn web_search_updates_the_query_in_place_and_mcp_shows_errors() {
        let mut app = App::for_test(Default::default(), Default::default());
        for (query, outcome) in [
            ("", None),
            (
                "rust std",
                Some(ToolOutcome {
                    exit: None,
                    status: "completed".into(),
                    output: String::new(),
                }),
            ),
        ] {
            app.agent_chat_event(Event::ToolActivity {
                id: "w".into(),
                action: ToolAction::WebSearch(query.into()),
                outcome,
            });
        }
        app.agent_chat_event(Event::ToolActivity {
            id: "m".into(),
            action: ToolAction::Mcp {
                server: "docs".into(),
                tool: "read".into(),
            },
            outcome: Some(ToolOutcome {
                exit: None,
                status: "failed".into(),
                output: "timeout".into(),
            }),
        });
        let entries = &app.agent.chat.entries;
        assert_eq!(entries.len(), 2);
        assert!(entries[0].text.ends_with("rust std"));
        let mcp = entries[1].tool.as_ref().unwrap();
        assert!(mcp.title.contains("docs") && mcp.title.contains("read"));
        assert_eq!(mcp.detail, "timeout");
        assert!(!mcp.ok);
    }
}
