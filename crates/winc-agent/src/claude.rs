//! Claude Code 的无界面模式：`claude -p` 加流式 JSON 的输入输出，进程一直开着，可以接着问。
//!
//! 这也是官方 Agent SDK 驱动 Claude Code 的方式：
//!
//! - 本端写入：每次提问一行 `{"type":"user","message":{…}}`；打断时发控制请求
//!   `{"type":"control_request","request":{"subtype":"interrupt"}}`；
//! - Claude 输出：`system/init`（会话建立，带模型名）、`stream_event`（回答的文字增量）、
//!   `assistant`（完整的消息，含工具调用）、`user`（工具的结果）、`result`（这一轮结束）；
//! - 权限：启动时加 `--permission-prompt-tool stdio`，要用工具又没有现成的允许规则时，Claude 发
//!   `control_request`（`subtype` 为 `can_use_tool`），本端答 `control_response`（`allow` 带原样的
//!   参数，或 `deny`）。
//!
//! 设置：启动时发 `initialize` 控制请求，答复里有能选的模型（各自支持的思考强度）和现在的权限
//! 模式；`set_model`、`set_permission_mode` 随时可改；思考强度经 `apply_flag_settings` 的
//! `effortLevel` 改（Claude 对它不做校验，改了是否生效看不出来）。没选的项用 Claude Code 自己的
//! 设置（`~/.claude/settings.json` 等），允许规则也是。

use std::collections::HashMap;
use std::path::Path;

use winc_config::Json;

use crate::chat::{
    Approval, ApprovalKind, Event, FileChange, Handled, Input, ModelInfo, Protocol, Settings,
};

/// `claude` 的参数。
pub(crate) const ARGS: &[&str] = &[
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--permission-prompt-tool",
    "stdio",
    // 让工具条能切到「全自动」（bypassPermissions）；只是允许切，启动时不开。
    "--allow-dangerously-skip-permissions",
];

/// `initialize` 控制请求的编号。
const INIT_ID: &str = "winc-init";

/// 差异里每边最多写这么多行。
const DIFF_LINES: usize = 40;

/// 工具说明最多这么多字符。
const DETAIL_LIMIT: usize = 120;

/// Claude Code 的协议状态。
#[derive(Debug, Default)]
pub(crate) struct Session {
    busy: bool,
    next_id: u64,
    /// 调用过的工具：编号 → （工具名，参数），工具的结果只带编号。
    tools: HashMap<String, (String, Json)>,
    /// 等待答复的权限请求：编号 → 参数（允许时原样交回）。
    asked: HashMap<String, Json>,
    /// 正在输出的内容块是文字。
    in_text: bool,
}

impl Session {
    /// 控制请求一行；`id` 为空时取新编号。
    fn control_request(&mut self, id: &str, request: Json) -> String {
        let id = if id.is_empty() {
            self.next_id += 1;
            format!("winc-{}", self.next_id)
        } else {
            id.to_owned()
        };
        Json::object([
            ("type", Json::String("control_request".into())),
            ("request_id", Json::String(id)),
            ("request", request),
        ])
        .compact()
    }
}

/// 本端控制请求的答复：`initialize` 带回模型和权限模式，失败的报错。
fn answered(response: Option<&Json>, out: &mut Handled) {
    let Some(response) = response else {
        return;
    };
    if field(response, "subtype") == "error" {
        out.events
            .push(Event::Error(field(response, "error").to_owned()));
        return;
    }
    if field(response, "request_id") != INIT_ID {
        return;
    }
    let body = response.get("response").unwrap_or(&Json::Null);
    let models = body.get("models").and_then(Json::as_array).unwrap_or(&[]);
    let models: Vec<ModelInfo> = models
        .iter()
        .map(|m| {
            let efforts = (m.get("supportedEffortLevels").and_then(Json::as_array))
                .unwrap_or(&[])
                .iter()
                .filter_map(|e| e.as_str().map(str::to_owned))
                .collect();
            ModelInfo {
                id: field(m, "value").to_owned(),
                name: field(m, "displayName").to_owned(),
                description: field(m, "description").to_owned(),
                efforts,
                default_effort: None,
                is_default: field(m, "value") == "default",
            }
        })
        .collect();
    if !models.is_empty() {
        out.events.push(Event::Models(models));
    }
    let mode = field(body, "current_permission_mode");
    if !mode.is_empty() {
        out.events.push(Event::Mode(mode.to_owned()));
    }
}

