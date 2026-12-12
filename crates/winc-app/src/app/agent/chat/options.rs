//! 聊天面板底部工具条上的选项：Agent、权限模式、模型和思考强度，以及顶栏的「更多」菜单。
//!
//! 每个 Agent 各记一份设置（[`Settings`]），换 Agent 时各用各的；改了马上交给运行中的会话
//! （Claude 马上生效，Codex 从下一轮起）。模型列表由 Agent 在会话开始时给出：还没有会话时，打开
//! 模型菜单会先启动会话（只握手，不提问）。
//!
//! 下拉菜单在点的按钮上方弹出，每项一个名字、一句说明，选中的打勾。点菜单外面或按 `Esc` 关掉。
//! 模型和思考强度在同一个菜单里：上面列模型，分隔线下一行「思考强度 高 ›」，点它在旁边弹出
//! 强度的二级菜单。

use cpui_render::Rect;
use winc_agent::chat::{Backend, ModelInfo, Settings};
use winc_i18n::t;

use super::{ChatHit, ChatState};
use crate::app::App;

/// 哪一个下拉菜单。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuKind {
    /// 换 Agent。
    Agent,
    /// 权限模式。
    Mode,
    /// 模型。
    Model,
    /// 思考强度：模型菜单的二级菜单。
    Effort,
    /// 顶栏的「更多」：导出对话……
    More,
    /// 顶栏的历史会话。
    History,
}

/// 菜单里的一项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MenuItem {
    /// 名字。
    pub label: String,
    /// 一句说明；没有时为空。
    pub detail: String,
    /// 是现在选的。
    pub checked: bool,
    /// 右边灰字显示的现值（二级菜单那一行用）；没有时为空。
    pub value: String,
    /// 点它弹出二级菜单，而不是选中。
    pub submenu: bool,
    /// 上面画一条分隔线。
    pub separator: bool,
}

impl MenuItem {
    fn new(label: String, detail: String, checked: bool) -> Self {
        MenuItem {
            label,
            detail,
            checked,
            value: String::new(),
            submenu: false,
            separator: false,
        }
    }
}

/// 开着的下拉菜单。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ChatMenu {
    /// 哪一个。
    pub kind: MenuKind,
    /// 弹出它的按钮。
    pub anchor: Rect,
    /// 各项。
    pub items: Vec<MenuItem>,
    /// 没有项时显示的话（例如「正在加载模型…」）。
    pub empty: String,
    /// 列表底下的一行说明（例如「正在更新」）；没有时为空。
    pub note: String,
    /// 开着的二级菜单（思考强度），锚在弹出它的那一行上。
    pub sub: Option<Box<ChatMenu>>,
}

impl ChatState {
    /// 现在这个 Agent 的设置。
    pub(crate) fn settings(&self) -> Settings {
        self.settings
            .get(&self.backend)
            .cloned()
            .unwrap_or_default()
    }

    fn settings_mut(&mut self) -> &mut Settings {
        self.settings.entry(self.backend).or_default()
    }

    /// 现在的权限模式：选了的，否则 Agent 说的；都没有时为 `None`（用 Agent 自己的设置）。
    pub(crate) fn mode(&self) -> Option<String> {
        self.settings().mode.or_else(|| self.agent_mode.clone())
    }

    /// 现在的模型：选了的、Agent 说的、列表里默认的。
    pub(crate) fn model_info(&self) -> Option<&ModelInfo> {
        let chosen = self.settings().model;
        let id = chosen.as_deref().or(self.model.as_deref());
        (id.and_then(|id| self.models.iter().find(|m| m.id == id)))
            .or_else(|| self.models.iter().find(|m| m.is_default))
    }

    /// 工具条上模型按钮的字：模型名，能选思考强度时后面跟着强度。
    pub(crate) fn model_button(&self) -> String {
        let model = self.model_label();
        match self.effort().filter(|_| self.has_efforts()) {
            Some(effort) => format!("{model} · {}", effort_label(&effort)),
            None => model,
        }
    }

    /// 现在的模型能选思考强度。
    fn has_efforts(&self) -> bool {
        self.model_info().is_some_and(|m| !m.efforts.is_empty())
    }

    /// 模型名。
    pub(crate) fn model_label(&self) -> String {
        match (self.model_info(), self.settings().model, &self.model) {
            (Some(info), _, _) if !info.name.is_empty() => info.name.clone(),
            (_, Some(id), _) => id,
            (_, None, Some(model)) => model.clone(),
            _ => t!("agent-chat-model-default").to_owned(),
        }
    }

