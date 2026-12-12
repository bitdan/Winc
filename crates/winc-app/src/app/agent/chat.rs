//! 右侧辅助栏的「Agent」聊天：Claude Code 和 Codex 用同一个界面（协议见 `winc_agent::chat`）。
//!
//! 这里是界面的状态和动作，绘制在 `crate::view::agent_chat`：
//!
//! - 顶上一行切换 Agent（换了就开新的对话）、新对话、在编辑器中打开整段对话、停止回答；
//! - 中间是对话，回答边到边追加；滚到最底下时跟着新内容走；
//! - 审批卡片（运行命令、改文件、用别的工具）在输入框上面，点「允许」或「拒绝」；
//! - 底下是多行输入框：`Enter` 发送，`Shift+Enter` 换行。编辑区的当前标签有选中的代码时随问题一起
//!   发出（输入框上方写着带了哪一段），当前标签是图片时附上图片。
//!
//! 第一次提问时才启动 Agent 的进程，跟着设置 `agent.enabled`：关掉时停下。

mod activity;
mod attach;
mod flow;
mod mention;
mod models;
mod options;
mod question;
mod saved;
mod select;
mod status;
mod tools;

pub(crate) use attach::Attachment;
pub(crate) use mention::MENTION_ROWS;
pub(crate) use options::{ChatMenu, MenuKind, mode_label};
pub(crate) use question::Asking;
pub(crate) use select::{ChatPoint, ChatRun, chars_in};
pub(crate) use status::{AgentRun, Strip};
pub(crate) use tools::Tool;

use std::collections::VecDeque;

use cpui_render::Rect;
use winc_agent::chat::{
    Approval, ApprovalKind, Backend, Chat, Decision, Event, Input, ModelInfo, Remember, Settings,
};
use winc_i18n::t;

use crate::app::lifecycle::notice::NoticeKind;
use crate::app::{App, Focus, UserEvent};
use crate::field::TextField;

/// 随提问带上的选中代码最多这么多字符。
const CONTEXT_LIMIT: usize = 20_000;

/// 命令行最多显示这么多字符。
const COMMAND_LIMIT: usize = 160;

/// 对话里的一段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    /// 哪一种。
    pub kind: EntryKind,
    /// 文字。Agent 的回答里可以有 ```` ``` ```` 围起来的代码。
    pub text: String,
    /// 改过几次：绘制时据此判断折好的行还能不能用。
    pub revision: u64,
    /// 工具块（`kind` 为 [`EntryKind::Tool`] 时）。
    pub tool: Option<Box<tools::Tool>>,
}

/// 对话里一段的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    /// 用户的提问。
    User,
    /// Agent 的回答。
    Agent,
    /// Codex 的实施计划，正文与进度条分开显示。
    Proposal,
    /// 过程：运行的命令、用的工具、审批的结果。
    Note,
    /// 工具块，见 [`tools::Tool`]。
    Tool,
    /// 出错。
    Error,
}

/// 聊天面板上能点的地方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChatHit {
    /// 打开或关掉下拉菜单。
    Menu(MenuKind),
    /// 选开着的菜单里第几项。
    Pick(usize),
    /// 选二级菜单（思考强度）里第几项。
    SubPick(usize),
    /// 展开或收起状态条上的一项。
    Strip(Strip),
    /// 发送；回答中是停止。
    Send,
    Steer,
    Queue,
    RemoveNext,
    SendNext,
    RetryOpen,
    FreshSession,
    RevisePlan,
    ExecutePlan,
    /// 新对话。
    New,
    /// 点开或收起第几段的工具块。
    Toggle(usize),
    /// 在差异视图里看第几段改的文件。
    Diff(usize),
    /// 点开或收起改动列表。
    Changes,
    /// 全部保留。
    KeepAll,
    /// 全部丢弃（第一次点要求确认）。
    DiscardAll,
    /// 在差异视图里看第几个改动。
    ChangeDiff(usize),
    /// 保留第几个改动。
    Keep(usize),
    /// 丢弃第几个改动。
    Discard(usize),
    /// 选第几个 `@文件` 候选。
    Mention(usize),
    /// 拿掉第几个附件。
    Detach(usize),
    /// 跟着编辑器的附件不再带上。
    DismissLive,
    /// 审批卡片上实际提供的答复。
    Approve(Decision),
    /// 问题卡片上第几个答案。
    Choose(usize),
    /// 多选的问题点「确定」。
    ConfirmChoice,
    /// 不回答问题。
    SkipQuestion,
}

