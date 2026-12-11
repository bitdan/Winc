//! 对话里的选字：拖动选中，`Ctrl+C` 或右键「复制」放进剪贴板，右键「引用」作为 `> ` 引用放进
//! 输入框。
//!
//! 位置按（第几段，段里第几行，行里第几个字）记，与绘制时排好的行一一对应；每帧画出来的行记下
//! 每个字的右边界（[`ChatRun`]），按鼠标位置找字用它。没有选中时右键作用于鼠标下的一整段。

use cpui_render::Rect;

use super::EntryKind;
use crate::app::input::context_menu::{MenuCommand, MenuEntry, MenuTarget};
use crate::app::{App, Drag, Focus};

/// 对话里的一个位置：第 `entry` 段第 `row` 行第 `ch` 个字之前。先后按字段顺序比较。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ChatPoint {
    pub entry: usize,
    pub row: usize,
    pub ch: usize,
}

/// 上一帧画出来的一行字。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ChatRun {
    /// 第几段。
    pub entry: usize,
    /// 段里第几行。
    pub row: usize,
    /// 这一行占的矩形（整行高）。
    pub rect: Rect,
    /// 第一个字的左边界。
    pub x: f32,
    /// 每个字的右边界。
    pub edges: Vec<f32>,
}

impl ChatRun {
    /// 横坐标 `x` 之后的第一个字是第几个：过了字宽一半算在它后面。
    fn index_at(&self, x: f32) -> usize {
        let mut left = self.x;
        for (i, &right) in self.edges.iter().enumerate() {
            if x < (left + right) / 2.0 {
                return i;
            }
            left = right;
        }
        self.edges.len()
    }

    fn point(&self, ch: usize) -> ChatPoint {
        ChatPoint {
            entry: self.entry,
            row: self.row,
            ch,
        }
    }
}

/// 选中的范围在一行里是第几个字到第几个字；这一行没有选中时为 `None`。
pub(crate) fn chars_in(
    sel: Option<(ChatPoint, ChatPoint)>,
    (entry, row): (usize, usize),
    len: usize,
) -> Option<(usize, usize)> {
    let (a, b) = sel?;
    let (from, to) = (a.min(b), a.max(b));
    let within = |at: ChatPoint| match (at.entry, at.row).cmp(&(entry, row)) {
        std::cmp::Ordering::Less => 0,
        std::cmp::Ordering::Equal => at.ch.min(len),
        std::cmp::Ordering::Greater => len,
    };
    let (s, e) = (within(from), within(to));
    (s < e).then_some((s, e))
}

/// 自动滚动按这么高的一行算速度（与滚轮一格三行的行高相同）。
const SCROLL_LINE: f32 = 20.0;

