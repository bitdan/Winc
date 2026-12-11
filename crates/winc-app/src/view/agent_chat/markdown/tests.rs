use super::*;

/// 每个字符宽 10。
fn measure(_: Font, text: &str) -> f32 {
    text.chars().count() as f32 * 10.0
}

const SIZES: Sizes = Sizes {
    text: 14.0,
    small: 12.0,
};

fn texts(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .map(|r| r.spans.iter().map(|s| s.text.as_str()).collect())
        .collect()
}

#[test]
fn inline_marks() {
    let spans = inline(
        "用 `cargo test` 跑**全部**测试，见 [文档](https://x) 和 *这里*",
        Style::Plain,
    );
    let styles: Vec<(&str, Style)> = spans.iter().map(|s| (s.text.as_str(), s.style)).collect();
    assert_eq!(
        styles,
        vec![
            ("用 ", Style::Plain),
            ("cargo test", Style::Code),
            (" 跑", Style::Plain),
            ("全部", Style::Bold),
            ("测试，见 ", Style::Plain),
            ("文档", Style::Link),
            (" 和 ", Style::Plain),
            ("这里", Style::Italic),
        ]
    );
    // 没有收尾的记号原样显示；`a * b` 不是斜体。
    let open = inline("a * b and `x", Style::Plain);
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].text, "a * b and `x");
}

#[test]
fn blocks_are_recognised() {
    let text = "## 改动\n\n- 第一项\n  - 子项\n2. 第二项\n> 引用\n---\n| a | b |\n|---|---|\n| 1 | 2 |\n```rust\nfn main() {}\n```\n结尾";
    let found = blocks(text);
    assert_eq!(found[0], Block::Heading(2, "改动".into()));
    assert_eq!(found[1], Block::Blank);
    assert!(matches!(&found[2], Block::Item { level: 0, marker, .. } if marker == "•"));
    assert!(matches!(&found[3], Block::Item { level: 1, .. }));
    assert!(matches!(&found[4], Block::Item { marker, .. } if marker == "2."));
    assert_eq!(found[5], Block::Quote("引用".into()));
    assert_eq!(found[6], Block::Rule);
    assert_eq!(
        found[7],
        Block::Table {
            rows: vec![vec!["a".into(), "b".into()], vec!["1".into(), "2".into()]],
            header: true,
        }
    );
    assert_eq!(
        found[8],
        Block::Code("rust".into(), vec!["fn main() {}".into()])
    );
    assert_eq!(found[9], Block::Para("结尾".into()));
}

#[test]
fn an_unfinished_code_block_is_still_code() {
    let rows = layout("看：\n```py\nprint(1)", 400.0, SIZES, &mut measure);
    assert!(matches!(
        rows.last().unwrap().kind,
        RowKind::Code {
            first: true,
            last: true
        }
    ));
}

#[test]
fn words_wrap_whole_and_chinese_wraps_by_character() {
    // 一行放 10 个字符。
    let rows = layout("hello world again", 100.0, SIZES, &mut measure);
    assert_eq!(texts(&rows), vec!["hello ", "world ", "again"]);
    let rows = layout("一二三四五六七八九十十一", 100.0, SIZES, &mut measure);
    assert_eq!(texts(&rows), vec!["一二三四五六七八九十", "十一"]);
    let rows = layout("abcdefghijklmn", 100.0, SIZES, &mut measure);
    assert_eq!(texts(&rows), vec!["abcdefghij", "klmn"]);
}

#[test]
fn list_items_keep_their_marker_on_the_first_row() {
    let rows = layout("- aaaa bbbb cccc", 100.0, SIZES, &mut measure);
    assert_eq!(rows[0].marker.as_deref(), Some("•"));
    assert!(rows.iter().skip(1).all(|r| r.marker.is_none()));
    assert!(rows.iter().all(|r| r.indent == LIST_INDENT));
}

#[test]
fn diffs_color_added_and_deleted_lines() {
    let rows = diff("@@ x\n-old\n+new", 400.0, 12.0, &mut measure);
    let styles: Vec<Style> = rows.iter().map(|r| r.spans[0].style).collect();
    assert_eq!(
        styles,
        vec![Style::Token(TokenKind::Text), Style::Deleted, Style::Added]
    );
}

#[test]
fn table_cells_split_on_pipes_but_not_escaped_ones() {
    assert_eq!(
        table_cells("| a | `x \\| y` |  |"),
        vec!["a", "`x | y`", ""]
    );
    assert_eq!(table_cells("a|b"), vec!["a", "b"]);
}

#[test]
fn wide_columns_share_what_narrow_ones_leave() {
    // 放得下：按字宽加留白。
    assert_eq!(column_widths(&[10.0, 20.0], 200.0), vec![26.0, 36.0]);
    // 放不下：窄的一列照旧，两列宽的平分剩下的。
    let w = column_widths(&[10.0, 300.0, 300.0], 226.0);
    assert_eq!(w, vec![26.0, 100.0, 100.0]);
}

#[test]
fn a_long_cell_wraps_and_the_row_grows() {
    let text = "| 提交 | 内容 |\n|---|---|\n| abc | hello world again and again |";
    let rows = layout(text, 120.0, SIZES, &mut measure);
    let table: Vec<_> = (rows.iter())
        .filter(|r| matches!(r.kind, RowKind::Table { .. }))
        .collect();
    assert!(matches!(
        table[0].kind,
        RowKind::Table {
            header: true,
            top: true,
            end: true
        }
    ));
    // 第二个表格行折成了好几行，只有最后一行画下边线。
    assert!(table.len() > 2);
    assert!(matches!(table[1].kind, RowKind::Table { end: false, .. }));
    assert!(matches!(
        table.last().unwrap().kind,
        RowKind::Table { end: true, .. }
    ));
    // 各格的位置一样。
    assert_eq!(table[1].cells[1].x, table[2].cells[1].x);
}

#[test]
fn wrapped_rows_are_soft_and_join_back_into_the_original() {
    // 一行放 10 个字符："hello" 后面的空格放不下时记在上一行末尾。
    let rows = layout("aaaa hello world\nnext", 100.0, SIZES, &mut measure);
    let soft: Vec<bool> = rows.iter().map(|r| r.soft).collect();
    assert_eq!(soft, vec![false, true, false]);
    let joined: String = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let sep = if i > 0 && !r.soft { "\n" } else { "" };
            format!("{sep}{}", r.text())
        })
        .collect();
    assert_eq!(joined, "aaaa hello world\nnext");
}

#[test]
fn table_rows_copy_cells_with_tabs() {
    let rows = layout(
        "| a | b |\n|---|---|\n| 1 | 2 |",
        300.0,
        SIZES,
        &mut measure,
    );
    let cells: Vec<String> = (rows.iter())
        .filter(|r| matches!(r.kind, RowKind::Table { .. }))
        .map(Row::text)
        .collect();
    assert_eq!(cells, vec!["a\tb", "1\t2"]);
}
