//! Agent 接入的界面一侧：在内置终端里运行的 Claude Code 通过 IDE 协议连上本窗口。
//!
//! 协议和网络在 `winc-agent` 里；这里只做界面要做的事：
//!
//! - 按设置 `agent.enabled` 启动或停止本窗口的服务（[`App::sync_agent`]），把端口注入新开的终端
//!   （[`terminal_env`]），`claude` 启动时就连上来；
//! - 每帧绘制前推送当前文件、光标和选中的文字（[`App::agent_tick`]）；
//! - 处理 `claude` 的工具调用（[`App::poll_agent`]）：打开文件、取诊断、查询和保存文档，以及
//!   `openDiff`：把它提议的修改在差异标签里打开，用户点提示上的「接受」或关掉标签（拒绝）后
//!   才答复它。
//!
//! 默认关闭；关闭时不监听端口、不写锁文件，终端的环境也不变。

pub(crate) mod chat;

use std::path::{Path, PathBuf};

use winc_agent::{Call, EditorTab, Options, Reply, Request, RequestKey, Selection, Server};
use winc_editor::DocumentId;
use winc_editor::diff_view::{DiffSide, DiffView};
use winc_i18n::t;

use super::lifecycle::notice::{NoticeAction, NoticeKey, NoticeKind};
use super::{App, UserEvent};

/// `claude` 据此直接连接的端口变量。
pub(crate) const PORT_ENV: &str = "CLAUDE_CODE_SSE_PORT";
/// 告诉 `claude` 它运行在支持 IDE 协议的终端里。
pub(crate) const ENABLE_ENV: &str = "ENABLE_IDE_INTEGRATION";

/// 差异标签里的 Agent 名字。
const AGENT_NAME: &str = "Claude Code";

/// 选中的文字最多推送这么多字符：再多 `claude` 也只会截断，推送整段只是白白复制。
const SELECTION_LIMIT: usize = 100_000;

/// 新开终端要加的环境变量；没有端口时什么也不加。
pub(crate) fn terminal_env(port: Option<u16>) -> Vec<(Vec<u8>, Vec<u8>)> {
    let Some(port) = port else {
        return Vec::new();
    };
    vec![
        (PORT_ENV.as_bytes().to_vec(), port.to_string().into_bytes()),
        (ENABLE_ENV.as_bytes().to_vec(), b"true".to_vec()),
    ]
}

/// 本窗口的 Agent 接入状态。
#[derive(Debug, Default)]
pub(crate) struct AgentState {
    /// 运行中的服务；关闭时为 `None`。
    server: Option<Server>,
    /// 启动失败过：同样的条件下不再每帧重试，设置重新打开时再试。
    failed: bool,
    /// 最近推送过的选区的依据：（文档，版本，选区起止）。没变就不重新整理选区。
    last_selection: Option<(DocumentId, u64, usize, usize)>,
    /// 等待用户审查的差异，最新的在末尾。
    diffs: Vec<PendingDiff>,
    /// 右侧辅助栏的 Agent 聊天，见 [`chat`]。
    pub(crate) chat: chat::ChatState,
}

/// 一个等待审查的 `openDiff`。
#[derive(Debug)]
struct PendingDiff {
    /// 答复时交回。
    key: RequestKey,
    /// 差异标签的文档。
    doc: DocumentId,
    /// `claude` 给的标签名，`close_tab` 用它指明标签。
    tab_name: String,
    /// 文件名，用于提示。
    name: String,
    /// 提议的新内容。
    contents: String,
}

impl App {
    /// 是否应当运行 Agent 接入：设置打开，且有事件循环（测试中没有，不监听端口、不写锁文件）。
    pub(crate) fn agent_wanted(&self) -> bool {
        self.config.agent_enabled == Some(true) && self.link.proxy.is_some()
    }

    /// 写进锁文件的工作区：本窗口打开的本机目录。`claude` 用它判断是否在这个窗口的项目里。
    fn agent_folders(&self) -> Vec<PathBuf> {
        (self.editor.root())
            .filter(|root| !winc_backend::is_remote(root))
            .map(Path::to_path_buf)
            .into_iter()
            .collect()
    }

