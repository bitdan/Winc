//! 绘制侧栏左边的竖向图标栏（见 `crate::app::workspace::activity`）。
//!
//! 一张和侧栏同色的卡片，按钮竖着排：当前视图的按钮是凸起的底（与顶上三段切换里选中的一段
//! 同色），悬停的铺浅色；有未提交的改动时「提交」右上角一个强调色小圆点。

use cpui_render::{Frame, Rect};

use super::*;
use crate::layout::SidebarView;

/// 图标的缩放，与顶上三段切换的一样。
const ICON: f32 = 0.93;

/// 绘制图标栏；没开时什么也不画。侧栏收起、动画途中伸到窗口外的部分不画。
pub(in crate::view) fn draw_activity_bar(app: &App, frame: &mut Frame<'_>) {
    let (Some(bar), Some(tabs)) = (app.activity_bar_rect(), app.activity_tabs()) else {
        return;
    };
    if bar.right() <= 0.0 {
        return;
    }
    let p = &*app.palette;
    let clip = bar;
    frame.rect_clipped(bar, RADIUS_ISLAND, p.sidebar_bg, clip);
    let (raised, edge) = panel::segment_colors(p, p.sidebar_bg);
    for (rect, view) in tabs {
        let on = app.panels.sidebar.view == view;
        let hovered = app.pointer.hover == Hover::ViewTab(view);
        let base = if on {
            frame.rect_clipped(rect, RADIUS_ROW, edge, clip);
            frame.rect_clipped(rect.inset(0.5, 0.5), RADIUS_ROW - 0.5, raised, clip);
            raised
        } else if hovered {
            frame.rect_clipped(rect, RADIUS_ROW, p.hover, clip);
            panel::over(p.sidebar_bg, p.hover)
        } else {
            p.sidebar_bg
        };
        let color = if on || hovered { p.text } else { p.text_muted };
        let at = center(rect);
        match view {
            SidebarView::Files => icons::files(frame, at, ICON, color, clip),
            SidebarView::Search => icons::search(frame, at, ICON, color, clip),
            SidebarView::Commit => icons::git(frame, at, ICON, color, clip),
        }
        if view == SidebarView::Commit && app.commit_count_text().is_some() {
            draw_dot(frame, p.accent, rect, base, clip);
        }
    }
}

/// 按钮 `button` 右上角的小圆点，外圈用按钮底色 `ring` 和图标隔开。
fn draw_dot(frame: &mut Frame<'_>, color: Color, button: Rect, ring: Color, clip: Rect) {
    let r = 2.5;
    let (x, y) = (button.right() - 6.0, button.y + 6.0);
    let dot = Rect::new(x - r, y - r, 2.0 * r, 2.0 * r);
    frame.rect_clipped(dot.inset(-1.5, -1.5), r + 1.5, ring, clip);
    frame.rect_clipped(dot, r, color, clip);
}

/// 在图标栏底部绘制面板开关（见 [`App::activity_tools_shown`]），从下往上：终端、Git 面板。
///
/// 在状态栏之后调用：位置追加到状态栏的命中（`hits.status`）里，悬停提示和点击沿用状态栏上
/// 同一个按钮的处理。按钮的样子同视图切换：开着的面板图标亮，悬停铺浅色。
pub(in crate::view) fn draw_activity_tools(app: &mut App, frame: &mut Frame<'_>) {
    use crate::app::StatusItem;

    app.agent.chat.button = None;
    if !app.activity_tools_shown() {
        return;
    }
    let Some(bar) = app.activity_bar_rect() else {
        return;
    };
    let mut tools = Vec::new();
    if app.terminal_enabled() {
        tools.push((StatusItem::Terminal, app.terminal.primary.open));
    }
    if app.git_panel_button() {
        tools.push((StatusItem::GitPanel, app.git_panel_shown()));
    }
    let count = tools.len();
    let p = &*app.palette;
    let mut hits = Vec::new();
    for (i, (item, open)) in tools.into_iter().enumerate() {
        let rect = crate::layout::activity_tool(bar, i);
        // 图标栏矮到底部按钮会压住视图切换时不画。
        if rect.y < TOP_BAR_END {
            break;
        }
        let hovered = app.pointer.hover == Hover::Status(item);
        if hovered {
            frame.rect_clipped(rect, RADIUS_ROW, p.hover, bar);
        }
        let color = if open || hovered {
            p.text
        } else {
            p.text_muted
        };
        match item {
            StatusItem::Terminal => icons::terminal(frame, center(rect), color, bar),
            _ => icons::history(frame, center(rect), color, bar),
        }
        hits.push((rect, item));
    }
    app.hits.status.extend(hits);
    draw_agent_button(app, frame, bar, count);
}

/// Agent 聊天的开关，在面板开关的上面；没打开「Agent 接入」时不画。
fn draw_agent_button(app: &mut App, frame: &mut Frame<'_>, bar: Rect, at: usize) {
    if !app.agent_wanted() {
        return;
    }
    let rect = crate::layout::activity_tool(bar, at);
    if rect.y < TOP_BAR_END {
        return;
    }
    let p = &*app.palette;
    let (mx, my) = app.mouse_position();
    let hovered = rect.contains(mx, my);
    if hovered {
        frame.rect_clipped(rect, RADIUS_ROW, p.hover, bar);
    }
    let color = if app.agent_chat_shown() || hovered {
        p.text
    } else {
        p.text_muted
    };
    icons::sparkle(frame, center(rect), color, bar);
    app.agent.chat.button = Some(rect);
}
