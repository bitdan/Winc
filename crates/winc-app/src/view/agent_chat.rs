//! 绘制右侧辅助栏的「Agent」聊天（状态和动作见 `crate::app::agent::chat`）。
//!
//! 从上到下：切换 Agent 和几个按钮的一行、对话、审批卡片、带上的选区、多行输入框。对话按面板
//! 宽度折行，折好的行按段缓存（段改了或宽度变了才重折）。

use cpui_render::{Color, Font, Frame, Rect};
use winc_agent::chat::{Approval, ApprovalKind, Decision, Remember};
use winc_i18n::t;

use super::fields::{AREA_LINE, draw_area_field, wrap_area_field};
use super::{field_box, ui_text_small};
use crate::app::agent::chat::{
    ChatHit, ChatMenu, Entry, EntryKind, MenuKind, approval_text, mode_label,
};
use crate::app::{App, Focus};

/// 顶上一行的高度。
const BAR: f32 = 32.0;
/// 左右留白。
const PAD: f32 = 12.0;
/// 小字和代码的行高。
const SMALL_LINE: f32 = 17.0;
/// 段与段的间距。
const GAP: f32 = 8.0;
/// 输入框最多显示几行，再多就在框里滚动。
const INPUT_ROWS: f32 = 8.0;
/// 按钮的高度。
const BUTTON_H: f32 = 22.0;

mod markdown;
mod status;

use markdown::{CELL_PAD, Row, RowKind, Sizes, Span, Style};

use crate::app::agent::chat::{ChatPoint, ChatRun, ChatState, chars_in};

/// 第 `entry` 段排好了几行（还没排过时为 `None`）。
pub(crate) fn row_count(chat: &ChatState, entry: usize) -> Option<usize> {
    Some(chat.layout.entries.get(entry)?.as_ref()?.2.len())
}

/// 第 `entry` 段第 `row` 行的字。
pub(crate) fn row_text(chat: &ChatState, entry: usize, row: usize) -> Option<String> {
    Some(chat.layout.entries.get(entry)?.as_ref()?.2.get(row)?.text())
}

/// 从 `from` 到 `to`（`from` 在前）的字：同一段里折下来的行直接接上，别的行之间换行，段与段之间
/// 空一行；从行首选起的列表行带上项目符号。
pub(crate) fn selection_text(chat: &ChatState, from: ChatPoint, to: ChatPoint) -> String {
    let mut out = String::new();
    let mut last: Option<usize> = None;
    let slots = chat.layout.entries.iter().enumerate();
    for (i, slot) in slots.take(to.entry + 1).skip(from.entry) {
        let Some((_, _, rows)) = slot else {
            continue;
        };
        for (r, row) in rows.iter().enumerate() {
            let text = row.text();
            let Some((s, e)) = chars_in(Some((from, to)), (i, r), text.chars().count()).or(
                // 选区里整行空着的行（段落间距）也算，换行要留下来。
                ((i, r) > (from.entry, from.row) && (i, r) < (to.entry, to.row)).then_some((0, 0)),
            ) else {
                continue;
            };
            match last {
                Some(prev) if prev != i => out.push_str("\n\n"),
                Some(_) if !row.soft => out.push('\n'),
                _ => {}
            }
            last = Some(i);
            if s == 0
                && let Some(marker) = &row.marker
            {
                out.push_str(marker);
                out.push(' ');
            }
            out.extend(text.chars().skip(s).take(e - s));
        }
    }
    out.trim_end().to_owned()
}

/// 画一行字时记下的东西：第几段、选区、记到哪里。
struct Pick<'a> {
    entry: usize,
    sel: Option<(ChatPoint, ChatPoint)>,
    runs: &'a mut Vec<ChatRun>,
}

impl Pick<'_> {
    /// 记下第 `row` 行（矩形 `rect`，字从 `x0` 起，各字右边界 `edges`），有选中的部分先铺上选区
    /// 的底色。
    fn record(
        &mut self,
        app: &App,
        frame: &mut Frame<'_>,
        (row, rect, x0): (usize, Rect, f32),
        edges: Vec<f32>,
        clip: Rect,
    ) {
        if let Some((s, e)) = chars_in(self.sel, (self.entry, row), edges.len()) {
            let left = if s == 0 { x0 } else { edges[s - 1] };
            let band = Rect::new(left, rect.y, edges[e - 1] - left, rect.h);
            frame.rect_clipped(band, 2.0, app.palette.selection, clip);
        }
        self.runs.push(ChatRun {
            entry: self.entry,
            row,
            rect,
            x: x0,
            edges,
        });
    }
}

/// 从 `x` 起一个个量 `spans` 里的字，把右边界追加到 `edges`，返回量到的右端。
fn char_edges(
    frame: &mut Frame<'_>,
    spans: &[Span],
    size: f32,
    mut x: f32,
    edges: &mut Vec<f32>,
) -> f32 {
    let mut buf = [0u8; 4];
    for span in spans {
        let font = markdown::font(span.style, size);
        for c in span.text.chars() {
            x += frame.measure(font, c.encode_utf8(&mut buf));
            edges.push(x);
        }
    }
    x
}

/// 各段排好的行：段的位置 → （段的版本、宽度、行）。
#[derive(Debug, Default)]
pub(crate) struct LayoutCache {
    entries: Vec<Option<(u64, u32, Vec<Row>)>>,
}

/// 提问的气泡里文字离边的距离。
const BUBBLE: f32 = 8.0;

/// 一段排好的行：提问和回答按 Markdown，过程说明和出错是纯文字，差异按代码。
fn layout_entry(app: &App, frame: &mut Frame<'_>, entry: &Entry, width: f32) -> Vec<Row> {
    let sizes = Sizes {
        text: app.fonts.ui,
        small: app.fonts.ui_small,
    };
    let mut measure = |font: Font, text: &str| frame.measure(font, text);
    match entry.kind {
        EntryKind::User => markdown::layout(&entry.text, width - 2.0 * BUBBLE, sizes, &mut measure),
        EntryKind::Agent => markdown::layout(&entry.text, width, sizes, &mut measure),
        EntryKind::Proposal => {
            markdown::layout(&entry.text, width - 2.0 * BUBBLE, sizes, &mut measure)
        }
        EntryKind::Note => {
            markdown::plain(&entry.text, Style::Muted, width, sizes.small, &mut measure)
        }
        EntryKind::Error => {
            markdown::plain(&entry.text, Style::Error, width, sizes.text, &mut measure)
        }
        EntryKind::Tool => match entry.tool.as_deref() {
            Some(tool) if tool.open && !tool.detail.is_empty() && tool.thinking => {
                markdown::plain(&tool.detail, Style::Muted, width, sizes.small, &mut measure)
            }
            Some(tool) if tool.open && !tool.detail.is_empty() && tool.diff => {
                markdown::diff(&tool.detail, width, sizes.small, &mut measure)
            }
            Some(tool) if tool.open && !tool.detail.is_empty() => {
                markdown::output(&tool.detail, width, sizes.small, &mut measure)
            }
            _ => Vec::new(),
        },
    }
}

/// 工具块标题行的高度。
const TOOL_H: f32 = 24.0;