    /// 按设置启动或停止服务，开着时更新工作区。设置页切换开关后调用。
    pub(in crate::app) fn sync_agent(&mut self) {
        if !self.agent_wanted() {
            self.agent.failed = false;
            if self.agent.server.is_some() {
                self.reject_all_agent_diffs();
                self.agent.server = None;
                self.agent.last_selection = None;
            }
            return;
        }
        let folders = self.agent_folders();
        if let Some(server) = &self.agent.server {
            server.set_folders(folders);
            return;
        }
        if self.agent.failed {
            return;
        }
        let Some(proxy) = self.link.proxy.clone() else {
            return;
        };
        let proxy = std::sync::Mutex::new(proxy);
        let options = Options {
            folders,
            ide_name: "Winc".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        };
        let wake = move || {
            if let Ok(proxy) = proxy.lock() {
                let _ = proxy.send_event(UserEvent::Agent);
            }
        };
        match Server::start(options, wake) {
            Ok(server) => self.agent.server = Some(server),
            Err(e) => {
                self.agent.failed = true;
                let error = e.to_string();
                self.notify(NoticeKind::Error, t!("agent-start-failed", error = error));
            }
        }
    }

    /// 新开终端时注入的端口；设置关闭或服务没能启动时为 `None`。
    pub(in crate::app) fn agent_port(&mut self) -> Option<u16> {
        if self.config.agent_enabled != Some(true) {
            return None;
        }
        self.sync_agent();
        self.agent.server.as_ref().map(Server::port)
    }

    /// 每帧绘制前：服务开着时推送选区的变化、发现已关掉的差异标签（视为拒绝）。
    pub(in crate::app) fn agent_tick(&mut self) {
        self.agent_chat_tick();
        if self.agent.server.is_none() {
            // 设置是在设置页以外改的（直接编辑配置文件）：开着的服务随之停下。
            return;
        }
        if !self.agent_wanted() {
            self.sync_agent();
            return;
        }
        self.push_agent_selection();
        let closed: Vec<usize> = (self.agent.diffs.iter().enumerate())
            .filter(|(_, d)| self.editor.index_of(d.doc).is_none())
            .map(|(i, _)| i)
            .rev()
            .collect();
        if closed.is_empty() {
            return;
        }
        for i in closed {
            let diff = self.agent.diffs.remove(i);
            self.answer_agent(diff.key, Reply::DiffRejected(diff.tab_name));
            self.flash(t!("agent-diff-rejected", name = diff.name.as_str()));
        }
        self.show_agent_notice();
    }

    /// 当前选区与上次推送的不同时推送给 `claude`。
    fn push_agent_selection(&mut self) {
        let Some(doc) = self.editor.active() else {
            return;
        };
        let key = (
            doc.id,
            doc.revision,
            doc.selection.from(),
            doc.selection.to(),
        );
        if self.agent.last_selection == Some(key) {
            return;
        }
        self.agent.last_selection = Some(key);
        let selection = self.agent_selection();
        if let Some(server) = &self.agent.server {
            server.set_selection(selection);
        }
    }

    /// 当前标签的选区；不是有路径的文本文件时为 `None`。
    fn agent_selection(&self) -> Option<Selection> {
        let doc = self.editor.active()?;
        if doc.diff.is_some() || doc.log.is_some() || doc.terminal {
            return None;
        }
        let path = doc.path.clone()?;
        let rope = doc.text().rope()?;
        let len = rope.len_chars();
        let (from, to) = (doc.selection.from().min(len), doc.selection.to().min(len));
        let text = rope.slice(from..to.min(from + SELECTION_LIMIT)).to_string();
        Some(Selection {
            path,
            text,
            start: position(rope, from),
            end: position(rope, to),
        })
    }

    /// 处理 `claude` 发来的请求。
    pub(in crate::app) fn poll_agent(&mut self) {
        let mut requests = Vec::new();
        if let Some(server) = &self.agent.server {
            while let Some(request) = server.try_recv() {
                requests.push(request);
            }
        }
        for request in requests {
            self.agent_request(request);
        }
        self.poll_agent_chat();
        self.request_redraw();
    }

