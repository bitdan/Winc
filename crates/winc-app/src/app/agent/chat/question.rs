//! Agent 问用户的问题（Claude 的 `AskUserQuestion`、Codex 的 `requestUserInput`）和思考过程。
//!
//! 问题显示成输入框上方的卡片，一次一个问题：单选点一下就答了，多选勾好后点「确定」；可以自己写
//! 答案的问题，在输入框里写好按 `Enter` 就是答案。「跳过」是不回答，Agent 自己接着做。全部答完后
//! 一起交回，对话里记一句答了什么。
//!
//! 思考过程是可折叠的块：思考中写「思考中…」，结束后写用了多久，点开看 Agent 给出的思考内容
//! （有的 Agent 或服务商不给内容，块就点不开）。

use std::time::Instant;

use winc_agent::chat::{Backend, Question, QuestionItem};
use winc_config::Json;
use winc_i18n::t;

use super::{ChatHit, ChatState, EntryKind, Tool};
use crate::app::App;

/// 一组正在回答的问题。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Asking {
    /// Agent 问的。
    pub question: Question,
    /// 现在答到第几个问题。
    pub step: usize,
    /// 答好了的问题的答案。
    pub answers: Vec<Vec<String>>,
    /// 多选的问题勾了哪几项。
    pub picked: Vec<usize>,
}

impl Asking {
    /// 现在要答的问题。
    pub(crate) fn item(&self) -> Option<&QuestionItem> {
        self.question.items.get(self.step)
    }
}

impl ChatState {
    /// 卡片已变，上一帧的点击不能落在后面的另一个请求上。
    pub(super) fn invalidate_request_hits(&mut self) {
        self.hits.retain(|(_, hit)| {
            !matches!(
                hit,
                ChatHit::Approve(_)
                    | ChatHit::Choose(_)
                    | ChatHit::ConfirmChoice
                    | ChatHit::SkipQuestion
            )
        });
    }

    pub(super) fn resolve_request(&mut self, id: &Json) {
        self.approvals.retain(|approval| approval.id != *id);
        self.questions.retain(|asking| asking.question.id != *id);
        self.invalidate_request_hits();
    }

    /// Codex 异步提问没有 RPC 编号，结束本轮后仍可作为下一轮的输入。
    pub(super) fn clear_turn_requests(&mut self) {
        if self.backend != Backend::Codex {
            return;
        }
        self.approvals.clear();
        self.questions
            .retain(|asking| asking.question.id == Json::Null);
        self.invalidate_request_hits();
    }

    /// 开始或接着写一段思考：上一段思考还没结束时接在后面，否则另起一个思考块。
    pub(super) fn think(&mut self, text: &str) {
        self.next_revision += 1;
        let revision = self.next_revision;
        if let Some((index, _)) = self.thinking
            && let Some(entry) = self.entries.get_mut(index)
            && let Some(tool) = entry.tool.as_deref_mut()
        {
            tool.detail.push_str(text);
            entry.revision = revision;
            return;
        }
        self.push_tool(Tool {
            title: t!("agent-chat-thinking").to_owned(),
            result: String::new(),
            ok: true,
            detail: text.to_owned(),
            diff: false,
            file: None,
            open: false,
            thinking: true,
        });
        self.thinking = Some((self.entries.len() - 1, Instant::now()));
    }

    /// 思考结束：块上写用了多久。
    pub(super) fn thought(&mut self) {
        let Some((index, started)) = self.thinking.take() else {
            return;
        };
        self.next_revision += 1;
        let revision = self.next_revision;
        if let Some(entry) = self.entries.get_mut(index)
            && let Some(tool) = entry.tool.as_deref_mut()
        {
            let secs = started.elapsed().as_secs().max(1);
            tool.title = t!("agent-chat-thought", secs = secs);
            tool.detail = tool.detail.trim().to_owned();
            entry.revision = revision;
        }
    }
}

impl App {
    /// Agent 问了问题：排进卡片。
    pub(super) fn agent_question(&mut self, question: Question) {
        let chat = &mut self.agent.chat;
        if question.items.is_empty() {
            if let Some(session) = &chat.chat {
                session.answer(&question.id, Some(Vec::new()));
            }
            return;
        }
        chat.questions.push_back(Asking {
            question,
            step: 0,
            answers: Vec::new(),
            picked: Vec::new(),
        });
        self.request_redraw();
    }

    /// 点了卡片上第 `i` 个答案：单选就答了这个问题，多选勾上或去掉。
    pub(super) fn choose_agent_option(&mut self, i: usize) {
        let Some(asking) = self.agent.chat.questions.front_mut() else {
            return;
        };
        let Some(item) = asking.item() else {
            return;
        };
        let Some(label) = item.options.get(i).map(|o| o.label.clone()) else {
            return;
        };
        if item.multi {
            match asking.picked.iter().position(|&p| p == i) {
                Some(at) => {
                    asking.picked.remove(at);
                }
                None => asking.picked.push(i),
            }
            return;
        }
        self.answer_agent_step(vec![label]);
    }

    /// 多选的问题点「确定」：勾了的就是答案。
    pub(super) fn confirm_agent_options(&mut self) {
        let Some(asking) = self.agent.chat.questions.front() else {
            return;
        };
        let Some(item) = asking.item() else {
            return;
        };
        let mut picked = asking.picked.clone();
        picked.sort_unstable();
        let labels: Vec<String> = (picked.iter())
            .filter_map(|&i| item.options.get(i).map(|o| o.label.clone()))
            .collect();
        if !labels.is_empty() {
            self.answer_agent_step(labels);
        }
    }

