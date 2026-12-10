//! 对话里的工具块（运行的命令、读的文件、改的文件……）和本次会话改过的文件。
//!
//! 每个工具一块，收着时一行：标题、结果；点开看输出或差异。改文件的块右边有「差异」，在 Winc 的
//! 差异视图里比较「改之前」和「现在」。「改之前」取这个文件在本次会话里第一次被改之前的内容：
//! Claude 在工具结果里给出原文，Codex 只给差异，用差异从改后的内容倒推。

use std::path::{Path, PathBuf};

use winc_agent::chat::{FileChange, unpatch};
use winc_editor::diff_view::{DiffSide, DiffView};
use winc_i18n::t;

use super::{ChatState, EntryKind, short_command};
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
}

/// 本次会话改过的一个文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionChange {
    /// 文件的完整路径。
    pub path: PathBuf,
    /// 第一次改之前的内容：新建的文件为空；不知道时为 `None`。
    pub original: Option<String>,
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

    /// 记下改过的文件；已经记过的保留第一次的原文。
    fn record_change(&mut self, path: &Path, original: Option<String>) {
        match self.changes.iter_mut().find(|c| c.path == path) {
            Some(change) if change.original.is_none() => change.original = original,
            Some(_) => {}
            None => self.changes.push(SessionChange {
                path: path.to_path_buf(),
                original,
            }),
        }
    }
}

/// 截到 [`DETAIL_LINES`] 行。
fn clip_lines(text: &str) -> String {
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
    for line in diff.lines() {
        if line.starts_with('+') && !line.starts_with("+++") {
            added += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            deleted += 1;
        }
    }
    (added, deleted)
}

impl App {
    /// 命令跑完了。
    pub(super) fn agent_command_done(
        &mut self,
        command: &str,
        exit: Option<i64>,
        status: &str,
        output: &str,
    ) {
        let ok = status != "failed" && status != "declined" && exit.is_none_or(|c| c == 0);
        let result = match (status, exit) {
            ("declined", _) => t!("agent-chat-declined").to_owned(),
            (_, Some(code)) => t!("agent-chat-exit-code", code = code),
            ("failed", None) => t!("agent-chat-failed").to_owned(),
            _ => String::new(),
        };
        self.agent.chat.push_tool(Tool {
            title: format!("$ {}", short_command(command)),
            result,
            ok,
            detail: clip_lines(output),
            diff: false,
            file: None,
            open: false,
        });
    }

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
        });
    }

    /// 改了文件：记下原文，每个文件一块。
    pub(super) fn agent_files_changed(&mut self, changes: &[FileChange]) {
        for change in changes {
            let path = self.agent_change_path(&change.path);
            let original = match &change.original {
                Some(text) => Some(text.clone()),
                // 只有差异：从现在的内容倒推（文件已经改完了）。
                None => std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|now| unpatch(&now, &change.diff)),
            };
            self.agent.chat.record_change(&path, original);
            let verb = match change.kind.as_str() {
                "add" => t!("agent-chat-tool-add"),
                "delete" => t!("agent-chat-tool-delete"),
                _ => t!("agent-chat-tool-update"),
            };
            let (added, deleted) = counts(&change.diff);
            let name = self.agent_display_path(&path);
            self.agent.chat.push_tool(Tool {
                title: format!("{verb} {name}"),
                result: format!("+{added} −{deleted}"),
                ok: true,
                detail: clip_lines(&change.diff),
                diff: true,
                file: Some(path),
                open: false,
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
    pub(super) fn agent_display_path(&self, path: &Path) -> String {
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
        open.unwrap_or_else(|| std::fs::read_to_string(path).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_skip_headers() {
        assert_eq!(counts("--- a\n+++ b\n@@ -1 +1 @@\n-x\n+y\n+z"), (2, 1));
    }

    #[test]
    fn the_first_original_is_kept() {
        let mut chat = ChatState::default();
        let path = Path::new("F:/w/a.rs");
        chat.record_change(path, None);
        chat.record_change(path, Some("v1".into()));
        chat.record_change(path, Some("v2".into()));
        assert_eq!(chat.changes.len(), 1);
        assert_eq!(chat.changes[0].original.as_deref(), Some("v1"));
    }
}
