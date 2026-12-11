//! 聊天里的 Markdown：把一段文字排成按宽度折好的行，每行若干段带样式的文字。
//!
//! 只认 Agent 回答里常见的写法：标题、列表（含编号和缩进）、引用、分隔线、表格（按等宽原样
//! 显示）、围栏代码块（按语言着色），行内的粗体、斜体、行内代码和链接。单个换行照原样换行，
//! 不像标准 Markdown 那样并成一段：回答里的换行多半是有意的。回答还在生成时，没有收尾的代码块
//! 照样按代码显示。

use cpui_render::Font;
use winc_syntax::TokenKind;

/// 一段文字的样式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Style {
    Plain,
    Bold,
    Italic,
    /// 行内代码：等宽、铺底色。
    Code,
    Link,
    /// 代码块里的一段，按语法着色。
    Token(TokenKind),
    /// 差异里加的行。
    Added,
    /// 差异里删的行。
    Deleted,
    /// 过程说明。
    Muted,
    Error,
}

impl Style {
    /// 等宽字体。
    pub(crate) fn mono(self) -> bool {
        matches!(
            self,
            Style::Code | Style::Token(_) | Style::Added | Style::Deleted
        )
    }
}

/// 一段带样式的文字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Span {
    pub text: String,
    pub style: Style,
}

/// 一行的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowKind {
    Text,
    /// 代码块里的一行：`first`、`last` 用来画底色的圆角和上下留白。
    Code {
        first: bool,
        last: bool,
    },
    /// 引用：左边画一条竖线。
    Quote,
    /// 分隔线。
    Rule,
    /// 段落之间的空隙。
    Space,
    /// 表格的一行（一格的字折成多行时，一个表格行占好几行）：`header` 是表头，`top` 是整张
    /// 表的第一行（画上边线），`end` 是一个表格行的最后一行（画下边线）。
    Table {
        header: bool,
        top: bool,
        end: bool,
    },
}

/// 表格行里的一格：离行左边的距离、格宽和这一行的字。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Cell {
    pub x: f32,
    pub w: f32,
    pub spans: Vec<Span>,
}

/// 折好的一行。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    pub spans: Vec<Span>,
    pub kind: RowKind,
    /// 文字左边的缩进（列表、引用）。
    pub indent: f32,
    /// 列表项目符号（只在项目的第一行），画在缩进里。
    pub marker: Option<String>,
    /// 字号。
    pub size: f32,
    /// 行高。
    pub h: f32,
    /// 表格行的各格；别的行为空。
    pub cells: Vec<Cell>,
    /// 上一行放不下折到这一行的（复制时和上一行直接接上，不加换行）。
    pub soft: bool,
}

impl Row {
    /// 这一行能选中的字：各段连起来；表格行各格之间用制表符隔开。
    pub(crate) fn text(&self) -> String {
        let join = |spans: &[Span]| spans.iter().map(|s| s.text.as_str()).collect::<String>();
        if self.cells.is_empty() {
            join(&self.spans)
        } else {
            let cells: Vec<String> = self.cells.iter().map(|c| join(&c.spans)).collect();
            cells.join("\t")
        }
    }
}

/// 排版用的字号。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sizes {
    /// 正文。
    pub text: f32,
    /// 代码和小字。
    pub small: f32,
}

/// 行高相对字号的倍数。
const LEADING: f32 = 1.55;
/// 代码的行高倍数。
const CODE_LEADING: f32 = 1.45;
/// 每级列表的缩进。
const LIST_INDENT: f32 = 16.0;
/// 段落之间的空隙。
const PARAGRAPH_GAP: f32 = 5.0;
/// 表格每格左右的留白。
pub(crate) const CELL_PAD: f32 = 8.0;
/// 表格最窄的一列。
const MIN_COLUMN: f32 = 36.0;

/// `style` 在字号 `size` 下的字体。
pub(crate) fn font(style: Style, size: f32) -> Font {
    match style {
        Style::Code => Font::mono(size * 0.92),
        s if s.mono() => Font::mono(size),
        Style::Bold => Font::ui(size).bold(),
        Style::Italic => {
            let mut font = Font::ui(size);
            font.italic = true;
            font
        }
        _ => Font::ui(size),
    }
}