impl Protocol for Session {
    fn opening(&mut self, _cwd: &Path) -> Vec<String> {
        // 会话建立的 `system/init` 随第一次提问到来；控制请求不用等它。
        let request = Json::object([("subtype", Json::String("initialize".into()))]);
        vec![self.control_request(INIT_ID, request)]
    }

    fn configure(&mut self, settings: &Settings) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(mode) = &settings.mode {
            let request = Json::object([
                ("subtype", Json::String("set_permission_mode".into())),
                ("mode", Json::String(mode.clone())),
            ]);
            out.push(self.control_request("", request));
        }
        if let Some(model) = &settings.model {
            let request = Json::object([
                ("subtype", Json::String("set_model".into())),
                ("model", Json::String(model.clone())),
            ]);
            out.push(self.control_request("", request));
        }
        if let Some(effort) = &settings.effort {
            let flags = Json::object([("effortLevel", Json::String(effort.clone()))]);
            let request = Json::object([
                ("subtype", Json::String("apply_flag_settings".into())),
                ("settings", flags),
            ]);
            out.push(self.control_request("", request));
        }
        out
    }

    fn ask(&mut self, input: Vec<Input>) -> Vec<String> {
        self.busy = true;
        let text = input
            .into_iter()
            .map(|part| match part {
                Input::Text(text) => text,
                // Claude Code 能用读文件的工具看图片：给它路径。
                Input::Image(path) => format!("（附图：{}）", path.display()),
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let content = Json::Array(vec![Json::object([
            ("type", Json::String("text".into())),
            ("text", Json::String(text)),
        ])]);
        let message = Json::object([("role", Json::String("user".into())), ("content", content)]);
        let line = Json::object([
            ("type", Json::String("user".into())),
            ("message", message),
            ("parent_tool_use_id", Json::Null),
            ("session_id", Json::String(String::new())),
        ]);
        vec![line.compact()]
    }

    fn interrupt(&mut self) -> Vec<String> {
        if !self.busy {
            return Vec::new();
        }
        let request = Json::object([("subtype", Json::String("interrupt".into()))]);
        vec![self.control_request("", request)]
    }

    fn approve(&mut self, id: &Json, accept: bool) -> Vec<String> {
        let input = (id.as_str())
            .and_then(|id| self.asked.remove(id))
            .unwrap_or_else(|| Json::object::<&str>([]));
        let decision = if accept {
            Json::object([
                ("behavior", Json::String("allow".into())),
                ("updatedInput", input),
            ])
        } else {
            Json::object([
                ("behavior", Json::String("deny".into())),
                ("message", Json::String("用户在 Winc 里拒绝了".into())),
            ])
        };
        vec![control_response(id, Ok(decision))]
    }

    fn busy(&self) -> bool {
        self.busy
    }

    fn handle(&mut self, line: &str) -> Handled {
        let mut out = Handled::default();
        let Some(message) = Json::parse(line) else {
            return out;
        };
        let text = |key: &str| message.get(key).and_then(Json::as_str).unwrap_or("");
        match text("type") {
            "system" if text("subtype") == "init" => out.events.push(Event::Ready {
                model: text("model").to_owned(),
            }),
            "stream_event" => self.stream(message.get("event").unwrap_or(&Json::Null), &mut out),
            "assistant" => {
                for block in blocks(&message) {
                    if field(block, "type") == "tool_use" {
                        let input = block.get("input").cloned().unwrap_or(Json::Null);
                        let name = field(block, "name").to_owned();
                        self.tools
                            .insert(field(block, "id").to_owned(), (name, input));
                    }
                }
            }
            "user" => {
                // 工具的结构化结果（改文件时带着改之前的内容）在消息的顶层，一条消息一个工具。
                let result = message.get("tool_use_result");
                for block in blocks(&message) {
                    if field(block, "type") == "tool_result" {
                        let failed = block.get("is_error").and_then(Json::as_bool) == Some(true);
                        let tool = self.tools.remove(field(block, "tool_use_id"));
                        if let Some((name, input)) = tool {
                            let output = result_text(block.get("content"));
                            let done = Done {
                                ok: !failed,
                                output,
                                result,
                            };
                            out.events.push(tool_done(&name, &input, done));
                        }
                    }
                }
            }
            "control_request" => self.control(&message, &mut out),
            "control_response" => answered(message.get("response"), &mut out),
            "result" => {
                self.busy = false;
                self.in_text = false;
                let failed = message.get("is_error").and_then(Json::as_bool) == Some(true);
                let error = failed.then(|| match text("result") {
                    "" => text("subtype").to_owned(),
                    result => result.to_owned(),
                });
                out.events.push(Event::TurnDone {
                    status: if failed { "failed" } else { "completed" }.to_owned(),
                    error,
                });
            }
            _ => {}
        }
        out
    }
}

impl Session {
    fn stream(&mut self, event: &Json, out: &mut Handled) {
        match field(event, "type") {
            "content_block_start" => {
                let block = event.get("content_block").unwrap_or(&Json::Null);
                self.in_text = field(block, "type") == "text";
            }
            "content_block_delta" => {
                let delta = event.get("delta").unwrap_or(&Json::Null);
                if field(delta, "type") == "text_delta" {
                    out.events
                        .push(Event::Text(field(delta, "text").to_owned()));
                }
            }
            "content_block_stop" if std::mem::take(&mut self.in_text) => {
                out.events.push(Event::MessageDone);
            }
            _ => {}
        }
    }

    fn control(&mut self, message: &Json, out: &mut Handled) {
        let id = message.get("request_id").cloned().unwrap_or(Json::Null);
        let request = message.get("request").unwrap_or(&Json::Null);
        if field(request, "subtype") != "can_use_tool" {
            let error = format!("Winc 不支持 {}", field(request, "subtype"));
            out.send.push(control_response(&id, Err(error)));
            return;
        }
        let name = field(request, "tool_name");
        let input = request.get("input").cloned().unwrap_or(Json::Null);
        let what = match name {
            "Bash" | "PowerShell" => ApprovalKind::Command {
                command: field(&input, "command").to_owned(),
                reason: Some(field(&input, "description").to_owned()).filter(|d| !d.is_empty()),
            },
            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => ApprovalKind::Files {
                reason: None,
                changes: vec![edit_change(name, &input)],
            },
            _ => ApprovalKind::Tool {
                name: name.to_owned(),
                detail: detail(name, &input),
            },
        };
        if let Some(key) = id.as_str() {
            self.asked.insert(key.to_owned(), input);
        }
        out.events.push(Event::Approval(Approval { id, what }));
    }
}

fn field<'a>(json: &'a Json, key: &str) -> &'a str {
    json.get(key).and_then(Json::as_str).unwrap_or("")
}

