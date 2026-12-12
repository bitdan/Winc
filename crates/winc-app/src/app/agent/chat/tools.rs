//! 对话里的工具块（运行的命令、读的文件、改的文件……）和本次会话改过的文件。
//!
//! 每个工具一块，收着时一行：标题、结果；点开看输出或差异。改文件的块右边有「差异」，在 Winc 的
//! 差异视图里比较「改之前」和「现在」。「改之前」取这个文件在本次会话里第一次被改之前的内容：
//! Claude 在工具结果里给出原文，Codex 只给差异，用差异从改后的内容倒推。

use std::path::{Path, PathBuf};

use winc_agent::chat::{FileChange, unpatch};
use winc_backend::fs;
use winc_editor::diff_view::{DiffSide, DiffView};
use winc_i18n::t;

use super::{ChatState, EntryKind};
use crate::app::App;

/// 工具块的输出最多显示这么多行。
const DETAIL_LINES: usize = 200;

/// 一个工具块。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tool {
    /// 标题：`$ cargo test`、`Read src/a.rs`、`修改 src/a.rs`。
    pub title: String,
    /// 结果：退出码、`+3 −1`、失败……
    pub result: String,
    /// 是否成功。
    pub ok: bool,
    /// 点开后显示的内容：输出或差异。
    pub detail: String,
    /// `detail` 是差异（加的行、删的行着色）。
    pub diff: bool,
    /// 改的文件：块上有「差异」按钮。
    pub file: Option<PathBuf>,
    /// 点开了。
    pub open: bool,
    /// 这是思考过程（点开是思考的内容，按文字排而不是按代码）。
    pub thinking: bool,
}

/// 本次会话改过的一个文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionChange {
    /// 文件的完整路径。
    pub path: PathBuf,
    /// 第一次改之前的内容：新建的文件为空；不知道时为 `None`。
    pub original: Option<String>,
    /// 本次会话里加了几行、删了几行（各次改动的差异相加）。
    pub added: usize,
    pub deleted: usize,
    /// 这个文件是本次会话新建的。
    pub created: bool,
    /// 最近一次写入后的磁盘状态。无法核实或两次改动不连续时为 `None`，禁止丢弃。
    after: Option<FileSnapshot>,
}

/// 空文件、已删除的文件和无法读取的文件必须区分开。
#[derive(Debug, Clone, PartialEq, Eq)]
enum FileSnapshot {
    Text(String),
    Missing,
}

impl FileSnapshot {
    fn read(path: &Path) -> Option<Self> {
        match fs::symlink_metadata(path) {
            Ok(info) if info.is_file() => fs::read_to_string(path).ok().map(Self::Text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Self::Missing),
            _ => None,
        }
    }
}

impl ChatState {
    /// 在对话末尾加一个工具块。
    pub(super) fn push_tool(&mut self, tool: Tool) {
        let title = tool.title.clone();
        self.push(EntryKind::Tool, title);
        if let Some(last) = self.entries.last_mut() {
            last.tool = Some(Box::new(tool));
        }
    }

    /// 记下改过的文件；已经记过的保留第一次的原文，行数累加。
    fn record_change(&mut self, path: &Path, edit: &FileChange, (added, deleted): (usize, usize)) {
        let after = FileSnapshot::read(path).filter(|state| match state {
            FileSnapshot::Missing => edit.kind == "delete",
            FileSnapshot::Text(_) if edit.kind == "delete" => false,
            FileSnapshot::Text(text) => match (&edit.written, &edit.original) {
                (Some(written), _) => written == text,
                (None, _) if edit.kind == "add" => false,
                // 同时拿到原文和补丁时，补丁以外的内容也必须对得上。
                (None, Some(original)) if edit.diff.starts_with("@@ ") => {
                    unpatch(text, &edit.diff).as_ref() == Some(original)
                }
                _ => true,
            },
        });
        let original = edit.original.clone().or_else(|| {
            let now = match after.as_ref()? {
                FileSnapshot::Text(text) => text.as_str(),
                FileSnapshot::Missing => "",
            };
            unpatch(now, &edit.diff)
        });
        let created = edit.kind == "add" && edit.original.as_deref() == Some("");
        match self.changes.iter_mut().find(|c| c.path == path) {
            Some(change) => {
                // 用户可能在两次 Agent 写入中间保存过。后来的写入不能抹掉这个冲突。
                let continuous = match &change.after {
                    Some(FileSnapshot::Text(text)) => !created && original.as_ref() == Some(text),
                    Some(FileSnapshot::Missing) => created,
                    None => false,
                };
                change.after = if continuous { after } else { None };
                change.added += added;
                change.deleted += deleted;
            }
            None => self.changes.push(SessionChange {
                path: path.to_path_buf(),
                created,
                original,
                after,
                added,
                deleted,
            }),
        }
        self.confirm_discard = false;
    }
}