/// 一行文字解析出的块。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Block {
    Para(String),
    Heading(u8, String),
    Item {
        level: usize,
        marker: String,
        text: String,
    },
    Quote(String),
    Rule,
    Blank,
    /// 代码块：语言和各行。
    Code(String, Vec<String>),
    /// 表格：各行的各格；`header` 是第一行是表头（下面跟着 `|---|`）。
    Table {
        rows: Vec<Vec<String>>,
        header: bool,
    },
}

/// 按行切出块。
fn blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut lines = text.split('\n').peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            let lang = rest.trim().to_owned();
            let mut code = Vec::new();
            for line in lines.by_ref() {
                if line.trim_start().starts_with("```") {
                    break;
                }
                code.push(line.trim_end_matches('\r').to_owned());
            }
            out.push(Block::Code(lang, code));
            continue;
        }
        let line = line.trim_end();
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if trimmed.is_empty() {
            out.push(Block::Blank);
        } else if let Some(level) = heading(trimmed) {
            let text = trimmed[level as usize..]
                .trim()
                .trim_end_matches('#')
                .trim_end();
            out.push(Block::Heading(level, text.to_owned()));
        } else if is_rule(trimmed) {
            out.push(Block::Rule);
        } else if let Some(rest) = trimmed.strip_prefix('>') {
            out.push(Block::Quote(rest.trim_start().to_owned()));
        } else if trimmed.starts_with('|') {
            // 连着的 `|` 行是一张表；表头下面的 `|---|---|` 不显示，只说明上面是表头。
            let separator =
                |l: &str| l.contains('-') && l.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '));
            let mut rows = Vec::new();
            let mut header = false;
            let mut line = trimmed.to_owned();
            loop {
                if separator(&line) {
                    header |= rows.len() == 1;
                } else {
                    rows.push(table_cells(&line));
                }
                match lines.peek().map(|l| l.trim()) {
                    Some(next) if next.starts_with('|') => {
                        line = next.to_owned();
                        lines.next();
                    }
                    _ => break,
                }
            }
            out.push(Block::Table { rows, header });
        } else if let Some((marker, text)) = list_item(trimmed) {
            out.push(Block::Item {
                level: indent / 2,
                marker,
                text: text.to_owned(),
            });
        } else {
            out.push(Block::Para(trimmed.to_owned()));
        }
    }
    out
}

/// `| a | b |` 的各格；`\|` 是格里的竖线。
fn table_cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = line.strip_suffix('|').unwrap_or(line);
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                cell.push('|');
                chars.next();
            }
            '|' => cells.push(std::mem::take(&mut cell).trim().to_owned()),
            c => cell.push(c),
        }
    }
    cells.push(cell.trim().to_owned());
    cells
}

/// 各列的宽度（含两边留白）：放得下就按最宽的字，放不下时窄列照旧，宽列平分剩下的地方。
fn column_widths(natural: &[f32], width: f32) -> Vec<f32> {
    let need: Vec<f32> = natural.iter().map(|w| w + 2.0 * CELL_PAD).collect();
    if need.iter().sum::<f32>() <= width || need.is_empty() {
        return need;
    }
    let mut out = vec![0.0; need.len()];
    let mut left: Vec<usize> = (0..need.len()).collect();
    let mut room = width;
    loop {
        let share = (room / left.len() as f32).max(MIN_COLUMN);
        let (narrow, wide): (Vec<usize>, Vec<usize>) =
            left.iter().partition(|&&i| need[i] <= share);
        if narrow.is_empty() {
            for i in wide {
                out[i] = share;
            }
            return out;
        }
        for i in narrow {
            out[i] = need[i];
            room -= need[i];
        }
        if wide.is_empty() {
            return out;
        }
        left = wide;
    }
}

/// `# 标题` 的级别。
fn heading(line: &str) -> Option<u8> {
    let level = line.chars().take_while(|&c| c == '#').count();
    ((1..=6).contains(&level) && line[level..].starts_with(' ')).then_some(level as u8)
}

