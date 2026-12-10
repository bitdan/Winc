//! Codex 的 App Server 客户端：启动 `codex app-server`，在它的标准输入输出上按行收发
//! JSON-RPC（不带 `"jsonrpc"` 字段），把对话的进展整理成 [`Event`] 交给界面。
//!
//! 这是 `OpenAI` 推荐的富客户端接法（VS Code 扩展、桌面应用都建在它上面），协议见
//! <https://developers.openai.com/codex/app-server>；类型可以用
//! `codex app-server generate-ts` 生成，本模块只用到其中一小部分：
//!
//! - 本端请求：`initialize`（随后通知 `initialized`）、`thread/start`、`turn/start`、
//!   `turn/interrupt`；
//! - 服务端通知：`item/started`、`item/completed`、`item/agentMessage/delta`、
//!   `turn/started`、`turn/completed`、`error`；
//! - 服务端请求（要本端答复）：`item/commandExecution/requestApproval`、
//!   `item/fileChange/requestApproval`。其余服务端请求一律答复「不支持」，免得对方一直等。
//!
//! 设置：启动时请求 `model/list` 列出模型（各自支持的思考强度）；选了模型、思考强度、权限模式时
//! 每次 `turn/start` 都带上（`model`、`effort`、`approvalPolicy`、`sandboxPolicy`），没选的项用
//! Codex 自己的配置（`~/.codex/config.toml`）。
//!
//! 进程的启动和读写在 [`crate::chat`]，这里只管消息的含义。

use std::collections::HashMap;
use std::path::Path;

use winc_config::Json;

use crate::chat::{
    Approval, ApprovalKind, Event, FileChange, Handled, Input, ModelInfo, Protocol, Settings,
};

/// 本端发出、还在等答复的请求。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Initialize,
    ThreadStart,
    TurnStart,
    Models,
    Other,
}

/// Codex 的协议状态。
#[derive(Debug, Default)]
pub(crate) struct Session {
    next_id: u64,
    pending: HashMap<u64, Pending>,
    thread: Option<String>,
    turn: Option<String>,
    /// 会话建立前的提问，建立后依次发出。
    queued: Vec<Vec<Input>>,
    /// 选了的设置，每轮带上。
    settings: Settings,
    /// 开始了、还没结束的改文件的项：审批请求只带项的编号。
    changes: HashMap<String, Vec<FileChange>>,
}

impl Session {
    /// 新编号的请求 `method`。
    fn request(&mut self, method: &str, params: Json, kind: Pending) -> String {
        self.next_id += 1;
        self.pending.insert(self.next_id, kind);
        Json::object([
            ("id", Json::Number(self.next_id as f64)),
            ("method", Json::String(method.into())),
            ("params", params),
        ])
        .compact()
    }

    /// 启动时发出的消息：握手，接着建立会话。
    pub(crate) fn opening(&mut self, cwd: &Path) -> Vec<String> {
        let info = Json::object([
            ("name", Json::String("winc".into())),
            ("title", Json::String("Winc".into())),
            ("version", Json::String(env!("CARGO_PKG_VERSION").into())),
        ]);
        let init = Json::object([("clientInfo", info), ("capabilities", Json::Null)]);
        let cwd = Json::object([("cwd", Json::String(cwd.display().to_string()))]);
        vec![
            self.request("initialize", init, Pending::Initialize),
            Json::object([("method", Json::String("initialized".into()))]).compact(),
            self.request("thread/start", cwd, Pending::ThreadStart),
            self.request(
                "model/list",
                Json::object(Vec::<(&str, Json)>::new()),
                Pending::Models,
            ),
        ]
    }

