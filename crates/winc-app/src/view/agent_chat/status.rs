//! 输入框上方的状态条（计划、子代理、改动各一个按钮）和展开后的计划、子代理列表；改动列表还是
//! `draw_changes` 画的那张卡片。

use cpui_render::{Font, Frame, Rect};
use winc_agent::chat::StepStatus;

use super::{PAD, ellipsize, hover_fill};
use crate::app::App;
use crate::app::agent::chat::{ChatHit, Strip};

/// 状态条的高度。
const STRIP_H: f32 = 24.0;
/// 列表每行的高度。
const ROW_H: f32 = 24.0;
/// 列表最多显示几行。
const ROWS: usize = 8;

/// 画状态条，返回它的上边；没有内容时什么都不画，返回 `bottom`。
pub(super) fn draw_strip(
    app: &App,
    frame: &mut Frame<'_>,
    (area, bottom): (Rect, f32),
    hits: &mut Vec<(Rect, ChatHit)>,
) -> f32 {
    let chat = &app.agent.chat;
    let items = chat.strip_items();
    if items.is_empty() {
        return bottom;
    }
    let p = &*app.palette;
    let size = app.fonts.ui_small;
    let small = Font::ui(size);
    let y = bottom - STRIP_H;
    let base = (y + STRIP_H / 2.0 + size * 0.36).round();
    let open = chat.open_strip();
    let mut x = area.x + PAD;
    for item in items {
        let label = chat.strip_label(item);
        let room = (area.right() - PAD - x - 22.0).max(0.0);
        if room < 30.0 {
            break;
        }
        let label = ellipsize(frame, small, &label, room.min(220.0));
        let w = frame.measure(small, &label) + 22.0;
        let rect = Rect::new(x, y, w, STRIP_H);
        if open == Some(item) {
            frame.rounded(rect, 5.0, p.hover);
        } else {
            hover_fill(app, frame, rect);
        }
        let running = match item {
            Strip::Agents => chat.agents.iter().any(|a| a.done.is_none()),
            Strip::Plan => chat.plan.iter().any(|s| s.status == StepStatus::Active),
            Strip::Changes => false,
        };
        let ink = if running { p.accent } else { p.text_muted };
        frame.text(small, (x + 6.0, base), &label, ink, area);
        let direction = if open == Some(item) {
            crate::icons::Direction::Down
        } else {
            crate::icons::Direction::Up
        };
        let arrow = (rect.right() - 9.0, y + STRIP_H / 2.0);
        crate::icons::chevron(frame, arrow, 7.0, direction, p.text_dim, area);
        hits.push((rect, ChatHit::Strip(item)));
        x = rect.right() + 4.0;
    }
    y
}

/// 展开的计划或子代理列表：状态条上方一张卡片，每项一行。返回卡片的上边。
pub(super) fn draw_list(
    app: &App,
    frame: &mut Frame<'_>,
    item: Strip,
    (area, bottom): (Rect, f32),
    hits: &mut Vec<(Rect, ChatHit)>,
) -> f32 {
    let p = &*app.palette;
    let chat = &app.agent.chat;
    // 每行：状态记号的颜色和种类、文字、文字是否淡。
    let rows: Vec<(Mark, String, bool)> = match item {
        Strip::Plan => (chat.plan.iter())
            .map(|s| match s.status {
                StepStatus::Done => (Mark::Done, s.text.clone(), true),
                StepStatus::Active => (Mark::Active, s.text.clone(), false),
                StepStatus::Pending => (Mark::Pending, s.text.clone(), false),
            })
            .collect(),
        Strip::Agents => (chat.agents.iter())
            .map(|a| match a.done {
                None => (Mark::Active, a.title.clone(), false),
                Some(true) => (Mark::Done, a.title.clone(), true),
                Some(false) => (Mark::Failed, a.title.clone(), false),
            })
            .collect(),
        Strip::Changes => return bottom,
    };
    let shown = rows.len().min(ROWS);
    let h = shown as f32 * ROW_H + 8.0;
    let card = Rect::new(area.x + PAD, bottom - h, area.w - 2.0 * PAD, h);
    frame.rounded(card.inset(-1.0, -1.0), 7.0, p.border);
    frame.rounded(card, 6.0, p.popup_bg);
    let size = app.fonts.ui_small;
    let small = Font::ui(size);
    // 计划较长时让正在做的那一步露出来。
    let first = rows
        .iter()
        .position(|r| r.0 == Mark::Active)
        .map_or(0, |i| i.saturating_sub(ROWS / 2))
        .min(rows.len() - shown);
    for (i, (mark, text, dim)) in rows.iter().skip(first).take(shown).enumerate() {
        let row = Rect::new(
            card.x + 4.0,
            card.y + 4.0 + i as f32 * ROW_H,
            card.w - 8.0,
            ROW_H,
        );
        let base = (row.y + row.h / 2.0 + size * 0.36).round();
        let center = (row.x + 12.0, row.y + row.h / 2.0);
        match mark {
            Mark::Done => crate::icons::check(frame, center, 11.0, p.git_added, card),
            Mark::Failed => crate::icons::close(frame, center, 9.0, p.error, card),
            Mark::Active => crate::icons::spinner(frame, center, 4.5, 0.0, p.accent, card),
            Mark::Pending => {
                let dot = Rect::new(center.0 - 3.5, center.1 - 3.5, 7.0, 7.0);
                frame.rounded(dot.inset(-1.0, -1.0), 4.5, p.text_dim);
                frame.rounded(dot, 3.5, p.popup_bg);
            }
        }
        let text = ellipsize(frame, small, text, (row.w - 32.0).max(0.0));
        let ink = if *dim { p.text_dim } else { p.text };
        let font = if *mark == Mark::Active {
            small.bold()
        } else {
            small
        };
        frame.text(font, (row.x + 26.0, base), &text, ink, card);
    }
    // 点卡片收起。
    hits.push((card, ChatHit::Strip(item)));
    card.y
}

/// 列表里一行前面的状态记号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Pending,
    Active,
    Done,
    Failed,
}