fn is_rule(line: &str) -> bool {
    let chars: Vec<char> = line.chars().filter(|c| !c.is_whitespace()).collect();
    chars.len() >= 3 && matches!(chars[0], '-' | '*' | '_') && chars.iter().all(|&c| c == chars[0])
}

/// 列表项：项目符号（`•` 或原来的编号）和其后的文字。
fn list_item(line: &str) -> Option<(String, &str)> {
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(bullet) {
            // 任务列表。
            if let Some(rest) = rest.strip_prefix("[ ] ") {
                return Some(("☐".to_owned(), rest));
            }
            if let Some(rest) = rest
                .strip_prefix("[x] ")
                .or_else(|| rest.strip_prefix("[X] "))
            {
                return Some(("☑".to_owned(), rest));
            }
            return Some(("•".to_owned(), rest));
        }
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if (1..=3).contains(&digits) {
        let rest = &line[digits..];
        if let Some(text) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some((format!("{}.", &line[..digits]), text));
        }
    }
    None
}

/// 行内的粗体、斜体、行内代码和链接。没有收尾的记号按原样显示。
pub(crate) fn inline(text: &str, base: Style) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let mut push = |text: &str, style: Style| {
        if text.is_empty() {
            return;
        }
        match spans.last_mut() {
            Some(last) if last.style == style => last.text.push_str(text),
            _ => spans.push(Span {
                text: text.to_owned(),
                style,
            }),
        }
    };
    let mut rest = text;
    while !rest.is_empty() {
        // 下一个记号的位置。
        let next = rest.find(['`', '*', '[']);
        let Some(at) = next else {
            push(rest, base);
            break;
        };
        push(&rest[..at], base);
        let tail = &rest[at..];
        if let Some(body) = tail.strip_prefix('`')
            && let Some(end) = body.find('`')
        {
            push(&body[..end], Style::Code);
            rest = &body[end + 1..];
        } else if let Some(body) = tail.strip_prefix("**")
            && let Some(end) = body.find("**")
            && end > 0
        {
            for span in inline(&body[..end], Style::Bold) {
                push(&span.text, span.style);
            }
            rest = &body[end + 2..];
        } else if let Some(body) = tail.strip_prefix('*')
            && !body.starts_with([' ', '*'])
            && let Some(end) = body.find('*')
            && end > 0
        {
            push(&body[..end], Style::Italic);
            rest = &body[end + 1..];
        } else if let Some(body) = tail.strip_prefix('[')
            && let Some(close) = body.find("](")
            && let Some(end) = body[close + 2..].find(')')
        {
            push(&body[..close], Style::Link);
            rest = &body[close + 2 + end + 1..];
        } else {
            let one = tail.chars().next().map_or(1, char::len_utf8);
            push(&tail[..one], base);
            rest = &tail[one..];
        }
    }
    spans
}

