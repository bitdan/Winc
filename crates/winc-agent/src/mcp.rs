//! MCP（JSON-RPC 2.0）消息：解析 `claude` 发来的请求，写出答复和通知。
//!
//! 工具的名字、参数和答复格式按 Claude Code 的 IDE 协议（与 VS Code、JetBrains 插件相同）。
//! 能由本 crate 直接回答的（`initialize`、`tools/list`、工作区、最近的选区）就地答复；
//! 其余变成 [`Call`] 交给界面。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use winc_config::Json;

/// 协议版本：Claude Code 目前用的 MCP 版本。
const PROTOCOL_VERSION: &str = "2024-11-05";

/// 文本里的位置，行和列都从 0 起（与 LSP 一致，列按 UTF-16 计）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Position {
    /// 行，从 0 起。
    pub line: u32,
    /// 列，从 0 起。
    pub character: u32,
}

/// 编辑器里当前的选区（没有选中文字时是光标所在处）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// 文件的路径。
    pub path: PathBuf,
    /// 选中的文字；只有光标时为空。
    pub text: String,
    /// 选区开头。
    pub start: Position,
    /// 选区末尾。
    pub end: Position,
}

/// 一个打开的编辑器标签。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorTab {
    /// 文件的路径。
    pub path: PathBuf,
    /// 是否是当前标签。
    pub active: bool,
    /// 是否有未保存的修改。
    pub dirty: bool,
    /// 语言的标识（LSP 的 `languageId`），不知道时为空。
    pub language: String,
}

/// 一条诊断。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// 说明。
    pub message: String,
    /// 级别：1 错误、2 警告、3 信息、4 提示（LSP 的 `DiagnosticSeverity`）。
    pub severity: u8,
    /// 范围开头。
    pub start: Position,
    /// 范围末尾。
    pub end: Position,
    /// 来源（报告它的工具）。
    pub source: Option<String>,
    /// 编号。
    pub code: Option<String>,
}

/// 一个文件的诊断。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticFile {
    /// 文件的路径。
    pub path: PathBuf,
    /// 该文件的全部诊断。
    pub items: Vec<Diagnostic>,
}

/// 需要界面处理的工具调用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    /// 打开文件；给了 `start_text` 时选中从它开始（到 `end_text` 结束）的文字。
    OpenFile {
        /// 要打开的文件。
        path: PathBuf,
        /// 要选中的文字的开头。
        start_text: Option<String>,
        /// 要选中的文字的结尾。
        end_text: Option<String>,
    },
    /// 打开差异让用户审查：左侧是 `old_path` 现在的内容，右侧是 `contents`。用户接受或拒绝后
    /// 才答复（[`Reply::DiffAccepted`]、[`Reply::DiffRejected`]）。
    OpenDiff {
        /// 原文件。
        old_path: PathBuf,
        /// 新内容要写到的文件（通常与 `old_path` 相同）。
        new_path: PathBuf,
        /// 新的内容。
        contents: String,
        /// 差异标签的名字，`close_tab` 用它指明标签。
        tab_name: String,
    },
    /// 列出打开的编辑器标签。
    OpenEditors,
    /// 取诊断；`path` 为 `None` 时取全部。
    Diagnostics {
        /// 只取这个文件的。
        path: Option<PathBuf>,
    },
    /// 文件是否有未保存的修改。
    CheckDirty {
        /// 要查的文件。
        path: PathBuf,
    },
    /// 保存文件。
    Save {
        /// 要保存的文件。
        path: PathBuf,
    },
    /// 关闭名为 `tab_name` 的标签（差异标签）。
    CloseTab {
        /// 标签的名字。
        tab_name: String,
    },
    /// 关闭全部由 Agent 打开的差异标签。
    CloseAllDiffTabs,
}