    fn agent_request(&mut self, Request { key, call }: Request) {
        let reply = match call {
            Call::OpenFile {
                path,
                start_text,
                end_text,
            } => {
                let path = self.agent_path(path);
                self.agent_open_file(&path, start_text, end_text);
                Reply::Opened(path)
            }
            Call::OpenDiff {
                old_path,
                new_path,
                contents,
                tab_name,
            } => {
                let (old_path, new_path) = (self.agent_path(old_path), self.agent_path(new_path));
                match self.agent_open_diff(key.clone(), &old_path, &new_path, contents, tab_name) {
                    // 用户审查后再答复。
                    Ok(()) => return,
                    Err(message) => Reply::Error(message),
                }
            }
            Call::OpenEditors => Reply::Editors(self.agent_editors()),
            Call::Diagnostics { path } => {
                let path = path.map(|p| self.agent_path(p));
                Reply::Diagnostics(self.agent_diagnostics(path.as_deref()))
            }
            Call::CheckDirty { path } => {
                let path = self.agent_path(path);
                let doc = self.agent_document(&path);
                Reply::Dirty {
                    dirty: doc
                        .is_some_and(|id| self.editor.document(id).is_some_and(|d| d.is_dirty())),
                    open: doc.is_some(),
                    path,
                }
            }
            Call::Save { path } => {
                let path = self.agent_path(path);
                let doc = self.agent_document(&path);
                if let Some(id) = doc {
                    self.save_documents(&[id]);
                }
                Reply::Saved {
                    saved: doc.is_some(),
                    path,
                }
            }
            Call::CloseTab { tab_name } => {
                let found = self.agent.diffs.iter().position(|d| d.tab_name == tab_name);
                if let Some(i) = found {
                    // 关标签不等于拒绝：`claude` 收到答复后才会来关，这里只是收拾。
                    let diff = self.agent.diffs.remove(i);
                    self.answer_agent(diff.key, Reply::DiffRejected(diff.tab_name));
                    self.close_documents(&[diff.doc]);
                    self.show_agent_notice();
                }
                Reply::TabClosed
            }
            Call::CloseAllDiffTabs => {
                let n = self.agent.diffs.len();
                self.reject_all_agent_diffs();
                Reply::DiffTabsClosed(n)
            }
        };
        self.answer_agent(key, reply);
    }

    fn answer_agent(&self, key: RequestKey, reply: Reply) {
        if let Some(server) = &self.agent.server {
            server.reply(key, reply);
        }
    }

    /// 相对路径按本窗口的目录解析。
    fn agent_path(&self, path: PathBuf) -> PathBuf {
        match (path.is_relative(), self.editor.root()) {
            (true, Some(root)) => root.join(path),
            _ => path,
        }
    }

    /// 打开着 `path` 的文本文档。
    fn agent_document(&self, path: &Path) -> Option<DocumentId> {
        (self.editor.documents.iter())
            .filter(|d| d.diff.is_none() && !d.terminal)
            .find(|d| {
                d.path
                    .as_deref()
                    .is_some_and(|p| p == path || winc_editor::same_folder(p, path))
            })
            .map(|d| d.id)
    }

    fn agent_editors(&self) -> Vec<EditorTab> {
        let active = self.editor.active().map(|d| d.id);
        (self.editor.documents.iter())
            .filter(|d| d.diff.is_none() && !d.terminal)
            .filter_map(|d| {
                Some(EditorTab {
                    path: d.path.clone()?,
                    active: Some(d.id) == active,
                    dirty: d.is_dirty(),
                    language: d.highlighter.language().id.to_owned(),
                })
            })
            .collect()
    }

    /// 打开文件；给了 `start_text` 时选中从它开始、到 `end_text` 结束的文字。
    fn agent_open_file(&mut self, path: &Path, start: Option<String>, end: Option<String>) {
        let Some(start) = start else {
            self.open_path(path);
            return;
        };
        self.open_path_then(path, move |app| {
            let Some(rope) = app.editor.active().and_then(|d| d.text().rope()) else {
                return;
            };
            let text = rope.to_string();
            let Some(from) = text.find(&start) else {
                return;
            };
            let to = match end {
                Some(end) => text[from..].find(&end).map(|i| from + i + end.len()),
                None => None,
            }
            .unwrap_or(from + start.len());
            let (from, to) = (rope.byte_to_char(from), rope.byte_to_char(to));
            let line = rope.char_to_line(from);
            app.jump_to(line, from - rope.line_to_char(line), to - from);
        });
    }

