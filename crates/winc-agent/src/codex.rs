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
//!   `item/fileChange/requestApproval`、`item/permissions/requestApproval` 和
//!   `item/tool/requestUserInput`。服务端用 `serverRequest/resolved` 收回请求。
//!   其余服务端请求一律答复「不支持」，免得对方一直等。
//!
//! 思考：`reasoning` 项开始、结束，`item/reasoning/summaryTextDelta`（每轮都请求 `summary: auto`）
//! 和 `item/reasoning/textDelta` 是思考的内容。经有的服务商转发时不给内容，只有开始和结束。
//!
//! 计划：`turn/plan/updated` 通知每次给出完整的计划。历史会话：`thread/list`（按工作目录筛）列出，
//! 续上时用 `thread/resume` 代替 `thread/start`，答复里的 `thread.turns` 是已有的消息。
//!
//! 设置：启动时请求 `model/list` 列出模型（各自支持的思考强度）；选了模型、思考强度、权限模式时
//! 每次 `turn/start` 都带上（`model`、`effort`、`approvalPolicy`、`sandboxPolicy`），没选的项用
//! Codex 自己的配置（`~/.codex/config.toml`）。「规划」模式还带上实验性的
//! `collaborationMode: plan`（需要 `initialize` 时声明 `experimentalApi`），Codex 在这个模式下
//! 才能用 `request_user_input` 向用户提问。
//!
//! 进程的启动和读写在 [`crate::chat`]，这里只管消息的含义。

use std::collections::HashMap;
use std::path::Path;

use winc_config::Json;

mod activity;
mod approvals;
mod elicitation;
mod hints;

#[cfg(test)]
use crate::chat::ApprovalKind;
use crate::chat::{
    Decision, Event, FileChange, Handled, Input, ModelInfo, Past, PlanStep, Protocol, Question,
    QuestionItem, QuestionOption, SessionInfo, Settings, StepStatus,
};

/// 本端发出、还在等答复的请求。
#[derive(Debug)]
enum Pending {
    Initialize,
    ThreadStart,
    TurnStart(Vec<Input>),
    Review,
    Compact,
    Steer(Vec<Input>),
    Models,
    Sessions,
    Other,
}