/// 把 Markdown 文字 `text` 按宽度 `width` 排成行。`measure` 量一段文字在某字体下的宽度。
pub(crate) fn layout(
    text: &str,
    width: f32,
    sizes: Sizes,
    measure: &mut dyn FnMut(Font, &str) -> f32,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let text_h = (sizes.text * LEADING).round();
    let code_h = (sizes.small * CODE_LEADING).round();
    for block in blocks(text) {
        match block {
            Block::Blank => {
                if rows.last().is_some_and(|r: &Row| r.kind != RowKind::Space) {
                    rows.push(space());
                }
            }
            Block::Para(text) => {
                let spans = inline(&text, Style::Plain);
                wrap_into(
                    &mut rows,
                    spans,
                    width,
                    (0.0, None),
                    (sizes.text, text_h),
                    RowKind::Text,
                    measure,
                );
            }
            Block::Heading(level, text) => {
                let size = sizes.text
                    * match level {
                        1 => 1.3,
                        2 => 1.18,
                        3 => 1.08,
                        _ => 1.0,
                    };
                if rows.last().is_some_and(|r: &Row| r.kind != RowKind::Space) {
                    rows.push(space());
                }
                let spans = inline(&text, Style::Bold);
                let h = (size * LEADING).round();
                wrap_into(
                    &mut rows,
                    spans,
                    width,
                    (0.0, None),
                    (size, h),
                    RowKind::Text,
                    measure,
                );
            }
            Block::Item {
                level,
                marker,
                text,
            } => {
                let indent = (level.min(4) + 1) as f32 * LIST_INDENT;
                let spans = inline(&text, Style::Plain);
                let at = (indent, Some(marker));
                wrap_into(
                    &mut rows,
                    spans,
                    width,
                    at,
                    (sizes.text, text_h),
                    RowKind::Text,
                    measure,
                );
            }
            Block::Quote(text) => {
                let spans = inline(&text, Style::Italic);
                wrap_into(
                    &mut rows,
                    spans,
                    width,
                    (12.0, None),
                    (sizes.text, text_h),
                    RowKind::Quote,
                    measure,
                );
            }
            Block::Rule => rows.push(Row {
                spans: Vec::new(),
                kind: RowKind::Rule,
                indent: 0.0,
                marker: None,
                size: sizes.text,
                h: text_h * 0.6,
                cells: Vec::new(),
                soft: false,
            }),
            Block::Table {
                rows: table,
                header,
            } => table_rows(&mut rows, &table, header, width, sizes.small, measure),
            Block::Code(lang, lines) => code_rows(
                &mut rows,
                &lang,
                &lines,
                width,
                (sizes.small, code_h),
                measure,
            ),
        }
    }
    while rows.last().is_some_and(|r| r.kind == RowKind::Space) {
        rows.pop();
    }
    rows
}

/// 纯文字（过程说明、出错）：不解析 Markdown。
pub(crate) fn plain(
    text: &str,
    style: Style,
    width: f32,
    size: f32,
    measure: &mut dyn FnMut(Font, &str) -> f32,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let h = (size * LEADING).round();
    for line in text.split('\n') {
        let spans = vec![Span {
            text: line.to_owned(),
            style,
        }];
        wrap_into(
            &mut rows,
            spans,
            width,
            (0.0, None),
            (size, h),
            RowKind::Text,
            measure,
        );
    }
    rows
}

/// 命令或工具的输出：等宽，不着色，按代码排。
pub(crate) fn output(
    text: &str,
    width: f32,
    size: f32,
    measure: &mut dyn FnMut(Font, &str) -> f32,
) -> Vec<Row> {
    code_text(text, width, size, false, measure)
}

/// 差异：加的行、删的行着色，按代码排。
pub(crate) fn diff(
    text: &str,
    width: f32,
    size: f32,
    measure: &mut dyn FnMut(Font, &str) -> f32,
) -> Vec<Row> {
    code_text(text, width, size, true, measure)
}

fn code_text(
    text: &str,
    width: f32,
    size: f32,
    colored: bool,
    measure: &mut dyn FnMut(Font, &str) -> f32,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let h = (size * CODE_LEADING).round();
    let start = rows.len();
    for line in text.split('\n') {
        let style = if !colored {
            Style::Token(TokenKind::Text)
        } else if line.starts_with('+') && !line.starts_with("+++") {
            Style::Added
        } else if line.starts_with('-') && !line.starts_with("---") {
            Style::Deleted
        } else {
            Style::Token(TokenKind::Text)
        };
        let spans = vec![Span {
            text: line.to_owned(),
            style,
        }];
        let kind = RowKind::Code {
            first: false,
            last: false,
        };
        wrap_into(
            &mut rows,
            spans,
            width - 16.0,
            (8.0, None),
            (size, h),
            kind,
            measure,
        );
    }
    mark_code_ends(&mut rows[start..]);
    rows
}

fn space() -> Row {
    Row {
        spans: Vec::new(),
        kind: RowKind::Space,
        indent: 0.0,
        marker: None,
        size: 0.0,
        h: PARAGRAPH_GAP,
        cells: Vec::new(),
        soft: false,
    }
}