/// 界面对 [`Call`] 的答复。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// 已打开文件。
    Opened(PathBuf),
    /// 用户接受了差异，参数是最终的内容（用户可能在右侧改过）。
    DiffAccepted(String),
    /// 用户拒绝了差异，参数是标签名。
    DiffRejected(String),
    /// 打开的编辑器标签。
    Editors(Vec<EditorTab>),
    /// 诊断。
    Diagnostics(Vec<DiagnosticFile>),
    /// 文件是否有未保存的修改。
    Dirty {
        /// 文件。
        path: PathBuf,
        /// 是否有未保存的修改。
        dirty: bool,
        /// 文件是否在编辑器里打开着。
        open: bool,
    },
    /// 保存的结果。
    Saved {
        /// 文件。
        path: PathBuf,
        /// 是否保存了。
        saved: bool,
    },
    /// 已关闭标签。
    TabClosed,
    /// 已关闭的差异标签的个数。
    DiffTabsClosed(usize),
    /// 无法完成，参数是原因。
    Error(String),
}

/// 解析一条消息后要做的事。
#[derive(Debug, PartialEq)]
pub(crate) enum Incoming {
    /// 直接回这条消息（JSON 文本）。
    Respond(String),
    /// 交给界面；答复时带上请求的 `id`。
    Call(Json, Call),
    /// 通知或无法理解的消息：不答复。
    Ignore,
}

/// 解析时用到的、不必问界面的状态。
pub(crate) struct Context<'a> {
    /// 工作区的目录。
    pub folders: &'a [PathBuf],
    /// 最近推送过的选区。
    pub selection: Option<&'a Selection>,
    /// 服务端的名字和版本。
    pub name: &'a str,
    /// 服务端的版本。
    pub version: &'a str,
}

/// 解析一条文本消息。
pub(crate) fn handle(text: &str, ctx: &Context<'_>) -> Incoming {
    let Some(message) = Json::parse(text) else {
        return Incoming::Respond(error(Json::Null, -32700, "parse error"));
    };
    let method = message.get("method").and_then(Json::as_str);
    let id = message.get("id").cloned();
    let (Some(method), Some(id)) = (method, id) else {
        // 通知（`notifications/initialized`、`ide_connected`……）和答复都不需要回。
        return Incoming::Ignore;
    };
    let params = message.get("params");
    match method {
        "initialize" => Incoming::Respond(result(id, initialize(ctx))),
        "ping" => Incoming::Respond(result(id, obj([]))),
        "tools/list" => Incoming::Respond(result(id, tools())),
        "resources/list" => {
            Incoming::Respond(result(id, obj([("resources", Json::Array(vec![]))])))
        }
        "prompts/list" => Incoming::Respond(result(id, obj([("prompts", Json::Array(vec![]))]))),
        "tools/call" => {
            let name = params.and_then(|p| p.get("name")).and_then(Json::as_str);
            let empty = obj([]);
            let args = params.and_then(|p| p.get("arguments")).unwrap_or(&empty);
            match name.map(|name| tool_call(name, args, ctx)) {
                Some(Ok(Local(json))) => Incoming::Respond(result(id, json)),
                Some(Ok(Ui(call))) => Incoming::Call(id, call),
                Some(Err(message)) => Incoming::Respond(result(id, text_result(&message, true))),
                None => Incoming::Respond(error(id, -32602, "missing tool name")),
            }
        }
        _ => Incoming::Respond(error(id, -32601, "method not found")),
    }
}

/// 工具调用就地回答，还是交给界面。
enum Handled {
    Local(Json),
    Ui(Call),
}
use Handled::{Local, Ui};

fn tool_call(name: &str, args: &Json, ctx: &Context<'_>) -> Result<Handled, String> {
    let string = |key: &str| args.get(key).and_then(Json::as_str).map(str::to_owned);
    let path = |key: &str| {
        string(key)
            .filter(|p| !p.is_empty())
            .map(|p| path_from(&p))
            .ok_or_else(|| format!("missing argument `{key}`"))
    };
    Ok(match name {
        "getCurrentSelection" | "getLatestSelection" => Local(selection_result(ctx.selection)),
        "getWorkspaceFolders" => Local(workspace_result(ctx.folders)),
        "openFile" => Ui(Call::OpenFile {
            path: path("filePath")?,
            start_text: string("startText").filter(|t| !t.is_empty()),
            end_text: string("endText").filter(|t| !t.is_empty()),
        }),
        "openDiff" => {
            let old_path = path("old_file_path")?;
            Ui(Call::OpenDiff {
                new_path: path("new_file_path").unwrap_or_else(|_| old_path.clone()),
                old_path,
                contents: string("new_file_contents")
                    .ok_or("missing argument `new_file_contents`")?,
                tab_name: string("tab_name").unwrap_or_default(),
            })
        }
        "getOpenEditors" => Ui(Call::OpenEditors),
        "getDiagnostics" => Ui(Call::Diagnostics {
            path: string("uri")
                .filter(|u| !u.is_empty())
                .map(|u| path_from(&u)),
        }),
        "checkDocumentDirty" => Ui(Call::CheckDirty {
            path: path("filePath")?,
        }),
        "saveDocument" => Ui(Call::Save {
            path: path("filePath")?,
        }),
        "close_tab" => Ui(Call::CloseTab {
            tab_name: string("tab_name").unwrap_or_default(),
        }),
        "closeAllDiffTabs" => Ui(Call::CloseAllDiffTabs),
        other => return Err(format!("unknown tool `{other}`")),
    })
}

