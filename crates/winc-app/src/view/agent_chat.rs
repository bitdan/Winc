//! 绘制右侧辅助栏的「Agent」聊天（状态和动作见 `crate::app::agent::chat`）。
//!
//! 从上到下：切换 Agent 和几个按钮的一行、对话、审批卡片、带上的选区、多行输入框。对话按面板
//! 宽度折行，折好的行按段缓存（段改了或宽度变了才重折）。

use cpui_render::{Color, Font, Frame, Rect};
use winc_agent::chat::{ApprovalKind, Backend};
use winc_i18n::t;

use super::fields::{AREA_LINE, draw_area_field, wrap_area_field};
use super::{field_box, ui_text_small};
use crate::app::agent::chat::{ChatHit, Entry, EntryKind, approval_text};
use crate::app::{App, Focus};

/// 顶上一行的高度。
const BAR: f32 = 32.0;
/// 左右留白。
const PAD: f32 = 12.0;
/// 正文的行高。
const LINE: f32 = 20.0;
/// 小字和代码的行高。
const SMALL_LINE: f32 = 17.0;
/// 段与段的间距。
const GAP: f32 = 8.0;
/// 输入框最多显示几行，再多就在框里滚动。
const INPUT_ROWS: f32 = 8.0;
/// 按钮的高度。
const BUTTON_H: f32 = 22.0;

/// 折好的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    text: String,
    /// 代码：等宽字体，铺底色。
    code: bool,
}

/// 各段折好的行：段的位置 → （段的版本、宽度、行）。
#[derive(Debug, Default)]
pub(crate) struct LayoutCache {
    entries: Vec<Option<(u64, u32, Vec<Line>)>>,
}

/// 一段用的字体和行高。
fn style(app: &App, entry: &Entry, code: bool) -> (Font, f32) {
    if code || entry.kind == EntryKind::Code {
        (Font::mono(app.fonts.ui_small), SMALL_LINE)
    } else if entry.kind == EntryKind::Note {
        (Font::ui(app.fonts.ui_small), SMALL_LINE)
    } else {
        (Font::ui(app.fonts.ui), LINE)
    }
}

/// 把 `text` 按 `width` 折行：优先在空格处折，没有空格（中文、长路径）时在字符处折。
fn wrap(frame: &mut Frame<'_>, font: Font, text: &str, width: f32, out: &mut Vec<String>) {
    for paragraph in text.split('\n') {
        let mut line = String::new();
        let mut w = 0.0;
        // 行内最后一个空格之后的位置和到那里的宽度。
        let mut space: Option<(usize, f32)> = None;
        for c in paragraph.chars() {
            let a = frame.advance(font, c);
            if w + a > width && !line.is_empty() {
                match space.take() {
                    Some((at, before)) if at < line.len() => {
                        let rest = line.split_off(at);
                        out.push(std::mem::take(&mut line).trim_end().to_owned());
                        line = rest;
                        w -= before;
                    }
                    _ => {
                        out.push(std::mem::take(&mut line));
                        w = 0.0;
                    }
                }
            }
            line.push(c);
            w += a;
            if c == ' ' {
                space = Some((line.len(), w));
            }
        }
        out.push(line);
    }
}

/// 一段折好的行。Agent 的回答里 ```` ``` ```` 之间是代码；围栏那一行不显示。
fn layout_entry(app: &App, frame: &mut Frame<'_>, entry: &Entry, width: f32) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut code = false;
    let mut chunk = Vec::new();
    let fenced = matches!(entry.kind, EntryKind::Agent | EntryKind::User);
    for raw in entry.text.split('\n') {
        if fenced && raw.trim_start().starts_with("```") {
            code = !code;
            continue;
        }
        let (font, _) = style(app, entry, code);
        let inner = if code || entry.kind == EntryKind::Code {
            width - 12.0
        } else {
            width
        };
        chunk.clear();
        wrap(frame, font, raw, inner.max(20.0), &mut chunk);
        let is_code = code || entry.kind == EntryKind::Code;
        lines.extend(chunk.drain(..).map(|text| Line {
            text,
            code: is_code,
        }));
    }
    while lines.last().is_some_and(|l| l.text.is_empty() && !l.code) {
        lines.pop();
    }
    lines
}