/// 表格：量出各列的宽度，每格的字在格里折行；一个表格行的高度按最高的那格。
fn table_rows(
    rows: &mut Vec<Row>,
    table: &[Vec<String>],
    header: bool,
    width: f32,
    size: f32,
    measure: &mut dyn FnMut(Font, &str) -> f32,
) {
    let columns = table.iter().map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return;
    }
    let h = (size * LEADING).round();
    let parsed: Vec<Vec<Vec<Span>>> = (table.iter().enumerate())
        .map(|(r, cells)| {
            let base = if header && r == 0 {
                Style::Bold
            } else {
                Style::Plain
            };
            (0..columns)
                .map(|c| inline(cells.get(c).map_or("", String::as_str), base))
                .collect()
        })
        .collect();
    let mut natural = vec![0.0_f32; columns];
    for cells in &parsed {
        for (c, spans) in cells.iter().enumerate() {
            let w: f32 = (spans.iter())
                .map(|s| measure(font(s.style, size), &s.text))
                .sum();
            natural[c] = natural[c].max(w.ceil());
        }
    }
    let widths = column_widths(&natural, width);
    let xs: Vec<f32> = (widths.iter())
        .scan(0.0, |x, w| {
            let at = *x;
            *x += w;
            Some(at)
        })
        .collect();
    if rows.last().is_some_and(|r: &Row| r.kind != RowKind::Space) {
        rows.push(space());
    }
    for (r, cells) in parsed.into_iter().enumerate() {
        // 每格各自折行。
        let wrapped: Vec<Vec<Row>> = (cells.into_iter().enumerate())
            .map(|(c, spans)| {
                let mut lines = Vec::new();
                let room = widths[c] - 2.0 * CELL_PAD;
                let kind = RowKind::Text;
                wrap_into(
                    &mut lines,
                    spans,
                    room,
                    (0.0, None),
                    (size, h),
                    kind,
                    measure,
                );
                lines
            })
            .collect();
        let tall = wrapped.iter().map(Vec::len).max().unwrap_or(1).max(1);
        for line in 0..tall {
            let cells = (wrapped.iter().enumerate())
                .map(|(c, lines)| Cell {
                    x: xs[c],
                    w: widths[c],
                    spans: lines.get(line).map(|l| l.spans.clone()).unwrap_or_default(),
                })
                .collect();
            rows.push(Row {
                spans: Vec::new(),
                kind: RowKind::Table {
                    header: header && r == 0,
                    top: r == 0 && line == 0,
                    end: line + 1 == tall,
                },
                indent: 0.0,
                marker: None,
                size,
                h,
                cells,
                soft: false,
            });
        }
    }
    rows.push(space());
}

/// 代码块：按语言着色，太长的行在字符处折。
fn code_rows(
    rows: &mut Vec<Row>,
    lang: &str,
    lines: &[String],
    width: f32,
    (size, h): (f32, f32),
    measure: &mut dyn FnMut(Font, &str) -> f32,
) {
    let language = code_language(lang);
    let source = lines.join("\n");
    let tokens = language.map(|language| winc_syntax::highlight_block(language, &source));
    let start = rows.len();
    for (i, line) in lines.iter().enumerate() {
        let mut spans = Vec::new();
        let chars: Vec<char> = line.chars().collect();
        let mut at = 0;
        if let Some(row) = tokens.as_ref().and_then(|t| t.get(i)) {
            for token in row {
                let (s, e) = (token.start.min(chars.len()), token.end.min(chars.len()));
                if s > at {
                    spans.push(token_span(&chars[at..s], TokenKind::Text));
                }
                if e > s {
                    spans.push(token_span(&chars[s..e], token.kind));
                }
                at = at.max(e);
            }
        }
        if at < chars.len() {
            spans.push(token_span(&chars[at..], TokenKind::Text));
        }
        let kind = RowKind::Code {
            first: false,
            last: false,
        };
        wrap_into(
            rows,
            spans,
            width - 16.0,
            (8.0, None),
            (size, h),
            kind,
            measure,
        );
    }
    if rows.len() == start {
        // 空的代码块（刚开始生成）也占一行。
        rows.push(Row {
            spans: Vec::new(),
            kind: RowKind::Code {
                first: true,
                last: true,
            },
            indent: 8.0,
            marker: None,
            size,
            h,
            cells: Vec::new(),
            soft: false,
        });
    }
    mark_code_ends(&mut rows[start..]);
}