/// 消息的内容块。
fn blocks(message: &Json) -> &[Json] {
    (message.get("message").and_then(|m| m.get("content")))
        .and_then(Json::as_array)
        .unwrap_or(&[])
}

fn control_response(id: &Json, result: Result<Json, String>) -> String {
    let response = match result {
        Ok(response) => Json::object([
            ("subtype", Json::String("success".into())),
            ("request_id", id.clone()),
            ("response", response),
        ]),
        Err(error) => Json::object([
            ("subtype", Json::String("error".into())),
            ("request_id", id.clone()),
            ("error", Json::String(error)),
        ]),
    };
    Json::object([
        ("type", Json::String("control_response".into())),
        ("response", response),
    ])
    .compact()
}

/// 工具的结果。
struct Done<'a> {
    ok: bool,
    /// 交给模型的文字结果。
    output: String,
    /// 结构化的结果（`tool_use_result`）。
    result: Option<&'a Json>,
}

/// 工具结果的文字：字符串，或若干 `{"type":"text"}` 块。
fn result_text(content: Option<&Json>) -> String {
    let text = match content {
        Some(Json::String(text)) => text.clone(),
        Some(Json::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Json::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    crate::chat::clip_output(&text)
}

/// 工具用完了：命令、改文件和其余的工具分别交给界面。
fn tool_done(name: &str, input: &Json, done: Done<'_>) -> Event {
    let Done { ok, output, result } = done;
    match name {
        "Bash" | "PowerShell" => Event::CommandDone {
            command: field(input, "command").to_owned(),
            exit: None,
            status: if ok { "completed" } else { "failed" }.to_owned(),
            output,
        },
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" if ok => {
            let mut change = edit_change(name, input);
            if let Some(result) = result {
                apply_result(&mut change, result);
            }
            Event::Files(vec![change])
        }
        _ => Event::Step {
            text: format!("{name} {}", detail(name, input))
                .trim_end()
                .to_owned(),
            ok,
            output,
        },
    }
}

/// 用改文件工具的结构化结果补全改动：改之前的内容（新建时为空）、实际的差异和路径。
fn apply_result(change: &mut FileChange, result: &Json) {
    if let Some(path) = result.get("filePath").and_then(Json::as_str) {
        change.path = path.to_owned();
    }
    match result.get("originalFile") {
        Some(Json::String(text)) => change.original = Some(text.clone()),
        Some(Json::Null) if field(result, "type") == "create" => {
            change.original = Some(String::new());
            change.kind = "add".to_owned();
        }
        _ => {}
    }
    let hunks = result.get("structuredPatch").and_then(Json::as_array);
    if let Some(hunks) = hunks.filter(|h| !h.is_empty()) {
        let mut diff = String::new();
        for hunk in hunks {
            let n = |key: &str| hunk.get(key).and_then(Json::as_number).unwrap_or(0.0) as i64;
            diff.push_str(&format!(
                "@@ -{},{} +{},{} @@\n",
                n("oldStart"),
                n("oldLines"),
                n("newStart"),
                n("newLines")
            ));
            for line in hunk.get("lines").and_then(Json::as_array).unwrap_or(&[]) {
                diff.push_str(line.as_str().unwrap_or(""));
                diff.push('\n');
            }
        }
        change.diff = diff.trim_end().to_owned();
    }
}

/// 工具参数里最能说明它在做什么的一项。
fn detail(name: &str, input: &Json) -> String {
    let key = match name {
        "Read" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => "file_path",
        "Glob" | "Grep" => "pattern",
        "WebFetch" => "url",
        "WebSearch" => "query",
        "Task" | "Agent" => "description",
        _ => "",
    };
    let text = match field(input, key) {
        "" => String::new(),
        value => value.to_owned(),
    };
    match text.char_indices().nth(DETAIL_LIMIT) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text,
    }
}

