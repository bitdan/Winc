//! 和 Agent 对话：启动 Agent 的进程，在它的标准输入输出上按行收发 JSON，把对话的进展整理成
//! 统一的 [`Event`] 交给界面。界面不必知道是哪个 Agent。
//!
//! 每个 Agent 一种协议（[`Protocol`]），都是官方给编辑器、SDK 用的接口：
//!
//! - Codex：`codex app-server`（JSON-RPC），见 [`crate::codex`]；
//! - Claude Code：`claude -p` 的流式 JSON 输入输出，权限请求走标准输入输出（和官方 Agent SDK 一样），
//!   见 [`crate::claude`]。
//!
//! 和 [`crate::Server`] 一样不用异步运行时：一个线程读标准输出，一个线程收集标准错误；有新事件时
//! 调用启动时给的唤醒函数，界面线程用 [`Chat::try_recv`] 取走。

use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use winc_config::Json;

/// 能对话的 Agent。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Backend {
    /// Claude Code。
    Claude,
    /// Codex。
    Codex,
}

impl Backend {
    /// 全部 Agent，按界面上的顺序。
    pub const ALL: [Backend; 2] = [Backend::Claude, Backend::Codex];

    /// 界面上的名字。
    pub fn name(self) -> &'static str {
        match self {
            Backend::Claude => "Claude",
            Backend::Codex => "Codex",
        }
    }

    /// 命令行程序的名字。
    fn program(self) -> &'static str {
        match self {
            Backend::Claude => "claude",
            Backend::Codex => "codex",
        }
    }

    /// 程序的参数。
    fn args(self) -> &'static [&'static str] {
        match self {
            Backend::Claude => crate::claude::ARGS,
            Backend::Codex => &["app-server"],
        }
    }

    /// 能选的权限模式，从最谨慎到最放开。不选时用 Agent 自己的设置。
    ///
    /// - Claude：`default`（要用工具时审批）、`plan`（只规划不动手）、`acceptEdits`（改文件不用
    ///   审批）、`bypassPermissions`（全部不用审批）；
    /// - Codex：`read-only`（只读沙箱）、`auto`（可以写工作区，越界时审批）、`full-access`（不设
    ///   沙箱，不审批）。
    pub fn modes(self) -> &'static [&'static str] {
        match self {
            Backend::Claude => &["default", "plan", "acceptEdits", "bypassPermissions"],
            Backend::Codex => &["plan", "read-only", "auto", "full-access"],
        }
    }

    fn protocol(self) -> Box<dyn Protocol> {
        match self {
            Backend::Claude => Box::<crate::claude::Session>::default(),
            Backend::Codex => Box::<crate::codex::Session>::default(),
        }
    }
}

/// 会话的设置；`None` 的项用 Agent 自己的设置。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    /// 权限模式，见 [`Backend::modes`]。
    pub mode: Option<String>,
    /// 模型，[`ModelInfo::id`]。
    pub model: Option<String>,
    /// 思考强度，[`ModelInfo::efforts`] 中的一个。
    pub effort: Option<String>,
}

/// Agent 能用的一个模型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// 选它时发给 Agent 的名字。
    pub id: String,
    /// 显示的名字。
    pub name: String,
    /// 一句说明。
    pub description: String,
    /// 支持的思考强度，从低到高；不支持选时为空。
    pub efforts: Vec<String>,
    /// 默认的思考强度。
    pub default_effort: Option<String>,
    /// 是 Agent 默认用的模型。
    pub is_default: bool,
}

/// 一次提问的一段输入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// 文字。
    Text(String),
    /// 本机的图片文件。
    Image(PathBuf),
}

/// 一个文件的改动。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    /// 文件路径。
    pub path: String,
    /// `add`、`delete` 或 `update`。
    pub kind: String,
    /// 统一格式的差异。
    pub diff: String,
    /// 改之前的内容：新建的文件为空；Agent 没说时为 `None`（可以用 [`unpatch`] 从现在的内容
    /// 倒推）。
    pub original: Option<String>,
    /// Agent 提供的写入全文。用它验证新建或整文件写入，不能从显示用的差异猜测。
    pub written: Option<String>,
}

