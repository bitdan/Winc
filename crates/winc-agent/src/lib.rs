//! Agent 接入：实现 Claude Code 的 IDE 协议，让在内置终端里运行的 `claude` 自动连上本窗口。
//!
//! 协议由三部分组成：
//!
//! 1. 锁文件 `~/.claude/ide/<port>.lock`（设置了 `CLAUDE_CONFIG_DIR` 时在其下的 `ide`），写明
//!    进程号、工作区目录、连接方式和令牌（见 [`lock`]）；
//! 2. 监听 `127.0.0.1:<port>` 的 WebSocket，握手时校验请求头
//!    `x-claude-code-ide-authorization` 中的令牌；
//! 3. WebSocket 上跑 MCP（JSON-RPC 2.0）：`claude` 调用工具（打开文件、打开差异、取诊断……），
//!    本端推送通知（选区变化、`@` 引用）。见 [`mcp`]。
//!
//! 终端里有环境变量 `CLAUDE_CODE_SSE_PORT` 时 `claude` 直接连这个端口，所以界面层只需把
//! [`Server::port`] 注入内置终端。
//!
//! 另有 [`chat`]：Winc 自己显示对话的 Agent（Claude Code 的无界面模式、Codex 的 App Server）。
//!
//! 本 crate 不依赖界面：需要界面回答的工具调用排进队列（[`Server::try_recv`]），同时调用启动时给的
//! 唤醒函数；界面线程处理后用 [`Server::reply`] 答复。每个连接一个线程，不使用异步运行时。

pub mod chat;
pub(crate) mod claude;
pub(crate) mod codex;
pub mod lock;
pub mod mcp;
mod server;
mod token;

pub use mcp::{Call, Diagnostic, DiagnosticFile, EditorTab, Position, Reply, Selection};
pub use server::{Options, Request, RequestKey, Server};

#[cfg(test)]
mod tests;