    /// 输入框里按了 `Enter`：有能自己写答案的问题时，写的就是答案，返回是否用掉了。
    pub(super) fn answer_agent_question_text(&mut self, text: &str) -> bool {
        let writable = (self.agent.chat.questions.front())
            .and_then(Asking::item)
            .is_some_and(|item| item.other);
        if !writable {
            return false;
        }
        self.answer_agent_step(vec![text.to_owned()]);
        true
    }

    /// 答了现在这个问题，到下一个；都答完了就交回。
    fn answer_agent_step(&mut self, answer: Vec<String>) {
        let chat = &mut self.agent.chat;
        chat.invalidate_request_hits();
        let Some(asking) = chat.questions.front_mut() else {
            return;
        };
        asking.answers.push(answer);
        asking.step += 1;
        asking.picked.clear();
        if asking.step < asking.question.items.len() {
            self.request_redraw();
            return;
        }
        let Some(asking) = chat.questions.pop_front() else {
            return;
        };
        let said: Vec<String> = (asking.question.items.iter().zip(&asking.answers))
            .map(|(item, answer)| {
                let what = if item.header.is_empty() {
                    &item.question
                } else {
                    &item.header
                };
                format!("{what}：{}", answer.join("、"))
            })
            .collect();
        if !chat
            .chat
            .as_ref()
            .is_some_and(|session| session.answer(&asking.question.id, Some(asking.answers)))
        {
            return;
        }
        chat.push(
            EntryKind::Note,
            t!("agent-chat-answered", answers = said.join("；")),
        );
        self.request_redraw();
    }

    /// 「跳过」：不回答这一组问题。
    pub(super) fn skip_agent_question(&mut self) {
        let chat = &mut self.agent.chat;
        let Some(asking) = chat.questions.pop_front() else {
            return;
        };
        chat.invalidate_request_hits();
        if asking.question.id != Json::Null
            && !chat
                .chat
                .as_ref()
                .is_some_and(|session| session.answer(&asking.question.id, None))
        {
            return;
        }
        chat.push(EntryKind::Note, t!("agent-chat-question-skipped"));
        self.request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::super::approval_text;
    use super::*;
    use winc_agent::chat::{Approval, ApprovalKind, Decision, Permission, Remember};

    fn queued(id: Json) -> Asking {
        Asking {
            question: Question {
                id,
                items: Vec::new(),
            },
            step: 0,
            answers: Vec::new(),
            picked: Vec::new(),
        }
    }

    fn approval(id: Json) -> Approval {
        Approval {
            id,
            what: ApprovalKind::Permissions {
                permissions: vec![
                    Permission::Read("C:/source".into()),
                    Permission::Write("C:/output".into()),
                    Permission::Network,
                ],
                reason: None,
            },
            remember: Remember::No,
            decisions: vec![Decision::Allow, Decision::Deny],
        }
    }

    #[test]
    fn resolving_a_request_does_not_retarget_old_buttons_to_the_next_card() {
        let mut chat = ChatState::default();
        chat.questions.push_back(queued(Json::String("1".into())));
        chat.questions.push_back(queued(Json::Null));
        chat.approvals.push_back(approval(Json::Number(1.0)));
        chat.approvals.push_back(approval(Json::Number(2.0)));
        chat.hits
            .push((chat.area, ChatHit::Approve(Decision::Allow)));
        chat.hits.push((chat.area, ChatHit::Send));
        chat.resolve_request(&Json::Number(1.0));
        assert_eq!(chat.approvals.len(), 1);
        assert_eq!(chat.approvals[0].id, Json::Number(2.0));
        assert_eq!(chat.questions.len(), 2);
        assert_eq!(chat.hits, [(chat.area, ChatHit::Send)]);
        chat.hits.push((chat.area, ChatHit::Choose(0)));
        chat.resolve_request(&Json::String("1".into()));
        assert_eq!(chat.questions.len(), 1);
        assert_eq!(chat.questions[0].question.id, Json::Null);
        assert_eq!(chat.hits, [(chat.area, ChatHit::Send)]);
    }

    #[test]
    fn only_async_codex_questions_outlive_the_turn() {
        let mut chat = ChatState {
            backend: Backend::Codex,
            ..ChatState::default()
        };
        chat.approvals.push_back(approval(Json::Number(1.0)));
        chat.questions.push_back(queued(Json::Number(2.0)));
        chat.questions.push_back(queued(Json::Null));
        chat.clear_turn_requests();
        assert!(chat.approvals.is_empty());
        assert_eq!(chat.questions.len(), 1);
        assert_eq!(chat.questions[0].question.id, Json::Null);
    }

    #[test]
    fn permissions_include_every_path_and_network_access() {
        let text = approval_text(&approval(Json::Number(1.0)).what);
        assert!(text.contains("C:/source") && text.contains("C:/output"));
        assert!(text.contains(t!("agent-chat-permission-network")));
    }

    #[test]
    fn thinking_fills_one_block_until_it_ends() {
        let mut chat = ChatState::default();
        chat.think("");
        chat.think("look at ");
        chat.think("the code ");
        assert_eq!(chat.entries.len(), 1);
        chat.thought();
        chat.think("again");
        assert_eq!(chat.entries.len(), 2);
        let first = chat.entries[0].tool.as_deref().unwrap();
        assert!(first.thinking && !first.open);
        assert_eq!(first.detail, "look at the code");
        assert_ne!(first.title, t!("agent-chat-thinking"));
        // 已经结束的不会再结束一次。
        chat.thought();
        chat.thought();
        assert!(chat.thinking.is_none());
    }
}