/// 把界面的答复写成 JSON-RPC 答复。
pub(crate) fn reply_message(id: Json, reply: Reply) -> String {
    let body = match reply {
        Reply::Opened(path) => text_result(&format!("Opened file: {}", path.display()), false),
        Reply::DiffAccepted(contents) => texts_result(["FILE_SAVED".to_owned(), contents]),
        Reply::DiffRejected(tab) => texts_result(["DIFF_REJECTED".to_owned(), tab]),
        Reply::Editors(tabs) => {
            let tabs = tabs.into_iter().map(|tab| {
                obj([
                    ("uri", Json::String(file_url(&tab.path))),
                    ("isActive", Json::Bool(tab.active)),
                    ("label", Json::String(file_name(&tab.path))),
                    ("languageId", Json::String(tab.language)),
                    ("isDirty", Json::Bool(tab.dirty)),
                ])
            });
            json_result(&obj([("tabs", Json::Array(tabs.collect()))]))
        }
        Reply::Diagnostics(files) => {
            let files = files.into_iter().map(|file| {
                let items = file.items.into_iter().map(|d| {
                    let mut item = BTreeMap::new();
                    item.insert("message".to_owned(), Json::String(d.message));
                    item.insert(
                        "severity".to_owned(),
                        Json::String(severity_name(d.severity).to_owned()),
                    );
                    item.insert("range".to_owned(), range(d.start, d.end));
                    if let Some(source) = d.source {
                        item.insert("source".to_owned(), Json::String(source));
                    }
                    if let Some(code) = d.code {
                        item.insert("code".to_owned(), Json::String(code));
                    }
                    Json::Object(item)
                });
                obj([
                    ("uri", Json::String(file_url(&file.path))),
                    ("diagnostics", Json::Array(items.collect())),
                ])
            });
            json_result(&Json::Array(files.collect()))
        }
        Reply::Dirty { path, dirty, open } => {
            let mut fields = vec![
                ("success", Json::Bool(open)),
                (
                    "filePath",
                    Json::String(path.to_string_lossy().into_owned()),
                ),
            ];
            match open {
                true => {
                    fields.push(("isDirty", Json::Bool(dirty)));
                    fields.push(("isUntitled", Json::Bool(false)));
                }
                false => fields.push(("message", Json::String("Document not open".to_owned()))),
            }
            json_result(&obj(fields))
        }
        Reply::Saved { path, saved } => json_result(&obj([
            ("success", Json::Bool(saved)),
            (
                "filePath",
                Json::String(path.to_string_lossy().into_owned()),
            ),
            ("saved", Json::Bool(saved)),
            (
                "message",
                Json::String(match saved {
                    true => "Document saved successfully".to_owned(),
                    false => "Document not open or could not be saved".to_owned(),
                }),
            ),
        ])),
        Reply::TabClosed => text_result("TAB_CLOSED", false),
        Reply::DiffTabsClosed(n) => text_result(&format!("CLOSED_{n}_DIFF_TABS"), false),
        Reply::Error(message) => text_result(&message, true),
    };
    result(id, body)
}

/// 通知 `selection_changed`：选区变了。
pub(crate) fn selection_notification(selection: &Selection) -> String {
    notification("selection_changed", selection_json(selection))
}