/// 一段的高度（不含段间距）。
fn entry_height(app: &App, entry: &Entry, lines: &[Line]) -> f32 {
    let body: f32 = lines.iter().map(|l| style(app, entry, l.code).1).sum();
    match entry.kind {
        EntryKind::User => body + 12.0,
        EntryKind::Code => body + 8.0,
        _ => body,
    }
}

fn baseline(top: f32, line: f32) -> f32 {
    (top + line * 0.72).round()
}

/// 绘制聊天面板。面板在辅助栏的卡片里，标签栏以下都归它。
pub(in crate::view) fn draw_agent_chat(app: &mut App, frame: &mut Frame<'_>) {
    let dock = app.aux_tab_dock(crate::app::AuxTab::Agent);
    let card = app.terminal_dock_card(dock);
    let top = card.y + crate::app::terminal::header_height(card);
    let area = Rect::new(card.x, top, card.w, (card.bottom() - top).max(0.0));
    app.agent.chat.area = area;
    let mut hits = Vec::new();
    if area.w < 60.0 || area.h < 80.0 {
        app.agent.chat.hits = hits;
        return;
    }
    let p = app.palette.clone();
    let separator = Rect::new(area.x, area.y + BAR, area.w, 1.0);
    frame.rect_clipped(separator, 0.0, p.separator, area);
    draw_bar(
        app,
        frame,
        Rect::new(area.x, area.y, area.w, BAR),
        &mut hits,
    );

    // 底下的输入框：先按宽度折行，框高随行数，最多 `INPUT_ROWS` 行。
    let focused = app.focus == Focus::AgentInput;
    let box_w = area.w - 2.0 * PAD;
    let text_w = box_w - 16.0;
    let mut field = std::mem::take(&mut app.agent.chat.input);
    let wrap_info = wrap_area_field(app, frame, text_w, &mut field, focused);
    let rows = (wrap_info.lines() as f32).clamp(2.0, INPUT_ROWS);
    let box_h = rows * AREA_LINE + 14.0;
    let input = Rect::new(area.x + PAD, area.bottom() - PAD - box_h, box_w, box_h);
    field_box(app, frame, input, p.editor_bg, focused, false);
    let text_area = Rect::new(input.x + 8.0, input.y + 7.0, text_w, rows * AREA_LINE);
    let placeholder = t!(
        "agent-chat-placeholder",
        agent = app.agent.chat.backend.name()
    );
    let caret = frame.within(input, |frame| {
        draw_area_field(
            app,
            frame,
            text_area,
            &mut field,
            wrap_info,
            &placeholder,
            focused,
        )
    });
    app.agent.chat.input = field;
    if focused {
        app.ime.cursor = caret;
    }
    let mut bottom = input.y - 6.0;

    // 带上的选区或图片。
    if let Some(attached) = app.agent_chat_attachment() {
        let row = Rect::new(area.x + PAD, bottom - SMALL_LINE, box_w, SMALL_LINE);
        let text = format!("↳ {attached}");
        ui_text_small(frame, app, row.x, row, &text, p.text_dim, row);
        bottom = row.y - 4.0;
    }

    // 审批卡片。
    if let Some(approval) = app.agent.chat.approvals.front().cloned() {
        bottom = draw_approval(app, frame, &approval.what, (area, bottom), &mut hits) - 6.0;
    }

    let transcript = Rect::new(
        area.x,
        separator.bottom(),
        area.w,
        (bottom - separator.bottom()).max(0.0),
    );
    app.agent.chat.transcript = transcript;
    draw_transcript(app, frame, transcript);
    app.agent.chat.hits = hits;
}