/// 截到 [`DETAIL_LINES`] 行。
pub(super) fn clip_lines(text: &str) -> String {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    if lines.len() <= DETAIL_LINES {
        return lines.join("\n");
    }
    let more = lines.len() - DETAIL_LINES;
    format!(
        "{}\n{}",
        lines[..DETAIL_LINES].join("\n"),
        t!("agent-chat-more-lines", count = more)
    )
}

/// 差异里加了几行、删了几行。
fn counts(diff: &str) -> (usize, usize) {
    let mut added = 0;
    let mut deleted = 0;
    // 统一格式只统计段内的行，整文件新增和删除没有文件头。
    let mut content = !diff.lines().any(|line| line.starts_with("@@ "));
    for line in diff.lines() {
        if line.starts_with("@@ ") {
            content = true;
        } else if content && line.starts_with('+') {
            added += 1;
        } else if content && line.starts_with('-') {
            deleted += 1;
        }
    }
    (added, deleted)
}

impl App {
    /// 用完了一个别的工具。
    pub(super) fn agent_step_done(&mut self, text: String, ok: bool, output: &str) {
        let result = if ok {
            String::new()
        } else {
            t!("agent-chat-failed").to_owned()
        };
        self.agent.chat.push_tool(Tool {
            title: text,
            result,
            ok,
            detail: clip_lines(output),
            diff: false,
            file: None,
            open: false,
            thinking: false,
        });
    }

    /// 改了文件：记下原文，每个文件一块。
    pub(super) fn agent_files_changed(&mut self, changes: &[FileChange]) {
        for change in changes {
            let path = self.agent_change_path(&change.path);
            let (added, deleted) = counts(&change.diff);
            self.agent
                .chat
                .record_change(&path, change, (added, deleted));
            let verb = match change.kind.as_str() {
                "add" => t!("agent-chat-tool-add"),
                "delete" => t!("agent-chat-tool-delete"),
                _ => t!("agent-chat-tool-update"),
            };
            let name = self.agent_display_path(&path);
            self.agent.chat.push_tool(Tool {
                title: format!("{verb} {name}"),
                result: format!("+{added} −{deleted}"),
                ok: true,
                detail: clip_lines(&change.diff),
                diff: true,
                file: Some(path),
                open: false,
                thinking: false,
            });
        }
    }

    /// Agent 给的路径（可能是相对于工作目录的）对应的完整路径。
    fn agent_change_path(&self, path: &str) -> PathBuf {
        let path = PathBuf::from(path);
        if path.is_absolute() {
            return path;
        }
        let root = (self.editor.root().map(Path::to_path_buf))
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        root.join(path)
    }

    /// 写在界面上的路径：工作目录里的写相对路径。
    pub(crate) fn agent_display_path(&self, path: &Path) -> String {
        let shown = self
            .editor
            .root()
            .and_then(|root| path.strip_prefix(root).ok())
            .unwrap_or(path);
        shown.display().to_string()
    }

    /// 点开或收起第 `index` 段的工具块。
    pub(super) fn toggle_agent_tool(&mut self, index: usize) {
        let chat = &mut self.agent.chat;
        chat.next_revision += 1;
        let revision = chat.next_revision;
        if let Some(entry) = chat.entries.get_mut(index)
            && let Some(tool) = entry.tool.as_mut()
        {
            tool.open = !tool.open;
            entry.revision = revision;
            // 点开最后一块时不要被「跟着最新内容」拉走。
            chat.follow = false;
        }
        self.request_redraw();
    }

    /// 在差异视图里比较第 `index` 段改的文件：本次会话改之前和现在。
    pub(super) fn open_agent_tool_diff(&mut self, index: usize) {
        let chat = &self.agent.chat;
        let Some(path) = (chat.entries.get(index))
            .and_then(|e| e.tool.as_ref())
            .and_then(|tool| tool.file.clone())
        else {
            return;
        };
        self.open_agent_change(&path);
    }

    /// 在差异视图里比较 `path` 在本次会话里改之前和现在的内容。
    pub(in crate::app) fn open_agent_change(&mut self, path: &Path) {
        let original = (self.agent.chat.changes.iter())
            .find(|c| c.path == path)
            .and_then(|c| c.original.clone());
        let name = winc_editor::display_name(path).into_owned();
        let Some(original) = original else {
            self.flash(t!("agent-chat-no-original", name = name.as_str()));
            return;
        };
        let now = self.agent_current_text(path);
        let language = winc_syntax::detect(&name);
        let old = DiffSide::new(
            t!("agent-chat-side-before", name = name.as_str()),
            &original,
            None,
            language,
        );
        let new = DiffSide::new(
            t!("agent-chat-side-now", name = name.as_str()),
            &now,
            None,
            language,
        );
        let title = t!("agent-chat-diff-title", name = name.as_str());
        self.show_compare(&title, DiffView::new(old, new));
    }