/// 一段的高度（不含段间距）。
fn entry_height(entry: &Entry, rows: &[Row]) -> f32 {
    let body: f32 = rows.iter().map(|r| r.h).sum();
    match entry.kind {
        EntryKind::User | EntryKind::Proposal => body + 2.0 * (BUBBLE - 2.0),
        EntryKind::Tool if rows.is_empty() => TOOL_H,
        EntryKind::Tool => TOOL_H + body + 6.0,
        _ => body,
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
    let box_h = rows * AREA_LINE + 14.0 + TOOLBAR;
    let input = Rect::new(area.x + PAD, area.bottom() - PAD - box_h, box_w, box_h);
    field_box(app, frame, input, p.editor_bg, focused, false);
    let text_area = Rect::new(input.x + 8.0, input.y + 7.0, text_w, rows * AREA_LINE);
    let placeholder = if app.agent.chat.backend == winc_agent::chat::Backend::Codex
        && app.agent.chat.busy()
        && app.agent.chat.questions.is_empty()
    {
        t!("agent-chat-queue-hint").to_owned()
    } else {
        t!(
            "agent-chat-placeholder",
            agent = app.agent.chat.backend.name()
        )
    };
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
    let toolbar = Rect::new(input.x, input.bottom() - TOOLBAR, input.w, TOOLBAR);
    draw_toolbar(app, frame, toolbar, &mut hits);
    let mut bottom = input.y - 6.0;

    // 附件标签。
    bottom = draw_attachments(app, frame, (area, bottom), &mut hits);
    bottom = draw_actions(app, frame, area, bottom, &mut hits);

    // 状态条：计划、子代理、改动；展开的一项画在它上方。
    let strip_top = status::draw_strip(app, frame, (area, bottom), &mut hits);
    if strip_top < bottom {
        bottom = strip_top - 4.0;
        match app.agent.chat.open_strip() {
            Some(crate::app::agent::chat::Strip::Changes) => {
                bottom = draw_changes(app, frame, (area, bottom), &mut hits) - 6.0;
            }
            Some(item) => {
                bottom = status::draw_list(app, frame, item, (area, bottom), &mut hits) - 6.0;
            }
            None => {}
        }
    }

    // 问题卡片。
    if let Some(asking) = app.agent.chat.questions.front().cloned() {
        bottom = draw_question(app, frame, &asking, (area, bottom), &mut hits) - 6.0;
    }

    // 审批卡片。
    if let Some(approval) = app.agent.chat.approvals.front().cloned() {
        bottom = draw_approval(app, frame, &approval, (area, bottom), &mut hits) - 6.0;
    }

    let transcript = Rect::new(
        area.x,
        separator.bottom(),
        area.w,
        (bottom - separator.bottom()).max(0.0),
    );
    app.agent.chat.transcript = transcript;
    draw_transcript(app, frame, transcript, &mut hits);
    // `@文件` 补全盖在输入框上方，点击先算它。
    let mut popup = Vec::new();
    draw_mention(app, frame, (area, input.y - 4.0), &mut popup);
    draw_menu(app, frame, area, &mut popup);
    popup.append(&mut hits);
    app.agent.chat.hits = popup;
}

/// 输入框上方的待发消息和当前可用操作。审批和提问优先。
fn draw_actions(
    app: &App,
    frame: &mut Frame<'_>,
    area: Rect,
    mut bottom: f32,
    hits: &mut Vec<(Rect, ChatHit)>,
) -> f32 {
    let chat = &app.agent.chat;
    if chat.backend != winc_agent::chat::Backend::Codex
        || !chat.questions.is_empty()
        || !chat.approvals.is_empty()
    {
        return bottom;
    }
    let mut row = |title: &str, buttons: &[(&str, ChatHit, bool)]| {
        if bottom < area.y + BAR + BUTTON_H {
            return;
        }
        let font = Font::ui(app.fonts.ui_small);
        let p = &*app.palette;
        let y = bottom - BUTTON_H;
        let width = area.w - PAD * 2.0;
        let mut right = area.right() - PAD;
        let max = (width - 4.0) / buttons.len() as f32;
        for &(label, hit, primary) in buttons {
            let w = (frame.measure(font, label) + 16.0).min(max);
            let rect = Rect::new(right - w, y, w, BUTTON_H);
            let label = ellipsize(frame, font, label, (w - 16.0).max(0.0));
            let ink = if primary { p.text_on_accent } else { p.text };
            frame.rounded(rect, 5.0, if primary { p.accent } else { p.hover });
            ui_text_small(frame, app, rect.x + 8.0, rect, &label, ink, rect);
            hits.push((rect, hit));
            right = rect.x - 4.0;
        }
        let room = right - area.x - PAD;
        if room > 12.0 && !title.is_empty() {
            let label = ellipsize(frame, font, title, room);
            let rect = Rect::new(area.x + PAD, y, room, BUTTON_H);
            ui_text_small(frame, app, rect.x, rect, &label, p.text_muted, rect);
        }
        bottom = y - 5.0;
    };
    if chat.flow.failed {
        row(
            "",
            &[
                (t!("agent-chat-retry"), ChatHit::RetryOpen, true),
                (t!("agent-chat-start-new"), ChatHit::FreshSession, false),
            ],
        );
    } else if chat.can_use_proposal() {
        row(
            t!("agent-chat-proposal"),
            &[
                (t!("agent-chat-execute"), ChatHit::ExecutePlan, true),
                (t!("agent-chat-revise"), ChatHit::RevisePlan, false),
            ],
        );
    } else if chat.busy() && !chat.input.text().trim().is_empty() {
        row(
            "",
            &[
                (t!("agent-chat-queue"), ChatHit::Queue, true),
                (t!("agent-chat-steer"), ChatHit::Steer, false),
            ],
        );
    }
    if let Some(text) = chat.flow.next_label() {
        let mut buttons = vec![(t!("agent-chat-remove-next"), ChatHit::RemoveNext, false)];
        if !chat.busy() && chat.flow.can_resume() {
            buttons.push((t!("agent-chat-send-next"), ChatHit::SendNext, true));
        }
        row(&text, &buttons);
    }
    bottom
}

/// 顶栏：对话的标题（第一个问题），右边是「新对话」和「更多」。
fn draw_bar(app: &App, frame: &mut Frame<'_>, bar: Rect, hits: &mut Vec<(Rect, ChatHit)>) {
    let p = &*app.palette;
    let chat = &app.agent.chat;
    let y = bar.y + (bar.h - BUTTON_H) / 2.0;
    let mut right = bar.right() - PAD + 4.0;
    for hit in [
        ChatHit::Menu(MenuKind::More),
        ChatHit::New,
        ChatHit::Menu(MenuKind::History),
    ] {
        let rect = Rect::new(right - BUTTON_H, y, BUTTON_H, BUTTON_H);
        let open = matches!(hit, ChatHit::Menu(kind) if chat.menu.as_ref().is_some_and(|m| m.kind == kind));
        if open {
            frame.rounded(rect, 5.0, p.hover);
        } else {
            hover_fill(app, frame, rect);
        }
        let center = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        match hit {
            ChatHit::New => crate::icons::plus(frame, center, 12.0, p.text_muted, bar),
            ChatHit::Menu(MenuKind::History) => {
                crate::icons::history(frame, center, p.text_muted, bar);
            }
            _ => crate::icons::more(frame, center, p.text_muted, bar),
        }
        hits.push((rect, hit));
        right = rect.x - 2.0;
    }
    let title = (chat.entries.iter())
        .find(|e| e.kind == EntryKind::User)
        .and_then(|e| e.text.lines().next())
        .map_or_else(|| t!("agent-chat-title-new").to_owned(), str::to_owned);
    let font = Font::ui(app.fonts.ui_small).bold();
    let room = (right - bar.x - PAD - 4.0).max(0.0);
    let title = ellipsize(frame, font, &title, room);
    let base = (bar.y + bar.h / 2.0 + app.fonts.ui_small * 0.36).round();
    frame.text(font, (bar.x + PAD, base), &title, p.text, bar);
}

/// 输入框底部工具条的高度。
const TOOLBAR: f32 = 28.0;

/// 输入框底部的工具条：Agent、权限模式、模型（含思考强度）三个下拉，右边是发送（回答中是停止）。
fn draw_toolbar(app: &App, frame: &mut Frame<'_>, bar: Rect, hits: &mut Vec<(Rect, ChatHit)>) {
    let p = &*app.palette;
    let chat = &app.agent.chat;
    let size = app.fonts.ui_small;
    let small = Font::ui(size);
    let h = TOOLBAR - 6.0;
    let y = bar.y + 2.0;
    let base = (y + h / 2.0 + size * 0.36).round();

    // 右边：发送或停止。
    let send = Rect::new(bar.right() - 6.0 - h, y, h, h);
    let busy = chat.busy();
    let ready = busy || !chat.input.text().trim().is_empty();
    let fill = match (busy, ready) {
        (true, _) => p.error,
        (false, true) => p.accent,
        (false, false) => p.hover,
    };
    frame.rounded(send, h / 2.0, fill);
    let center = (send.x + h / 2.0, send.y + h / 2.0);
    if busy {
        frame.rounded(
            Rect::new(center.0 - 4.0, center.1 - 4.0, 8.0, 8.0),
            1.5,
            p.text_on_accent,
        );
    } else {
        let ink = if ready { p.text_on_accent } else { p.text_dim };
        crate::icons::chevron(frame, center, 10.0, crate::icons::Direction::Up, ink, bar);
    }
    hits.push((send, ChatHit::Send));

    // 左边：三个下拉，放不下的截短。
    let mode = mode_label(chat.mode().as_deref());
    let buttons = [
        (MenuKind::Agent, chat.backend.name().to_owned()),
        (MenuKind::Mode, mode),
        (MenuKind::Model, chat.model_button()),
    ];
    let mut x = bar.x + 6.0;
    for (kind, label) in buttons {
        let room = (send.x - 6.0 - x - 22.0).max(0.0);
        if room < 24.0 {
            break;
        }
        let label = ellipsize(frame, small, &label, room.min(180.0));
        let w = frame.measure(small, &label) + 22.0;
        let rect = Rect::new(x, y, w, h);
        let open = chat.menu.as_ref().is_some_and(|m| m.kind == kind);
        if open {
            frame.rounded(rect, 5.0, p.hover);
        } else {
            hover_fill(app, frame, rect);
        }
        let ink = if kind == MenuKind::Mode && chat.mode().as_deref().is_some_and(is_open_mode) {
            p.warning
        } else {
            p.text_muted
        };
        frame.text(small, (x + 6.0, base), &label, ink, bar);
        let arrow = (rect.right() - 9.0, y + h / 2.0);
        let direction = if open {
            crate::icons::Direction::Up
        } else {
            crate::icons::Direction::Down
        };
        crate::icons::chevron(frame, arrow, 7.0, direction, p.text_dim, bar);
        hits.push((rect, ChatHit::Menu(kind)));
        x = rect.right() + 2.0;
    }
}

/// 不用审批就能动手的权限模式：工具条上用醒目的颜色。
fn is_open_mode(mode: &str) -> bool {
    matches!(mode, "bypassPermissions" | "full-access")
}

/// 开着的下拉菜单：在按钮上方弹出，每项名字、说明，选中的打勾；有二级菜单时在旁边再弹一张。
fn draw_menu(app: &App, frame: &mut Frame<'_>, area: Rect, hits: &mut Vec<(Rect, ChatHit)>) {
    let Some(menu) = &app.agent.chat.menu else {
        return;
    };
    let card = menu_card(app, frame, menu, area, None);
    let mut own = Vec::new();
    draw_menu_items(app, frame, menu, card, ChatHit::Pick, &mut own);
    // 菜单底下的东西点不到；各项先于整张卡片。
    own.push((card, ChatHit::Menu(menu.kind)));
    if let Some(sub) = &menu.sub {
        let sub_card = menu_card(app, frame, sub, area, Some(card));
        let mut sub_hits = Vec::new();
        draw_menu_items(app, frame, sub, sub_card, ChatHit::SubPick, &mut sub_hits);
        sub_hits.push((sub_card, ChatHit::Menu(menu.kind)));
        sub_hits.append(&mut own);
        own = sub_hits;
    }
    hits.splice(0..0, own);
}

/// 分隔线占的高度。
const SEP_H: f32 = 9.0;
/// 菜单底下说明的高度。
const NOTE_H: f32 = 24.0;

/// 菜单每行的高度：有说明的两行字。
fn menu_row_h(menu: &ChatMenu) -> f32 {
    if menu.items.iter().any(|i| !i.detail.is_empty()) {
        38.0
    } else {
        26.0
    }
}

/// 画出菜单 `menu` 的卡片底，返回卡片的位置。`beside` 是它的上一级菜单：二级菜单贴在它旁边
/// （右边放不下就放左边），底边和弹出它的那一行对齐。
fn menu_card(
    app: &App,
    frame: &mut Frame<'_>,
    menu: &ChatMenu,
    area: Rect,
    beside: Option<Rect>,
) -> Rect {
    let p = &*app.palette;
    let row_h = menu_row_h(menu);
    let lines = menu.items.len().max(1) as f32;
    let seps = menu.items.iter().filter(|i| i.separator).count() as f32;
    let note = if menu.note.is_empty() { 0.0 } else { NOTE_H };
    let full = lines * row_h + seps * SEP_H + note + 8.0;
    let card = match beside {
        None => {
            let above = menu.anchor.y - 4.0 - area.y - 4.0;
            let below = area.bottom() - menu.anchor.bottom() - 8.0;
            let w = (area.w - 2.0 * PAD).min(300.0).max(menu.anchor.w);
            let x = menu.anchor.x.min(area.right() - PAD - w).max(area.x + PAD);
            // 上方放不下、下方更宽敞时（顶栏的菜单）往下弹。
            if full > above && below > above {
                let h = full.min(below.max(row_h + 8.0));
                Rect::new(x, menu.anchor.bottom() + 4.0, w, h)
            } else {
                let h = full.min(above.max(row_h + 8.0));
                Rect::new(x, menu.anchor.y - 4.0 - h, w, h)
            }
        }
        Some(parent) => {
            let w = 160.0_f32.min(area.w - 2.0 * PAD);
            let right = parent.right() + 4.0;
            let x = if right + w <= area.right() - 2.0 {
                right
            } else {
                (parent.x - 4.0 - w).max(area.x + 2.0)
            };
            let h = full.min(area.h - 8.0);
            let y = (menu.anchor.bottom() + 4.0 - h).max(area.y + 4.0);
            Rect::new(x, y, w, h)
        }
    };
    frame.rounded(card.inset(-1.0, -1.0), 7.0, p.border);
    frame.rounded(card, 6.0, p.popup_bg);
    card
}

/// 画菜单 `menu` 的各项，放进卡片 `card`；点第几项是 `pick(index)`。
fn draw_menu_items(
    app: &App,
    frame: &mut Frame<'_>,
    menu: &ChatMenu,
    card: Rect,
    pick: fn(usize) -> ChatHit,
    hits: &mut Vec<(Rect, ChatHit)>,
) {
    let p = &*app.palette;
    let size = app.fonts.ui_small;
    let small = Font::ui(size);
    let row_h = menu_row_h(menu);
    if menu.items.is_empty() {
        let base = (card.y + 4.0 + row_h / 2.0 + size * 0.36).round();
        frame.text(small, (card.x + 12.0, base), &menu.empty, p.text_dim, card);
        return;
    }
    let open_sub = menu.sub.is_some();
    let (mx, my) = app.mouse_position();
    // 底下的说明占最后一行。
    let bottom = if menu.note.is_empty() {
        card.bottom() - 4.0
    } else {
        let line = card.bottom() - 4.0 - NOTE_H;
        frame.rect(
            Rect::new(card.x + 8.0, line.round(), card.w - 16.0, 1.0),
            p.border,
        );
        let base = (line + NOTE_H / 2.0 + size * 0.36).round();
        let note = ellipsize(frame, small, &menu.note, card.w - 20.0);
        frame.text(small, (card.x + 12.0, base), &note, p.text_dim, card);
        line
    };
    let mut y = card.y + 4.0;
    for (index, item) in menu.items.iter().enumerate() {
        if item.separator {
            let line = (y + SEP_H / 2.0).round();
            frame.rect(Rect::new(card.x + 8.0, line, card.w - 16.0, 1.0), p.border);
            y += SEP_H;
        }
        if y + row_h > bottom + 0.5 {
            break;
        }
        let row = Rect::new(card.x + 4.0, y, card.w - 8.0, row_h);
        y += row_h;
        if row.contains(mx, my) || (item.submenu && open_sub) {
            frame.rounded(row, 4.0, p.hover);
        }
        let (name_base, detail_base) = if item.detail.is_empty() {
            ((row.y + row.h / 2.0 + size * 0.36).round(), 0.0)
        } else {
            ((row.y + 15.0).round(), (row.y + 31.0).round())
        };
        // 右边：现值和 ›，或者打勾。
        let mut right = row.right() - 8.0;
        if item.submenu {
            let center = (right - 4.0, row.y + row.h / 2.0);
            let arrow = crate::icons::Direction::Right;
            crate::icons::chevron(frame, center, 7.0, arrow, p.text_dim, card);
            right -= 14.0;
            if !item.value.is_empty() {
                let w = frame.measure(small, &item.value);
                frame.text(
                    small,
                    (right - w, name_base),
                    &item.value,
                    p.text_muted,
                    card,
                );
                right -= w + 8.0;
            }
        } else if item.checked {
            let center = (right - 6.0, row.y + row.h / 2.0);
            crate::icons::check(frame, center, 12.0, p.accent, card);
            right -= 18.0;
        }
        let text_w = (right - row.x - 10.0).max(0.0);
        let name = ellipsize(frame, small, &item.label, text_w);
        let font = if item.checked { small.bold() } else { small };
        frame.text(font, (row.x + 10.0, name_base), &name, p.text, card);
        if !item.detail.is_empty() {
            let detail = ellipsize(frame, small, &item.detail, text_w);
            frame.text(
                small,
                (row.x + 10.0, detail_base),
                &detail,
                p.text_dim,
                card,
            );
        }
        hits.push((row, pick(index)));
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
    approval: &Approval,
    (area, bottom): (Rect, f32),
    hits: &mut Vec<(Rect, ChatHit)>,
) -> f32 {
    let what = &approval.what;
    let p = &*app.palette;
    let width = area.w - 2.0 * PAD - 20.0;
    let font = Font::ui(app.fonts.ui_small);
    let mut lines = Vec::new();
    let more = app.agent.chat.approvals.len();
    // 记录里可用短命令，审批时必须能看到完整命令，包括末尾的参数。
    let mut head = match what {
        ApprovalKind::Command { command, .. } => {
            t!("agent-chat-ask-command", command = command.as_str())
        }
        _ => approval_text(what),
    };
    if more > 1 {
        head.push_str(&format!("（1/{more}）"));
    }
    wrap(frame, font, &head, width, &mut lines);
    let reason = match what {
        ApprovalKind::Permissions { reason, .. }
        | ApprovalKind::Command { reason, .. }
        | ApprovalKind::Files { reason, .. } => reason.as_deref(),
        ApprovalKind::Tool { .. } => None,
    };
    let mut detail = Vec::new();
    if let Some(reason) = reason {
        wrap(frame, font, reason, width, &mut detail);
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
    // 选项依服务端的顺序排列；窄面板里放不下时，按钮另起一行。
    let mut buttons = Vec::new();
    let left = area.x + PAD + 8.0;
    let edge = area.right() - PAD - 8.0;
    let mut right = edge;
    let mut by = bottom - 8.0 - BUTTON_H;
    for &decision in approval.decisions.iter().rev() {
        let label = match decision {
            Decision::Allow => t!("agent-chat-allow"),
            Decision::AllowAndRemember => match approval.remember {
                Remember::No => continue,
                Remember::Session => t!("agent-chat-allow-session"),
                Remember::Always => t!("agent-chat-allow-always"),
            },
            Decision::Deny => t!("agent-chat-deny"),
            Decision::Cancel => t!("agent-chat-cancel-turn"),
        };
        let w = frame.measure(font, label) + 20.0;
        if right - w < left && right < edge {
            right = edge;
            by -= BUTTON_H + 6.0;
        }
        if right - w >= left {
            buttons.push((label, decision, Rect::new(right - w, by, w, BUTTON_H)));
            right -= w + 6.0;
        }
    }
    let mut text_h = (lines.len() + detail.len()) as f32 * SMALL_LINE;
    let buttons_h = bottom - by + 14.0;
    // 卡片顶部超出可见区域时，不能让用户只看见一部分权限就点允许。
    if bottom - text_h - buttons_h < area.y + BAR {
        buttons.retain(|(_, d, _)| matches!(d, Decision::Deny | Decision::Cancel));
        lines.clear();
        detail.clear();
        wrap(
            frame,
            font,
            t!("agent-chat-approval-unsupported"),
            width,
            &mut lines,
        );
        text_h = lines.len() as f32 * SMALL_LINE;
    }
    let h = text_h + buttons_h;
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
    for (label, decision, rect) in buttons {
        let primary = decision == Decision::Allow;
        if primary {
            frame.rounded(rect, 5.0, p.accent);
        } else {
            frame.rounded(rect, 5.0, p.hover);
        }
        let ink = if primary { p.text_on_accent } else { p.text };
        ui_text_small(frame, app, rect.x + 10.0, rect, label, ink, card);
        hits.push((rect, ChatHit::Approve(decision)));
    }
    card.y
}

/// 问题的一个答案一行（有说明时两行）的高度。
const OPTION_H: f32 = 22.0;

/// 问题卡片：谁问的（第几个问题）、问题、各个答案；能自己写答案时提示用输入框。单选点答案就答了，
/// 多选勾好后点「确定」。返回卡片的上边。
fn draw_question(
    app: &App,
    frame: &mut Frame<'_>,
    asking: &crate::app::agent::chat::Asking,
    (area, bottom): (Rect, f32),
    hits: &mut Vec<(Rect, ChatHit)>,
) -> f32 {
    let Some(item) = asking.item() else {
        return bottom + 6.0;
    };
    let p = &*app.palette;
    let width = area.w - 2.0 * PAD - 20.0;
    let small = Font::ui(app.fonts.ui_small);
    let text = Font::ui(app.fonts.ui);
    let line = (app.fonts.ui * 1.5).round();

    let mut head = t!("agent-chat-asks", agent = app.agent.chat.backend.name());
    let count = asking.question.items.len();
    if count > 1 {
        head.push_str(&format!("（{}/{count}）", asking.step + 1));
    }
    if !item.header.is_empty() {
        head.push_str(" · ");
        head.push_str(&item.header);
    }
    let mut question = Vec::new();
    wrap(frame, text, &item.question, width, &mut question);
    let option_h = |o: &winc_agent::chat::QuestionOption| {
        if o.description.is_empty() {
            OPTION_H
        } else {
            OPTION_H + SMALL_LINE - 4.0
        }
    };
    let options_h: f32 = item.options.iter().map(option_h).sum();
    let mut hint = Vec::new();
    if item.other {
        wrap(
            frame,
            small,
            t!("agent-chat-question-hint"),
            width,
            &mut hint,
        );
    }
    let h = 8.0
        + SMALL_LINE
        + question.len() as f32 * line
        + 4.0
        + options_h
        + hint.len() as f32 * SMALL_LINE
        + 8.0
        + BUTTON_H
        + 8.0;
    let card = Rect::new(area.x + PAD, bottom - h, area.w - 2.0 * PAD, h);
    frame.rounded(card.inset(-1.0, -1.0), 7.0, p.accent);
    frame.rounded(card, 6.0, p.popup_bg);
    let x = card.x + 10.0;
    let mut y = card.y + 8.0;
    frame.text(
        small,
        (x, baseline(y, SMALL_LINE)),
        &head,
        p.text_muted,
        card,
    );
    y += SMALL_LINE;
    for row in &question {
        frame.text(text, (x, baseline(y, line)), row, p.text, card);
        y += line;
    }
    y += 4.0;

    // 答案：单选是圆圈，多选是方框。
    let (mx, my) = app.mouse_position();
    for (i, option) in item.options.iter().enumerate() {
        let rh = option_h(option);
        let row = Rect::new(card.x + 4.0, y, card.w - 8.0, rh);
        if row.contains(mx, my) {
            frame.rounded(row, 4.0, p.hover);
        }
        let picked = asking.picked.contains(&i);
        let mark = match (item.multi, picked) {
            (true, true) => "☑",
            (true, false) => "☐",
            (false, _) => "○",
        };
        let ink = if picked { p.accent } else { p.text_muted };
        frame.text(small, (x, baseline(y, OPTION_H)), mark, ink, card);
        let label_x = x + 18.0;
        let room = card.right() - 10.0 - label_x;
        let label = ellipsize(frame, small, &option.label, room);
        frame.text(
            small,
            (label_x, baseline(y, OPTION_H)),
            &label,
            p.text,
            card,
        );
        if !option.description.is_empty() {
            let note = ellipsize(frame, small, &option.description, room);
            let at = (label_x, baseline(y + OPTION_H - 6.0, SMALL_LINE));
            frame.text(small, at, &note, p.text_dim, card);
        }
        hits.push((row, ChatHit::Choose(i)));
        y += rh;
    }
    for row in &hint {
        frame.text(small, (x, baseline(y, SMALL_LINE)), row, p.text_dim, card);
        y += SMALL_LINE;
    }

    // 按钮：跳过；多选还有「确定」（勾了才能点）。
    let mut right = card.right() - 8.0;
    let by = card.bottom() - 8.0 - BUTTON_H;
    let confirm = item.multi.then(|| t!("agent-chat-question-confirm"));
    let buttons = [
        confirm.map(|label| (label, ChatHit::ConfirmChoice, !asking.picked.is_empty())),
        Some((t!("agent-chat-question-skip"), ChatHit::SkipQuestion, false)),
    ];
    for (label, hit, primary) in buttons.into_iter().flatten() {
        let w = frame.measure(small, label) + 20.0;
        let rect = Rect::new(right - w, by, w, BUTTON_H);
        frame.rounded(rect, 5.0, if primary { p.accent } else { p.hover });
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
fn draw_transcript(
    app: &mut App,
    frame: &mut Frame<'_>,
    area: Rect,
    hits: &mut Vec<(Rect, ChatHit)>,
) {
    if area.h <= 0.0 {
        return;
    }
    let p = app.palette.clone();
    let width = area.w - 2.0 * PAD;
    let busy = app.agent.chat.busy();
    app.agent.chat.runs.clear();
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

    // 排版（用缓存）。
    let mut cache = std::mem::take(&mut app.agent.chat.layout);
    let key = width.to_bits();
    let entries = std::mem::take(&mut app.agent.chat.entries);
    cache.entries.resize(entries.len(), None);
    for (i, entry) in entries.iter().enumerate() {
        let fresh =
            matches!(&cache.entries[i], Some((rev, w, _)) if *rev == entry.revision && *w == key);
        if !fresh {
            let rows = layout_entry(app, frame, entry, width);
            cache.entries[i] = Some((entry.revision, key, rows));
        }
    }
    // 各段的位置。空的段（分隔）不占地方；提问后的第一段回答前写上 Agent 的名字。
    let mut blocks = Vec::new();
    let mut y = GAP;
    let mut after_user = false;
    for (i, entry) in entries.iter().enumerate() {
        let rows = cache.entries[i]
            .as_ref()
            .map_or(&[][..], |(_, _, r)| r.as_slice());
        if entry.kind != EntryKind::Tool && (rows.is_empty() || entry.text.is_empty()) {
            continue;
        }
        let label = match entry.kind {
            EntryKind::User | EntryKind::Proposal => true,
            EntryKind::Agent => after_user,
            _ => false,
        };
        after_user = entry.kind == EntryKind::User;
        if label {
            y += SMALL_LINE;
        }
        let h = entry_height(entry, rows);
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
    let sel = chat.sel;
    let mut runs = Vec::new();

    frame.within(area, |frame| {
        let small = Font::ui(app.fonts.ui_small);
        for &(i, top, h, label) in &blocks {
            let entry = &entries[i];
            let y = area.y + top - scroll;
            if y + h < area.y - SMALL_LINE || y > area.bottom() + SMALL_LINE {
                continue;
            }
            let x = area.x + PAD;
            if label {
                let name = match entry.kind {
                    EntryKind::User => t!("agent-chat-you"),
                    EntryKind::Proposal => t!("agent-chat-proposal"),
                    _ => agent,
                };
                let at = (x, baseline(y - SMALL_LINE, SMALL_LINE));
                frame.text(small, at, name, p.text_dim, area);
            }
            let rows = cache.entries[i]
                .as_ref()
                .map_or(&[][..], |(_, _, r)| r.as_slice());
            if entry.kind == EntryKind::Tool
                && let Some(tool) = entry.tool.as_deref()
            {
                draw_tool(app, frame, (i, tool), (x, y, width), area, hits);
                let pick = Pick {
                    entry: i,
                    sel,
                    runs: &mut runs,
                };
                draw_rows(app, frame, rows, (x, y + TOOL_H + 2.0), width, area, pick);
            } else if matches!(entry.kind, EntryKind::User | EntryKind::Proposal) {
                let fill = if entry.kind == EntryKind::Proposal {
                    p.popup_bg
                } else {
                    p.accent_fill
                };
                frame.rounded(Rect::new(x - 4.0, y, width + 8.0, h), 8.0, fill);
                if entry.kind == EntryKind::Proposal {
                    frame.rounded(
                        Rect::new(x - 4.0, y + 4.0, 2.0, (h - 8.0).max(0.0)),
                        1.0,
                        p.accent,
                    );
                }
                let inner = (x - 4.0 + BUBBLE, y + BUBBLE - 2.0);
                let pick = Pick {
                    entry: i,
                    sel,
                    runs: &mut runs,
                };
                draw_rows(app, frame, rows, inner, width - 2.0 * BUBBLE, area, pick);
            } else {
                let pick = Pick {
                    entry: i,
                    sel,
                    runs: &mut runs,
                };
                draw_rows(app, frame, rows, (x, y), width, area, pick);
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
    app.agent.chat.runs = runs;
}

/// 画排好的行，左上角在 (`x`, `y`)。
fn draw_rows(
    app: &App,
    frame: &mut Frame<'_>,
    rows: &[Row],
    (x, mut y): (f32, f32),
    width: f32,
    clip: Rect,
    mut pick: Pick<'_>,
) {
    let p = &*app.palette;
    for (r, row) in rows.iter().enumerate() {
        if y > clip.bottom() {
            break;
        }
        if y + row.h < clip.y {
            y += row.h;
            continue;
        }
        if let RowKind::Table { header, top, end } = row.kind {
            // 先铺表头的底色，再铺选区，最后画线和字。
            if header && let Some(last) = row.cells.last() {
                let band = Rect::new(x, y, last.x + last.w, row.h);
                frame.rect_clipped(band, 0.0, p.hover, clip);
            }
            let mut edges = Vec::new();
            for (c, cell) in row.cells.iter().enumerate() {
                char_edges(
                    frame,
                    &cell.spans,
                    row.size,
                    x + cell.x + CELL_PAD,
                    &mut edges,
                );
                if let Some(next) = row.cells.get(c + 1) {
                    edges.push(x + next.x + CELL_PAD);
                }
            }
            let x0 = x + row.cells.first().map_or(0.0, |c| c.x) + CELL_PAD;
            pick.record(
                app,
                frame,
                (r, Rect::new(x, y, width, row.h), x0),
                edges,
                clip,
            );
            draw_table_row(app, frame, row, (x, y), (top, end), clip);
            y += row.h;
            continue;
        }
        match row.kind {
            RowKind::Space | RowKind::Text | RowKind::Table { .. } => {}
            RowKind::Rule => {
                let line = Rect::new(x, (y + row.h / 2.0).round(), width, 1.0);
                frame.rect_clipped(line, 0.0, p.separator, clip);
            }
            RowKind::Quote => {
                let bar = Rect::new(x + 2.0, y, 3.0, row.h);
                frame.rect_clipped(bar, 0.0, p.border, clip);
            }
            RowKind::Code { first, last } => {
                // 代码块的底色上下各多出一点留白。
                let top = if first { 4.0 } else { 0.0 };
                let bottom = if last { 4.0 } else { 0.0 };
                let bg = Rect::new(x, y - top, width, row.h + top + bottom);
                frame.rect_clipped(bg, 0.0, p.hover, clip);
            }
        }
        let x0 = x + row.indent;
        let mut edges = Vec::new();
        char_edges(frame, &row.spans, row.size, x0, &mut edges);
        pick.record(
            app,
            frame,
            (r, Rect::new(x, y, width, row.h), x0),
            edges,
            clip,
        );
        // 文字的基线：行高中间往下半个字高。
        let base = (y + row.h / 2.0 + row.size * 0.36).round();
        if let Some(marker) = &row.marker {
            let font = Font::ui(row.size);
            let w = frame.measure(font, marker);
            let at = x + row.indent - w - 6.0;
            frame.text(font, (at, base), marker, p.text_muted, clip);
        }
        let mut cx = x + row.indent;
        for span in &row.spans {
            let font = markdown::font(span.style, row.size);
            let color = span_color(p, span.style);
            if span.style == Style::Code {
                let w = frame.measure(font, &span.text);
                let h = (row.size * 1.3).round();
                let bg = Rect::new(cx - 2.0, (y + (row.h - h) / 2.0).round(), w + 4.0, h);
                frame.rounded(bg, 3.0, p.hover);
            }
            cx = frame.text(font, (cx, base), &span.text, color, clip);
        }
        y += row.h;
    }
}

/// 表格的一行：四周和格间画线（表头的底色由调用处先铺），各格的字从格的左边留白处开始。
fn draw_table_row(
    app: &App,
    frame: &mut Frame<'_>,
    row: &Row,
    (x, y): (f32, f32),
    (top, end): (bool, bool),
    clip: Rect,
) {
    let p = &*app.palette;
    let Some(last) = row.cells.last() else {
        return;
    };
    let w = last.x + last.w;
    let line = |frame: &mut Frame<'_>, rect: Rect| frame.rect_clipped(rect, 0.0, p.border, clip);
    if top {
        line(frame, Rect::new(x, y, w, 1.0));
    }
    if end {
        line(frame, Rect::new(x, y + row.h - 1.0, w, 1.0));
    }
    for cell in &row.cells {
        line(frame, Rect::new(x + cell.x, y, 1.0, row.h));
    }
    line(frame, Rect::new(x + w - 1.0, y, 1.0, row.h));
    let base = (y + row.h / 2.0 + row.size * 0.36).round();
    for cell in &row.cells {
        let cell_clip = Rect::new(x + cell.x, y, cell.w - CELL_PAD / 2.0, row.h).intersect(clip);
        let mut cx = x + cell.x + CELL_PAD;
        for span in &cell.spans {
            let font = markdown::font(span.style, row.size);
            let color = span_color(p, span.style);
            cx = frame.text(font, (cx, base), &span.text, color, cell_clip);
        }
    }
}

/// 一段字的颜色。
fn span_color(p: &crate::theme::Palette, style: Style) -> Color {
    match style {
        Style::Plain | Style::Bold | Style::Italic | Style::Code => p.text,
        Style::Link => p.accent,
        Style::Token(kind) => p.token(kind),
        Style::Added => p.git_added,
        Style::Deleted => p.git_deleted,
        Style::Muted => p.text_muted,
        Style::Error => p.error,
    }
}

/// 工具块的标题行：箭头、标题、结果，改文件的块右边有「差异」。点标题行点开或收起。
fn draw_tool(
    app: &App,
    frame: &mut Frame<'_>,
    (index, tool): (usize, &crate::app::agent::chat::Tool),
    (x, y, width): (f32, f32, f32),
    clip: Rect,
    hits: &mut Vec<(Rect, ChatHit)>,
) {
    let p = &*app.palette;
    let row = Rect::new(x - 4.0, y, width + 8.0, TOOL_H);
    let (mx, my) = app.mouse_position();
    let hovered = row.contains(mx, my) && clip.contains(mx, my);
    frame.rounded(row, 5.0, if hovered { p.hover } else { p.group_bg });
    let size = app.fonts.ui_small;
    let small = Font::ui(size);
    let base = (y + TOOL_H / 2.0 + size * 0.36).round();
    let has_detail = !tool.detail.is_empty();
    let arrow = match (has_detail, tool.open) {
        (false, _) => "·",
        (true, false) => "▸",
        (true, true) => "▾",
    };
    frame.text(small, (x + 2.0, base), arrow, p.text_dim, clip);

    // 右边：「差异」按钮和结果。
    let mut right = row.right() - 6.0;
    if tool.file.is_some() {
        let label = t!("agent-chat-diff");
        let w = frame.measure(small, label) + 12.0;
        let button = Rect::new(right - w, y + 3.0, w, TOOL_H - 6.0);
        if button.contains(mx, my) {
            frame.rounded(button, 4.0, p.selected_unfocused);
        }
        frame.text(small, (button.x + 6.0, base), label, p.accent, clip);
        if let Some(seen) = visible(button, clip) {
            hits.push((seen, ChatHit::Diff(index)));
        }
        right = button.x - 4.0;
    }
    if !tool.result.is_empty() {
        let ink = if tool.ok { p.text_muted } else { p.error };
        let w = frame.measure(small, &tool.result);
        frame.text(small, (right - w, base), &tool.result, ink, clip);
        right -= w + 8.0;
    }
    // 思考块的标题是一句话，不是命令。
    let font = if tool.thinking {
        small
    } else {
        Font::mono(size)
    };
    let title_clip = Rect::new(x + 14.0, y, (right - x - 14.0).max(0.0), TOOL_H).intersect(clip);
    let ink = match (tool.ok, tool.thinking) {
        (false, _) => p.error,
        (true, true) => p.text_muted,
        (true, false) => p.text,
    };
    let title = ellipsize(frame, font, &tool.title, title_clip.w);
    frame.text(font, (x + 14.0, base), &title, ink, title_clip);
    if has_detail && let Some(seen) = visible(row, clip) {
        hits.push((seen, ChatHit::Toggle(index)));
    }
}

/// `rect` 露在 `clip` 里的部分；完全看不见时为 `None`。
fn visible(rect: Rect, clip: Rect) -> Option<Rect> {
    let seen = rect.intersect(clip);
    (seen.w > 0.0 && seen.h > 0.0).then_some(seen)
}

/// 放不下时从后面截掉，加上「…」。
fn ellipsize(frame: &mut Frame<'_>, font: Font, text: &str, room: f32) -> String {
    if frame.measure(font, text) <= room {
        return text.to_owned();
    }
    let mut out = String::new();
    let dots = frame.measure(font, "…");
    let mut w = 0.0;
    for c in text.chars() {
        let a = frame.advance(font, c);
        if w + a + dots > room {
            break;
        }
        out.push(c);
        w += a;
    }
    out.push('…');
    out
}

/// 改动列表最多列出几个文件。
const CHANGE_ROWS: usize = 6;
/// 改动列表一行的高度。
const CHANGE_H: f32 = 22.0;

/// 本次会话的改动：标题行（几个文件、全部保留、全部丢弃），点开后每个文件一行（差异、保留、
/// 丢弃）。返回上边。
fn draw_changes(
    app: &App,
    frame: &mut Frame<'_>,
    (area, bottom): (Rect, f32),
    hits: &mut Vec<(Rect, ChatHit)>,
) -> f32 {
    let p = &*app.palette;
    let chat = &app.agent.chat;
    let shown = chat.changes.len().min(CHANGE_ROWS);
    let more = chat.changes.len() > CHANGE_ROWS;
    let rows = shown + usize::from(more);
    let h = 26.0 + rows as f32 * CHANGE_H + if rows > 0 { 4.0 } else { 0.0 };
    let card = Rect::new(area.x + PAD, bottom - h, area.w - 2.0 * PAD, h);
    frame.rounded(card.inset(-1.0, -1.0), 7.0, p.border);
    frame.rounded(card, 6.0, p.popup_bg);
    let size = app.fonts.ui_small;
    let small = Font::ui(size);
    let (mx, my) = app.mouse_position();

    // 标题行。
    let head = Rect::new(card.x, card.y, card.w, 26.0);
    let base = (head.y + head.h / 2.0 + size * 0.36).round();
    frame.text(small, (head.x + 10.0, base), "▾", p.text_dim, card);
    let (added, deleted) =
        (chat.changes.iter()).fold((0, 0), |(a, d), c| (a + c.added, d + c.deleted));
    let title = t!("agent-chat-changes", count = chat.changes.len());
    let end = frame.text(small, (head.x + 24.0, base), &title, p.text, card);
    let counts = format!("+{added} −{deleted}");
    frame.text(small, (end + 8.0, base), &counts, p.text_muted, card);
    let mut right = head.right() - 6.0;
    let discard = if chat.confirm_discard {
        t!("agent-chat-discard-confirm")
    } else {
        t!("agent-chat-discard-all")
    };
    for (label, hit, ink) in [
        (discard, ChatHit::DiscardAll, p.error),
        (t!("agent-chat-keep-all"), ChatHit::KeepAll, p.accent),
    ] {
        let w = frame.measure(small, label) + 12.0;
        let button = Rect::new(right - w, head.y + 3.0, w, head.h - 6.0);
        if button.contains(mx, my) || (hit == ChatHit::DiscardAll && chat.confirm_discard) {
            frame.rounded(button, 4.0, p.hover);
        }
        frame.text(small, (button.x + 6.0, base), label, ink, card);
        hits.push((button, hit));
        right = button.x - 2.0;
    }
    hits.push((head, ChatHit::Changes));

    // 各个文件。
    let mut y = head.bottom();
    for (index, change) in chat.changes.iter().enumerate().take(shown) {
        let row = Rect::new(card.x + 4.0, y, card.w - 8.0, CHANGE_H);
        let base = (row.y + row.h / 2.0 + size * 0.36).round();
        if row.contains(mx, my) {
            frame.rounded(row, 4.0, p.hover);
        }
        let mut right = row.right() - 4.0;
        let mut buttons = vec![(t!("agent-chat-keep"), ChatHit::Keep(index), p.text_muted)];
        if change.original.is_some() {
            buttons.insert(
                0,
                (t!("agent-chat-discard"), ChatHit::Discard(index), p.error),
            );
            buttons.push((t!("agent-chat-diff"), ChatHit::ChangeDiff(index), p.accent));
        }
        for (label, hit, ink) in buttons {
            let w = frame.measure(small, label) + 10.0;
            let button = Rect::new(right - w, row.y + 2.0, w, row.h - 4.0);
            if button.contains(mx, my) {
                frame.rounded(button, 4.0, p.selected_unfocused);
            }
            frame.text(small, (button.x + 5.0, base), label, ink, card);
            hits.push((button, hit));
            right = button.x - 2.0;
        }
        let counts = format!("+{} −{}", change.added, change.deleted);
        let w = frame.measure(small, &counts);
        frame.text(small, (right - w - 4.0, base), &counts, p.text_muted, card);
        let name = app.agent_display_path(&change.path);
        let room = (right - w - 12.0 - (row.x + 20.0)).max(0.0);
        let name = ellipsize(frame, small, &name, room);
        let ink = if change.created { p.git_added } else { p.text };
        frame.text(small, (row.x + 20.0, base), &name, ink, card);
        if change.original.is_some() {
            hits.push((row, ChatHit::ChangeDiff(index)));
        }
        y += CHANGE_H;
    }
    if more {
        let row = Rect::new(card.x + 4.0, y, card.w - 8.0, CHANGE_H);
        let base = (row.y + row.h / 2.0 + size * 0.36).round();
        let text = t!(
            "agent-chat-more-changes",
            count = chat.changes.len() - shown
        );
        frame.text(small, (row.x + 20.0, base), &text, p.text_dim, card);
    }
    card.y
}

/// `@文件` 补全：输入框上方一张卡片，每个候选一行（文件名、所在目录）。
fn draw_mention(
    app: &App,
    frame: &mut Frame<'_>,
    (area, bottom): (Rect, f32),
    hits: &mut Vec<(Rect, ChatHit)>,
) {
    let Some(mention) = &app.agent.chat.mention else {
        return;
    };
    let p = &*app.palette;
    let size = app.fonts.ui_small;
    let small = Font::ui(size);
    let row_h = 24.0;
    let rows = mention
        .results
        .len()
        .clamp(1, crate::app::agent::chat::MENTION_ROWS);
    let h = rows as f32 * row_h + 8.0;
    let card = Rect::new(
        area.x + PAD,
        (bottom - h).max(area.y),
        area.w - 2.0 * PAD,
        h,
    );
    frame.rounded(card.inset(-1.0, -1.0), 7.0, p.border);
    frame.rounded(card, 6.0, p.popup_bg);
    let (mx, my) = app.mouse_position();
    if mention.results.is_empty() {
        let base = (card.y + 4.0 + row_h / 2.0 + size * 0.36).round();
        frame.text(
            small,
            (card.x + 10.0, base),
            t!("agent-chat-no-files"),
            p.text_dim,
            card,
        );
        return;
    }
    for (index, candidate) in mention.results.iter().enumerate() {
        let path = candidate.shown.trim_end_matches('/');
        let row = Rect::new(
            card.x + 4.0,
            card.y + 4.0 + index as f32 * row_h,
            card.w - 8.0,
            row_h,
        );
        if index == mention.selected {
            frame.rounded(row, 4.0, p.selected_unfocused);
        } else if row.contains(mx, my) {
            frame.rounded(row, 4.0, p.hover);
        }
        let base = (row.y + row.h / 2.0 + size * 0.36).round();
        let (dir, name) = match path.rsplit_once('/') {
            Some((dir, name)) => (dir, name),
            None => ("", path),
        };
        let icon = if candidate.dir { "▸ " } else { "" };
        let name = format!("{icon}{name}{}", if candidate.dir { "/" } else { "" });
        let ink = if candidate.extra && !candidate.dir {
            p.text_muted
        } else {
            p.text
        };
        let end = frame.text(small, (row.x + 8.0, base), &name, ink, card);
        if !dir.is_empty() {
            let room = (row.right() - end - 18.0).max(0.0);
            let dir = ellipsize(frame, small, dir, room);
            frame.text(small, (end + 10.0, base), &dir, p.text_dim, card);
        }
        hits.push((row, ChatHit::Mention(index)));
    }
}

/// 附件标签的高度。
const CHIP_H: f32 = 22.0;

/// 输入框上方的附件标签：加上的在前，跟着编辑器的画得淡一些；放不下时折到上一行。每个标签右边
/// 一个 `×`。返回上边。
fn draw_attachments(
    app: &App,
    frame: &mut Frame<'_>,
    (area, bottom): (Rect, f32),
    hits: &mut Vec<(Rect, ChatHit)>,
) -> f32 {
    let chat = &app.agent.chat;
    let mut chips: Vec<(String, ChatHit, bool, bool)> = (chat.attachments.iter().enumerate())
        .map(|(i, a)| {
            let image = matches!(a, crate::app::agent::chat::Attachment::Image(_));
            (app.attachment_label(a), ChatHit::Detach(i), false, image)
        })
        .collect();
    if let Some(live) = app.agent_shown_live() {
        let image = matches!(live, crate::app::agent::chat::Attachment::Image(_));
        chips.push((
            app.attachment_label(&live),
            ChatHit::DismissLive,
            true,
            image,
        ));
    }
    if chips.is_empty() {
        return bottom;
    }
    let p = &*app.palette;
    let size = app.fonts.ui_small;
    let small = Font::ui(size);
    let (mx, my) = app.mouse_position();
    let left = area.x + PAD;
    let right = area.right() - PAD;
    // 先排好行，再从下往上画。
    let mut rows: Vec<Vec<(f32, usize)>> = vec![Vec::new()];
    let mut x = left;
    for (i, (label, _, _, image)) in chips.iter().enumerate() {
        let icon = if *image { "▣ " } else { "" };
        let text_w = frame
            .measure(small, &format!("{icon}{label}"))
            .min(right - left - 30.0);
        let w = text_w + 30.0;
        if x + w > right && x > left {
            rows.push(Vec::new());
            x = left;
        }
        if let Some(row) = rows.last_mut() {
            row.push((w, i));
        }
        x += w + 4.0;
    }
    let top = bottom - rows.len() as f32 * (CHIP_H + 4.0);
    for (r, row) in rows.iter().enumerate() {
        let y = top + r as f32 * (CHIP_H + 4.0);
        let mut x = left;
        for &(w, i) in row {
            let (label, hit, live, image) = &chips[i];
            let chip = Rect::new(x, y, w, CHIP_H);
            if *live {
                frame.rounded(chip.inset(-1.0, -1.0), 5.0, p.border);
                frame.rounded(chip, 4.0, p.editor_bg);
            } else {
                frame.rounded(chip, 4.0, p.selected_unfocused);
            }
            let base = (y + CHIP_H / 2.0 + size * 0.36).round();
            let icon = if *image { "▣ " } else { "" };
            let ink = if *live { p.text_muted } else { p.text };
            let clip = Rect::new(chip.x, chip.y, w - 18.0, CHIP_H);
            let text = ellipsize(frame, small, &format!("{icon}{label}"), w - 30.0);
            frame.text(small, (chip.x + 8.0, base), &text, ink, clip);
            let close = Rect::new(chip.right() - 18.0, y + 3.0, 15.0, CHIP_H - 6.0);
            if close.contains(mx, my) {
                frame.rounded(close, 3.0, p.hover);
            }
            frame.text(small, (close.x + 3.5, base), "×", p.text_dim, chip);
            hits.push((close, *hit));
            x += w + 4.0;
        }
    }
    top - 2.0
}