/// 聊天面板的状态。
#[derive(Debug)]
pub(crate) struct ChatState {
    /// 选中的 Agent。
    pub backend: Backend,
    /// 运行中的会话；还没提问或已退出时为 `None`。
    chat: Option<Chat>,
    pub flow: flow::Flow,
    /// 辅助栏里有这个标签。
    pub open: bool,
    /// 标签正在显示。
    pub in_panel: bool,
    /// 在右侧（否则在下方）的辅助栏。
    pub right: bool,
    /// 输入框。
    pub input: TextField,
    /// 对话。
    pub entries: Vec<Entry>,
    /// 对话的滚动量（距顶部的逻辑像素）。
    pub scroll: f32,
    /// 跟着最新的内容：对话滚到底部时为真。
    pub follow: bool,
    /// 等待答复的审批，最前面的显示在卡片上。
    pub approvals: VecDeque<Approval>,
    /// Agent 问的、还没答的问题，最前面的显示在卡片上。
    pub questions: VecDeque<Asking>,
    /// 正在写的思考块：第几段、什么时候开始的。
    pub thinking: Option<(usize, std::time::Instant)>,
    /// 尚未完成的工具，按条目编号查找对应的工具块。
    live_commands: std::collections::HashMap<String, activity::LiveCommand>,
    /// Agent 用的模型；会话建立后才知道。
    pub model: Option<String>,
    /// 上一帧画出的可点的地方。
    pub hits: Vec<(Rect, ChatHit)>,
    /// 上一帧的对话区域（滚轮用）。
    pub transcript: Rect,
    /// 上一帧整个面板的区域。
    pub area: Rect,
    /// 各 Agent 的设置。
    pub settings: std::collections::HashMap<Backend, Settings>,
    /// 现在这个 Agent 能选的模型：先是上次记下的，Agent 给出最新的后换掉。
    pub models: Vec<ModelInfo>,
    /// `models` 是这次 Agent 给出的最新列表。
    pub models_fresh: bool,
    /// 已经读出记下来的选择（第一次打开面板时读）。
    pub saved_loaded: bool,
    /// 这段对话的会话编号：会话停下后再提问时续上它。
    pub session: Option<String>,
    /// Agent 说的现在的权限模式。
    pub agent_mode: Option<String>,
    /// Agent 说的现在的思考强度。
    pub agent_effort: Option<String>,
    /// 开着的下拉菜单。
    pub menu: Option<options::ChatMenu>,
    /// 加上的附件。
    pub attachments: Vec<attach::Attachment>,
    /// 点了 `×` 的跟着编辑器的附件：编辑器里的选区还是它时不再带上。
    pub live_dismissed: Option<attach::Attachment>,
    /// 正在补全的 `@文件`。
    pub mention: Option<mention::Mention>,
    /// 按 `Esc` 关掉了补全的 `@` 的位置：光标离开这个 `@` 之前不再弹出。
    pub mention_closed: Option<usize>,
    /// 本次会话改过的文件。
    pub changes: Vec<tools::SessionChange>,
    /// 状态条上展开着的一项。
    pub strip: Option<Strip>,
    /// Agent 现在的计划。
    pub plan: Vec<winc_agent::chat::PlanStep>,
    /// 这次会话的子代理。
    pub agents: Vec<AgentRun>,
    /// 历史会话；还在读时为 `None`。
    pub sessions: Option<Vec<winc_agent::chat::SessionInfo>>,
    /// 点了一次「全部丢弃」，等再点一次确认。
    pub confirm_discard: bool,
    /// 上一帧图标栏里 Agent 按钮的位置；没画时为 `None`。
    pub button: Option<Rect>,
    /// 对话里选中的字：（起点，拖到的地方）。
    pub sel: Option<(ChatPoint, ChatPoint)>,
    /// 上一帧画出来的各行字（按位置找字用）。
    pub runs: Vec<ChatRun>,
    /// 折好的行的缓存，归绘制代码管。
    pub layout: crate::view::agent_chat::LayoutCache,
    pub(super) next_revision: u64,
}

impl Default for ChatState {
    fn default() -> Self {
        Self {
            backend: Backend::Claude,
            chat: None,
            flow: flow::Flow::default(),
            open: false,
            in_panel: false,
            right: true,
            input: TextField::default(),
            entries: Vec::new(),
            scroll: 0.0,
            follow: true,
            approvals: VecDeque::new(),
            questions: VecDeque::new(),
            thinking: None,
            live_commands: Default::default(),
            model: None,
            hits: Vec::new(),
            transcript: Rect::new(0.0, 0.0, 0.0, 0.0),
            area: Rect::new(0.0, 0.0, 0.0, 0.0),
            button: None,
            changes: Vec::new(),
            mention: None,
            mention_closed: None,
            attachments: Vec::new(),
            live_dismissed: None,
            settings: std::collections::HashMap::new(),
            models: Vec::new(),
            models_fresh: false,
            saved_loaded: false,
            session: None,
            agent_mode: None,
            agent_effort: None,
            menu: None,
            strip: None,
            plan: Vec::new(),
            agents: Vec::new(),
            sessions: None,
            confirm_discard: false,
            sel: None,
            runs: Vec::new(),
            layout: Default::default(),
            next_revision: 0,
        }
    }
}

impl ChatState {
    /// 是否正在回答。
    pub(crate) fn busy(&self) -> bool {
        self.flow.in_turn || self.chat.as_ref().is_some_and(Chat::busy)
    }

