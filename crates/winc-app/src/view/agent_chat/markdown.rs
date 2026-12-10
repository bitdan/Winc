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
    /// 表格的一行，原样等宽显示。
    Table(String),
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
            // 表头下面的 `|---|---|` 不显示。
            let separator = trimmed.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '));
            if !separator {
                out.push(Block::Table(trimmed.to_owned()));
            }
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
            }),
            Block::Table(line) => {
                let spans = vec![Span {
                    text: line,
                    style: Style::Token(TokenKind::Text),
                }];
                wrap_into(
                    &mut rows,
                    spans,
                    width,
                    (0.0, None),
                    (sizes.small, code_h),
                    RowKind::Text,
                    measure,
                );
            }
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
    }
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
    let new_row = |spans: Vec<Span>, marker: Option<String>| Row {
        spans,
        kind,
        indent,
        marker,
        size,
        h,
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
                rows.push(new_row(std::mem::take(&mut row), marker.take()));
                w = 0.0;
                if piece.trim().is_empty() {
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
                        rows.push(new_row(std::mem::take(&mut row), marker.take()));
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
    rows.push(new_row(row, marker));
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