    /// 现在的思考强度：选了的、Agent 说的、模型默认的。
    pub(crate) fn effort(&self) -> Option<String> {
        (self.settings().effort)
            .or_else(|| self.agent_effort.clone())
            .or_else(|| self.model_info().and_then(|m| m.default_effort.clone()))
    }
}

/// 权限模式的名字和说明。
pub(crate) fn mode_text(mode: &str) -> (String, String) {
    let (name, detail) = match mode {
        "default" => (t!("agent-mode-default"), t!("agent-mode-default-detail")),
        "plan" => (t!("agent-mode-plan"), t!("agent-mode-plan-detail")),
        "acceptEdits" => (t!("agent-mode-edits"), t!("agent-mode-edits-detail")),
        "bypassPermissions" => (t!("agent-mode-bypass"), t!("agent-mode-bypass-detail")),
        "read-only" => (
            t!("agent-mode-read-only"),
            t!("agent-mode-read-only-detail"),
        ),
        "auto" => (t!("agent-mode-auto"), t!("agent-mode-auto-detail")),
        "full-access" => (t!("agent-mode-full"), t!("agent-mode-full-detail")),
        other => return (other.to_owned(), String::new()),
    };
    (name.to_owned(), detail.to_owned())
}

/// 工具条上权限模式按钮的字。
pub(crate) fn mode_label(mode: Option<&str>) -> String {
    match mode {
        Some(mode) => mode_text(mode).0,
        None => t!("agent-mode-config").to_owned(),
    }
}

/// 思考强度的名字。
pub(crate) fn effort_label(effort: &str) -> String {
    match effort {
        "minimal" => t!("agent-effort-minimal").to_owned(),
        "low" => t!("agent-effort-low").to_owned(),
        "medium" => t!("agent-effort-medium").to_owned(),
        "high" => t!("agent-effort-high").to_owned(),
        other => other.to_owned(),
    }
}

impl App {
    /// 点了工具条或顶栏上弹出菜单的按钮 `kind`（位置 `anchor`）：开着的是它时关掉，否则打开。
    pub(super) fn toggle_agent_menu(&mut self, kind: MenuKind, anchor: Rect) {
        if self
            .agent
            .chat
            .menu
            .as_ref()
            .is_some_and(|m| m.kind == kind)
        {
            self.agent.chat.menu = None;
        } else {
            // 模型列表要有会话才有：先启动（只握手）。
            if kind == MenuKind::Model
                && self.agent.chat.chat.is_none()
                && !self.agent.chat.flow.failed
            {
                self.start_agent_chat(None);
            }
            if kind == MenuKind::History {
                self.list_agent_sessions();
            }
            let (items, empty) = self.agent_menu_items(kind);
            let note = self.agent_menu_note(kind);
            self.agent.chat.menu = Some(ChatMenu {
                kind,
                anchor,
                items,
                empty,
                note,
                sub: None,
            });
        }
        self.request_redraw();
    }

    /// 模型列表到了：开着的模型菜单跟着更新。
    pub(super) fn refresh_agent_menu(&mut self) {
        let Some(kind) = self.agent.chat.menu.as_ref().map(|m| m.kind) else {
            return;
        };
        let (items, empty) = self.agent_menu_items(kind);
        let sub = (self.agent.chat.menu.as_ref())
            .and_then(|m| m.sub.as_ref())
            .map(|s| s.kind)
            .map(|kind| self.agent_menu_items(kind));
        let note = self.agent_menu_note(kind);
        if let Some(menu) = self.agent.chat.menu.as_mut() {
            menu.items = items;
            menu.empty = empty;
            menu.note = note;
            if let (Some(open), Some((items, empty))) = (menu.sub.as_mut(), sub) {
                open.items = items;
                open.empty = empty;
            }
        }
    }

    /// 菜单 `kind` 底下的说明：模型列表还是上次记下的时，注明正在向 Agent 要最新的。
    fn agent_menu_note(&self, kind: MenuKind) -> String {
        let chat = &self.agent.chat;
        if kind == MenuKind::Model
            && !chat.flow.failed
            && !chat.models_fresh
            && !chat.models.is_empty()
        {
            t!("agent-chat-models-updating", agent = chat.backend.name())
        } else {
            String::new()
        }
    }