/// 配置可能使用具名权限集，旧式 sandbox 不能完整表达自定义的目录规则。
#[derive(Debug, Clone)]
struct ConfigPolicy {
    approval: Json,
    access: (&'static str, Json),
}

impl ConfigPolicy {
    fn from_thread(result: &Json) -> Option<Self> {
        let approval = result
            .get("approvalPolicy")
            .filter(|a| **a != Json::Null)?
            .clone();
        let profile = result
            .get("activePermissionProfile")
            .and_then(|p| p.get("id"))
            .and_then(Json::as_str)
            .filter(|id| !id.is_empty());
        let access = if let Some(id) = profile {
            ("permissions", Json::String(id.into()))
        } else {
            let sandbox = result.get("sandbox").filter(|s| s.get("type").is_some())?;
            ("sandboxPolicy", sandbox.clone())
        };
        Some(Self { approval, access })
    }
}

/// Codex 的协议状态。
#[derive(Debug, Default)]
pub(crate) struct Session {
    compacted_turn: Option<String>,
    hints: std::collections::HashSet<(&'static str, String)>,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    thread: Option<String>,
    turn: Option<String>,
    /// 请求已经发出，但还没有轮次编号。停止操作等编号到达后补发。
    interrupt_on_start: bool,
    /// 启动时的实际审批策略、沙箱。turn/start 设置会延续到后续轮次。
    baseline: Option<ConfigPolicy>,
    overridden: bool,
    /// 会话建立前的提问，建立后依次发出。
    queued: Vec<Vec<Input>>,
    /// 选了的设置，每轮带上。
    settings: Settings,
    /// 开始了、还没结束的改文件的项：审批请求只带项的编号。
    changes: HashMap<String, Vec<FileChange>>,
    /// 等待答复的问题：请求编号（紧凑的 JSON）→ 各问题的编号。
    questions: HashMap<String, Vec<String>>,
    elicitations: HashMap<String, Question>,
    /// 等待审批的请求及允许的答复，按原始 JSON 编号区分数字和字符串。
    approvals: HashMap<String, approvals::PendingApproval>,
    /// 最近一次回答里带的问题的标题（答复时写进用户的话）。
    asked_async: Vec<String>,
    /// 会话用的模型（`thread/start` 的回复）：协作模式要带上模型名。
    model: Option<String>,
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
    pub(crate) fn opening(&mut self, cwd: &Path, resume: Option<&str>) -> Vec<String> {
        let info = Json::object([
            ("name", Json::String("winc".into())),
            ("title", Json::String("Winc".into())),
            ("version", Json::String(env!("CARGO_PKG_VERSION").into())),
        ]);
        let init = Json::object([
            ("clientInfo", info),
            (
                "capabilities",
                Json::object([("experimentalApi", Json::Bool(true))]),
            ),
        ]);
        let initialize = self.request("initialize", init, Pending::Initialize);
        let cwd = ("cwd", Json::String(cwd.display().to_string()));
        let thread = match resume {
            Some(id) => {
                let params = Json::object([("threadId", Json::String(id.to_owned())), cwd]);
                self.request("thread/resume", params, Pending::ThreadStart)
            }
            None => self.request("thread/start", Json::object([cwd]), Pending::ThreadStart),
        };
        vec![
            initialize,
            Json::object([("method", Json::String("initialized".into()))]).compact(),
            thread,
            self.request(
                "model/list",
                Json::object(Vec::<(&str, Json)>::new()),
                Pending::Models,
            ),
        ]
    }

    /// 列出目录 `cwd` 下的历史会话。
    pub(crate) fn sessions(&mut self, cwd: &Path) -> Vec<String> {
        let params = Json::object([
            ("cwd", Json::String(cwd.display().to_string())),
            ("limit", Json::Number(SESSION_LIMIT as f64)),
        ]);
        vec![self.request("thread/list", params, Pending::Sessions)]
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
            ("summary", Json::String("auto".into())),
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
            self.overridden = true;
        } else if self.overridden {
            // 旧服务端没给初始值时，至少撤掉先前可能授予的全访问权限。
            let baseline = self.baseline.clone().unwrap_or_else(|| {
                let (approval, sandbox) = policy("read-only").expect("read-only policy");
                ConfigPolicy {
                    approval: Json::String(approval.into()),
                    access: ("sandboxPolicy", sandbox),
                }
            });
            params.push(("approvalPolicy", baseline.approval));
            params.push(baseline.access);
        }
        // 协作模式：「规划」用 Codex 的 Plan 模式（能向用户提问），其余用默认模式，
        // 这样从规划切回来也会生效。它优先于 `model`、`effort`，所以同样带上。
        if let Some(model) = settings.model.clone().or_else(|| self.model.clone()) {
            let plan = settings.mode.as_deref() == Some("plan");
            let effort = settings.effort.clone().map_or(Json::Null, Json::String);
            let mode = Json::object([
                (
                    "mode",
                    Json::String(if plan { "plan" } else { "default" }.into()),
                ),
                (
                    "settings",
                    Json::object([
                        ("model", Json::String(model)),
                        ("reasoning_effort", effort),
                        ("developer_instructions", Json::Null),
                    ]),
                ),
            ]);
            params.push(("collaborationMode", mode));
        }
        vec![self.request(
            "turn/start",
            Json::object(params),
            Pending::TurnStart(input),
        )]
    }

    /// 打断正在进行的一轮；没有时什么也不发。
    pub(crate) fn interrupt(&mut self) -> Vec<String> {
        let mut send = self.clear_turn_requests();
        let (Some(thread), Some(turn)) = (self.thread.clone(), self.turn.clone()) else {
            self.interrupt_on_start = self.starting();
            self.queued.clear();
            return send;
        };
        let params = Json::object([
            ("threadId", Json::String(thread)),
            ("turnId", Json::String(turn)),
        ]);
        send.push(self.request("turn/interrupt", params, Pending::Other));
        send
    }