/// 通知 `at_mentioned`：把文件 `path` 的第 `line_start`～`line_end` 行（从 0 起）引用进对话。
pub(crate) fn at_mentioned(path: &Path, lines: Option<(u32, u32)>) -> String {
    let mut fields = vec![(
        "filePath",
        Json::String(path.to_string_lossy().into_owned()),
    )];
    if let Some((start, end)) = lines {
        fields.push(("lineStart", Json::Number(f64::from(start))));
        fields.push(("lineEnd", Json::Number(f64::from(end))));
    }
    notification("at_mentioned", obj(fields))
}

fn initialize(ctx: &Context<'_>) -> Json {
    obj([
        ("protocolVersion", Json::String(PROTOCOL_VERSION.to_owned())),
        (
            "capabilities",
            obj([
                ("tools", obj([("listChanged", Json::Bool(true))])),
                ("logging", obj([])),
            ]),
        ),
        (
            "serverInfo",
            obj([
                ("name", Json::String(ctx.name.to_owned())),
                ("version", Json::String(ctx.version.to_owned())),
            ]),
        ),
    ])
}

/// `tools/list` 的结果：各工具的名字、说明和参数。
fn tools() -> Json {
    Json::parse(TOOLS).expect("工具清单是合法的 JSON")
}

const TOOLS: &str = r#"{"tools":[
{"name":"openFile","description":"Open a file in the editor and optionally select a range of text","inputSchema":{"type":"object","properties":{"filePath":{"type":"string","description":"Path to the file to open"},"preview":{"type":"boolean","default":false},"startText":{"type":"string","description":"Text pattern to find the start of the selection range"},"endText":{"type":"string","description":"Text pattern to find the end of the selection range"},"selectToEndOfLine":{"type":"boolean","default":false},"makeFrontmost":{"type":"boolean","default":true}},"required":["filePath"]}},
{"name":"openDiff","description":"Open a diff view comparing old file content with new file content, and wait for the user to accept or reject it","inputSchema":{"type":"object","properties":{"old_file_path":{"type":"string"},"new_file_path":{"type":"string"},"new_file_contents":{"type":"string"},"tab_name":{"type":"string"}},"required":["old_file_path","new_file_path","new_file_contents","tab_name"]}},
{"name":"getCurrentSelection","description":"Get the current text selection in the editor","inputSchema":{"type":"object","properties":{}}},
{"name":"getLatestSelection","description":"Get the most recent text selection (even if not in the active editor)","inputSchema":{"type":"object","properties":{}}},
{"name":"getOpenEditors","description":"Get information about currently open editors","inputSchema":{"type":"object","properties":{}}},
{"name":"getWorkspaceFolders","description":"Get all workspace folders currently open in the IDE","inputSchema":{"type":"object","properties":{}}},
{"name":"getDiagnostics","description":"Get language diagnostics (errors, warnings) from the editor","inputSchema":{"type":"object","properties":{"uri":{"type":"string","description":"Optional file URI to get diagnostics for. If not provided, gets diagnostics for all files."}}}},
{"name":"checkDocumentDirty","description":"Check if a document has unsaved changes","inputSchema":{"type":"object","properties":{"filePath":{"type":"string"}},"required":["filePath"]}},
{"name":"saveDocument","description":"Save a document with unsaved changes","inputSchema":{"type":"object","properties":{"filePath":{"type":"string"}},"required":["filePath"]}},
{"name":"close_tab","description":"Close a tab by name","inputSchema":{"type":"object","properties":{"tab_name":{"type":"string"}},"required":["tab_name"]}},
{"name":"closeAllDiffTabs","description":"Close all diff tabs in the editor","inputSchema":{"type":"object","properties":{}}}
]}"#;

fn selection_json(selection: &Selection) -> Json {
    let empty = selection.start == selection.end;
    obj([
        ("text", Json::String(selection.text.clone())),
        (
            "filePath",
            Json::String(selection.path.to_string_lossy().into_owned()),
        ),
        ("fileUrl", Json::String(file_url(&selection.path))),
        (
            "selection",
            obj([
                ("start", position(selection.start)),
                ("end", position(selection.end)),
                ("isEmpty", Json::Bool(empty)),
            ]),
        ),
    ])
}