    /// 提问：会话已建立时发出，否则排队。
    pub(crate) fn ask(&mut self, input: Vec<Input>) -> Vec<String> {
        let Some(thread) = self.thread.clone() else {
            self.queued.push(input);
            return Vec::new();
        };
        let items = input.iter().map(user_input).collect();
        let mut params = vec![
            ("threadId", Json::String(thread)),
            ("input", Json::Array(items)),
        ];
        let settings = &self.settings;
        if let Some(model) = &settings.model {
            params.push(("model", Json::String(model.clone())));
        }
        if let Some(effort) = &settings.effort {
            params.push(("effort", Json::String(effort.clone())));
        }
        if let Some((approval, sandbox)) = settings.mode.as_deref().and_then(policy) {
            params.push(("approvalPolicy", Json::String(approval.into())));
            params.push(("sandboxPolicy", sandbox));
        }
        vec![self.request("turn/start", Json::object(params), Pending::TurnStart)]
    }

    /// 打断正在进行的一轮；没有时什么也不发。
    pub(crate) fn interrupt(&mut self) -> Vec<String> {
        let (Some(thread), Some(turn)) = (self.thread.clone(), self.turn.clone()) else {
            return Vec::new();
        };
        let params = Json::object([
            ("threadId", Json::String(thread)),
            ("turnId", Json::String(turn)),
        ]);
        vec![self.request("turn/interrupt", params, Pending::Other)]
    }

    /// 是否正在回答。
    pub(crate) fn busy(&self) -> bool {
        self.turn.is_some()
    }

    /// 处理服务端的一行。
    pub(crate) fn handle(&mut self, line: &str) -> Handled {
        let mut out = Handled::default();
        let Some(message) = Json::parse(line) else {
            return out;
        };
        let method = message.get("method").and_then(Json::as_str);
        let id = message.get("id");
        let params = message.get("params").unwrap_or(&Json::Null);
        match (method, id) {
            (Some(method), Some(id)) => self.server_request(method, id, params, &mut out),
            (Some(method), None) => self.notification(method, params, &mut out),
            (None, Some(id)) => self.response(id, &message, &mut out),
            (None, None) => {}
        }
        out
    }

    fn response(&mut self, id: &Json, message: &Json, out: &mut Handled) {
        let Some(kind) = (id.as_number()).and_then(|n| self.pending.remove(&(n as u64))) else {
            return;
        };
        if let Some(error) = message.get("error") {
            let text = error.get("message").and_then(Json::as_str).unwrap_or("?");
            out.events.push(Event::Error(text.to_owned()));
            return;
        }
        let result = message.get("result").unwrap_or(&Json::Null);
        match kind {
            Pending::Models => {
                let models = result.get("data").and_then(Json::as_array).unwrap_or(&[]);
                let models: Vec<ModelInfo> = models
                    .iter()
                    .filter(|m| m.get("hidden").and_then(Json::as_bool) != Some(true))
                    .map(model_info)
                    .collect();
                out.events.push(Event::Models(models));
            }
            Pending::ThreadStart => {
                let thread = result.get("thread").and_then(|t| t.get("id"));
                self.thread = thread.and_then(Json::as_str).map(str::to_owned);
                let model = result.get("model").and_then(Json::as_str).unwrap_or("");
                out.events.push(Event::Ready {
                    model: model.to_owned(),
                });
                if let Some(effort) = result.get("reasoningEffort").and_then(Json::as_str) {
                    out.events.push(Event::Effort(effort.to_owned()));
                }
                for input in std::mem::take(&mut self.queued) {
                    out.send.extend(self.ask(input));
                }
            }
            Pending::TurnStart => {
                let turn = result.get("turn").and_then(|t| t.get("id"));
                if let Some(turn) = turn.and_then(Json::as_str) {
                    self.turn = Some(turn.to_owned());
                }
            }
            Pending::Initialize | Pending::Other => {}
        }
    }