    /// 是否正在回答。
    pub(crate) fn busy(&self) -> bool {
        self.pending.values().any(|p| matches!(p, Pending::Compact))
            || self.turn.is_some()
            || self.starting()
            || !self.queued.is_empty()
    }

    fn starting(&self) -> bool {
        self.pending
            .values()
            .any(|p| matches!(p, Pending::TurnStart(_) | Pending::Review))
    }

    fn started(&mut self, turn: &str, out: &mut Handled) {
        self.turn = Some(turn.to_owned());
        if std::mem::take(&mut self.interrupt_on_start) {
            out.send.extend(self.interrupt());
        }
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
            let event = match kind {
                Pending::Initialize | Pending::ThreadStart => Event::OpenFailed(text.to_owned()),
                Pending::Review => {
                    self.interrupt_on_start = false;
                    Event::Error(text.to_owned())
                }
                Pending::TurnStart(input) | Pending::Steer(input) => {
                    self.interrupt_on_start = false;
                    Event::InputRejected {
                        input,
                        error: text.to_owned(),
                    }
                }
                _ => Event::Error(text.to_owned()),
            };
            out.events.push(event);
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
                self.thread = thread
                    .and_then(Json::as_str)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned);
                if self.thread.is_none() {
                    out.events
                        .push(Event::OpenFailed("Missing thread.id".into()));
                    return;
                }
                self.baseline = ConfigPolicy::from_thread(result);
                let model = result.get("model").and_then(Json::as_str).unwrap_or("");
                self.model = Some(model.to_owned()).filter(|m| !m.is_empty());
                out.events.push(Event::Ready {
                    model: model.to_owned(),
                });
                if let Some(thread) = &self.thread {
                    out.events.push(Event::Session(thread.clone()));
                }
                if let Some(effort) = result.get("reasoningEffort").and_then(Json::as_str) {
                    out.events.push(Event::Effort(effort.to_owned()));
                }
                // 续上的会话：已有的消息。
                let turns = (result.get("thread").and_then(|t| t.get("turns")))
                    .and_then(Json::as_array)
                    .unwrap_or(&[]);
                let past = history(turns);
                if !past.is_empty() {
                    out.events.push(Event::History(past));
                }
                for input in std::mem::take(&mut self.queued) {
                    out.send.extend(self.ask(input));
                }
            }
            Pending::Review => {
                if let Some(id) = result
                    .get("turn")
                    .and_then(|t| t.get("id"))
                    .and_then(Json::as_str)
                {
                    self.started(id, out);
                } else if self.turn.is_none() {
                    self.interrupt_on_start = false;
                    out.events.push(Event::Error("Missing turn.id".into()));
                }
            }
            Pending::TurnStart(input) => {
                let turn = result.get("turn").and_then(|t| t.get("id"));
                if let Some(turn) = turn.and_then(Json::as_str) {
                    self.started(turn, out);
                } else if self.turn.is_none() {
                    self.interrupt_on_start = false;
                    out.events.push(Event::InputRejected {
                        input,
                        error: "Missing turn.id".into(),
                    });
                }
            }
            Pending::Sessions => {
                let threads = result.get("data").and_then(Json::as_array).unwrap_or(&[]);
                let list = (threads.iter())
                    .filter(|t| t.get("parentThreadId").is_none_or(|p| *p == Json::Null))
                    .map(|t| {
                        let text = |key: &str| t.get(key).and_then(Json::as_str).unwrap_or("");
                        let title = match text("name") {
                            "" => text("preview"),
                            name => name,
                        };
                        SessionInfo {
                            id: text("id").to_owned(),
                            title: title
                                .lines()
                                .next()
                                .unwrap_or("")
                                .chars()
                                .take(80)
                                .collect(),
                            updated: t.get("updatedAt").and_then(Json::as_number).unwrap_or(0.0)
                                as u64,
                        }
                    })
                    .collect();
                out.events.push(Event::Sessions(list));
            }
            Pending::Initialize | Pending::Steer(_) | Pending::Compact | Pending::Other => {}
        }
    }

    fn notification(&mut self, method: &str, params: &Json, out: &mut Handled) {
        // 请求编号在连接内唯一，子代理发起的审批也会在这里收回。
        if method == "serverRequest/resolved" {
            self.resolve_request(params, out);
            return;
        }
        let text = |key: &str| params.get(key).and_then(Json::as_str);
        if let (Some(active), Some(id)) = (self.thread.as_deref(), text("threadId"))
            && id != active
        {
            return;
        }
        match method {
            "warning"
            | "configWarning"
            | "deprecationNotice"
            | "model/rerouted"
            | "mcpServer/startupStatus/updated" => self.hint(method, params, out),
            "thread/compacted" => self.compacted(params, out),
            "item/plan/delta" => {
                if let (Some(id), Some(delta)) = (text("itemId"), text("delta")) {
                    out.events.push(Event::Proposal {
                        id: id.into(),
                        text: delta.into(),
                        done: false,
                    });
                }
            }
            "item/commandExecution/outputDelta" => activity::command_delta(params, out),
            "item/agentMessage/delta" => {
                if let Some(delta) = text("delta") {
                    out.events.push(Event::Text(delta.to_owned()));
                }
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                if let Some(delta) = text("delta").filter(|d| !d.is_empty()) {
                    out.events.push(Event::Thinking(delta.to_owned()));
                }
            }
            // 摘要的第二段起另起一段。
            "item/reasoning/summaryPartAdded"
                if params.get("summaryIndex").and_then(Json::as_number) > Some(0.0) =>
            {
                out.events.push(Event::Thinking("\n\n".to_owned()));
            }
            "turn/started" => {
                let turn = params.get("turn").and_then(|t| t.get("id"));
                if let Some(id) = turn.and_then(Json::as_str) {
                    self.started(id, out);
                }
                out.events.push(Event::TurnStarted);
            }
            "turn/completed" => {
                if let (Some(active), Some(id)) = (
                    self.turn.as_deref(),
                    params
                        .get("turn")
                        .and_then(|t| t.get("id"))
                        .and_then(Json::as_str),
                ) && active != id
                {
                    return;
                }
                // 有的版本先通知后答复，迟到的 turn/start 答复不能复活已结束的轮次。
                self.pending
                    .retain(|_, p| !matches!(p, Pending::TurnStart(_) | Pending::Review));
                self.interrupt_on_start = false;
                self.changes.clear();
                out.send.extend(self.clear_turn_requests());
                self.turn = None;
                let turn = params.get("turn").unwrap_or(&Json::Null);
                let status = turn.get("status").and_then(Json::as_str).unwrap_or("");
                let error = turn.get("error").and_then(|e| e.get("message"));
                out.events.push(Event::TurnDone {
                    status: status.to_owned(),
                    error: error.and_then(Json::as_str).map(str::to_owned),
                });
            }
            "turn/plan/updated" => {
                let steps = params.get("plan").and_then(Json::as_array).unwrap_or(&[]);
                let plan = (steps.iter())
                    .map(|s| PlanStep {
                        text: s
                            .get("step")
                            .and_then(Json::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        status: StepStatus::parse(
                            s.get("status").and_then(Json::as_str).unwrap_or(""),
                        ),
                    })
                    .collect();
                out.events.push(Event::Plan(plan));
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

    // Older servers may also send thread/compacted for the same item.
    fn compacted(&mut self, params: &Json, out: &mut Handled) {
        let turn = params.get("turnId").and_then(Json::as_str);
        if turn.is_some() && turn == self.compacted_turn.as_deref() {
            return;
        }
        self.compacted_turn = turn.map(str::to_owned);
        out.events.push(Event::Compaction(true));
    }

    fn item(&mut self, params: &Json, done: bool, out: &mut Handled) {
        let Some(item) = params.get("item") else {
            return;
        };
        let field = |key: &str| item.get(key).and_then(Json::as_str).unwrap_or("");
        let id = field("id").to_owned();
        match (field("type"), done) {
            ("contextCompaction", false) => {
                self.compacted_turn = None;
                out.events.push(Event::Compaction(false));
            }
            ("contextCompaction", true) => self.compacted(params, out),
            ("enteredReviewMode" | "exitedReviewMode", true) => {
                out.events.push(Event::Review {
                    done: field("type") == "exitedReviewMode",
                    text: field("review").to_owned(),
                });
            }
            ("plan", true) => out.events.push(Event::Proposal {
                id,
                text: field("text").to_owned(),
                done: true,
            }),
            ("agentMessage", true) => {
                out.events.push(Event::MessageDone);
                if let Some(question) = async_question(item) {
                    self.asked_async = question.items.iter().map(|q| q.key.clone()).collect();
                    out.events.push(Event::Question(question));
                }
            }
            ("reasoning", false) => out.events.push(Event::Thinking(String::new())),
            ("reasoning", true) => out.events.push(Event::ThinkingDone),
            (
                "commandExecution" | "mcpToolCall" | "webSearch" | "imageView" | "imageGeneration"
                | "hookPrompt" | "dynamicToolCall" | "sleep",
                _,
            ) => {
                activity::tool(item, id, done, out);
            }
            ("collabAgentToolCall", _) => activity::collab(item, done, out),
            ("subAgentActivity", _) => activity::sub_agent(item, out),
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
}

/// 回答里带的问题（`delivery` 为 `async` 的回答的 `questions`：标题和可选的答案）。这种问题不等
/// 答复，答案是用户接着说的话；编号记为 `null`，答复时见 [`Session::answer`]。
fn async_question(item: &Json) -> Option<Question> {
    let questions = item.get("questions").and_then(Json::as_array)?;
    let items: Vec<QuestionItem> = (questions.iter())
        .map(|q| {
            let title = q
                .get("title")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_owned();
            QuestionItem {
                header: String::new(),
                question: title.clone(),
                options: (q
                    .get("options")
                    .and_then(Json::as_array)
                    .unwrap_or(&[])
                    .iter())
                .filter_map(Json::as_str)
                .map(|label| QuestionOption {
                    label: label.to_owned(),
                    description: String::new(),
                })
                .collect(),
                multi: false,
                other: true,
                key: title,
            }
        })
        .collect();
    (!items.is_empty()).then_some(Question {
        id: Json::Null,
        items,
    })
}

/// 回答里带的问题的答复：只有一个问题时就是答案，几个问题时每行「问题：答案」。
fn async_answer(titles: &[String], answers: &[Vec<String>]) -> String {
    if answers.len() == 1 {
        return answers[0].join("、");
    }
    (titles.iter().zip(answers))
        .map(|(title, answer)| format!("{title}：{}", answer.join("、")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 历史会话最多列这么多个。
const SESSION_LIMIT: usize = 50;

/// 续上的会话里已有的消息：各轮的提问、回答、命令和改的文件。
fn history(turns: &[Json]) -> Vec<Past> {
    let mut out = Vec::new();
    for (index, turn) in turns.iter().enumerate() {
        for item in turn.get("items").and_then(Json::as_array).unwrap_or(&[]) {
            let text = |key: &str| item.get(key).and_then(Json::as_str).unwrap_or("");
            match text("type") {
                "userMessage" => {
                    let parts = item.get("content").and_then(Json::as_array).unwrap_or(&[]);
                    let said: Vec<&str> = (parts.iter())
                        .filter_map(|p| p.get("text").and_then(Json::as_str))
                        .collect();
                    if !said.is_empty() {
                        out.push(Past::User(said.join("\n")));
                    }
                }
                "agentMessage" if !text("text").trim().is_empty() => {
                    out.push(Past::Assistant(text("text").to_owned()));
                }
                "plan" if !text("text").trim().is_empty() => {
                    out.push(Past::Proposal {
                        text: text("text").to_owned(),
                        actionable: index + 1 == turns.len()
                            && turn.get("status").and_then(Json::as_str) == Some("completed"),
                    });
                }
                "commandExecution" => out.push(Past::Step(format!("$ {}", text("command")))),
                "fileChange" => {
                    for change in file_changes(item) {
                        out.push(Past::Step(format!("{} {}", change.kind, change.path)));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// 审批的答复。
pub(crate) fn decision(id: &Json, decision: Decision) -> String {
    let decision = match decision {
        Decision::Allow => "accept",
        Decision::AllowAndRemember => "acceptForSession",
        Decision::Deny => "decline",
        Decision::Cancel => "cancel",
    };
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
            // App Server 的新增和删除给的是全文，只有修改给的是统一格式差异。
            let raw = change.get("diff").and_then(Json::as_str);
            let content = raw.unwrap_or_default();
            let diff = match kind.as_str() {
                "add" | "delete" => {
                    let prefix = if kind == "add" { '+' } else { '-' };
                    let mut display = String::new();
                    for line in content.split_inclusive('\n') {
                        display.push(prefix);
                        display.push_str(line);
                    }
                    display
                }
                _ => content.to_owned(),
            };
            FileChange {
                path: field("path").to_owned(),
                original: match kind.as_str() {
                    "add" => Some(String::new()),
                    "delete" => raw.map(str::to_owned),
                    _ => None,
                },
                written: raw.filter(|_| kind == "add").map(str::to_owned),
                kind,
                diff,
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
        "read-only" | "plan" => Some((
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
    fn opening(&mut self, cwd: &Path, resume: Option<&str>) -> Vec<String> {
        Session::opening(self, cwd, resume)
    }

    fn sessions(&mut self, cwd: &Path) -> Vec<String> {
        Session::sessions(self, cwd)
    }

    fn ask(&mut self, input: Vec<Input>) -> Vec<String> {
        Session::ask(self, input)
    }

    fn compact_context(&mut self) -> Option<String> {
        if self.busy() {
            return None;
        }
        let params = Json::object([("threadId", Json::String(self.thread.clone()?))]);
        Some(self.request("thread/compact/start", params, Pending::Compact))
    }

    fn review(&mut self) -> Option<String> {
        if self.busy() {
            return None;
        }
        let params = Json::object([
            ("threadId", Json::String(self.thread.clone()?)),
            (
                "target",
                Json::object([("type", Json::String("uncommittedChanges".into()))]),
            ),
            ("delivery", Json::String("inline".into())),
        ]);
        Some(self.request("review/start", params, Pending::Review))
    }

    fn steer(&mut self, input: &[Input]) -> Option<String> {
        let params = Json::object([
            ("threadId", Json::String(self.thread.clone()?)),
            ("input", Json::Array(input.iter().map(user_input).collect())),
            ("expectedTurnId", Json::String(self.turn.clone()?)),
        ]);
        Some(self.request("turn/steer", params, Pending::Steer(input.to_vec())))
    }

    fn interrupt(&mut self) -> Vec<String> {
        Session::interrupt(self)
    }

    fn approve(&mut self, id: &Json, decision: Decision) -> Vec<String> {
        self.reply_to_approval(id, decision)
    }

    fn answer(&mut self, id: &Json, answers: Option<Vec<Vec<String>>>) -> Vec<String> {
        // 回答里带的问题：答案作为用户的话发出，这一轮还没结束时插进这一轮（`turn/steer`）。
        if *id == Json::Null {
            let Some(answers) = answers else {
                return Vec::new();
            };
            let text = async_answer(&self.asked_async, &answers);
            let input = vec![Input::Text(text)];
            return match self.steer(&input) {
                Some(line) => vec![line],
                None => self.ask(input),
            };
        }
        if let Some(form) = self.elicitations.remove(&id.compact()) {
            return vec![elicitation::answer(&form, answers)];
        }
        let Some(keys) = self.questions.remove(&id.compact()) else {
            return Vec::new();
        };
        let given = (keys.into_iter().zip(answers.unwrap_or_default()))
            .map(|(key, picked)| {
                let picked = Json::Array(picked.into_iter().map(Json::String).collect());
                (key, Json::object([("answers", picked)]))
            })
            .collect();
        let result = Json::object([("answers", Json::Object(given))]);
        vec![Json::object([("id", id.clone()), ("result", result)]).compact()]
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