    /// 在对话末尾加一段。
    fn push(&mut self, kind: EntryKind, text: impl Into<String>) {
        self.next_revision += 1;
        self.entries.push(Entry {
            kind,
            text: text.into(),
            revision: self.next_revision,
            tool: None,
        });
    }

    /// 接在 Agent 的回答后面；最后一段不是回答时另起一段。
    fn append_answer(&mut self, text: &str) {
        self.next_revision += 1;
        match self.entries.last_mut() {
            Some(last) if last.kind == EntryKind::Agent => {
                last.text.push_str(text);
                last.revision = self.next_revision;
            }
            _ => self.push(EntryKind::Agent, text),
        }
    }

    /// 结束当前会话（换 Agent、新对话、设置关掉）。
    fn stop(&mut self) {
        self.finish_commands();
        self.flow.stop();
        for agent in &mut self.agents {
            agent.done.get_or_insert(false);
        }
        self.chat = None;
        self.approvals.clear();
        self.questions.clear();
        self.invalidate_request_hits();
        self.thought();
        self.model = None;
    }
}

impl App {
    /// 「Agent：聊天」：显示聊天标签，焦点放进输入框。
    pub(in crate::app) fn open_agent_chat(&mut self) {
        if !self.agent_wanted() {
            self.flash(t!("agent-chat-disabled"));
            return;
        }
        self.agent.chat.open = true;
        self.show_aux_tab(crate::app::AuxTab::Agent);
    }

    /// 显示聊天标签（由 `App::show_aux_tab` 调用）。
    pub(in crate::app) fn show_agent_chat_tab(&mut self) {
        let tab = crate::app::AuxTab::Agent;
        let dock = self.aux_tab_dock(tab);
        self.hide_aux_tab(dock);
        self.agent.chat.open = true;
        self.agent.chat.in_panel = true;
        self.reveal_aux_panel(dock);
        self.load_agent_saved();
        self.warm_agent_chat();
        self.set_focus(Focus::AgentInput);
        self.relayout();
        self.request_redraw();
    }

    /// 关掉聊天标签：会话停下，对话留着，下次打开还在。
    pub(in crate::app) fn close_agent_chat_tab(&mut self) {
        let dock = self.aux_tab_dock(crate::app::AuxTab::Agent);
        let chat = &mut self.agent.chat;
        chat.open = false;
        chat.in_panel = false;
        chat.stop();
        self.after_aux_tab_closed(dock);
    }

    /// 面板显示出来、换了 Agent 时：先显示上次记下的模型列表，在后台启动会话（只握手，不提问），
    /// 模型菜单和第一次提问就不用等 Agent 启动。
    fn warm_agent_chat(&mut self) {
        if !self.agent_wanted() || self.agent.chat.chat.is_some() || self.agent.chat.flow.failed {
            return;
        }
        if !self.agent.chat.models_fresh {
            self.agent.chat.load_cached_models();
        }
        // 对话是空的：续上这个目录上一次的会话（没有时另起）。
        let resume = if self.agent.chat.entries.is_empty() {
            self.saved_agent_session()
        } else {
            None
        };
        self.start_agent_chat(resume.as_deref());
    }

    /// Agent 在哪个目录工作：打开的目录，没有时为当前目录。
    pub(super) fn agent_cwd(&self) -> std::path::PathBuf {
        (self.editor.root().map(std::path::Path::to_path_buf))
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default()
    }

    /// 聊天标签正在显示。
    pub(crate) fn agent_chat_shown(&self) -> bool {
        let chat = &self.agent.chat;
        chat.open
            && chat.in_panel
            && self
                .terminal
                .dock_visible(self.aux_tab_dock(crate::app::AuxTab::Agent))
    }

    /// 图标栏的 Agent 按钮：没显示时打开聊天，显示着时收起它所在的面板（对话和会话都留着）。
    fn toggle_agent_chat(&mut self) {
        if self.agent_chat_shown() {
            let dock = self.aux_tab_dock(crate::app::AuxTab::Agent);
            self.set_dock_open(dock, false);
            if self.focus == Focus::AgentInput {
                self.set_focus(Focus::Editor);
            }
            self.relayout();
            self.request_redraw();
        } else {
            self.open_agent_chat();
        }
    }

    /// 图标栏里 Agent 按钮所在的位置：(`x`, `y`) 在按钮上。
    pub(in crate::app) fn on_agent_button(&self, x: f32, y: f32) -> bool {
        self.agent.chat.button.is_some_and(|r| r.contains(x, y))
    }

    /// 「Agent：停止回答」。
    pub(in crate::app) fn stop_agent(&mut self) {
        self.agent.chat.flow.pause();
        match &self.agent.chat.chat {
            Some(chat) if chat.busy() => {
                chat.interrupt();
                self.agent.chat.clear_turn_requests();
            }
            _ => self.flash(t!("agent-chat-not-busy")),
        }
    }