    /// 在差异标签中打开 `claude` 提议的修改：左侧是 `old_path` 现在的内容（编辑器中打开着时
    /// 含未保存的修改），右侧是提议的内容。
    fn agent_open_diff(
        &mut self,
        key: RequestKey,
        old_path: &Path,
        new_path: &Path,
        contents: String,
        tab_name: String,
    ) -> Result<(), String> {
        let name = winc_editor::display_name(new_path).into_owned();
        let old_text = match self
            .agent_document(old_path)
            .and_then(|id| self.editor.document(id))
        {
            Some(doc) => doc
                .text()
                .rope()
                .map(ToString::to_string)
                .unwrap_or_default(),
            // 新文件还不存在：左侧为空。
            None => winc_backend::fs::read_to_string(old_path).unwrap_or_default(),
        };
        if (old_text.len().max(contents.len()) as u64) > winc_editor::LARGE_FILE {
            return Err(t!("agent-diff-too-large", name = name.as_str()));
        }
        // 同名的标签会被替换：先答复它原来等着的请求。
        let tab_name = match tab_name.is_empty() {
            true => format!("{AGENT_NAME}: {name}"),
            false => tab_name,
        };
        if let Some(i) = self.agent.diffs.iter().position(|d| d.tab_name == tab_name) {
            let old = self.agent.diffs.remove(i);
            self.answer_agent(old.key, Reply::DiffRejected(old.tab_name));
        }
        let language = winc_syntax::detect(&name);
        let old = DiffSide::new(
            t!("agent-diff-side-current", name = name.as_str()),
            &old_text,
            None,
            language,
        );
        let new = DiffSide::new(
            t!("agent-diff-side-proposed", name = name.as_str()),
            &contents,
            None,
            language,
        );
        let index = self.show_compare(&tab_name, DiffView::new(old, new));
        let doc = self.editor.documents[index].id;
        self.agent.diffs.push(PendingDiff {
            key,
            doc,
            tab_name,
            name,
            contents,
        });
        self.show_agent_notice();
        Ok(())
    }

    /// 接受差异标签 `doc` 里提议的修改：答复 `claude`（由它写入文件），关掉标签。
    pub(in crate::app) fn agent_accept(&mut self, doc: DocumentId) {
        let Some(i) = self.agent.diffs.iter().position(|d| d.doc == doc) else {
            return;
        };
        let diff = self.agent.diffs.remove(i);
        self.answer_agent(diff.key, Reply::DiffAccepted(diff.contents));
        self.close_documents(&[diff.doc]);
        self.notify(
            NoticeKind::Done,
            t!("agent-diff-accepted", name = diff.name.as_str()),
        );
        self.show_agent_notice();
    }

    /// 常驻提示显示最新一个等待审查的差异；没有时收起。
    fn show_agent_notice(&mut self) {
        let Some(diff) = self.agent.diffs.last() else {
            self.dismiss_notice(NoticeKey::Agent);
            return;
        };
        let message = format!(
            "{}\n{}",
            t!(
                "agent-diff-pending",
                agent = AGENT_NAME,
                name = diff.name.as_str()
            ),
            t!("agent-diff-pending-hint"),
        );
        let action = NoticeAction::AgentAccept(diff.doc);
        self.pin_notice(NoticeKey::Agent, message, action);
    }

    /// 拒绝全部等待审查的差异并关掉它们的标签。
    fn reject_all_agent_diffs(&mut self) {
        let diffs = std::mem::take(&mut self.agent.diffs);
        let docs: Vec<DocumentId> = diffs.iter().map(|d| d.doc).collect();
        for diff in diffs {
            self.answer_agent(diff.key, Reply::DiffRejected(diff.tab_name));
        }
        self.close_documents(&docs);
        self.dismiss_notice(NoticeKey::Agent);
    }

    /// 把当前文件（有选区时连同选中的行）引用进 `claude` 的对话（`at_mentioned`）。
    pub(in crate::app) fn agent_mention(&mut self) {
        let Some(selection) = self.agent_selection() else {
            self.flash(t!("agent-mention-none"));
            return;
        };
        let Some(server) = self.agent.server.as_ref().filter(|s| s.clients() > 0) else {
            self.flash(t!("agent-mention-no-client"));
            return;
        };
        let lines = (selection.start != selection.end)
            .then_some((selection.start.line, selection.end.line));
        server.at_mention(&selection.path, lines);
        let name = winc_editor::display_name(&selection.path).into_owned();
        self.flash(t!("agent-mention-sent", name = name.as_str()));
    }
}

/// 字符位置 `at` 的行和列（列按 UTF-16 计，与 LSP 和 VS Code 一致）。
fn position(rope: &ropey::Rope, at: usize) -> winc_agent::Position {
    let line = rope.char_to_line(at);
    let column = rope.char_to_utf16_cu(at) - rope.char_to_utf16_cu(rope.line_to_char(line));
    winc_agent::Position {
        line: u32::try_from(line).unwrap_or(u32::MAX),
        character: u32::try_from(column).unwrap_or(u32::MAX),
    }
}