/// 改文件的工具对应的改动；差异是简单的「删去的行」「加上的行」，看个大概。
fn edit_change(name: &str, input: &Json) -> FileChange {
    let mut diff = String::new();
    let mut side = |prefix: char, text: &str| {
        let lines: Vec<&str> = text.lines().collect();
        for line in lines.iter().take(DIFF_LINES) {
            diff.push(prefix);
            diff.push_str(line);
            diff.push('\n');
        }
        if lines.len() > DIFF_LINES {
            diff.push_str(&format!(
                "{prefix}…（还有 {} 行）\n",
                lines.len() - DIFF_LINES
            ));
        }
    };
    match name {
        "Write" => side('+', field(input, "content")),
        "MultiEdit" => {
            let edits = input.get("edits").and_then(Json::as_array).unwrap_or(&[]);
            for edit in edits {
                side('-', field(edit, "old_string"));
                side('+', field(edit, "new_string"));
            }
        }
        _ => {
            side('-', field(input, "old_string"));
            side('+', field(input, "new_string"));
        }
    }
    let path = match field(input, "file_path") {
        "" => field(input, "notebook_path"),
        path => path,
    };
    FileChange {
        original: None,
        path: path.to_owned(),
        kind: if name == "Write" { "add" } else { "update" }.to_owned(),
        diff: diff.trim_end().to_owned(),
    }
}

#[cfg(test)]
#[path = "claude/tests.rs"]
mod tests;