/// 顶上一行：各 Agent 的切换、模型名，右边是停止、导出和新对话。
fn draw_bar(app: &App, frame: &mut Frame<'_>, bar: Rect, hits: &mut Vec<(Rect, ChatHit)>) {
    let p = &*app.palette;
    let chat = &app.agent.chat;
    let size = app.fonts.ui_small;
    let y = bar.y + (bar.h - BUTTON_H) / 2.0;
    let mut x = bar.x + PAD - 4.0;
    for backend in Backend::ALL {
        let w = frame.measure(Font::ui(size), backend.name()) + 16.0;
        let rect = Rect::new(x, y, w, BUTTON_H);
        let selected = backend == chat.backend;
        if selected {
            frame.rounded(rect, 5.0, p.accent);
        } else {
            hover_fill(app, frame, rect);
        }
        let ink = if selected {
            p.text_on_accent
        } else {
            p.text_muted
        };
        ui_text_small(frame, app, rect.x + 8.0, rect, backend.name(), ink, bar);
        hits.push((rect, ChatHit::Backend(backend)));
        x += w + 2.0;
    }

    // 右边的按钮从右往左排。
    let mut right = bar.right() - PAD + 4.0;
    let mut buttons = vec![(t!("agent-chat-new"), ChatHit::New, p.text_muted)];
    if !chat.entries.is_empty() {
        buttons.push((t!("agent-chat-export"), ChatHit::Export, p.text_muted));
    }
    if chat.busy() {
        buttons.push((t!("agent-chat-stop"), ChatHit::Stop, p.error));
    }
    for (label, hit, ink) in buttons {
        let w = frame.measure(Font::ui(size), label) + 14.0;
        let rect = Rect::new(right - w, y, w, BUTTON_H);
        if rect.x < x + 8.0 {
            break;
        }
        hover_fill(app, frame, rect);
        ui_text_small(frame, app, rect.x + 7.0, rect, label, ink, bar);
        hits.push((rect, hit));
        right = rect.x - 2.0;
    }

    if let Some(model) = &chat.model {
        let clip = Rect::new(x, bar.y, (right - x - 4.0).max(0.0), bar.h);
        ui_text_small(frame, app, x + 6.0, bar, model, p.text_dim, clip);
    }
}

/// 鼠标在按钮上时铺浅色底。
fn hover_fill(app: &App, frame: &mut Frame<'_>, rect: Rect) {
    let (mx, my) = app.mouse_position();
    if rect.contains(mx, my) {
        frame.rounded(rect, 5.0, app.palette.hover);
    }
}