    /// 文件现在的内容：编辑器里打开着时取编辑器里的（可能还没保存），否则读磁盘；文件不在了时
    /// 为空。
    pub(in crate::app) fn agent_current_text(&self, path: &Path) -> String {
        let open = (self.editor.documents.iter())
            .find(|doc| doc.path.as_deref() == Some(path))
            .and_then(|doc| doc.text().rope().map(ToString::to_string));
        open.unwrap_or_else(|| winc_backend::fs::read_to_string(path).unwrap_or_default())
    }
}

impl App {
    /// 保留第 `index` 个改动：从列表里拿掉，文件不动。
    pub(super) fn keep_agent_change(&mut self, index: usize) {
        let chat = &mut self.agent.chat;
        if index < chat.changes.len() {
            chat.changes.remove(index);
        }
        chat.confirm_discard = false;
        self.request_redraw();
    }

    /// 全部保留。
    pub(super) fn keep_agent_changes(&mut self) {
        let chat = &mut self.agent.chat;
        chat.changes.clear();
        chat.confirm_discard = false;
        self.request_redraw();
    }

    /// 只丢弃能确认是 Agent 写入的改动，跳过的文件留在列表里。
    pub(super) fn discard_agent_change(&mut self, index: usize) -> bool {
        let Some(change) = self.agent.chat.changes.get(index) else {
            return false;
        };
        let name = self.agent_display_path(&change.path);
        let document_path = self.editor.document_path(&change.path);
        if self
            .editor
            .documents
            .iter()
            .any(|doc| doc.path.as_deref() == Some(document_path.as_path()) && doc.is_dirty())
        {
            self.flash(t!("agent-chat-discard-unsaved", name = name.as_str()));
            return false;
        }
        let Some(original) = &change.original else {
            self.flash(t!("agent-chat-no-original", name = name.as_str()));
            return false;
        };
        let (Some(after), Some(now)) = (&change.after, FileSnapshot::read(&change.path)) else {
            self.flash(t!("agent-chat-discard-unverified", name = name.as_str()));
            return false;
        };
        if *after != now {
            self.flash(t!("agent-chat-discard-changed", name = name.as_str()));
            return false;
        }
        let result = match (change.created, after) {
            (true, FileSnapshot::Text(_)) => fs::remove_file(&change.path),
            (true, FileSnapshot::Missing) => Ok(()),
            // 即使在检查之后又有人创建了同名文件，也不能覆盖。
            (false, FileSnapshot::Missing) => fs::create_new(&change.path, original.as_bytes()),
            (false, FileSnapshot::Text(_)) => {
                fs::save(&change.path, &fs::SaveOptions::default(), |out| {
                    out.write_all(original.as_bytes())
                })
                .map(|_| ())
                .map_err(std::io::Error::other)
            }
        };
        // 已打开的干净文档由文件监视重新读取。
        match result {
            Ok(()) => {
                self.agent.chat.changes.remove(index);
                self.request_redraw();
                true
            }
            Err(e) => {
                let error = e.to_string();
                self.flash(t!(
                    "agent-chat-discard-failed",
                    name = name.as_str(),
                    error = error
                ));
                false
            }
        }
    }

    /// 「全部丢弃」：第一次点只是要求确认，再点一次才丢弃。
    pub(super) fn discard_agent_changes(&mut self) {
        if !self.agent.chat.confirm_discard {
            self.agent.chat.confirm_discard = true;
            self.request_redraw();
            return;
        }
        self.agent.chat.confirm_discard = false;
        let mut index = 0;
        while index < self.agent.chat.changes.len() {
            if !self.discard_agent_change(index) {
                index += 1;
            }
        }
        self.request_redraw();
    }

    /// 在差异视图里看第 `index` 个改动。
    pub(super) fn open_agent_change_at(&mut self, index: usize) {
        if let Some(path) = self.agent.chat.changes.get(index).map(|c| c.path.clone()) {
            self.open_agent_change(&path);
        }
    }
}

#[cfg(test)]
mod discard_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_skip_headers() {
        assert_eq!(counts("--- a\n+++ b\n@@ -1 +1 @@\n-x\n+y\n+z"), (2, 1));
        assert_eq!(counts("@@ -1 +1 @@\n---comment\n+++i"), (1, 1));
        assert_eq!(counts("+++i\n+"), (2, 0));
    }
}