/// 字的类别：连着的同类字算一个词（双击选词用）。
fn class(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

impl App {
    /// 鼠标下的字的位置。`near` 为真时（拖着选）不在字上也取最近的一行，拖出头尾时停在头尾。
    pub(crate) fn agent_text_at(&self, x: f32, y: f32, near: bool) -> Option<ChatPoint> {
        let runs = &self.agent.chat.runs;
        let on = runs
            .iter()
            .position(|r| r.rect.y <= y && y < r.rect.bottom());
        let Some(i) = on else {
            if !near {
                return None;
            }
            let first = runs.first()?;
            if y < first.rect.y {
                return Some(first.point(0));
            }
            // 两行之间或最后一行以下：算上面那一行的行尾。
            let above = runs.iter().rposition(|r| r.rect.bottom() <= y)?;
            return Some(runs[above].point(runs[above].edges.len()));
        };
        let run = &runs[i];
        let end = run.edges.last().copied().unwrap_or(run.x);
        if !near && (x < run.x - 4.0 || x > end + 4.0) {
            return None;
        }
        Some(run.point(run.index_at(x)))
    }

    /// 在对话上按下：按在字上开始选（双击选词，三击选一整段），返回是否开始了拖选；按在空白处
    /// 清掉选中。
    pub(super) fn press_agent_text(&mut self, x: f32, y: f32) -> bool {
        let count = self.click_count(x, y);
        let Some(at) = self.agent_text_at(x, y, false) else {
            self.agent.chat.sel = None;
            return false;
        };
        let sel = match count {
            2 => self.agent_word_at(at),
            3 => self.agent_entry_range(at.entry),
            _ => None,
        };
        self.agent.chat.sel = Some(sel.unwrap_or((at, at)));
        self.pointer.drag = Drag::AgentText;
        true
    }

    /// 拖着选到 (`x`, `y`)；拖出对话区上下边缘时按超出的距离和经过的时间滚动。
    pub(in crate::app) fn drag_agent_text(&mut self, x: f32, y: f32) {
        let area = self.agent.chat.transcript;
        let outside = if y < area.y {
            y - area.y
        } else if y > area.bottom() {
            y - area.bottom()
        } else {
            0.0
        };
        if outside == 0.0 {
            self.pointer.drag_scrolled_at = None;
        } else {
            let step = self.drag_scroll_lines(outside.abs() / SCROLL_LINE) * SCROLL_LINE;
            let chat = &mut self.agent.chat;
            // 滚到底的上限在绘制时夹住；往上拖时不再跟着新内容走。
            chat.scroll = (chat.scroll + step.copysign(outside)).max(0.0);
            if outside < 0.0 {
                chat.follow = false;
            }
        }
        if let (Some((anchor, _)), Some(head)) =
            (self.agent.chat.sel, self.agent_text_at(x, y, true))
        {
            self.agent.chat.sel = Some((anchor, head));
            self.request_redraw();
        }
    }

    /// 拖选停在对话区上下边缘以外、那个方向还能滚：每帧接着滚。
    pub(in crate::app) fn agent_drag_autoscrolling(&self) -> bool {
        let chat = &self.agent.chat;
        let y = self.pointer.mouse.1;
        (y < chat.transcript.y && chat.scroll > 0.0)
            || (y > chat.transcript.bottom() && !chat.follow)
    }

    /// `at` 所在的词。
    fn agent_word_at(&self, at: ChatPoint) -> Option<(ChatPoint, ChatPoint)> {
        let text = crate::view::agent_chat::row_text(&self.agent.chat, at.entry, at.row)?;
        let chars: Vec<char> = text.chars().collect();
        if chars.is_empty() {
            return None;
        }
        let i = at.ch.min(chars.len() - 1);
        let kind = class(chars[i]);
        let start = (0..i).rev().take_while(|&j| class(chars[j]) == kind).last();
        let end = (i..chars.len())
            .take_while(|&j| class(chars[j]) == kind)
            .last()?;
        let point = |ch| ChatPoint { ch, ..at };
        Some((point(start.unwrap_or(i)), point(end + 1)))
    }

    /// 第 `entry` 段从头到尾。
    fn agent_entry_range(&self, entry: usize) -> Option<(ChatPoint, ChatPoint)> {
        let rows = crate::view::agent_chat::row_count(&self.agent.chat, entry)?;
        let last = rows.checked_sub(1)?;
        let len = crate::view::agent_chat::row_text(&self.agent.chat, entry, last)?
            .chars()
            .count();
        let point = |row, ch| ChatPoint { entry, row, ch };
        Some((point(0, 0), point(last, len)))
    }

    /// 选中的字；没有选中时为 `None`。
    fn agent_selected_text(&self) -> Option<String> {
        let (a, b) = self.agent.chat.sel?;
        if a == b {
            return None;
        }
        let text = crate::view::agent_chat::selection_text(&self.agent.chat, a.min(b), a.max(b));
        (!text.trim().is_empty()).then_some(text)
    }

    /// 第 `entry` 段的原文（回答是 Markdown 原文，工具块是它的输出）。
    fn agent_entry_text(&self, entry: usize) -> Option<String> {
        let entry = self.agent.chat.entries.get(entry)?;
        let text = match entry.kind {
            EntryKind::Tool => entry.tool.as_deref().map(|t| t.detail.clone())?,
            _ => entry.text.clone(),
        };
        (!text.trim().is_empty()).then_some(text)
    }

    /// 输入框没有选中的字、对话里有选中的字时，把对话里选中的字复制下来，返回是否复制了。
    pub(in crate::app) fn copy_agent_selection(&mut self) -> bool {
        if self.focus != Focus::AgentInput
            || self.agent.chat.input.selection().0 != self.agent.chat.input.selection().1
        {
            return false;
        }
        let Some(text) = self.agent_selected_text() else {
            return false;
        };
        self.set_clipboard(text, false);
        true
    }

    /// 右键点在对话上：菜单的目标是鼠标下的那一段（不在任何一段上时为 `None`）。点在选中的字
    /// 以外的地方时清掉选中，菜单作用于那一段。
    pub(in crate::app) fn agent_chat_context_target(
        &mut self,
        x: f32,
        y: f32,
    ) -> Option<MenuTarget> {
        if !self.agent_chat_shown() || !self.agent.chat.transcript.contains(x, y) {
            return None;
        }
        let entry = self
            .agent_text_at(x, y, false)
            .map(|at| at.entry)
            .or_else(|| self.agent_entry_at(y));
        // 点在选区外：选区不算数。
        if let (Some((a, b)), Some(at)) = (self.agent.chat.sel, self.agent_text_at(x, y, false))
            && !(a.min(b) <= at && at <= a.max(b))
        {
            self.agent.chat.sel = None;
        }
        Some(MenuTarget::AgentChat(entry))
    }

    /// 纵坐标 `y` 上的一段（按上一帧画出来的行找）。
    fn agent_entry_at(&self, y: f32) -> Option<usize> {
        let runs = &self.agent.chat.runs;
        let near = runs.iter().min_by(|a, b| {
            let d = |r: &ChatRun| (r.rect.y + r.rect.h / 2.0 - y).abs();
            d(a).total_cmp(&d(b))
        })?;
        let close = near.rect.y - 12.0 <= y && y <= near.rect.bottom() + 12.0;
        close.then_some(near.entry)
    }

    /// 对话的右键菜单：引用、复制。没有选中的字时作用于整段。
    pub(in crate::app) fn agent_chat_menu(&self, entry: Option<usize>) -> Vec<MenuEntry> {
        let some = self.agent_selected_text().is_some()
            || entry.and_then(|i| self.agent_entry_text(i)).is_some();
        vec![
            MenuEntry::Item(MenuCommand::QuoteToAgent, some),
            MenuEntry::Item(MenuCommand::Copy, some),
        ]
    }

    /// 执行对话右键菜单里的一项。
    pub(in crate::app) fn run_agent_chat_menu(
        &mut self,
        command: MenuCommand,
        entry: Option<usize>,
    ) {
        let Some(text) = self
            .agent_selected_text()
            .or_else(|| entry.and_then(|i| self.agent_entry_text(i)))
        else {
            return;
        };
        match command {
            MenuCommand::Copy => self.set_clipboard(text, false),
            MenuCommand::QuoteToAgent => self.quote_to_agent(&text),
            _ => {}
        }
        self.request_redraw();
    }

    /// 把 `text` 作为 Markdown 引用加到输入框末尾，光标放在引用后面的空行上。
    fn quote_to_agent(&mut self, text: &str) {
        let quoted: Vec<String> = text
            .trim_end()
            .lines()
            .map(|line| {
                if line.trim().is_empty() {
                    ">".to_owned()
                } else {
                    format!("> {line}")
                }
            })
            .collect();
        let input = &mut self.agent.chat.input;
        let mut all = input.text().trim_end().to_owned();
        if !all.is_empty() {
            all.push_str("\n\n");
        }
        all.push_str(&quoted.join("\n"));
        all.push_str("\n\n");
        input.set_text(&all);
        let end = input.text().len();
        input.set_caret(end, false);
        self.agent.chat.sel = None;
        self.set_focus(Focus::AgentInput);
        self.reset_blink();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(entry: usize, row: usize, ch: usize) -> ChatPoint {
        ChatPoint { entry, row, ch }
    }

    #[test]
    fn a_selection_covers_whole_rows_between_its_ends() {
        let sel = Some((p(2, 1, 4), p(1, 0, 3)));
        assert_eq!(chars_in(sel, (1, 0), 10), Some((3, 10)));
        assert_eq!(chars_in(sel, (1, 5), 10), Some((0, 10)));
        assert_eq!(chars_in(sel, (2, 1), 10), Some((0, 4)));
        assert_eq!(chars_in(sel, (2, 2), 10), None);
        assert_eq!(chars_in(sel, (0, 9), 10), None);
        assert_eq!(chars_in(Some((p(1, 0, 3), p(1, 0, 3))), (1, 0), 10), None);
    }
}
