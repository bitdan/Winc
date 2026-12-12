//! 计划正文、继续补充与排队发送。

use winc_agent::chat::{Backend, Input};
use winc_i18n::t;

use super::{ChatState, EntryKind};
use crate::app::{App, Focus};

/// 入队时固定选区、路径和图片，发出时活动文档可能已经变了。
#[derive(Debug)]
pub(super) struct Submission {
    shown: String,
    input: Vec<Input>,
}

#[derive(Debug)]
struct Proposal {
    id: String,
    entry: usize,
    complete: bool,
    ready: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
enum Delivery {
    #[default]
    Automatic,
    Paused,
    SendOne,
}

#[derive(Debug, Default)]
pub(crate) struct Flow {
    pub(super) waiting: std::collections::VecDeque<Submission>,
    delivery: Delivery,
    pub(super) opening: bool,
    pub(super) resume: Option<String>,
    pub(super) restore_history: bool,
    pub(super) in_turn: bool,
    pub failed: bool,
    proposal: Option<Proposal>,
}

impl Flow {
    pub(super) fn enqueue(&mut self, shown: String, input: Vec<Input>) {
        self.waiting.push_back(Submission { shown, input });
    }

    fn take_next(&mut self) -> Option<Submission> {
        if self.opening || self.delivery == Delivery::Paused || self.failed || self.in_turn {
            return None;
        }
        let next = self.waiting.pop_front()?;
        if self.delivery == Delivery::SendOne {
            self.pause();
        }
        Some(next)
    }

    pub(crate) fn next_label(&self) -> Option<String> {
        let next = self.waiting.front()?;
        let text: String = next
            .shown
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(65)
            .collect();
        Some(t!(
            "agent-chat-queued",
            count = self.waiting.len(),
            text = text
        ))
    }

    pub(crate) fn can_resume(&self) -> bool {
        self.delivery == Delivery::Paused
            && !self.opening
            && !self.failed
            && !self.waiting.is_empty()
    }

    pub(super) fn send_one(&mut self) {
        self.delivery = Delivery::SendOne;
    }

    pub(super) fn remove_next(&mut self) {
        self.waiting.pop_front();
        if self.waiting.is_empty() || self.delivery == Delivery::SendOne {
            self.pause();
        }
    }

    pub(super) fn pause(&mut self) {
        self.delivery = if self.waiting.is_empty() {
            Delivery::Automatic
        } else {
            Delivery::Paused
        };
    }

    pub(super) fn stop(&mut self) {
        self.in_turn = false;
        self.opening = false;
        self.pause();
        if self.proposal.as_ref().is_some_and(|p| !p.ready) {
            self.proposal = None;
        }
    }

    pub(super) fn begin_turn(&mut self) {
        self.in_turn = true;
        self.proposal = None;
    }
}

impl ChatState {
    pub(super) fn reset_conversation(&mut self) {
        self.flow = Flow::default();
        self.changes.clear();
        self.confirm_discard = false;
        self.plan.clear();
        self.agents.clear();
        self.strip = None;
        self.session = None;
    }

    pub(super) fn propose(&mut self, id: &str, text: &str, done: bool) {
        if let Some(p) = &mut self.flow.proposal
            && p.id == id
            && let Some(entry) = self.entries.get_mut(p.entry)
        {
            if done {
                text.clone_into(&mut entry.text);
            } else if !p.complete {
                entry.text.push_str(text);
            }
            p.complete |= done;
            self.next_revision += 1;
            entry.revision = self.next_revision;
            return;
        }
        self.push(EntryKind::Proposal, text);
        self.flow.proposal = Some(Proposal {
            id: id.to_owned(),
            entry: self.entries.len() - 1,
            complete: done,
            ready: false,
        });
    }

    pub(super) fn restore_proposal(&mut self, text: String, actionable: bool) {
        self.push(EntryKind::Proposal, text);
        self.flow.proposal = actionable.then(|| Proposal {
            id: String::new(),
            entry: self.entries.len() - 1,
            complete: true,
            ready: true,
        });
    }

    pub(super) fn finish_turn(&mut self, status: &str) {
        self.flow.in_turn = false;
        if status != "completed" {
            self.flow.pause();
            self.flow.proposal = None;
        } else if let Some(p) = &mut self.flow.proposal {
            p.ready = p.complete;
        }
    }