fn selection_result(selection: Option<&Selection>) -> Json {
    match selection {
        Some(selection) => {
            let Json::Object(mut map) = selection_json(selection) else {
                unreachable!("选区是对象")
            };
            map.insert("success".to_owned(), Json::Bool(true));
            json_result(&Json::Object(map))
        }
        None => json_result(&obj([
            ("success", Json::Bool(false)),
            ("message", Json::String("No active editor found".to_owned())),
        ])),
    }
}

fn workspace_result(folders: &[PathBuf]) -> Json {
    let list = folders.iter().map(|f| {
        obj([
            ("name", Json::String(file_name(f))),
            ("uri", Json::String(file_url(f))),
            ("path", Json::String(f.to_string_lossy().into_owned())),
        ])
    });
    let root = folders.first().map_or(Json::Null, |f| {
        Json::String(f.to_string_lossy().into_owned())
    });
    json_result(&obj([
        ("success", Json::Bool(true)),
        ("folders", Json::Array(list.collect())),
        ("rootPath", root),
    ]))
}

fn severity_name(severity: u8) -> &'static str {
    match severity {
        1 => "Error",
        2 => "Warning",
        3 => "Information",
        _ => "Hint",
    }
}

fn position(p: Position) -> Json {
    obj([
        ("line", Json::Number(f64::from(p.line))),
        ("character", Json::Number(f64::from(p.character))),
    ])
}

fn range(start: Position, end: Position) -> Json {
    obj([("start", position(start)), ("end", position(end))])
}

/// 结果里只有一段文字。
fn text_result(text: &str, is_error: bool) -> Json {
    let mut fields = vec![(
        "content",
        Json::Array(vec![obj([
            ("type", Json::String("text".to_owned())),
            ("text", Json::String(text.to_owned())),
        ])]),
    )];
    if is_error {
        fields.push(("isError", Json::Bool(true)));
    }
    obj(fields)
}

/// 结果里有几段文字。
fn texts_result<const N: usize>(texts: [String; N]) -> Json {
    let items = texts.into_iter().map(|text| {
        obj([
            ("type", Json::String("text".to_owned())),
            ("text", Json::String(text)),
        ])
    });
    obj([("content", Json::Array(items.collect()))])
}

/// 结果是写成文字的 JSON（协议里的工具都这样返回结构化数据）。
fn json_result(json: &Json) -> Json {
    text_result(&json.compact(), false)
}

fn result(id: Json, result: Json) -> String {
    obj([
        ("jsonrpc", Json::String("2.0".to_owned())),
        ("id", id),
        ("result", result),
    ])
    .compact()
}

fn error(id: Json, code: i32, message: &str) -> String {
    obj([
        ("jsonrpc", Json::String("2.0".to_owned())),
        ("id", id),
        (
            "error",
            obj([
                ("code", Json::Number(f64::from(code))),
                ("message", Json::String(message.to_owned())),
            ]),
        ),
    ])
    .compact()
}

fn notification(method: &str, params: Json) -> String {
    obj([
        ("jsonrpc", Json::String("2.0".to_owned())),
        ("method", Json::String(method.to_owned())),
        ("params", params),
    ])
    .compact()
}

fn obj<'a>(items: impl IntoIterator<Item = (&'a str, Json)>) -> Json {
    Json::object(items)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy())
        .into_owned()
}

/// 路径的 `file://` 地址；Windows 的 `C:\a` 写成 `file:///C:/a`。只转义空格、`%` 和 `#`。
pub fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.strip_prefix("//?/").unwrap_or(&text);
    let mut out = String::from("file://");
    if !text.starts_with('/') {
        out.push('/');
    }
    for c in text.chars() {
        match c {
            ' ' => out.push_str("%20"),
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            c => out.push(c),
        }
    }
    out
}

/// 参数里的路径：普通路径原样使用，`file://` 地址还原成路径。
pub fn path_from(text: &str) -> PathBuf {
    let Some(rest) = text.strip_prefix("file://") else {
        return PathBuf::from(text);
    };
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let decoded = percent_decode(rest);
    // `file:///C:/a` 的路径部分是 `/C:/a`：Windows 的盘符前不要斜杠。
    let bytes = decoded.as_bytes();
    let drive =
        bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':';
    match drive {
        true => PathBuf::from(&decoded[1..]),
        false => PathBuf::from(decoded),
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests;
