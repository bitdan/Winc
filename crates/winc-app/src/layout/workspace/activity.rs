//! 侧栏左边的竖向图标栏（Activity Bar）的几何：开着设置 `ui.activityBar` 时，从侧栏卡片左边
//! 划出一条，文件、搜索、提交的切换竖着排在里面，代替顶上的三段切换。
//!
//! 图标栏是一张单独的卡片，与侧栏卡片隔 [`ISLAND_GAP`]；侧栏开关仍在它顶上那一行（窗口按钮
//! 右边，位置不变）。侧栏收起、展开时图标栏跟着侧栏一起滑动。

use super::*;

/// 图标栏的宽度（逻辑像素）：一个按钮加左右各 8。
pub const ACTIVITY_W: f32 = BUTTON + 16.0;
/// 图标栏里相邻两个按钮之间的距离（逻辑像素）。
pub const ACTIVITY_GAP: f32 = 4.0;

/// 图标栏连同它和侧栏卡片之间的缝一共占的宽度。
pub const ACTIVITY_TAKE: f32 = ACTIVITY_W + ISLAND_GAP;

/// 从侧栏卡片 `sidebar` 的左边划出图标栏：返回（图标栏，剩下的侧栏卡片）。
///
/// 侧栏最窄时（[`MIN_PANEL_WIDTH`]）剩下的也够放文件树，因此总能划出。
pub fn split_activity(sidebar: Rect) -> (Rect, Rect) {
    let bar = Rect::new(sidebar.x, sidebar.y, ACTIVITY_W, sidebar.h);
    let rest = Rect::new(
        sidebar.x + ACTIVITY_TAKE,
        sidebar.y,
        (sidebar.w - ACTIVITY_TAKE).max(0.0),
        sidebar.h,
    );
    (bar, rest)
}

/// 已经划出图标栏的侧栏卡片 `sidebar` 左边的图标栏。
pub fn activity_bar(sidebar: Rect) -> Rect {
    Rect::new(sidebar.x - ACTIVITY_TAKE, sidebar.y, ACTIVITY_W, sidebar.h)
}

/// 图标栏 `bar` 里各视图按钮的位置，从顶栏那一行下面开始往下排，顺序同 `views`。
pub fn activity_tabs(bar: Rect, views: &[SidebarView]) -> Vec<(Rect, SidebarView)> {
    let x = bar.x + (bar.w - BUTTON) / 2.0;
    let top = TOP_BAR_END + ACTIVITY_GAP;
    (views.iter().enumerate())
        .map(|(i, &view)| {
            let y = top + i as f32 * (BUTTON + ACTIVITY_GAP);
            (Rect::new(x, y, BUTTON, BUTTON), view)
        })
        .collect()
}

/// 图标栏底部第 `i` 个工具按钮（从下往上数，从 0 起）的位置：终端、Git 面板这些面板开关，
/// 开着图标栏时从状态栏右端移到这里（IDEA 左下角的样子）。
pub fn activity_tool(bar: Rect, i: usize) -> Rect {
    let x = bar.x + (bar.w - BUTTON) / 2.0;
    let y = bar.bottom() - 8.0 - BUTTON - i as f32 * (BUTTON + ACTIVITY_GAP);
    Rect::new(x, y, BUTTON, BUTTON)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_is_carved_from_the_left_and_found_again() {
        let sidebar = Rect::new(6.0, 6.0, 250.0, 600.0);
        let (bar, rest) = split_activity(sidebar);
        assert_eq!(bar.x, sidebar.x);
        assert_eq!(rest.right(), sidebar.right());
        assert_eq!(rest.x - bar.right(), ISLAND_GAP);
        assert_eq!(activity_bar(rest), bar);
    }

    #[test]
    fn tools_stack_up_from_the_bottom_of_the_bar() {
        let (bar, _) = split_activity(Rect::new(6.0, 6.0, 250.0, 600.0));
        let (first, second) = (activity_tool(bar, 0), activity_tool(bar, 1));
        assert!(first.bottom() <= bar.bottom());
        assert!(second.bottom() <= first.y);
        assert_eq!(first.x, second.x);
        assert!(first.x >= bar.x && first.right() <= bar.right());
    }

    #[test]
    fn tabs_stack_below_the_top_row_inside_the_bar() {
        let (bar, _) = split_activity(Rect::new(6.0, 6.0, 250.0, 600.0));
        let views = [SidebarView::Files, SidebarView::Search, SidebarView::Commit];
        let tabs = activity_tabs(bar, &views);
        assert_eq!(tabs.len(), 3);
        assert!(tabs[0].0.y >= TOP_BAR_END);
        for pair in tabs.windows(2) {
            assert!(pair[1].0.y >= pair[0].0.bottom());
            assert_eq!(pair[0].0.x, pair[1].0.x);
        }
        assert!(
            tabs.iter()
                .all(|(r, _)| r.x >= bar.x && r.right() <= bar.right())
        );
    }
}