/// 等待本端答复的审批。
#[derive(Debug, Clone, PartialEq)]
pub struct Approval {
    /// 请求的编号，原样答复。
    pub id: Json,
    /// 要审批的内容。
    pub what: ApprovalKind,
    /// 能不能「记住」这次的允许，记多久。
    pub remember: Remember,
    /// 仅列出服务端允许且界面支持的答复，依次显示。
    pub decisions: Vec<Decision>,
}

/// 允许时能记住多久。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Remember {
    /// 不能记住：每次都问。
    #[default]
    No,
    /// 这次会话里都允许（Codex 的 `acceptForSession`）。
    Session,
    /// 以后都允许：按 Agent 给的建议加允许规则（Claude 的 `permission_suggestions`，记在项目的
    /// `.claude/settings.local.json` 等处）。
    Always,
}

/// 对审批的答复。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// 允许这一次。
    Allow,
    /// 允许并记住，见 [`Remember`]。
    AllowAndRemember,
    /// 拒绝。
    Deny,
    /// 取消整轮，区别于仅拒绝这一个操作。
    Cancel,
}

/// 审批卡片必须完整展示的额外权限。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Permission {
    /// 访问网络。
    Network,
    /// 读取路径。
    Read(String),
    /// 写入路径。
    Write(String),
}

/// 审批的内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalKind {
    /// 仅在本轮授予所列权限。
    Permissions {
        /// 请求的全部权限。
        permissions: Vec<Permission>,
        /// 请求原因。
        reason: Option<String>,
    },
    /// 运行命令。
    Command {
        /// 命令行；服务端没给时为空。
        command: String,
        /// 原因（例如要联网）。
        reason: Option<String>,
    },
    /// 修改文件。
    Files {
        /// 原因（例如要写工作区以外）。
        reason: Option<String>,
        /// 要做的改动（取自此前开始的同一项）。
        changes: Vec<FileChange>,
    },
    /// 用别的工具（例如 Claude 的网页抓取、MCP 工具）。
    Tool {
        /// 工具名。
        name: String,
        /// 参数的简短说明。
        detail: String,
    },
}

/// Agent 问用户的一组问题（Claude 的 `AskUserQuestion`、Codex 的 `item/tool/requestUserInput`），
/// 用 [`Chat::answer`] 答复。
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    /// 请求的编号，原样答复。
    pub id: Json,
    /// 各个问题。
    pub items: Vec<QuestionItem>,
}

/// 一个问题。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionItem {
    /// 短标题（例如「颜色」）。
    pub header: String,
    /// 问题。
    pub question: String,
    /// 可选的答案；没有时只能自己写。
    pub options: Vec<QuestionOption>,
    /// 可以选好几个。
    pub multi: bool,
    /// 可以不选，自己写答案。
    pub other: bool,
    /// 答复时用的键：Codex 是问题的编号，Claude 是问题本身。
    pub key: String,
}

/// 问题的一个可选答案。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionOption {
    /// 答案。
    pub label: String,
    /// 说明。
    pub description: String,
}

/// 能按条目编号跟踪进度的工具。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolAction {
    /// 执行的命令行。
    Command(String),
    /// 调用 MCP 服务器提供的工具。
    Mcp {
        /// 服务器名。
        server: String,
        /// 工具名。
        tool: String,
    },
    /// 搜索词或打开的网址。
    WebSearch(String),
    /// Viewed image path.
    ImageView(String),
    /// Generated image, with the saved path when available.
    ImageGeneration(String),
    /// Prompt added by a hook.
    HookPrompt,
    /// Dynamically registered tool name.
    Dynamic(String),
    /// Requested sleep duration in milliseconds.
    Sleep(u64),
}

/// 工具完成时的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    /// 命令退出码，其他工具为 `None`。
    pub exit: Option<i64>,
    /// 结束状态，例如 `completed`、`failed`、`declined`。
    pub status: String,
    /// 最终输出，可能为空或截短。
    pub output: String,
}

