//! 输入框里的 `@文件`：输入 `@` 后弹出文件补全，选中的文件成为输入框上方的附件标签，文件夹则
//! 接着往里补全。候选来自三处：
//! - 快速打开的文件表（按查询打分；它不收 Git 忽略的文件）；
//! - 查询里带 `/` 时，直接列出磁盘上那个目录（忽略的文件、文件夹也在）；
//! - 打开着的标签。
//!
//! 手写的 `@相对路径` 发送时也照样列在问题后面，Agent 自己去读。

use std::path::{Path, PathBuf};

use winit::keyboard::{Key, NamedKey};

use crate::app::{App, Focus};

/// 补全最多列出几个文件。
pub(crate) const MENTION_ROWS: usize = 8;

/// 正在补全的 `@`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mention {
    /// `@` 在输入框文字里的字节位置。
    pub start: usize,
    /// `@` 之后、光标之前的文字。
    pub query: String,
    /// 候选。
    pub results: Vec<Candidate>,
    /// 选中的候选。
    pub selected: usize,
}

/// 一个补全候选。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    /// 显示的相对路径（以 `/` 分隔，文件夹以 `/` 结尾）。
    pub shown: String,
    /// 完整路径。
    pub path: PathBuf,
    /// 是文件夹。
    pub dir: bool,
    /// 不在快速打开的文件表里（例如 Git 忽略的文件）。
    pub extra: bool,
}

/// 光标前正在写的 `@查询`：`@` 在开头或空白之后，`@` 到光标之间没有空白。返回 `@` 的位置和
/// 查询。
pub(crate) fn mention_query(text: &str, caret: usize) -> Option<(usize, &str)> {
    let before = text.get(..caret)?;
    let at = before.rfind('@')?;
    let query = &before[at + 1..];
    if query.contains(char::is_whitespace) {
        return None;
    }
    let lead = &before[..at];
    if !lead.is_empty() && !lead.ends_with(char::is_whitespace) {
        return None;
    }
    Some((at, query))
}

/// 文字里写到的 `@路径`（`@` 在开头或空白之后），按出现的先后，不重复。
pub(crate) fn mentioned(text: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for word in text.split_whitespace() {
        if let Some(path) = word.strip_prefix('@')
            && !path.is_empty()
            && !out.contains(&path)
        {
            out.push(path);
        }
    }
    out
}

impl App {
    /// 每帧：按光标前的文字更新补全。
    pub(in crate::app) fn update_agent_mention(&mut self) {
        if self.focus != Focus::AgentInput || !self.agent_chat_shown() {
            self.agent.chat.mention = None;
            return;
        }
        let field = &self.agent.chat.input;
        let Some((start, query)) = mention_query(field.text(), field.caret()) else {
            self.agent.chat.mention = None;
            self.agent.chat.mention_closed = None;
            return;
        };
        if self.agent.chat.mention_closed == Some(start) {
            return;
        }
        let same = (self.agent.chat.mention.as_ref())
            .is_some_and(|m| m.start == start && m.query == query);
        if same {
            return;
        }
        let query = query.to_owned();
        let results = self.mention_candidates(&query);
        self.agent.chat.mention = Some(Mention {
            start,
            query,
            results,
            selected: 0,
        });
        self.request_redraw();
    }

    /// 补全开着时自己处理的键：↑ ↓ 选，`Enter`、`Tab` 写进去，`Esc` 关掉。返回是否处理了。
    pub(in crate::app) fn agent_mention_key(&mut self, key: &Key) -> bool {
        let Some(mention) = self.agent.chat.mention.as_mut() else {
            return false;
        };
        if mention.results.is_empty() {
            return false;
        }
        let n = mention.results.len();
        match key {
            Key::Named(NamedKey::ArrowDown) => mention.selected = (mention.selected + 1) % n,
            Key::Named(NamedKey::ArrowUp) => mention.selected = (mention.selected + n - 1) % n,
            Key::Named(NamedKey::Enter | NamedKey::Tab) => {
                let selected = mention.selected;
                self.accept_agent_mention(selected);
            }
            Key::Named(NamedKey::Escape) => {
                self.agent.chat.mention_closed = Some(mention.start);
                self.agent.chat.mention = None;
            }
            _ => return false,
        }
        self.request_redraw();
        true
    }

    /// 选第 `index` 个候选：`@查询` 从输入框里拿掉，文件成为附件；文件夹写成 `@文件夹/` 接着
    /// 补全。
    pub(in crate::app) fn accept_agent_mention(&mut self, index: usize) {
        let Some(mention) = self.agent.chat.mention.take() else {
            return;
        };
        let Some(candidate) = mention.results.get(index).cloned() else {
            return;
        };
        let field = &mut self.agent.chat.input;
        let caret = field.caret();
        field.set_caret(mention.start, false);
        field.set_caret(caret, true);
        if candidate.dir {
            field.insert(&format!("@{}", candidate.shown));
        } else {
            field.delete(crate::field::Unit::Char, false);
            if !self
                .agent
                .chat
                .attachments
                .contains(&super::Attachment::File(candidate.path.clone()))
            {
                (self.agent.chat.attachments).push(super::Attachment::File(candidate.path));
            }
        }
        self.reset_blink();
        self.request_redraw();
    }