/// 审批卡片：要做的事、原因、差异的开头，右下角「允许」「拒绝」。返回卡片的上边。
fn draw_approval(
    app: &App,
    frame: &mut Frame<'_>,
    what: &ApprovalKind,
    (area, bottom): (Rect, f32),
    hits: &mut Vec<(Rect, ChatHit)>,
) -> f32 {
    let p = &*app.palette;
    let width = area.w - 2.0 * PAD - 20.0;
    let font = Font::ui(app.fonts.ui_small);
    let mut lines = Vec::new();
    let more = app.agent.chat.approvals.len();
    let mut head = approval_text(what);
    if more > 1 {
        head.push_str(&format!("（1/{more}）"));
    }
    wrap(frame, font, &head, width, &mut lines);
    let reason = match what {
        ApprovalKind::Command { reason, .. } | ApprovalKind::Files { reason, .. } => reason.clone(),
        ApprovalKind::Tool { .. } => None,
    };
    let mut detail = Vec::new();
    if let Some(reason) = reason {
        wrap(frame, font, &reason, width, &mut detail);
    }
    if let ApprovalKind::Files { changes, .. } = what {
        let diff: Vec<&str> = changes
            .iter()
            .flat_map(|c| c.diff.lines())
            .take(6)
            .collect();
        for line in diff {
            detail.push(line.to_owned());
        }
    }
    let text_h = (lines.len() + detail.len()) as f32 * SMALL_LINE;
    let h = text_h + BUTTON_H + 22.0;
    let card = Rect::new(area.x + PAD, bottom - h, area.w - 2.0 * PAD, h);
    frame.rounded(card.inset(-1.0, -1.0), 7.0, p.warning);
    frame.rounded(card, 6.0, p.popup_bg);
    let mut y = card.y + 8.0;
    let x = card.x + 10.0;
    for line in &lines {
        frame.text(font, (x, baseline(y, SMALL_LINE)), line, p.text, card);
        y += SMALL_LINE;
    }
    for line in &detail {
        let ink = diff_ink(p, line).unwrap_or(p.text_muted);
        frame.text(font, (x, baseline(y, SMALL_LINE)), line, ink, card);
        y += SMALL_LINE;
    }
    let mut right = card.right() - 8.0;
    let by = card.bottom() - 8.0 - BUTTON_H;
    for (label, hit, primary) in [
        (t!("agent-chat-deny"), ChatHit::Deny, false),
        (t!("agent-chat-allow"), ChatHit::Allow, true),
    ] {
        let w = frame.measure(font, label) + 20.0;
        let rect = Rect::new(right - w, by, w, BUTTON_H);
        if primary {
            frame.rounded(rect, 5.0, p.accent);
        } else {
            frame.rounded(rect, 5.0, p.hover);
        }
        let ink = if primary { p.text_on_accent } else { p.text };
        ui_text_small(frame, app, rect.x + 10.0, rect, label, ink, card);
        hits.push((rect, hit));
        right = rect.x - 6.0;
    }
    card.y
}

/// 差异行的颜色：加的行、删的行；不是差异行时为 `None`。
fn diff_ink(p: &crate::theme::Palette, line: &str) -> Option<Color> {
    if line.starts_with('+') && !line.starts_with("+++") {
        Some(p.git_added)
    } else if line.starts_with('-') && !line.starts_with("---") {
        Some(p.git_deleted)
    } else {
        None
    }
}