/// 对话的进展。
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Declined an MCP input request the visible question card cannot represent.
    ElicitationUnsupported,
    /// Context compaction started (false) or finished (true).
    Compaction(bool),
    /// Review mode boundary and server-provided target or findings.
    Review {
        /// True when the review has finished.
        done: bool,
        /// Target or findings.
        text: String,
    },
    /// A one-line server notice.
    Hint(String),
    /// Actual model selected for this turn.
    ModelRerouted(String),
    /// MCP server name and startup error.
    McpStartupFailed(String),
    /// 会话已建立，可以提问；`model` 是 Agent 选用的模型。
    Ready {
        /// 模型名。
        model: String,
    },
    /// 会话的编号：之后用 [`Chat::start`] 的 `resume` 续上它。
    Session(String),
    /// 能选的模型。
    Models(Vec<ModelInfo>),
    /// Agent 现在的权限模式。
    Mode(String),
    /// Agent 现在的思考强度。
    Effort(String),
    /// 开始回答。
    TurnStarted,
    /// 进程仍在但会话建立失败。调用方应释放这个连接，再重试或新建。
    OpenFailed(String),
    /// 服务端明确拒绝了这条输入，交给界面保存，避免自动重发。
    InputRejected {
        /// 送出的完整输入，含附件。
        input: Vec<Input>,
        /// 拒绝原因。
        error: String,
    },
    /// 规划模式生成的正文。最终稿替换同一条目的流式草稿。
    Proposal {
        /// 条目编号。
        id: String,
        /// 增量或最终稿全文。
        text: String,
        /// 是否为最终稿。
        done: bool,
    },
    /// 回答的一段文字。
    Text(String),
    /// 思考过程的一段文字；开始思考时先来一个空的（Agent 不给思考的内容时只有这一个）。
    Thinking(String),
    /// 这一段思考结束。
    ThinkingDone,
    /// Agent 问用户问题，见 [`Question`]。
    Question(Question),
    /// 普通聊天框不适合保密输入，已跳过整组问题。
    SecretSkipped,
    /// 无法确认全部权限或没有可用的答复，未授予权限。
    ApprovalUnsupported,
    /// 请求已由服务端结束，移除对应的审批或问题。
    Resolved(Json),
    /// 一条回答说完了。
    MessageDone,
    /// 一项工具开始或结束。结束时也带上工具信息，便于补上没收到开始通知的项。
    ToolActivity {
        /// 条目编号，同名命令也各有一个。
        id: String,
        /// 运行的工具。
        action: ToolAction,
        /// 运行中为 `None`。
        outcome: Option<ToolOutcome>,
    },
    /// 正在运行的命令发来的又一段输出。
    CommandDelta {
        /// 命令条目编号。
        id: String,
        /// 这一段输出。
        delta: String,
    },
    /// 只在结束时报告的命令（Claude）。
    CommandDone {
        /// 命令行。
        command: String,
        /// 退出码。
        exit: Option<i64>,
        /// 状态。
        status: String,
        /// 输出（可能截短）。
        output: String,
    },
    /// 改了文件。
    Files(Vec<FileChange>),
    /// 用完了一个别的工具（读文件、搜索……）：一句说明和是否成功。
    Step {
        /// 说明，例如「Read src/main.rs」。
        text: String,
        /// 是否成功。
        ok: bool,
        /// 工具的输出（可能截短）。
        output: String,
    },
    /// 需要本端审批，用 [`Chat::approve`] 答复。
    Approval(Approval),
    /// 这一轮结束：状态（`completed`、`interrupted`、`failed`）和出错时的说明。
    TurnDone {
        /// 状态。
        status: String,
        /// 出错的说明。
        error: Option<String>,
    },
    /// 出错了，Agent 正在自动重试（例如「Reconnecting... 2/5」和原因）。
    Retrying(String),
    /// 出错（不会自动重试的）。
    Error(String),
    /// Agent 的进程退出了；带标准错误的最后一行。
    Exited(Option<String>),
    /// Agent 的计划（待办清单）：每次给出完整的一份。
    Plan(Vec<PlanStep>),
    /// 子代理开始或结束：`done` 为 `None` 时还在跑，否则是否成功。
    SubAgent {
        /// 编号，开始和结束对得上。
        id: String,
        /// 交给它的事。
        title: String,
        /// 结束时是否成功。
        done: Option<bool>,
    },
    /// 这个目录下的历史会话，新的在前；见 [`Chat::list_sessions`]。
    Sessions(Vec<SessionInfo>),
    /// 续上的会话里已有的消息，见 [`Chat::start`] 的 `resume`。
    History(Vec<Past>),
}

/// 计划里的一步。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanStep {
    /// 要做的事。
    pub text: String,
    /// 进行到哪了。
    pub status: StepStatus,
}