    /// 选中的 Agent 换成 `backend`：正在进行的对话结束，另起一段。
    fn switch_agent(&mut self, backend: Backend) {
        let chat = &mut self.agent.chat;
        if chat.backend == backend {
            return;
        }
        chat.backend = backend;
        chat.reset_conversation();
        chat.load_cached_models();
        chat.agent_mode = None;
        chat.agent_effort = None;
        if chat.chat.is_some() || !chat.entries.is_empty() {
            chat.stop();
            chat.push(
                EntryKind::Note,
                t!("agent-chat-switched", agent = backend.name()),
            );
        }
        self.save_agent_choices();
        if self.agent_chat_shown() {
            self.warm_agent_chat();
        }
        self.request_redraw();
    }

    /// 新对话：停下会话，清空对话。
    fn new_agent_chat(&mut self) {
        let chat = &mut self.agent.chat;
        chat.stop();
        chat.reset_conversation();
        chat.entries.clear();
        chat.sel = None;
        chat.scroll = 0.0;
        chat.follow = true;
        self.save_agent_session(None);
        self.request_redraw();
    }

    /// 在编辑器里打开整段对话（只读的 Markdown），可以选中、复制、搜索。
    fn export_agent_chat(&mut self) {
        let chat = &self.agent.chat;
        let mut text = String::new();
        for entry in &chat.entries {
            let block = match entry.kind {
                EntryKind::User => format!("## {}\n\n{}\n\n", t!("agent-chat-you"), entry.text),
                EntryKind::Agent => format!("## {}\n\n{}\n\n", chat.backend.name(), entry.text),
                EntryKind::Proposal => {
                    format!("## {}\n\n{}\n\n", t!("agent-chat-proposal"), entry.text)
                }
                EntryKind::Note | EntryKind::Error => format!("> {}\n\n", entry.text),
                EntryKind::Tool => match &entry.tool {
                    Some(tool) if !tool.detail.is_empty() => format!(
                        "> {} {}\n\n```{}\n{}\n```\n\n",
                        tool.title,
                        tool.result,
                        if tool.diff { "diff" } else { "" },
                        tool.detail
                    ),
                    _ => format!("> {}\n\n", entry.text),
                },
            };
            text.push_str(&block);
        }
        let title = t!("agent-chat-export-title");
        let index = self.editor.show_output(title, &text);
        self.editor.documents[index].set_language("chat.md");
        self.set_focus(Focus::Editor);
        self.relayout();
        self.request_redraw();
    }

    /// 点了面板上的 `hit`。
    pub(in crate::app) fn press_agent_chat(&mut self, hit: ChatHit) {
        match hit {
            ChatHit::Menu(kind) => {
                if let Some(anchor) = self.agent_hit_rect(hit) {
                    self.toggle_agent_menu(kind, anchor);
                }
            }
            ChatHit::Pick(index) => self.pick_agent_menu(index),
            ChatHit::SubPick(index) => self.pick_agent_submenu(index),
            ChatHit::Send if self.agent.chat.busy() => self.stop_agent(),
            ChatHit::Send | ChatHit::Queue => self.send_agent_input(false),
            ChatHit::Steer => self.send_agent_input(true),
            ChatHit::RevisePlan => self.act_on_proposal(false),
            ChatHit::ExecutePlan => self.act_on_proposal(true),
            ChatHit::RetryOpen => self.retry_agent_open(false),
            ChatHit::FreshSession => self.retry_agent_open(true),
            ChatHit::RemoveNext => self.agent.chat.flow.remove_next(),
            ChatHit::SendNext => {
                if self.agent.chat.flow.can_resume()
                    && !self.agent.chat.busy()
                    && (self.agent.chat.chat.is_some() || self.start_agent_chat(None))
                {
                    self.agent.chat.flow.send_one();
                    self.flush_agent_queue();
                }
            }
            ChatHit::New if self.agent.chat.flow.failed => self.retry_agent_open(true),
            ChatHit::New => self.new_agent_chat(),
            ChatHit::Toggle(index) => self.toggle_agent_tool(index),
            ChatHit::Diff(index) => self.open_agent_tool_diff(index),
            ChatHit::Changes => self.toggle_agent_strip(Strip::Changes),
            ChatHit::Strip(item) => self.toggle_agent_strip(item),
            ChatHit::KeepAll => self.keep_agent_changes(),
            ChatHit::DiscardAll => self.discard_agent_changes(),
            ChatHit::ChangeDiff(index) => self.open_agent_change_at(index),
            ChatHit::Keep(index) => self.keep_agent_change(index),
            ChatHit::Discard(index) => {
                self.discard_agent_change(index);
            }
            ChatHit::Mention(index) => self.accept_agent_mention(index),
            ChatHit::Detach(index) => self.detach_agent(index),
            ChatHit::DismissLive => self.dismiss_agent_live(),
            ChatHit::Approve(decision) => self.answer_agent_approval(decision),
            ChatHit::Choose(i) => self.choose_agent_option(i),
            ChatHit::ConfirmChoice => self.confirm_agent_options(),
            ChatHit::SkipQuestion => {
                self.skip_agent_question();
                self.flush_agent_queue();
            }
        }
        self.request_redraw();
    }

