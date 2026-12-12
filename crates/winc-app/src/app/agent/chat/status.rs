//! 输入框上方的状态条：计划（Agent 的待办）、子代理、本次会话的改动，各一个按钮，没有内容的不
//! 显示；点一个按钮在状态条上方展开它的列表，同一时间只展开一个。
//!
//! 还有顶栏的历史会话：点开列出这个目录下的会话（Claude 读会话文件，Codex 问 App Server），选一个
//! 就重新启动 Agent 续上它，已有的消息放回对话里。

use winc_agent::chat::{Past, PlanStep, SessionInfo, StepStatus};
use winc_i18n::t;

use super::{ChatState, EntryKind};
use crate::app::App;

/// 状态条上的一项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Strip {
    /// 计划。
    Plan,
    /// 子代理。
    Agents,
    /// 改动。
    Changes,
}

/// 一个子代理。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentRun {
    /// 编号。
    pub id: String,
    /// 交给它的事。
    pub title: String,
    /// 结束时是否成功；还在跑时为 `None`。
    pub done: Option<bool>,
}

impl ChatState {
    /// 状态条上要显示的各项。
    pub(crate) fn strip_items(&self) -> Vec<Strip> {
        let mut out = Vec::new();
        if !self.plan.is_empty() {
            out.push(Strip::Plan);
        }
        if !self.agents.is_empty() {
            out.push(Strip::Agents);
        }
        if !self.changes.is_empty() {
            out.push(Strip::Changes);
        }
        out
    }

    /// 状态条上 `item` 按钮的字。
    pub(crate) fn strip_label(&self, item: Strip) -> String {
        match item {
            Strip::Plan => {
                let done = (self.plan.iter())
                    .filter(|s| s.status == StepStatus::Done)
                    .count();
                t!("agent-strip-plan", done = done, total = self.plan.len())
            }
            Strip::Agents => {
                let running = self.agents.iter().filter(|a| a.done.is_none()).count();
                if running > 0 {
                    t!("agent-strip-agents-running", count = running)
                } else {
                    t!("agent-strip-agents", count = self.agents.len())
                }
            }
            Strip::Changes => {
                let (added, deleted) =
                    (self.changes.iter()).fold((0, 0), |(a, d), c| (a + c.added, d + c.deleted));
                t!(
                    "agent-strip-changes",
                    count = self.changes.len(),
                    added = added,
                    deleted = deleted
                )
            }
        }
    }

    /// 展开着的列表；它已经没有内容时为 `None`。
    pub(crate) fn open_strip(&self) -> Option<Strip> {
        self.strip.filter(|s| self.strip_items().contains(s))
    }

    /// 新的计划。
    pub(super) fn set_plan(&mut self, plan: Vec<PlanStep>) {
        self.plan = plan;
    }

    /// 子代理开始或结束。
    pub(super) fn agent_run(&mut self, id: String, title: String, done: Option<bool>) {
        match self.agents.iter_mut().find(|a| a.id == id) {
            Some(run) => {
                run.done = done;
                if !title.is_empty() {
                    run.title = title;
                }
            }
            None => self.agents.push(AgentRun {
                title: if title.is_empty() { id.clone() } else { title },
                id,
                done,
            }),
        }
    }

    /// 续上的会话里已有的消息放回对话里。
    pub(super) fn restore(&mut self, past: Vec<Past>) {
        for item in past {
            match item {
                Past::User(text) => self.push(EntryKind::User, text),
                Past::Proposal { text, actionable } => self.restore_proposal(text, actionable),
                Past::Assistant(text) => {
                    self.push(EntryKind::Agent, text);
                    self.push(EntryKind::Note, String::new());
                }
                Past::Step(text) => self.push(EntryKind::Note, format!("› {text}")),
            }
        }
        self.push(EntryKind::Note, t!("agent-chat-resumed"));
        self.follow = true;
    }

    /// 历史会话菜单的各项：标题和多久以前。
    pub(crate) fn session_items(&self) -> Vec<(String, String)> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        (self.sessions.iter().flatten())
            .map(|s| (s.title.clone(), ago(now, s.updated)))
            .collect()
    }
}

/// 多久以前。
fn ago(now: u64, then: u64) -> String {
    let secs = now.saturating_sub(then);
    match secs {
        0..60 => t!("git-time-just-now").to_owned(),
        60..3600 => t!("git-time-minutes-ago", count = secs / 60),
        3600..86_400 => t!("agent-time-hours-ago", count = secs / 3600),
        _ => t!("agent-time-days-ago", count = secs / 86_400),
    }
}

impl App {
    /// 点了状态条上的 `item`：展开着的是它时收起，否则展开它。
    pub(super) fn toggle_agent_strip(&mut self, item: Strip) {
        let chat = &mut self.agent.chat;
        chat.strip = if chat.open_strip() == Some(item) {
            None
        } else {
            Some(item)
        };
        chat.confirm_discard = false;
        self.request_redraw();
    }

    /// 打开历史会话菜单时：请 Agent 列出会话（还没有会话时先启动，只握手）。
    pub(super) fn list_agent_sessions(&mut self) {
        // 只显示缓存，不能为了打开菜单覆盖等待重试的会话。
        if self.agent.chat.flow.failed {
            self.agent.chat.sessions.get_or_insert_with(Vec::new);
            return;
        }
        if self.agent.chat.chat.is_none() && !self.start_agent_chat(None) {
            return;
        }
        self.agent.chat.sessions = None;
        if let Some(chat) = &self.agent.chat.chat {
            chat.list_sessions();
        }
    }

    /// 会话列表到了。
    pub(super) fn agent_sessions_listed(&mut self, list: Vec<SessionInfo>) {
        self.agent.chat.sessions = Some(list);
        self.refresh_agent_menu();
    }

    /// 选了历史会话第 `index` 个：重新启动 Agent 续上它。
    pub(super) fn resume_agent_session(&mut self, index: usize) {
        let Some(id) = (self.agent.chat.sessions.iter().flatten())
            .nth(index)
            .map(|s| s.id.clone())
        else {
            return;
        };
        self.new_agent_chat();
        self.start_agent_chat(Some(&id));
        self.request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unnamed_codex_agent_uses_its_id_until_it_gets_a_title() {
        let mut chat = ChatState::default();
        chat.agent_run("worker".into(), String::new(), None);
        assert_eq!(chat.agents[0].title, "worker");
        chat.agent_run("worker".into(), "build".into(), None);
        chat.agent_run("worker".into(), String::new(), Some(true));
        assert_eq!(chat.agents[0].title, "build");
    }

    #[test]
    fn sub_agents_update_in_place_and_the_strip_shows_what_has_content() {
        let mut chat = ChatState::default();
        assert!(chat.strip_items().is_empty());
        chat.agent_run("a".into(), "查".into(), None);
        chat.agent_run("a".into(), String::new(), Some(true));
        assert_eq!(chat.agents.len(), 1);
        assert_eq!(chat.agents[0].title, "查");
        assert_eq!(chat.agents[0].done, Some(true));
        chat.set_plan(vec![PlanStep {
            text: "x".into(),
            status: StepStatus::Done,
        }]);
        assert_eq!(chat.strip_items(), vec![Strip::Plan, Strip::Agents]);
        chat.strip = Some(Strip::Changes);
        assert_eq!(chat.open_strip(), None);
    }

    #[test]
    fn ago_counts_minutes_hours_and_days() {
        assert!(ago(1000, 1000 - 120).contains('2'));
        assert!(ago(100_000, 100_000 - 7200).contains('2'));
        assert!(ago(1_000_000, 1_000_000 - 3 * 86_400).contains('3'));
    }
}