    fn notification(&mut self, method: &str, params: &Json, out: &mut Handled) {
        let text = |key: &str| params.get(key).and_then(Json::as_str);
        match method {
            "item/agentMessage/delta" => {
                if let Some(delta) = text("delta") {
                    out.events.push(Event::Text(delta.to_owned()));
                }
            }
            "turn/started" => {
                let turn = params.get("turn").and_then(|t| t.get("id"));
                self.turn = turn.and_then(Json::as_str).map(str::to_owned);
                out.events.push(Event::TurnStarted);
            }
            "turn/completed" => {
                self.turn = None;
                let turn = params.get("turn").unwrap_or(&Json::Null);
                let status = turn.get("status").and_then(Json::as_str).unwrap_or("");
                let error = turn.get("error").and_then(|e| e.get("message"));
                out.events.push(Event::TurnDone {
                    status: status.to_owned(),
                    error: error.and_then(Json::as_str).map(str::to_owned),
                });
            }
            "item/started" => self.item(params, false, out),
            "item/completed" => self.item(params, true, out),
            "error" => {
                let retry = params.get("willRetry").and_then(Json::as_bool) == Some(true);
                let Some(error) = params.get("error") else {
                    return;
                };
                let text = |key: &str| error.get(key).and_then(Json::as_str).unwrap_or("");
                let mut message = text("message").to_owned();
                // 细节（例如代理返回 502）才说得清出了什么事；太长的截短。
                let details: String = text("additionalDetails").chars().take(200).collect();
                if !details.is_empty() {
                    message = format!("{message}：{details}");
                }
                out.events.push(if retry {
                    Event::Retrying(message)
                } else {
                    Event::Error(message)
                });
            }
            _ => {}
        }
    }

    fn item(&mut self, params: &Json, done: bool, out: &mut Handled) {
        let Some(item) = params.get("item") else {
            return;
        };
        let field = |key: &str| item.get(key).and_then(Json::as_str).unwrap_or("");
        let id = field("id").to_owned();
        match (field("type"), done) {
            ("agentMessage", true) => out.events.push(Event::MessageDone),
            ("commandExecution", false) => out.events.push(Event::Command(field("command").into())),
            ("commandExecution", true) => out.events.push(Event::CommandDone {
                command: field("command").to_owned(),
                exit: item
                    .get("exitCode")
                    .and_then(Json::as_number)
                    .map(|n| n as i64),
                status: field("status").to_owned(),
                output: crate::chat::clip_output(field("aggregatedOutput")),
            }),
            ("fileChange", false) => {
                self.changes.insert(id, file_changes(item));
            }
            ("fileChange", true) => {
                self.changes.remove(&id);
                if field("status") == "completed" {
                    out.events.push(Event::Files(file_changes(item)));
                }
            }
            _ => {}
        }
    }

    fn server_request(&mut self, method: &str, id: &Json, params: &Json, out: &mut Handled) {
        let reason = params
            .get("reason")
            .and_then(Json::as_str)
            .map(str::to_owned);
        let what = match method {
            "item/commandExecution/requestApproval" => ApprovalKind::Command {
                command: (params.get("command").and_then(Json::as_str))
                    .unwrap_or_default()
                    .to_owned(),
                reason,
            },
            "item/fileChange/requestApproval" => {
                let item = params.get("itemId").and_then(Json::as_str).unwrap_or("");
                ApprovalKind::Files {
                    reason,
                    changes: self.changes.get(item).cloned().unwrap_or_default(),
                }
            }
            _ => {
                let error = Json::object([
                    ("code", Json::Number(-32601.0)),
                    ("message", Json::String(format!("Winc 不支持 {method}"))),
                ]);
                let reply = Json::object([("id", id.clone()), ("error", error)]);
                out.send.push(reply.compact());
                return;
            }
        };
        out.events.push(Event::Approval(Approval {
            id: id.clone(),
            what,
        }));
    }
}

/// 审批的答复。
pub(crate) fn decision(id: &Json, accept: bool) -> String {
    let decision = if accept { "accept" } else { "decline" };
    let result = Json::object([("decision", Json::String(decision.into()))]);
    Json::object([("id", id.clone()), ("result", result)]).compact()
}