    /// 输入框里的按键：`Enter` 发送，`Shift+Enter` 换行，`Esc` 回到编辑区。
    pub(in crate::app) fn on_key_agent_input(
        &mut self,
        event: &winit::event::KeyEvent,
        base: &str,
        cmd: bool,
    ) {
        use winit::keyboard::{Key, NamedKey};
        let shift = self.pointer.modifiers.shift_key();
        if event.logical_key == Key::Named(NamedKey::Escape) && self.close_agent_menu() {
            return;
        }
        if !shift && !cmd && self.agent_mention_key(&event.logical_key) {
            return;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Enter) if shift => {
                self.edit_field(|f| f.insert("\n"));
            }
            Key::Named(NamedKey::Enter) => self.send_agent_input(cmd && self.agent.chat.busy()),
            Key::Named(NamedKey::Escape) => {
                self.ime.field_preedit.clear();
                if self.editor.active.is_some() {
                    self.set_focus(Focus::Editor);
                }
            }
            Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown) if !cmd => {
                let down = event.logical_key == Key::Named(NamedKey::ArrowDown);
                self.agent.chat.input.move_vertical(down, shift);
                self.reset_blink();
            }
            _ => self.on_key_field(event, base, cmd),
        }
        self.request_redraw();
    }

    /// 把输入框里的问题发出去，连同选中的代码（或当前的图片）。
    fn send_agent_input(&mut self, steer: bool) {
        let text = self.agent.chat.input.text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        // Agent 在等问题的答案：写的就是答案。
        if self.answer_agent_question_text(&text) {
            self.agent.chat.input.set_text("");
            return;
        }
        if self.agent.chat.busy() && self.agent.chat.backend != Backend::Codex {
            self.flash(t!("agent-chat-busy"));
            return;
        }
        if self.agent.chat.flow.failed {
            self.retry_agent_open(false);
            return;
        }
        let attachments = self.agent_attachments_to_send();
        let files = self.agent_mentioned_files(&text);
        let (message, images) = attach::compose(self, &text, &attachments, files);
        let labels: Vec<String> = (attachments.iter())
            .map(|a| self.attachment_label(a))
            .collect();
        let mut input = vec![Input::Text(message)];
        input.extend(images.into_iter().map(Input::Image));
        if steer
            && !self
                .agent
                .chat
                .chat
                .as_ref()
                .is_some_and(|session| session.steer(&input))
        {
            self.flash(t!("agent-chat-not-steerable"));
            return;
        }
        if self.agent.chat.chat.is_none() && !self.start_agent_chat(None) {
            return;
        }
        let chat = &mut self.agent.chat;
        chat.input = TextField::default();
        chat.mention = None;
        chat.attachments.clear();
        chat.live_dismissed = None;
        chat.follow = true;
        let mut shown = text;
        if !labels.is_empty() {
            shown.push_str(&format!("\n\n↳ {}", labels.join(" · ")));
        }
        if steer {
            chat.push(EntryKind::User, shown);
        } else if chat.backend == Backend::Codex {
            chat.flow.enqueue(shown, input);
            self.flush_agent_queue();
        } else {
            chat.push(EntryKind::User, shown);
            if let Some(session) = &chat.chat {
                session.ask(input);
            }
        }
        self.request_redraw();
    }

    /// 在打开的目录（没有时在当前目录）启动选中的 Agent，`resume` 是要续上的历史会话；失败时
    /// 提示，返回是否启动了。
    fn start_agent_chat(&mut self, resume: Option<&str>) -> bool {
        let Some(proxy) = self.link.proxy.clone() else {
            return false;
        };
        let proxy = std::sync::Mutex::new(proxy);
        let wake = move || {
            if let Ok(proxy) = proxy.lock() {
                let _ = proxy.send_event(UserEvent::Agent);
            }
        };
        let cwd = self.agent_cwd();
        let backend = self.agent.chat.backend;
        // 对话还在（会话停下了）：续上同一个会话，Agent 才记得前面说过什么。
        let continued = (!self.agent.chat.entries.is_empty())
            .then(|| self.agent.chat.session.clone())
            .flatten();
        let resume = resume.or(continued.as_deref());
        let flow = &mut self.agent.chat.flow;
        flow.resume = resume.map(str::to_owned);
        flow.restore_history = resume.is_some() && self.agent.chat.session.is_none();
        let settings = self.agent.chat.settings();
        match Chat::start(backend, &cwd, &settings, resume, wake) {
            Ok(chat) => {
                self.agent.chat.flow.opening = backend == Backend::Codex;
                self.agent.chat.flow.failed = false;
                self.agent.chat.chat = Some(chat);
                true
            }
            Err(e) => {
                self.agent.chat.flow.failed = backend == Backend::Codex;
                let error = e.to_string();
                let message = t!(
                    "agent-chat-start-failed",
                    agent = backend.name(),
                    error = error
                );
                self.agent.chat.push(EntryKind::Error, message.clone());
                self.notify(NoticeKind::Error, message);
                false
            }
        }
    }

    /// 取走 Agent 送来的事件（由 `App::poll_agent` 调用）。
    pub(in crate::app) fn poll_agent_chat(&mut self) {
        let mut events = Vec::new();
        if let Some(chat) = &self.agent.chat.chat {
            while let Some(event) = chat.try_recv() {
                events.push(event);
            }
        }
        for event in events {
            self.agent_chat_event(event);
            if self.agent.chat.chat.is_none() {
                break;
            }
        }
        if !self.agent.chat.flow.waiting.is_empty() {
            self.flush_agent_queue();
        }
    }

    fn agent_chat_event(&mut self, event: Event) {
        let chat = &mut self.agent.chat;
        // 回答、工具、审批、问题、这一轮结束都说明这段思考结束了（模型列表之类不算）。
        if matches!(
            event,
            Event::Text(_)
                | Event::Proposal { .. }
                | Event::ToolActivity { .. }
                | Event::CommandDone { .. }
                | Event::Step { .. }
                | Event::Files(_)
                | Event::Approval(_)
                | Event::Question(_)
                | Event::TurnDone { .. }
                | Event::Error(_)
        ) {
            chat.thought();
        }
        match event {
            Event::Ready { model } => {
                chat.flow.opening = false;
                chat.model = Some(model).filter(|m| !m.is_empty());
            }
            Event::OpenFailed(error) => {
                chat.stop();
                chat.flow.failed = true;
                chat.push(
                    EntryKind::Error,
                    t!("agent-chat-open-failed", error = error),
                );
            }
            Event::InputRejected { input, error } => chat.rejected(input, &error),
            Event::Proposal { id, text, done } => chat.propose(&id, &text, done),
            Event::Models(models) => {
                chat.fresh_models(models);
                self.refresh_agent_menu();
            }
            Event::Mode(mode) => chat.agent_mode = Some(mode),
            Event::Effort(effort) => chat.agent_effort = Some(effort),
            Event::TurnStarted => chat.flow.begin_turn(),
            Event::Text(text) => chat.append_answer(&text),
            Event::Thinking(text) => chat.think(&text),
            Event::ThinkingDone => chat.thought(),
            Event::Question(question) => self.agent_question(question),
            Event::Resolved(id) => chat.resolve_request(&id),
            Event::Compaction(done) => chat.push(
                EntryKind::Note,
                if done {
                    t!("agent-chat-compacted")
                } else {
                    t!("agent-chat-compacting")
                },
            ),
            Event::Review { done, text } => {
                let label = if done {
                    t!("agent-chat-review-ended")
                } else {
                    t!("agent-chat-review-started")
                };
                chat.push(EntryKind::Note, label.to_owned());
                if !text.is_empty() {
                    if done {
                        chat.append_answer(&text);
                        chat.push(EntryKind::Note, String::new());
                    } else {
                        chat.push(EntryKind::Note, text);
                    }
                }
            }
            Event::Hint(text) => chat.push(EntryKind::Note, text),
            Event::ModelRerouted(model) => {
                chat.push(EntryKind::Note, t!("agent-chat-rerouted", model = model))
            }
            Event::McpStartupFailed(server) => chat.push(
                EntryKind::Note,
                t!("agent-chat-mcp-failed", server = server),
            ),
            Event::ElicitationUnsupported => {
                chat.push(EntryKind::Note, t!("agent-chat-elicitation-unsupported"))
            }
            Event::SecretSkipped => chat.push(EntryKind::Note, t!("agent-chat-secret-skipped")),
            Event::ApprovalUnsupported => {
                chat.push(EntryKind::Note, t!("agent-chat-approval-unsupported"));
            }
            // 下一段回答另起：中间可能隔着工具。
            Event::MessageDone => chat.push(EntryKind::Note, String::new()),
            Event::ToolActivity {
                id,
                action,
                outcome,
            } => chat.tool_activity(id, action, outcome),
            Event::CommandDelta { id, delta } => chat.command_delta(&id, &delta),
            Event::CommandDone {
                command,
                exit,
                status,
                output,
            } => chat.tool_activity(
                String::new(),
                winc_agent::chat::ToolAction::Command(command),
                Some(winc_agent::chat::ToolOutcome {
                    exit,
                    status,
                    output,
                }),
            ),
            Event::Step { text, ok, output } => self.agent_step_done(text, ok, &output),
            Event::Files(changes) => self.agent_files_changed(&changes),
            Event::Approval(approval) => chat.approvals.push_back(approval),
            Event::TurnDone { status, error } => {
                chat.finish_commands();
                chat.clear_turn_requests();
                chat.finish_turn(&status);
                match (status.as_str(), error) {
                    ("interrupted", _) => chat.push(EntryKind::Note, t!("agent-chat-interrupted")),
                    (_, Some(error)) => chat.push(
                        EntryKind::Error,
                        t!("agent-chat-turn-failed", error = error),
                    ),
                    _ => {}
                }
            }
            Event::Retrying(error) => {
                let agent = chat.backend.name();
                self.flash(t!("agent-chat-retrying", agent = agent, error = error));
            }
            Event::Error(error) => {
                let message = t!(
                    "agent-chat-error",
                    agent = chat.backend.name(),
                    error = error
                );
                chat.push(EntryKind::Error, message);
            }
            Event::Plan(plan) => chat.set_plan(plan),
            Event::SubAgent { id, title, done } => chat.agent_run(id, title, done),
            Event::Sessions(list) => self.agent_sessions_listed(list),
            // 对话还在时续上的会话：消息已经在对话里了。
            Event::History(past) if chat.entries.is_empty() || chat.flow.restore_history => {
                chat.flow.restore_history = false;
                chat.restore(past);
            }
            Event::History(_) => {}
            Event::Session(id) => {
                chat.session = Some(id.clone());
                let backend = chat.backend;
                self.save_agent_session(Some((backend, id)));
            }
            Event::Exited(error) => {
                chat.flow.failed = chat.flow.opening;
                // 还没建立会话就退出了（例如要续上的会话已经不在）：忘掉记下的会话，免得每次打开
                // 面板都续不上。
                if chat.session.is_none() {
                    self.save_agent_session(None);
                }
                let chat = &mut self.agent.chat;
                let agent = chat.backend.name();
                chat.stop();
                let error = error.unwrap_or_default();
                chat.push(
                    EntryKind::Note,
                    t!("agent-chat-exited", agent = agent, error = error),
                );
            }
        }
        // 只留有内容的说明：「一条回答说完了」时加的空段是分隔。
        let chat = &mut self.agent.chat;
        if chat.entries.len() >= 2 {
            let n = chat.entries.len();
            let both_empty =
                chat.entries[n - 2].text.is_empty() && chat.entries[n - 1].text.is_empty();
            if both_empty {
                chat.entries.pop();
            }
        }
        self.request_redraw();
    }

    /// 答复最前面的审批。
    fn answer_agent_approval(&mut self, decision: Decision) {
        let chat = &mut self.agent.chat;
        if !chat
            .approvals
            .front()
            .is_some_and(|a| a.decisions.contains(&decision))
        {
            return;
        }
        let Some(approval) = chat.approvals.pop_front() else {
            return;
        };
        chat.invalidate_request_hits();
        if !chat
            .chat
            .as_ref()
            .is_some_and(|s| s.approve(&approval.id, decision))
        {
            return;
        }
        let result = match (decision, approval.remember) {
            (Decision::Deny, _) => t!("agent-chat-declined"),
            (Decision::Cancel, _) => t!("agent-chat-turn-cancelled"),
            (Decision::AllowAndRemember, Remember::Session) => t!("agent-chat-allowed-session"),
            (Decision::AllowAndRemember, _) => t!("agent-chat-allowed-always"),
            (Decision::Allow, _) => t!("agent-chat-allowed"),
        };
        let what = approval_text(&approval.what);
        // 允许改的文件改完以后另有工具块，这里只记一句。
        chat.push(EntryKind::Note, format!("{what} · {result}"));
    }

    /// 每帧：设置关掉时停下会话。
    pub(in crate::app) fn agent_chat_tick(&mut self) {
        if self.agent.chat.chat.is_some() && !self.agent_wanted() {
            self.agent.chat.stop();
        }
        self.update_agent_mention();
    }

    /// 滚轮在聊天面板上时滚动对话，返回是否处理了。
    pub(in crate::app) fn agent_chat_wheel(
        &mut self,
        (x, y): (f32, f32),
        delta: winit::event::MouseScrollDelta,
    ) -> bool {
        if !self.agent_chat_shown() || !self.agent.chat.area.contains(x, y) {
            return false;
        }
        let dy = match delta {
            winit::event::MouseScrollDelta::LineDelta(_, lines) => -lines * 3.0 * 20.0,
            winit::event::MouseScrollDelta::PixelDelta(p) => {
                let scale = (self.frame.renderer.as_ref()).map_or(1.0, |r| r.scale());
                -(p.y as f32) / scale
            }
        };
        let chat = &mut self.agent.chat;
        chat.scroll = (chat.scroll + dy).max(0.0);
        chat.follow = false;
        self.request_redraw();
        true
    }

    /// 鼠标下的聊天面板按钮。
    pub(crate) fn agent_chat_hit(&self, x: f32, y: f32) -> Option<ChatHit> {
        if !self.agent_chat_shown() {
            return None;
        }
        let hits = &self.agent.chat.hits;
        hits.iter()
            .find(|(rect, _)| rect.contains(x, y))
            .map(|&(_, hit)| hit)
    }

    /// 在聊天面板里按下：按钮、输入框，其余的地方把焦点给输入框。返回是否处理了。
    pub(in crate::app) fn click_agent_chat(&mut self, x: f32, y: f32) -> bool {
        if self.agent.chat.button.is_some_and(|r| r.contains(x, y)) {
            self.toggle_agent_chat();
            return true;
        }
        if !self.agent_chat_shown() || !self.agent.chat.area.contains(x, y) {
            self.close_agent_menu();
            return false;
        }
        let hit = self.agent_chat_hit(x, y);
        // 菜单开着时，点菜单以外的地方只是关掉它（点别的弹出按钮则换成那个菜单）。
        if !matches!(
            hit,
            Some(ChatHit::Pick(_) | ChatHit::SubPick(_) | ChatHit::Menu(_))
        ) && self.close_agent_menu()
        {
            return true;
        }
        if let Some(hit) = hit {
            if hit != ChatHit::DiscardAll {
                self.agent.chat.confirm_discard = false;
            }
            self.press_agent_chat(hit);
            return true;
        }
        self.agent.chat.confirm_discard = false;
        // 对话上：按在字上开始选字，焦点给输入框（`Ctrl+C` 复制选中的字）。
        if self.agent.chat.transcript.contains(x, y) {
            self.press_agent_text(x, y);
            self.set_focus(Focus::AgentInput);
            self.request_redraw();
            return true;
        }
        self.set_focus(Focus::AgentInput);
        if self.field_at(x, y) == Some(Focus::AgentInput) {
            self.click_field(x, y);
        }
        self.request_redraw();
        true
    }
}

