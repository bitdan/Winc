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
//! 计划：Claude 用 `TodoWrite`（每次给出完整的清单），或者 `TaskCreate`、`TaskUpdate`（逐条加、改，
//! 编号从 1 起依次给）记待办，本端从工具的参数整理出 [`Event::Plan`]。子代理是 `Agent`（旧名
//! `Task`）工具，从调用到结果算它在跑。
//!
//! 历史会话：Claude Code 把每个会话记在 `~/.claude/projects/<目录>/<会话编号>.jsonl`（目录名是工作
//! 目录里字母、数字以外的字符都换成 `-`），续上时加 `--resume <会话编号>` 启动；已有的消息本端从这个
//! 文件读出来。
//!
//! 设置：启动时发 `initialize` 控制请求，答复里有能选的模型（各自支持的思考强度）和现在的权限
//! 模式；`set_model`、`set_permission_mode` 随时可改；思考强度经 `apply_flag_settings` 的
//! `effortLevel` 改（Claude 对它不做校验，改了是否生效看不出来）。没选的项用 Claude Code 自己的
//! 设置（`~/.claude/settings.json` 等），允许规则也是。

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use winc_config::Json;

use crate::chat::{
    Approval, ApprovalKind, Decision, Event, FileChange, Handled, Input, ModelInfo, Past, PlanStep,
    Protocol, Question, QuestionItem, QuestionOption, Remember, SessionInfo, Settings, StepStatus,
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
    // 思考过程给出摘要（默认只给签名，看不到内容）。
    "--thinking-display",
    "summarized",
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
    /// 等待答复的权限请求：编号 → 参数（允许时原样交回）和 Claude 建议的允许规则（「总是允许」时
    /// 交回）。
    asked: HashMap<String, (Json, Json)>,
    /// 正在输出的内容块是文字。
    in_text: bool,
    /// 正在输出的内容块是思考。
    in_thinking: bool,
    /// 等待答复的问题：编号 → 各问题的键（答复时按顺序对上）。
    questions: HashMap<String, Vec<String>>,
    /// `TaskCreate` 记下的待办：编号和这一步。
    tasks: Vec<(String, PlanStep)>,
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
    fn opening(&mut self, _cwd: &Path, _resume: Option<&str>) -> Vec<String> {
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

    fn approve(&mut self, id: &Json, decision: Decision) -> Vec<String> {
        let (input, suggestions) = (id.as_str())
            .and_then(|id| self.asked.remove(id))
            .unwrap_or_else(|| (Json::object::<&str>([]), Json::Null));
        let reply = if matches!(decision, Decision::Deny | Decision::Cancel) {
            Json::object([
                ("behavior", Json::String("deny".into())),
                ("message", Json::String("用户在 Winc 里拒绝了".into())),
            ])
        } else {
            let mut fields = vec![
                ("behavior", Json::String("allow".into())),
                ("updatedInput", input),
            ];
            // 总是允许：把 Claude 建议的允许规则交回，它记下来，以后同样的操作不再问。
            if decision == Decision::AllowAndRemember && suggestions.as_array().is_some() {
                fields.push(("updatedPermissions", suggestions));
            }
            Json::object(fields)
        };
        vec![control_response(id, Ok(reply))]
    }

    fn answer(&mut self, id: &Json, answers: Option<Vec<Vec<String>>>) -> Vec<String> {
        let key = id.as_str().unwrap_or_default();
        let keys = self.questions.remove(key).unwrap_or_default();
        let input = self.asked.remove(key).map(|(input, _)| input);
        let (Some(answers), Some(Json::Object(mut fields))) = (answers, input) else {
            let reply = Json::object([
                ("behavior", Json::String("deny".into())),
                ("message", Json::String("用户没有回答这些问题".into())),
            ]);
            return vec![control_response(id, Ok(reply))];
        };
        let given = (keys.into_iter().zip(answers))
            .map(|(key, picked)| (key, Json::String(picked.join(", "))))
            .collect();
        fields.insert("answers".to_owned(), Json::Object(given));
        let reply = Json::object([
            ("behavior", Json::String("allow".into())),
            ("updatedInput", Json::Object(fields)),
        ]);
        vec![control_response(id, Ok(reply))]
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
            "system" if text("subtype") == "init" => {
                out.events.push(Event::Ready {
                    model: text("model").to_owned(),
                });
                if !text("session_id").is_empty() {
                    out.events
                        .push(Event::Session(text("session_id").to_owned()));
                }
            }
            "stream_event" => self.stream(message.get("event").unwrap_or(&Json::Null), &mut out),
            "assistant" => {
                for block in blocks(&message) {
                    if field(block, "type") == "tool_use" {
                        let input = block.get("input").cloned().unwrap_or(Json::Null);
                        let name = field(block, "name").to_owned();
                        let id = field(block, "id").to_owned();
                        self.planned(&name, &input, &mut out);
                        if is_agent(&name) {
                            out.events.push(Event::SubAgent {
                                id: id.clone(),
                                title: field(&input, "description").to_owned(),
                                done: None,
                            });
                        }
                        self.tools.insert(id, (name, input));
                    }
                }
            }
            "user" => {
                // 工具的结构化结果（改文件时带着改之前的内容）在消息的顶层，一条消息一个工具。
                let result = message.get("tool_use_result");
                for block in blocks(&message) {
                    if field(block, "type") == "tool_result" {
                        let failed = block.get("is_error").and_then(Json::as_bool) == Some(true);
                        let id = field(block, "tool_use_id");
                        let tool = self.tools.remove(id);
                        if let Some((name, input)) = tool {
                            if is_agent(&name) {
                                out.events.push(Event::SubAgent {
                                    id: id.to_owned(),
                                    title: field(&input, "description").to_owned(),
                                    done: Some(!failed),
                                });
                            }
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
    /// 记待办的工具：整理出现在的计划。
    fn planned(&mut self, name: &str, input: &Json, out: &mut Handled) {
        let step = |text: &str, status: &str| PlanStep {
            text: text.to_owned(),
            status: StepStatus::parse(status),
        };
        match name {
            "TodoWrite" => {
                let todos = input.get("todos").and_then(Json::as_array).unwrap_or(&[]);
                let plan = (todos.iter())
                    .map(|t| step(field(t, "content"), field(t, "status")))
                    .collect();
                out.events.push(Event::Plan(plan));
            }
            "TaskCreate" => {
                let id = (self.tasks.len() + 1).to_string();
                self.tasks
                    .push((id, step(field(input, "subject"), "pending")));
                out.events.push(Event::Plan(self.plan()));
            }
            "TaskUpdate" => {
                let id = match input.get("taskId") {
                    Some(Json::Number(n)) => format!("{n}"),
                    other => other.and_then(Json::as_str).unwrap_or("").to_owned(),
                };
                let status = field(input, "status");
                if status == "deleted" {
                    self.tasks.retain(|(t, _)| *t != id);
                } else if let Some((_, task)) = self.tasks.iter_mut().find(|(t, _)| *t == id) {
                    if !status.is_empty() {
                        task.status = StepStatus::parse(status);
                    }
                    if let Some(subject) = input.get("subject").and_then(Json::as_str) {
                        task.text = subject.to_owned();
                    }
                }
                out.events.push(Event::Plan(self.plan()));
            }
            _ => {}
        }
    }

    fn plan(&self) -> Vec<PlanStep> {
        self.tasks.iter().map(|(_, step)| step.clone()).collect()
    }

    fn stream(&mut self, event: &Json, out: &mut Handled) {
        match field(event, "type") {
            "content_block_start" => {
                let block = event.get("content_block").unwrap_or(&Json::Null);
                self.in_text = field(block, "type") == "text";
                self.in_thinking = field(block, "type") == "thinking";
                if self.in_thinking {
                    out.events.push(Event::Thinking(String::new()));
                }
            }
            "content_block_delta" => {
                let delta = event.get("delta").unwrap_or(&Json::Null);
                match field(delta, "type") {
                    "text_delta" => out
                        .events
                        .push(Event::Text(field(delta, "text").to_owned())),
                    "thinking_delta" if !field(delta, "thinking").is_empty() => out
                        .events
                        .push(Event::Thinking(field(delta, "thinking").to_owned())),
                    _ => {}
                }
            }
            "content_block_stop" if std::mem::take(&mut self.in_text) => {
                out.events.push(Event::MessageDone);
            }
            "content_block_stop" if std::mem::take(&mut self.in_thinking) => {
                out.events.push(Event::ThinkingDone);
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
        if name == "AskUserQuestion" {
            self.ask_user(id, input, out);
            return;
        }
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
        // Claude 建议的允许规则：有的才能「总是允许」。
        let suggestions = request
            .get("permission_suggestions")
            .filter(|s| s.as_array().is_some_and(|a| !a.is_empty()))
            .cloned()
            .unwrap_or(Json::Null);
        let remember = if suggestions == Json::Null {
            Remember::No
        } else {
            Remember::Always
        };
        if let Some(key) = id.as_str() {
            self.asked.insert(key.to_owned(), (input, suggestions));
        }
        let mut decisions = vec![Decision::Allow];
        if remember == Remember::Always {
            decisions.push(Decision::AllowAndRemember);
        }
        decisions.push(Decision::Deny);
        out.events.push(Event::Approval(Approval {
            id,
            what,
            remember,
            decisions,
        }));
    }
}

impl Session {
    /// `AskUserQuestion`：把问题交给界面；答复时把答案加进参数交回（`answers`：问题 → 答案，
    /// 选了几个时用 `, ` 连起来）。
    fn ask_user(&mut self, id: Json, input: Json, out: &mut Handled) {
        let questions = input
            .get("questions")
            .and_then(Json::as_array)
            .unwrap_or(&[]);
        let items: Vec<QuestionItem> = (questions.iter())
            .map(|q| QuestionItem {
                header: field(q, "header").to_owned(),
                question: field(q, "question").to_owned(),
                options: (q
                    .get("options")
                    .and_then(Json::as_array)
                    .unwrap_or(&[])
                    .iter())
                .map(|o| QuestionOption {
                    label: field(o, "label").to_owned(),
                    description: field(o, "description").to_owned(),
                })
                .collect(),
                multi: q.get("multiSelect").and_then(Json::as_bool) == Some(true),
                other: true,
                key: field(q, "question").to_owned(),
            })
            .collect();
        if let Some(key) = id.as_str() {
            let keys = items.iter().map(|q| q.key.clone()).collect();
            self.questions.insert(key.to_owned(), keys);
            self.asked.insert(key.to_owned(), (input, Json::Null));
        }
        out.events.push(Event::Question(Question { id, items }));
    }
}

/// 子代理的工具。
fn is_agent(name: &str) -> bool {
    matches!(name, "Agent" | "Task")
}

/// Claude Code 记会话的目录：`<配置目录>/projects/<工作目录，字母、数字以外换成 ->`。
fn project_dir(cwd: &Path) -> Option<PathBuf> {
    let config = crate::lock::lock_dir()?.parent()?.to_path_buf();
    let name: String = (cwd.to_string_lossy().chars())
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    Some(config.join("projects").join(name))
}

/// 历史会话最多列这么多个。
const SESSION_LIMIT: usize = 50;
/// 找标题时每个会话文件最多读这么多行。
const TITLE_SCAN: usize = 2000;

/// 目录 `cwd` 下的历史会话，新的在前。没有提问过的（只有元数据的）不算。
pub(crate) fn sessions(cwd: &Path) -> Vec<SessionInfo> {
    let Some(entries) = project_dir(cwd).and_then(|d| std::fs::read_dir(d).ok()) else {
        return Vec::new();
    };
    let mut files: Vec<(u64, PathBuf)> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .map(|p| {
            let updated = (std::fs::metadata(&p).and_then(|m| m.modified()).ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            (updated, p)
        })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    let mut out = Vec::new();
    for (updated, path) in files {
        if out.len() >= SESSION_LIMIT {
            break;
        }
        let Some(id) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        let Ok(file) = std::fs::File::open(&path) else {
            continue;
        };
        let title = (BufReader::new(file).lines().map_while(Result::ok))
            .take(TITLE_SCAN)
            .find_map(|line| Json::parse(&line).and_then(|m| user_text(&m)));
        if let Some(title) = title {
            let title = title
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(80)
                .collect();
            out.push(SessionInfo { id, title, updated });
        }
    }
    out
}

/// 会话 `id` 里已有的消息：提问、回答的文字和用过的工具。
pub(crate) fn history(cwd: &Path, id: &str) -> Vec<Past> {
    let path = project_dir(cwd).map(|d| d.join(format!("{id}.jsonl")));
    let Some(file) = path.and_then(|p| std::fs::File::open(p).ok()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Some(message) = Json::parse(&line) else {
            continue;
        };
        if message.get("isSidechain").and_then(Json::as_bool) == Some(true) {
            continue;
        }
        match field(&message, "type") {
            "user" => {
                if let Some(text) = user_text(&message) {
                    out.push(Past::User(text));
                }
            }
            "assistant" => {
                for block in blocks(&message) {
                    match field(block, "type") {
                        "text" if !field(block, "text").trim().is_empty() => {
                            out.push(Past::Assistant(field(block, "text").to_owned()));
                        }
                        "tool_use" => {
                            let name = field(block, "name");
                            let input = block.get("input").unwrap_or(&Json::Null);
                            let text = match name {
                                "Bash" | "PowerShell" => format!("$ {}", field(input, "command")),
                                _ => format!("{name} {}", detail(name, input)),
                            };
                            out.push(Past::Step(text.trim_end().to_owned()));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// 会话文件里一条用户自己的提问的文字；工具结果、元数据和命令输出（以 `<` 开头的）不算。
fn user_text(message: &Json) -> Option<String> {
    if field(message, "type") != "user"
        || message.get("isMeta").and_then(Json::as_bool) == Some(true)
    {
        return None;
    }
    let content = message.get("message").and_then(|m| m.get("content"))?;
    let text = match content {
        Json::String(text) => text.clone(),
        Json::Array(parts) => parts
            .iter()
            .filter(|p| field(p, "type") == "text")
            .map(|p| field(p, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty() && !text.starts_with('<')).then(|| text.to_owned())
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
    if let Some(content) = result.get("content").and_then(Json::as_str) {
        change.written = Some(content.to_owned());
    }
    if let Some(path) = result.get("filePath").and_then(Json::as_str) {
        change.path = path.to_owned();
    }
    match result.get("originalFile") {
        Some(Json::String(text)) => {
            change.original = Some(text.clone());
            change.kind = "update".to_owned();
        }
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
        change.diff = diff.trim_end_matches('\n').to_owned();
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
        written: input
            .get("content")
            .and_then(Json::as_str)
            .filter(|_| name == "Write")
            .map(str::to_owned),
        path: path.to_owned(),
        kind: if name == "Write" { "add" } else { "update" }.to_owned(),
        diff: diff.trim_end().to_owned(),
    }
}

#[cfg(test)]
#[path = "claude/tests.rs"]
mod tests;