    /// 点了菜单里弹出二级菜单的那一行（第 `index` 项）：开着时关掉，否则在旁边弹出。
    fn toggle_agent_submenu(&mut self, index: usize) {
        let anchor = self.agent_hit_rect(ChatHit::Pick(index));
        let (items, empty) = self.agent_menu_items(MenuKind::Effort);
        let Some(menu) = self.agent.chat.menu.as_mut() else {
            return;
        };
        menu.sub = match (menu.sub.take(), anchor) {
            (None, Some(anchor)) => Some(Box::new(ChatMenu {
                kind: MenuKind::Effort,
                anchor,
                items,
                empty,
                note: String::new(),
                sub: None,
            })),
            _ => None,
        };
        self.request_redraw();
    }

    /// 菜单 `kind` 的各项，和没有项时的话。
    fn agent_menu_items(&self, kind: MenuKind) -> (Vec<MenuItem>, String) {
        let chat = &self.agent.chat;
        let item = MenuItem::new;
        match kind {
            MenuKind::Agent => {
                let items = (Backend::ALL.iter())
                    .map(|&b| item(b.name().to_owned(), String::new(), b == chat.backend))
                    .collect();
                (items, String::new())
            }
            MenuKind::Mode => {
                let current = chat.mode();
                let mut items: Vec<MenuItem> = (chat.backend.modes().iter())
                    .map(|&m| {
                        let (name, detail) = mode_text(m);
                        item(name, detail, current.as_deref() == Some(m))
                    })
                    .collect();
                // Codex 不说现在的模式：不选时按它自己的配置。
                if chat.backend == Backend::Codex {
                    let detail = t!("agent-mode-config-detail").to_owned();
                    let label = t!("agent-mode-config").to_owned();
                    items.insert(0, item(label, detail, current.is_none()));
                }
                (items, String::new())
            }
            MenuKind::Model => {
                let current = chat.model_info().map(|m| m.id.clone());
                let mut items: Vec<MenuItem> = (chat.models.iter())
                    .map(|m| {
                        let checked = current.as_deref() == Some(m.id.as_str());
                        item(m.name.clone(), m.description.clone(), checked)
                    })
                    .collect();
                // 分隔线下面：思考强度，点开二级菜单。
                if chat.has_efforts() {
                    let mut effort = item(t!("agent-chat-effort").to_owned(), String::new(), false);
                    effort.value = chat.effort().map(|e| effort_label(&e)).unwrap_or_default();
                    effort.submenu = true;
                    effort.separator = true;
                    items.push(effort);
                }
                (items, t!("agent-chat-models-loading").to_owned())
            }
            MenuKind::Effort => {
                let current = chat.effort();
                let efforts = chat
                    .model_info()
                    .map(|m| m.efforts.clone())
                    .unwrap_or_default();
                let items = (efforts.iter())
                    .map(|e| {
                        item(
                            effort_label(e),
                            String::new(),
                            current.as_deref() == Some(e),
                        )
                    })
                    .collect();
                (items, t!("agent-chat-no-efforts").to_owned())
            }
            MenuKind::More => {
                let mut items = vec![item(
                    t!("agent-chat-export").to_owned(),
                    t!("agent-chat-export-detail").to_owned(),
                    false,
                )];
                if chat.backend == Backend::Codex && chat.session.is_some() && !chat.busy() {
                    items.push(item(
                        t!("agent-chat-review").to_owned(),
                        t!("agent-chat-review-detail").to_owned(),
                        false,
                    ));
                    items.push(item(
                        t!("agent-chat-compact").to_owned(),
                        t!("agent-chat-compact-detail").to_owned(),
                        false,
                    ));
                }
                (items, String::new())
            }
            MenuKind::History => {
                let items = (chat.session_items().into_iter())
                    .map(|(title, when)| item(title, when, false))
                    .collect();
                let empty = match chat.sessions {
                    None => t!("agent-chat-sessions-loading"),
                    Some(_) => t!("agent-chat-no-sessions"),
                };
                (items, empty.to_owned())
            }
        }
    }

    /// 选了开着的菜单里的第 `index` 项。
    pub(super) fn pick_agent_menu(&mut self, index: usize) {
        let opens_sub = (self.agent.chat.menu.as_ref())
            .and_then(|m| m.items.get(index))
            .is_some_and(|i| i.submenu);
        if opens_sub {
            self.toggle_agent_submenu(index);
            return;
        }
        let Some(menu) = self.agent.chat.menu.take() else {
            return;
        };
        self.apply_agent_menu(menu.kind, index);
    }

