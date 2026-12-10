//! 输入框里的 `@文件`：输入 `@` 后弹出文件补全（用快速打开的文件表打分），选中后写成
//! `@相对路径`。发送时把写到的、确实存在的文件列在问题后面，Agent 自己去读。

use std::path::PathBuf;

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
    /// 候选：显示的相对路径和完整路径。
    pub results: Vec<(String, PathBuf)>,
    /// 选中的候选。
    pub selected: usize,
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
        let index = &mut self.overlays.picker.index;
        let mut results = Vec::new();
        if index.is_ready() {
            for at in index.search(&query).into_iter().take(MENTION_ROWS) {
                if let (Some(file), Some(path)) = (index.file(at), index.absolute(at)) {
                    results.push((file.path.to_owned(), path));
                }
            }
            // 快速打开下次从头算，不接着这次的查询缩小范围。
            index.forget_query();
        }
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

    /// 把第 `index` 个候选写进输入框，替换 `@查询`。
    pub(in crate::app) fn accept_agent_mention(&mut self, index: usize) {
        let Some(mention) = self.agent.chat.mention.take() else {
            return;
        };
        let Some((path, _)) = mention.results.get(index) else {
            return;
        };
        let field = &mut self.agent.chat.input;
        let caret = field.caret();
        field.set_caret(mention.start, false);
        field.set_caret(caret, true);
        field.insert(&format!("@{path} "));
        self.reset_blink();
        self.request_redraw();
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
                full.exists()
            })
            .map(str::to_owned)
            .collect()
    }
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
    fn mentioned_paths_are_unique_and_in_order() {
        assert_eq!(
            mentioned("比较 @a.rs 和 @b/c.rs 还有 @a.rs mail@x @"),
            vec!["a.rs", "b/c.rs"]
        );
    }
}