/// 审批要做的事，一句话。
pub(crate) fn approval_text(what: &ApprovalKind) -> String {
    match what {
        ApprovalKind::Permissions { permissions, .. } => {
            use winc_agent::chat::Permission;
            let details: Vec<String> = permissions
                .iter()
                .map(|permission| match permission {
                    Permission::Network => t!("agent-chat-permission-network").to_owned(),
                    Permission::Read(path) => {
                        t!("agent-chat-permission-read", path = path.as_str())
                    }
                    Permission::Write(path) => {
                        t!("agent-chat-permission-write", path = path.as_str())
                    }
                })
                .collect();
            t!(
                "agent-chat-ask-permissions",
                permissions = details.join("\n")
            )
        }
        ApprovalKind::Command { command, .. } => {
            t!("agent-chat-ask-command", command = short_command(command))
        }
        ApprovalKind::Files { changes, .. } => {
            let names: Vec<&str> = changes.iter().map(|c| c.path.as_str()).collect();
            t!(
                "agent-chat-ask-files",
                count = changes.len(),
                names = names.join("、")
            )
        }
        ApprovalKind::Tool { name, detail } => {
            let tool = format!("{name} {detail}");
            t!("agent-chat-ask-tool", tool = tool.trim_end())
        }
    }
}

/// 去掉 Agent 套在命令外面的 shell（`"…\\pwsh.exe" -Command "…"`、`bash -lc '…'`），截短，换行
/// 换成空格，只留真正要跑的命令。
pub(crate) fn short_command(command: &str) -> String {
    let inner = [" -Command ", " -lc ", " -c "]
        .iter()
        .find_map(|flag| command.split_once(flag).map(|(_, rest)| rest))
        .map_or(command, |rest| {
            let rest = rest.trim();
            let quoted = rest.len() >= 2
                && (rest.starts_with('"') && rest.ends_with('"')
                    || rest.starts_with('\'') && rest.ends_with('\''));
            if quoted {
                &rest[1..rest.len() - 1]
            } else {
                rest
            }
        });
    let flat = inner.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(COMMAND_LIMIT) {
        Some((cut, _)) => format!("{}…", &flat[..cut]),
        None => flat,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_wrapper_is_dropped() {
        let pwsh = r#""C:\\Users\\a\\pwsh.exe" -Command "rtk rg -n 'enum CommitGroup' crates""#;
        assert_eq!(short_command(pwsh), "rtk rg -n 'enum CommitGroup' crates");
        assert_eq!(short_command("bash -lc 'cargo test'"), "cargo test");
        assert_eq!(
            short_command("cargo   build\n--release"),
            "cargo build --release"
        );
        assert!(short_command(&"x".repeat(500)).ends_with('…'));
    }

    #[test]
    fn answers_stream_into_one_entry_until_a_break() {
        let mut chat = ChatState::default();
        chat.append_answer("Hel");
        chat.append_answer("lo");
        assert_eq!(chat.entries.len(), 1);
        assert_eq!(chat.entries[0].text, "Hello");
        chat.push(EntryKind::Note, "$ ls");
        chat.append_answer("next");
        assert_eq!(chat.entries.len(), 3);
        assert!(chat.entries[2].revision > chat.entries[0].revision);
    }
}