    pub(crate) fn can_use_proposal(&self) -> bool {
        self.backend == Backend::Codex
            && !self.busy()
            && !self.flow.opening
            && !self.flow.failed
            && self.flow.waiting.is_empty()
            && self.questions.is_empty()
            && self.approvals.is_empty()
            && self.flow.proposal.as_ref().is_some_and(|p| {
                p.ready
                    && self
                        .entries
                        .get(p.entry)
                        .is_some_and(|e| !e.text.trim().is_empty())
            })
    }

    pub(super) fn rejected(&mut self, input: Vec<Input>, error: &str) {
        self.flow.in_turn = self.chat.as_ref().is_some_and(winc_agent::chat::Chat::busy);
        let shown = input
            .iter()
            .find_map(|i| match i {
                Input::Text(text) => Some(text.lines().next().unwrap_or_default().to_owned()),
                Input::Image(_) => None,
            })
            .unwrap_or_default();
        self.flow.waiting.push_front(Submission { shown, input });
        self.flow.pause();
        self.push(
            EntryKind::Error,
            t!("agent-chat-send-failed", error = error),
        );
    }
}

impl App {
    /// 在取完一批事件后发送，先完成历史恢复、提问和审批处理。
    pub(super) fn flush_agent_queue(&mut self) {
        let chat = &mut self.agent.chat;
        if chat.busy()
            || chat.chat.is_none()
            || !chat.questions.is_empty()
            || !chat.approvals.is_empty()
        {
            return;
        }
        if let Some(submission) = chat.flow.take_next() {
            chat.flow.begin_turn();
            chat.follow = true;
            chat.push(EntryKind::User, submission.shown);
            if let Some(session) = &chat.chat {
                session.ask(submission.input);
            }
        }
    }

    pub(super) fn retry_agent_open(&mut self, new: bool) {
        if !self.agent.chat.flow.failed {
            return;
        }
        let resume = if new {
            let waiting = std::mem::take(&mut self.agent.chat.flow.waiting);
            self.new_agent_chat();
            self.agent.chat.flow.waiting = waiting;
            None
        } else {
            self.agent.chat.flow.resume.clone()
        };
        // 不把原会话的指令自动交给另一个会话，保留队列供用户确认。
        self.agent.chat.flow.pause();
        self.start_agent_chat(resume.as_deref());
    }

    pub(super) fn act_on_proposal(&mut self, execute: bool) {
        if !self.agent.chat.can_use_proposal() {
            return;
        }
        let mode = if execute { "auto" } else { "plan" };
        let chat = &mut self.agent.chat;
        chat.settings.entry(Backend::Codex).or_default().mode = Some(mode.into());
        if let Some(session) = &chat.chat {
            session.configure(&chat.settings());
        }
        self.save_agent_choices();
        self.set_focus(Focus::AgentInput);
        if !execute {
            self.flash(t!("agent-chat-revise-hint"));
            return;
        }
        if self.agent.chat.chat.is_none() && !self.start_agent_chat(None) {
            return;
        }
        // 执行只携带确认指令，保留用户的草稿和未发送的附件。
        let text = t!("agent-chat-execute-prompt").to_owned();
        self.agent
            .chat
            .flow
            .enqueue(text.clone(), vec![Input::Text(text)]);
        self.flush_agent_queue();
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Backend, ChatHit, ChatState, EntryKind, Input};
    use crate::app::snapshot::{blank_app, shoot_if_asked};
    use winc_agent::chat::{Event, Past};