/// 计划里一步的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepStatus {
    /// 还没做。
    Pending,
    /// 正在做。
    Active,
    /// 做完了。
    Done,
}

impl StepStatus {
    /// Claude（`pending`、`in_progress`、`completed`）和 Codex（`inProgress`）的写法。
    pub(crate) fn parse(text: &str) -> Self {
        match text {
            "in_progress" | "inProgress" => StepStatus::Active,
            "completed" => StepStatus::Done,
            _ => StepStatus::Pending,
        }
    }
}

/// 一个历史会话。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    /// 续上它时交给 Agent 的编号。
    pub id: String,
    /// 标题：通常是第一个问题。
    pub title: String,
    /// 最后改动的时间（Unix 秒）。
    pub updated: u64,
}

/// 续上的会话里已有的一条消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Past {
    /// 用户的提问。
    User(String),
    /// Agent 的回答。
    Assistant(String),
    /// 规划模式的最终稿。只有最后一个成功轮次的计划能继续操作。
    Proposal {
        /// 正文。
        text: String,
        /// 可继续修改或执行。
        actionable: bool,
    },
    /// 用过的工具或运行过的命令：一句说明。
    Step(String),
}

/// 一种 Agent 的协议：不碰进程，便于测试。每个方法返回要发给 Agent 的若干行。
pub(crate) trait Protocol: Send {
    /// 启动后马上要发的消息（握手、建立会话）；`resume` 是要续上的会话。
    fn opening(&mut self, cwd: &Path, resume: Option<&str>) -> Vec<String>;
    /// 列出目录 `cwd` 下的历史会话；不经 Agent 进程的（Claude 读文件）返回空。
    fn sessions(&mut self, _cwd: &Path) -> Vec<String> {
        Vec::new()
    }
    /// 提问。
    fn ask(&mut self, input: Vec<Input>) -> Vec<String>;
    /// 明确追加到当前轮。没有可追加的轮次时不发出。
    fn steer(&mut self, _input: &[Input]) -> Option<String> {
        None
    }
    /// 打断正在进行的一轮。
    fn interrupt(&mut self) -> Vec<String>;
    fn compact_context(&mut self) -> Option<String> {
        None
    }
    fn review(&mut self) -> Option<String> {
        None
    }
    /// 答复审批 `id`。
    fn approve(&mut self, id: &Json, decision: Decision) -> Vec<String>;
    /// 答复问题 `id`：每个问题选的答案（或自己写的）；`None` 是不回答。
    fn answer(&mut self, id: &Json, answers: Option<Vec<Vec<String>>>) -> Vec<String>;
    /// 改设置：Claude 马上生效，Codex 从下一轮起生效。
    fn configure(&mut self, settings: &Settings) -> Vec<String>;
    /// 是否正在回答。
    fn busy(&self) -> bool;
    /// 处理 Agent 送来的一行。
    fn handle(&mut self, line: &str) -> Handled;
}

/// 处理一条消息的结果。
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Handled {
    pub events: Vec<Event>,
    pub send: Vec<String>,
}

/// 运行中的 Agent。释放时关掉它的标准输入（它随之退出），并结束进程。
pub struct Chat {
    backend: Backend,
    child: Child,
    shared: Arc<Shared>,
    events: Receiver<Event>,
    /// 不经 Agent 进程的事件（读历史会话）从这里送出。
    tx: Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
    cwd: PathBuf,
}

impl std::fmt::Debug for Chat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Chat")
            .field("backend", &self.backend)
            .finish()
    }
}

struct Shared {
    protocol: Mutex<Box<dyn Protocol>>,
    stdin: Mutex<Option<ChildStdin>>,
}