fn token_span(chars: &[char], kind: TokenKind) -> Span {
    Span {
        text: chars.iter().collect(),
        style: Style::Token(kind),
    }
}

/// 标出一段代码行的第一行和最后一行。
fn mark_code_ends(rows: &mut [Row]) {
    let n = rows.len();
    for (i, row) in rows.iter_mut().enumerate() {
        if let RowKind::Code { first, last } = &mut row.kind {
            *first = i == 0;
            *last = i + 1 == n;
        }
    }
}

/// 代码块围栏上写的语言（`rust`、`ts`、`python`……）。
fn code_language(name: &str) -> Option<&'static winc_syntax::Language> {
    let name = name.split_whitespace().next()?;
    if let Some(found) = winc_syntax::find(name) {
        return found.has_highlighting().then_some(found);
    }
    let by_ext = winc_syntax::detect(&format!("x.{name}"));
    by_ext.has_highlighting().then_some(by_ext)
}

/// 把若干段文字按宽度折成行，追加到 `rows`。英文按词折，中文按字折，一个词比一行还长时按字拆。
fn wrap_into(
    rows: &mut Vec<Row>,
    spans: Vec<Span>,
    width: f32,
    (indent, marker): (f32, Option<String>),
    (size, h): (f32, f32),
    kind: RowKind,
    measure: &mut dyn FnMut(Font, &str) -> f32,
) {
    let room = (width - indent).max(24.0);
    let mut marker = marker;
    let mut row: Vec<Span> = Vec::new();
    let mut w = 0.0;
    // 第一行以后都是折下来的。
    let first = rows.len();
    let new_row = |spans: Vec<Span>, marker: Option<String>, soft: bool| Row {
        spans,
        kind,
        indent,
        marker,
        size,
        h,
        cells: Vec::new(),
        soft,
    };
    let push_piece = |row: &mut Vec<Span>, text: &str, style: Style| match row.last_mut() {
        Some(last) if last.style == style => last.text.push_str(text),
        _ => row.push(Span {
            text: text.to_owned(),
            style,
        }),
    };
    for span in spans {
        let f = font(span.style, size);
        for piece in pieces(&span.text) {
            let mut pw = measure(f, piece);
            if w + pw > room && w > 0.0 {
                let soft = rows.len() > first;
                rows.push(new_row(std::mem::take(&mut row), marker.take(), soft));
                w = 0.0;
                if piece.trim().is_empty() {
                    // 折行处的空白不画，记在上一行末尾，复制时词和词之间不会连在一起。
                    if let Some(last) = rows.last_mut().and_then(|r| r.spans.last_mut()) {
                        last.text.push_str(piece);
                    }
                    continue;
                }
            }
            if pw > room {
                // 一个词比一行还长：按字拆。
                for c in piece.chars() {
                    let mut buf = [0; 4];
                    let s = c.encode_utf8(&mut buf);
                    let cw = measure(f, s);
                    if w + cw > room && w > 0.0 {
                        let soft = rows.len() > first;
                        rows.push(new_row(std::mem::take(&mut row), marker.take(), soft));
                        w = 0.0;
                    }
                    push_piece(&mut row, s, span.style);
                    w += cw;
                }
                pw = 0.0;
            } else {
                push_piece(&mut row, piece, span.style);
            }
            w += pw;
        }
    }
    let soft = rows.len() > first;
    rows.push(new_row(row, marker, soft));
}

/// 切成不能拆开的小段：连着的非空白、非中文字符是一个词，空白单独一段，中文、日文按字。
fn pieces(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let first = rest.chars().next()?;
        let len = if first.is_whitespace() {
            rest.find(|c: char| !c.is_whitespace())
                .unwrap_or(rest.len())
        } else if wide(first) {
            first.len_utf8()
        } else {
            rest.find(|c: char| c.is_whitespace() || wide(c))
                .unwrap_or(rest.len())
        };
        let (piece, tail) = rest.split_at(len);
        rest = tail;
        Some(piece)
    })
}

/// 中文、日文、韩文和全角标点：每个字都可以换行。
fn wide(c: char) -> bool {
    matches!(c as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

#[cfg(test)]
#[path = "markdown/tests.rs"]
mod tests;