fn user_input(input: &Input) -> Json {
    match input {
        Input::Text(text) => Json::object([
            ("type", Json::String("text".into())),
            ("text", Json::String(text.clone())),
            ("text_elements", Json::Array(Vec::new())),
        ]),
        Input::Image(path) => Json::object([
            ("type", Json::String("localImage".into())),
            ("path", Json::String(path.display().to_string())),
        ]),
    }
}

fn file_changes(item: &Json) -> Vec<FileChange> {
    let changes = item.get("changes").and_then(Json::as_array).unwrap_or(&[]);
    changes
        .iter()
        .map(|change| {
            let field = |key: &str| change.get(key).and_then(Json::as_str).unwrap_or("");
            let kind = change.get("kind").and_then(|k| k.get("type"));
            let kind = kind.and_then(Json::as_str).unwrap_or("update").to_owned();
            FileChange {
                path: field("path").to_owned(),
                original: (kind == "add").then(String::new),
                kind,
                diff: field("diff").to_owned(),
            }
        })
        .collect()
}

/// 权限模式对应的审批策略和沙箱，见 [`crate::chat::Backend::modes`]。
fn policy(mode: &str) -> Option<(&'static str, Json)> {
    let sandbox = |kind: &str, extra: Vec<(&'static str, Json)>| {
        let mut fields = vec![("type", Json::String(kind.into()))];
        fields.extend(extra);
        Json::object(fields)
    };
    match mode {
        "read-only" => Some((
            "on-request",
            sandbox("readOnly", vec![("networkAccess", Json::Bool(false))]),
        )),
        "auto" => Some((
            "on-request",
            sandbox(
                "workspaceWrite",
                vec![
                    ("writableRoots", Json::Array(Vec::new())),
                    ("networkAccess", Json::Bool(false)),
                    ("excludeTmpdirEnvVar", Json::Bool(false)),
                    ("excludeSlashTmp", Json::Bool(false)),
                ],
            ),
        )),
        "full-access" => Some(("never", sandbox("dangerFullAccess", Vec::new()))),
        _ => None,
    }
}

/// `model/list` 的一项。
fn model_info(m: &Json) -> ModelInfo {
    let text = |key: &str| m.get(key).and_then(Json::as_str).unwrap_or("").to_owned();
    let efforts = (m.get("supportedReasoningEfforts").and_then(Json::as_array))
        .unwrap_or(&[])
        .iter()
        .filter_map(|e| {
            e.get("reasoningEffort")
                .and_then(Json::as_str)
                .map(str::to_owned)
        })
        .collect();
    ModelInfo {
        id: text("model"),
        name: Some(text("displayName"))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| text("model")),
        description: text("description"),
        efforts,
        default_effort: Some(text("defaultReasoningEffort")).filter(|e| !e.is_empty()),
        is_default: m.get("isDefault").and_then(Json::as_bool) == Some(true),
    }
}

impl Protocol for Session {
    fn opening(&mut self, cwd: &Path) -> Vec<String> {
        Session::opening(self, cwd)
    }

    fn ask(&mut self, input: Vec<Input>) -> Vec<String> {
        Session::ask(self, input)
    }

    fn interrupt(&mut self) -> Vec<String> {
        Session::interrupt(self)
    }

    fn approve(&mut self, id: &Json, accept: bool) -> Vec<String> {
        vec![decision(id, accept)]
    }

    fn configure(&mut self, settings: &Settings) -> Vec<String> {
        self.settings = settings.clone();
        Vec::new()
    }

    fn busy(&self) -> bool {
        Session::busy(self)
    }

    fn handle(&mut self, line: &str) -> Handled {
        Session::handle(self, line)
    }
}

#[cfg(test)]
#[path = "codex/tests.rs"]
mod tests;