    /// `@查询` 的候选，见模块说明。最多 [`MENTION_ROWS`] 个，不重复。
    fn mention_candidates(&mut self, query: &str) -> Vec<Candidate> {
        let root = self.editor.root().map(Path::to_path_buf);
        let mut out: Vec<Candidate> = Vec::new();
        let push = |out: &mut Vec<Candidate>, candidate: Candidate| {
            if out.len() < MENTION_ROWS && !out.iter().any(|c| c.path == candidate.path) {
                out.push(candidate);
            }
        };
        // 带 `/` 的查询：先列那个目录。
        if let Some(root) = &root
            && let Some((dir, rest)) = query.replace('\\', "/").rsplit_once('/')
        {
            for candidate in list_dir(root, dir, rest) {
                push(&mut out, candidate);
            }
        }
        let index = &mut self.overlays.picker.index;
        if index.is_ready() {
            for at in index.search(query) {
                if let (Some(file), Some(path)) = (index.file(at), index.absolute(at)) {
                    let candidate = Candidate {
                        shown: file.path.to_owned(),
                        path,
                        dir: false,
                        extra: false,
                    };
                    push(&mut out, candidate);
                }
            }
            // 快速打开下次从头算，不接着这次的查询缩小范围。
            index.forget_query();
        }
        // 打开着的标签：文件表里没有的（忽略的文件、工作区外的文件）也能选到。
        let needle = query.to_lowercase();
        for doc in &self.editor.documents {
            let Some(path) = doc.path.as_deref() else {
                continue;
            };
            let shown = root
                .as_deref()
                .and_then(|r| path.strip_prefix(r).ok())
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            if shown.to_lowercase().contains(&needle) {
                let candidate = Candidate {
                    shown,
                    path: path.to_path_buf(),
                    dir: false,
                    extra: true,
                };
                push(&mut out, candidate);
            }
        }
        out
    }

    /// 问题里写到的、确实存在的文件（相对于打开的目录）。
    pub(in crate::app) fn agent_mentioned_files(&self, text: &str) -> Vec<String> {
        let root = self.editor.root().map(std::path::Path::to_path_buf);
        mentioned(text)
            .into_iter()
            .filter(|path| {
                let full = match &root {
                    Some(root) => root.join(path),
                    None => PathBuf::from(path),
                };
                winc_backend::fs::exists(&full)
            })
            .map(str::to_owned)
            .collect()
    }
}

/// 列出 `root` 下的目录 `dir` 里名字含有 `rest`（不分大小写）的项：文件夹在前，再按名字。
fn list_dir(root: &Path, dir: &str, rest: &str) -> Vec<Candidate> {
    let Ok(entries) = winc_backend::fs::read_dir(root.join(dir)) else {
        return Vec::new();
    };
    let needle = rest.to_lowercase();
    let mut out: Vec<Candidate> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.name.to_string_lossy().into_owned();
            if name == ".git" || !name.to_lowercase().contains(&needle) {
                return None;
            }
            let is_dir = entry.kind.is_dir();
            let prefix = if dir.is_empty() {
                String::new()
            } else {
                format!("{dir}/")
            };
            let shown = format!("{prefix}{name}{}", if is_dir { "/" } else { "" });
            Some(Candidate {
                shown,
                path: entry.path(),
                dir: is_dir,
                extra: true,
            })
        })
        .collect();
    out.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.shown.cmp(&b.shown)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_starts_at_a_standalone_at_sign() {
        assert_eq!(mention_query("看看 @src/ma", 14), Some((7, "src/ma")));
        assert_eq!(mention_query("@", 1), Some((0, "")));
        // 邮箱里的 `@`、`@` 之后有空格、光标在 `@` 之前。
        assert_eq!(mention_query("a@b", 3), None);
        assert_eq!(mention_query("@a b", 4), None);
        assert_eq!(mention_query("x @a", 1), None);
    }

    #[test]
    fn listing_finds_ignored_files_and_folders() {
        let dir = std::env::temp_dir().join(format!("winc-mention-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("docs/sub")).unwrap();
        std::fs::write(dir.join("docs/agent-ide-todo.md"), "x").unwrap();
        std::fs::write(dir.join("docs/other.txt"), "x").unwrap();
        let found = list_dir(&dir, "docs", "");
        let shown: Vec<&str> = found.iter().map(|c| c.shown.as_str()).collect();
        assert_eq!(
            shown,
            ["docs/sub/", "docs/agent-ide-todo.md", "docs/other.txt"]
        );
        assert!(found[0].dir);
        let todo = list_dir(&dir, "docs", "TODO");
        assert_eq!(todo.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mentioned_paths_are_unique_and_in_order() {
        assert_eq!(
            mentioned("比较 @a.rs 和 @b/c.rs 还有 @a.rs mail@x @"),
            vec!["a.rs", "b/c.rs"]
        );
    }
}