/// 对话：滚到底时跟着新内容。
fn draw_transcript(app: &mut App, frame: &mut Frame<'_>, area: Rect) {
    if area.h <= 0.0 {
        return;
    }
    let p = app.palette.clone();
    let width = area.w - 2.0 * PAD;
    let busy = app.agent.chat.busy();
    if app.agent.chat.entries.is_empty() {
        let text = t!("agent-chat-empty", agent = app.agent.chat.backend.name());
        let font = Font::ui(app.fonts.ui_small);
        let mut lines = Vec::new();
        wrap(frame, font, &text, width.min(320.0), &mut lines);
        let mut y = area.y + (area.h - lines.len() as f32 * SMALL_LINE) / 2.0;
        for line in lines {
            let w = frame.measure(font, &line);
            let x = area.x + (area.w - w) / 2.0;
            frame.text(font, (x, baseline(y, SMALL_LINE)), &line, p.text_dim, area);
            y += SMALL_LINE;
        }
        return;
    }

    // 折行（用缓存）。
    let mut cache = std::mem::take(&mut app.agent.chat.layout);
    let key = width.to_bits();
    let entries = std::mem::take(&mut app.agent.chat.entries);
    cache.entries.resize(entries.len(), None);
    cache.entries.truncate(entries.len());
    for (i, entry) in entries.iter().enumerate() {
        let fresh =
            matches!(&cache.entries[i], Some((rev, w, _)) if *rev == entry.revision && *w == key);
        if !fresh {
            let lines = layout_entry(app, frame, entry, width);
            cache.entries[i] = Some((entry.revision, key, lines));
        }
    }
    // 各段的位置。空的段（分隔）不占地方；回答前写上 Agent 的名字。
    let mut blocks = Vec::new();
    let mut y = GAP;
    for (i, entry) in entries.iter().enumerate() {
        let lines = cache.entries[i]
            .as_ref()
            .map_or(&[][..], |(_, _, l)| l.as_slice());
        if lines.is_empty() {
            continue;
        }
        let label = match entry.kind {
            EntryKind::User => true,
            EntryKind::Agent => {
                i == 0
                    || entries[..i]
                        .iter()
                        .rev()
                        .find(|e| !e.text.is_empty())
                        .is_some_and(|e| e.kind == EntryKind::User)
            }
            _ => false,
        };
        if label {
            y += SMALL_LINE;
        }
        let h = entry_height(app, entry, lines);
        blocks.push((i, y, h, label));
        y += h + GAP;
    }
    if busy {
        y += SMALL_LINE + GAP;
    }
    let total = y;

    let chat = &mut app.agent.chat;
    let max = (total - area.h).max(0.0);
    if chat.follow {
        chat.scroll = max;
    }
    chat.scroll = chat.scroll.clamp(0.0, max);
    if chat.scroll >= max - 1.0 {
        chat.follow = true;
    }
    let scroll = chat.scroll;
    let agent = chat.backend.name();

    frame.within(area, |frame| {
        let small = Font::ui(app.fonts.ui_small);
        for &(i, top, h, label) in &blocks {
            let entry = &entries[i];
            let mut y = area.y + top - scroll;
            if y + h < area.y - SMALL_LINE || y > area.bottom() + SMALL_LINE {
                continue;
            }
            let x = area.x + PAD;
            if label {
                let name = if entry.kind == EntryKind::User {
                    t!("agent-chat-you")
                } else {
                    agent
                };
                frame.text(
                    small,
                    (x, baseline(y - SMALL_LINE, SMALL_LINE)),
                    name,
                    p.text_dim,
                    area,
                );
            }
            let lines = cache.entries[i]
                .as_ref()
                .map_or(&[][..], |(_, _, l)| l.as_slice());
            let block = Rect::new(x - 6.0, y, width + 12.0, h);
            match entry.kind {
                EntryKind::User => {
                    frame.rounded(block, 7.0, p.accent_fill);
                    y += 6.0;
                }
                EntryKind::Code => {
                    frame.rounded(block, 5.0, p.hover);
                    y += 4.0;
                }
                _ => {}
            }
            for (n, line) in lines.iter().enumerate() {
                let (font, lh) = style(app, entry, line.code);
                if line.code && entry.kind != EntryKind::Code {
                    // 回答里的代码：连续的代码行铺一块底色。
                    let first = n == 0 || !lines[n - 1].code;
                    let last = n + 1 == lines.len() || !lines[n + 1].code;
                    let mut bg = Rect::new(x - 4.0, y, width + 8.0, lh);
                    if first {
                        bg.y -= 2.0;
                        bg.h += 2.0;
                    }
                    if last {
                        bg.h += 2.0;
                    }
                    frame.rect(bg, p.hover);
                }
                let ink = match entry.kind {
                    EntryKind::Error => p.error,
                    EntryKind::Note => p.text_muted,
                    EntryKind::Code => diff_ink(&p, &line.text).unwrap_or(p.text),
                    _ => p.text,
                };
                let indent = if line.code { 6.0 } else { 0.0 };
                frame.text(font, (x + indent, baseline(y, lh)), &line.text, ink, area);
                y += lh;
            }
        }
        if busy {
            let y = area.y + total - scroll - SMALL_LINE - GAP;
            let text = t!("agent-chat-working");
            frame.text(
                small,
                (area.x + PAD, baseline(y, SMALL_LINE)),
                text,
                p.text_dim,
                area,
            );
        }
    });
    app.agent.chat.entries = entries;
    app.agent.chat.layout = cache;
}