impl Shared {
    fn send(&self, lines: Vec<String>) {
        if lines.is_empty() {
            return;
        }
        let mut stdin = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pipe) = stdin.as_mut() {
            for line in lines {
                if writeln!(pipe, "{line}")
                    .and_then(|()| pipe.flush())
                    .is_err()
                {
                    *stdin = None;
                    return;
                }
            }
        }
    }

    fn protocol(&self) -> std::sync::MutexGuard<'_, Box<dyn Protocol>> {
        self.protocol.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Chat {
    /// 在目录 `cwd` 启动 `backend` 并建立会话；`resume` 是要续上的历史会话（[`SessionInfo::id`]），
    /// 续上时先送出 [`Event::History`]。有新事件时调用 `wake`。
    ///
    /// # Errors
    ///
    /// 找不到程序或无法启动时返回错误。
    pub fn start(
        backend: Backend,
        cwd: &Path,
        settings: &Settings,
        resume: Option<&str>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let mut args: Vec<&str> = backend.args().to_vec();
        if let (Backend::Claude, Some(id)) = (backend, resume) {
            args.extend(["--resume", id]);
        }
        let mut command = program_command(backend.program(), &args);
        // 从 Claude Code 里启动的 Winc 带着这些变量：`claude` 看到会以为自己嵌在另一个会话里。
        for name in ["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT"] {
            command.env_remove(name);
        }
        command
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            return Err(io::Error::other(format!("{} 没有管道", backend.program())));
        };
        let shared = Arc::new(Shared {
            protocol: Mutex::new(backend.protocol()),
            stdin: Mutex::new(Some(stdin)),
        });
        let mut opening = shared.protocol().opening(cwd, resume);
        opening.extend(shared.protocol().configure(settings));
        shared.send(opening);

        let last_error = Arc::new(Mutex::new(None::<String>));
        let errors = last_error.clone();
        thread::Builder::new()
            .name(format!("{}-stderr", backend.program()))
            .spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    if !line.trim().is_empty() {
                        *errors.lock().unwrap_or_else(|e| e.into_inner()) = Some(line);
                    }
                }
            })?;

        let (tx, events) = mpsc::channel();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        // Claude 续上的会话：已有的消息从会话文件读出来。
        if let (Backend::Claude, Some(id)) = (backend, resume) {
            let past = crate::claude::history(cwd, id);
            if !past.is_empty() {
                let _ = tx.send(Event::History(past));
            }
        }
        let reader = shared.clone();
        let (out, waker) = (tx.clone(), wake.clone());
        thread::Builder::new()
            .name(format!("{}-stdout", backend.program()))
            .spawn(move || read(stdout, &reader, &out, &*waker, &last_error))?;
        Ok(Self {
            backend,
            child,
            shared,
            events,
            tx,
            wake,
            cwd: cwd.to_path_buf(),
        })
    }

    /// 列出这个目录下的历史会话，结果以 [`Event::Sessions`] 送出。
    pub fn list_sessions(&self) {
        let send = self.shared.protocol().sessions(&self.cwd);
        if self.backend != Backend::Claude {
            self.shared.send(send);
            return;
        }
        let (tx, wake, cwd) = (self.tx.clone(), self.wake.clone(), self.cwd.clone());
        let _ = thread::Builder::new()
            .name("claude-sessions".into())
            .spawn(move || {
                let _ = tx.send(Event::Sessions(crate::claude::sessions(&cwd)));
                wake();
            });
    }

    /// 对话的 Agent。
    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// 提问。会话还没建立时排队，建立后发出。
    pub fn ask(&self, input: Vec<Input>) {
        let send = self.shared.protocol().ask(input);
        self.shared.send(send);
    }

    /// Request context compaction on an idle Codex thread.
    pub fn compact_context(&self) -> bool {
        let Some(line) = self.shared.protocol().compact_context() else {
            return false;
        };
        self.shared.send(vec![line]);
        true
    }

    /// Start an inline review of uncommitted changes on an idle thread.
    pub fn review(&self) -> bool {
        let Some(line) = self.shared.protocol().review() else {
            return false;
        };
        self.shared.send(vec![line]);
        true
    }

    /// 追加到当前轮。返回 false 表示轮次已结束或还未开始，应保留草稿。
    pub fn steer(&self, input: &[Input]) -> bool {
        let Some(line) = self.shared.protocol().steer(input) else {
            return false;
        };
        self.shared.send(vec![line]);
        true
    }

    /// 打断正在进行的一轮。
    pub fn interrupt(&self) {
        let send = self.shared.protocol().interrupt();
        self.shared.send(send);
    }

    /// 答复审批。请求已结束或选项不可用时返回 `false`。
    pub fn approve(&self, id: &Json, decision: Decision) -> bool {
        let send = self.shared.protocol().approve(id, decision);
        if send.is_empty() {
            return false;
        }
        self.shared.send(send);
        true
    }

    /// 答复 Agent 的问题 `id`：按问题的顺序，每个问题选的答案（或自己写的）；`None` 是不回答。
    /// 返回是否发出了答复。
    pub fn answer(&self, id: &Json, answers: Option<Vec<Vec<String>>>) -> bool {
        let send = self.shared.protocol().answer(id, answers);
        if send.is_empty() {
            return false;
        }
        self.shared.send(send);
        true
    }

    /// 改设置，见 [`Settings`]。
    pub fn configure(&self, settings: &Settings) {
        let send = self.shared.protocol().configure(settings);
        self.shared.send(send);
    }

    /// 是否正在回答。
    pub fn busy(&self) -> bool {
        self.shared.protocol().busy()
    }

    /// 取一个事件；没有时为 `None`。
    pub fn try_recv(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        *self.shared.stdin.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read(
    stdout: std::process::ChildStdout,
    shared: &Shared,
    tx: &Sender<Event>,
    wake: &(dyn Fn() + Send + Sync),
    last_error: &Mutex<Option<String>>,
) {
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        let handled = shared.protocol().handle(&line);
        shared.send(handled.send);
        if handled.events.is_empty() {
            continue;
        }
        for event in handled.events {
            if tx.send(event).is_err() {
                return;
            }
        }
        wake();
    }
    let error = last_error.lock().unwrap_or_else(|e| e.into_inner()).take();
    let _ = tx.send(Event::Exited(error));
    wake();
}