    /// 选了二级菜单里的第 `index` 项：选好就把两级菜单一起关掉。
    pub(super) fn pick_agent_submenu(&mut self, index: usize) {
        let Some(sub) = self.agent.chat.menu.take().and_then(|m| m.sub) else {
            return;
        };
        self.apply_agent_menu(sub.kind, index);
    }

    /// 按菜单 `kind` 的第 `index` 项改设置。
    fn apply_agent_menu(&mut self, kind: MenuKind, index: usize) {
        let chat = &mut self.agent.chat;
        match kind {
            MenuKind::Agent => {
                if let Some(&backend) = Backend::ALL.get(index) {
                    self.switch_agent(backend);
                }
                return;
            }
            MenuKind::Mode => {
                let codex = chat.backend == Backend::Codex;
                let modes = chat.backend.modes();
                // Codex 的第一项是「按配置」。
                let mode = match (codex, index) {
                    (true, 0) => None,
                    (true, i) => modes.get(i - 1).map(|m| (*m).to_owned()),
                    (false, i) => modes.get(i).map(|m| (*m).to_owned()),
                };
                if mode.is_none() && !codex {
                    return;
                }
                // 改了授权范围后，已排队的消息要让用户重新确认发送。
                if chat.settings().mode != mode {
                    chat.flow.pause();
                }
                chat.settings_mut().mode = mode;
            }
            MenuKind::Model => {
                let Some(model) = chat.models.get(index).cloned() else {
                    return;
                };
                let settings = chat.settings_mut();
                settings.model = Some(model.id.clone());
                // 新模型不支持原来的思考强度时改回它的默认。
                if settings
                    .effort
                    .as_ref()
                    .is_some_and(|e| !model.efforts.contains(e))
                {
                    settings.effort = None;
                }
            }
            MenuKind::Effort => {
                let efforts = chat
                    .model_info()
                    .map(|m| m.efforts.clone())
                    .unwrap_or_default();
                let Some(effort) = efforts.get(index).cloned() else {
                    return;
                };
                chat.settings_mut().effort = Some(effort);
            }
            MenuKind::More => {
                if index == 0 {
                    self.export_agent_chat();
                } else if !chat.busy()
                    && let Some(session) = &chat.chat
                {
                    match index {
                        1 => session.review(),
                        2 => session.compact_context(),
                        _ => return,
                    };
                }
                return;
            }
            MenuKind::History => {
                self.resume_agent_session(index);
                return;
            }
        }
        let settings = chat.settings();
        if let Some(session) = &chat.chat {
            session.configure(&settings);
        }
        self.save_agent_choices();
        self.request_redraw();
    }

    /// 点在聊天面板里但不在菜单上：关掉菜单。返回是否关了。
    pub(super) fn close_agent_menu(&mut self) -> bool {
        let closed = self.agent.chat.menu.take().is_some();
        if closed {
            self.request_redraw();
        }
        closed
    }

    /// 弹出菜单的按钮 `hit` 上一帧画在哪。
    pub(super) fn agent_hit_rect(&self, hit: ChatHit) -> Option<Rect> {
        (self.agent.chat.hits.iter())
            .find(|(_, h)| *h == hit)
            .map(|(rect, _)| *rect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, efforts: &[&str], default: bool) -> ModelInfo {
        ModelInfo {
            id: id.into(),
            name: id.to_uppercase(),
            description: String::new(),
            efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
            default_effort: (!efforts.is_empty()).then(|| "medium".to_owned()),
            is_default: default,
        }
    }

    #[test]
    fn the_choice_falls_back_to_what_the_agent_said_then_the_default() {
        let mut chat = ChatState {
            backend: Backend::Codex,
            models: vec![model("a", &["low", "medium"], true), model("b", &[], false)],
            ..Default::default()
        };
        // 没选、Agent 也没说：用默认的模型和它默认的强度。
        assert_eq!(chat.model_label(), "A");
        assert_eq!(chat.effort().as_deref(), Some("medium"));
        assert_eq!(chat.model_button(), "A · 中");
        // Agent 说了。
        chat.model = Some("b".into());
        chat.agent_effort = None;
        assert_eq!(chat.model_label(), "B");
        assert_eq!(chat.model_button(), "B");
        // 选了的优先。
        chat.settings_mut().model = Some("a".into());
        chat.settings_mut().effort = Some("low".into());
        assert_eq!(chat.model_label(), "A");
        assert_eq!(chat.effort().as_deref(), Some("low"));
        // 各 Agent 各一份。
        chat.backend = Backend::Claude;
        assert_eq!(chat.settings(), Settings::default());
        assert_eq!(chat.mode(), None);
    }
}