    #[test]
    fn codex_panel_offers_actions_only_for_the_matching_state() {
        let mut app = blank_app(false);
        app.agent.chat.saved_loaded = true;
        app.agent.chat.backend = Backend::Codex;
        app.show_agent_chat_tab();
        app.agent.chat.saved_loaded = false;
        app.agent
            .chat
            .push(EntryKind::User, "为历史会话增加搜索，先给我计划");
        app.agent_chat_event(Event::TurnStarted);
        app.agent_chat_event(Event::Proposal {
            id: "p".into(),
            text: "### 搜索历史会话\n\n1. 在历史菜单里加入搜索框。\n2. 按标题和首条消息筛选。\n3. 测试中文和空结果。".into(),
            done: true,
        });
        let has = |app: &super::App, action| {
            app.agent.chat.hits.iter().any(|(rect, hit)| {
                *hit == action
                    && rect.w > 2.0
                    && rect.h > 2.0
                    && app.agent_chat_hit(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
                        == Some(action)
            })
        };
        app.agent.chat.input.set_text("也要支持英文");
        shoot_if_asked(&mut app, "codex-queue");
        assert!(has(&app, ChatHit::Steer) && has(&app, ChatHit::Queue));
        assert!(!has(&app, ChatHit::ExecutePlan));
        app.agent_chat_event(Event::TurnDone {
            status: "completed".into(),
            error: None,
        });
        shoot_if_asked(&mut app, "codex-plan");
        assert!(has(&app, ChatHit::RevisePlan) && has(&app, ChatHit::ExecutePlan));
        app.press_agent_chat(ChatHit::RevisePlan);
        assert_eq!(app.agent.chat.mode().as_deref(), Some("plan"));
        assert_eq!(app.agent.chat.input.text(), "也要支持英文");
        app.agent_chat_event(Event::OpenFailed("thread not found".into()));
        shoot_if_asked(&mut app, "codex-retry");
        assert!(has(&app, ChatHit::RetryOpen) && has(&app, ChatHit::FreshSession));
        assert!(!has(&app, ChatHit::ExecutePlan));
    }

    #[test]
    fn failed_resume_keeps_its_target_and_draft_when_browsing_menus() {
        let mut app = blank_app(false);
        app.agent.chat.backend = Backend::Codex;
        app.agent.chat.flow.resume = Some("gone".into());
        app.agent
            .chat
            .input
            .set_text("do not send to a different thread");
        app.agent_chat_event(Event::OpenFailed("not found".into()));
        app.list_agent_sessions();
        assert_eq!(app.agent.chat.flow.resume.as_deref(), Some("gone"));
        assert!(app.agent.chat.flow.failed);
        assert_eq!(
            app.agent.chat.input.text(),
            "do not send to a different thread"
        );
        assert!(app.agent.chat.sessions.is_some());
    }

    #[test]
    fn after_a_pause_send_next_does_not_approve_the_entire_queue() {
        let mut chat = ChatState::default();
        for text in ["one", "two"] {
            chat.flow
                .enqueue(text.into(), vec![Input::Text(text.into())]);
        }
        chat.flow.pause();
        chat.flow.send_one();
        assert_eq!(chat.flow.take_next().unwrap().shown, "one");
        chat.finish_turn("completed");
        assert!(chat.flow.take_next().is_none());
    }

    #[test]
    fn final_proposal_replaces_the_draft_and_requires_a_successful_turn() {
        let mut chat = ChatState {
            backend: Backend::Codex,
            ..Default::default()
        };
        chat.propose("p", "first ", false);
        chat.propose("p", "draft", false);
        assert_eq!(chat.entries[0].text, "first draft");
        chat.propose("p", "final", true);
        assert_eq!(chat.entries.len(), 1);
        assert_eq!(chat.entries[0].kind, EntryKind::Proposal);
        assert_eq!(chat.entries[0].text, "final");
        assert!(!chat.can_use_proposal());
        chat.finish_turn("completed");
        assert!(chat.can_use_proposal());
        chat.propose("next", "partial", true);
        chat.finish_turn("interrupted");
        assert!(!chat.can_use_proposal());
    }

    #[test]
    fn historical_plan_is_readable_but_only_the_last_can_be_executed() {
        let mut chat = ChatState {
            backend: Backend::Codex,
            ..Default::default()
        };
        chat.restore(vec![Past::Proposal {
            text: "old".into(),
            actionable: false,
        }]);
        assert_eq!(chat.entries[0].text, "old");
        assert!(!chat.can_use_proposal());
        chat.restore(vec![Past::Proposal {
            text: "new".into(),
            actionable: true,
        }]);
        assert!(chat.can_use_proposal());
        chat.reset_conversation();
        assert!(!chat.can_use_proposal());
        assert!(!chat.confirm_discard);
    }

    #[test]
    fn failed_or_cancelled_turn_keeps_the_queue_paused_until_explicit_send() {
        let mut chat = ChatState::default();
        for text in ["first", "second"] {
            chat.flow
                .enqueue(text.into(), vec![Input::Text(text.into())]);
        }
        chat.finish_turn("failed");
        assert!(chat.flow.take_next().is_none());
        assert_eq!(chat.flow.waiting.len(), 2);
        chat.flow.send_one();
        assert_eq!(chat.flow.take_next().unwrap().shown, "first");
        chat.finish_turn("interrupted");
        assert!(chat.flow.take_next().is_none());
        chat.flow.send_one();
        assert_eq!(chat.flow.take_next().unwrap().shown, "second");
    }
}