/// 运行命令行程序 `program`。Windows 上 npm 装的程序是 `.cmd`，经 `cmd /C` 才找得到；不弹控制台
/// 窗口。
fn program_command(program: &str, args: &[&str]) -> Command {
    #[cfg(windows)]
    {
        let mut command = Command::new("cmd");
        command.args(["/D", "/C", program]).args(args);
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        command
    }
    #[cfg(not(windows))]
    {
        let mut command = Command::new(program);
        command.args(args);
        command
    }
}

/// 工具输出最多留这么多字符。
pub const OUTPUT_LIMIT: usize = 20_000;

/// 截到 [`OUTPUT_LIMIT`] 个字符。
pub(crate) fn clip_output(text: &str) -> String {
    match text.char_indices().nth(OUTPUT_LIMIT) {
        Some((cut, _)) => format!("{}\n…", &text[..cut]),
        None => text.to_owned(),
    }
}

/// 从改过以后的内容 `current` 和统一格式的差异 `diff` 倒推出改之前的内容；差异对不上时为
/// `None`。没有 `@@` 段头的差异也对不上。
pub fn unpatch(current: &str, diff: &str) -> Option<String> {
    let crlf = current.contains("\r\n");
    if crlf
        && current
            .split_inclusive('\n')
            .any(|s| s.ends_with('\n') && !s.ends_with("\r\n"))
    {
        // 不能可靠还原混合换行的文件。
        return None;
    }
    let mut lines: Vec<&str> = current.lines().collect();
    struct Hunk<'a> {
        old_start: usize,
        start: usize,
        counts: (usize, usize),
        old: Vec<&'a str>,
        new: Vec<&'a str>,
    }
    fn range(s: &str) -> Option<(usize, usize)> {
        let (line, count) = s.split_once(',').unwrap_or((s, "1"));
        let line = line.parse::<usize>().ok()?;
        let count = count.parse().ok()?;
        // 空区间的行号表示插入点前一行，其余区间从 1 开始。
        Some((
            if count == 0 {
                line
            } else {
                line.checked_sub(1)?
            },
            count,
        ))
    }
    let mut hunks: Vec<Hunk<'_>> = Vec::new();
    let (mut old_eof, mut new_eof) = (None, None);
    let mut previous = None;
    for line in diff.lines() {
        if let Some(head) = line.strip_prefix("@@ ") {
            let mut parts = head.split_whitespace();
            let (old_start, old) = range(parts.next()?.strip_prefix('-')?)?;
            let (start, new) = range(parts.next()?.strip_prefix('+')?)?;
            if parts.next()? != "@@" {
                return None;
            }
            // 各段之间未改动的行数必须一致。
            let (old_end, end) = match hunks.last() {
                Some(h) => (
                    h.old_start.checked_add(h.old.len())?,
                    h.start.checked_add(h.new.len())?,
                ),
                None => (0, 0),
            };
            if old_start.checked_sub(old_end)? != start.checked_sub(end)? {
                return None;
            }
            hunks.push(Hunk {
                old_start,
                start,
                counts: (old, new),
                old: Vec::new(),
                new: Vec::new(),
            });
            previous = None;
            continue;
        }
        // 只有第一段之前才有文件头，段内的 --- 和 +++ 也是源文件内容。
        let Some(Hunk {
            old,
            new,
            old_start,
            start,
            ..
        }) = hunks.last_mut()
        else {
            continue;
        };
        if line == "\\ No newline at end of file" {
            let side = previous.take()?;
            if side != b'+' {
                old_eof = Some(old_start.checked_add(old.len())?);
            }
            if side != b'-' {
                new_eof = Some(start.checked_add(new.len())?);
            }
            continue;
        }
        let side = *line.as_bytes().first()?;
        previous = Some(side);
        match side {
            b'+' => new.push(&line[1..]),
            b'-' => old.push(&line[1..]),
            b' ' => {
                new.push(&line[1..]);
                old.push(&line[1..]);
            }
            _ => return None,
        }
    }
    if hunks.is_empty() || new_eof.is_some_and(|n| n != lines.len() || current.ends_with('\n')) {
        return None;
    }
    // 从后往前换回去，前面的行号不受影响。
    for Hunk {
        start,
        counts,
        old,
        new,
        ..
    } in hunks.into_iter().rev()
    {
        let end = start.checked_add(new.len())?;
        if counts != (old.len(), new.len()) || lines.get(start..end)? != new {
            return None;
        }
        lines.splice(start..end, old);
    }
    if old_eof.is_some_and(|n| n != lines.len()) {
        return None;
    }
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut original = lines.join(eol);
    if !lines.is_empty()
        && old_eof.is_none()
        && (current.is_empty() || current.ends_with('\n') || new_eof.is_some())
    {
        original.push_str(eol);
    }
    Some(original)
}

#[cfg(test)]
mod tests {
    use super::unpatch;

    #[test]
    fn unpatch_checks_hunk_sizes_and_treats_header_like_code_as_content() {
        assert_eq!(
            unpatch("new", "@@ -1 +1 @@\n---comment\n+new").as_deref(),
            Some("--comment")
        );
        assert_eq!(
            unpatch("++i", "@@ -1 +1 @@\n-i\n+++i").as_deref(),
            Some("i")
        );
        assert!(unpatch("changed", "@@ -1,2 +1 @@\n+changed").is_none());
        assert_eq!(
            unpatch("a\nb\n", "@@ -2 +1,0 @@\n-gone").as_deref(),
            Some("a\ngone\nb\n")
        );
    }

    #[test]
    fn unpatch_keeps_crlf_and_respects_missing_final_newlines() {
        assert_eq!(
            unpatch("x\r\nnew\r\n", "@@ -2 +2 @@\n-old\n+new\n").as_deref(),
            Some("x\r\nold\r\n")
        );
        assert_eq!(
            unpatch("", "@@ -1 +0,0 @@\n-last\n\\ No newline at end of file\n").as_deref(),
            Some("last")
        );
        assert_eq!(
            unpatch(
                "new",
                "@@ -1 +1 @@\n-old\n+new\n\\ No newline at end of file\n"
            )
            .as_deref(),
            Some("old\n")
        );
        assert_eq!(
            unpatch(
                "new\n",
                "@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+new\n"
            )
            .as_deref(),
            Some("old")
        );
    }

    #[test]
    fn unpatch_reverses_hunks() {
        let now = "a\nB\nc\nd\nE\nf";
        let diff =
            "--- a/x\n+++ b/x\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n@@ -4,3 +4,3 @@\n d\n-e\n+E\n f";
        assert_eq!(unpatch(now, diff).as_deref(), Some("a\nb\nc\nd\ne\nf"));
        // 加了行、删了行。
        assert_eq!(
            unpatch("x\nnew\ny", "@@ -1,2 +1,3 @@\n x\n+new\n y").as_deref(),
            Some("x\ny")
        );
        assert_eq!(
            unpatch("x\ny", "@@ -1,3 +1,2 @@\n x\n-gone\n y").as_deref(),
            Some("x\ngone\ny")
        );
        // 对不上、没有段头。
        assert_eq!(unpatch("q", "@@ -1 +1 @@\n-a\n+b"), None);
        assert_eq!(unpatch("q", "+b"), None);
    }
}
