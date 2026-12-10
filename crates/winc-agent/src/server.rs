//! 本机 WebSocket 服务：一个线程接受连接，每个连接一个线程读写。

use std::io::ErrorKind;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tungstenite::handshake::server::{ErrorResponse, Request as HttpRequest, Response};
use tungstenite::http::HeaderValue;
use tungstenite::{Error, Message};
use winc_config::Json;

use crate::lock;
use crate::mcp::{self, Call, Context, Incoming, Reply, Selection};
use crate::token::new_token;

/// 握手时带令牌的请求头。
const AUTH_HEADER: &str = "x-claude-code-ide-authorization";

/// 子协议的请求头和 `claude` 请求的子协议。
const PROTOCOL_HEADER: &str = "sec-websocket-protocol";
const SUBPROTOCOL: &str = "mcp";

/// 握手请求是否提出了子协议 `mcp`（`Sec-WebSocket-Protocol` 可以有多个、逗号分隔）。
fn offers_mcp(request: &HttpRequest) -> bool {
    (request.headers().get_all(PROTOCOL_HEADER).iter())
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|p| p.trim() == SUBPROTOCOL)
}

/// 连接线程每隔这么久醒一次，送出等着发的消息。
const POLL: Duration = Duration::from_millis(30);

/// 启动服务的参数。
#[derive(Debug, Clone)]
pub struct Options {
    /// 工作区的目录：`claude` 按它判断这个 IDE 是否对应自己所在的目录。
    pub folders: Vec<PathBuf>,
    /// IDE 的名字，`claude` 的 `/ide` 里显示它。
    pub ide_name: String,
    /// 版本号。
    pub version: String,
}

/// 一个待答复请求的标识：哪个连接、请求的 `id`。
#[derive(Debug, Clone, PartialEq)]
pub struct RequestKey {
    conn: u64,
    id: Json,
}

/// 需要界面处理的请求。
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// 答复时交回。
    pub key: RequestKey,
    /// 要做的事。
    pub call: Call,
}

/// 各线程共用的状态。
struct Shared {
    token: String,
    name: String,
    version: String,
    folders: Mutex<Vec<PathBuf>>,
    selection: Mutex<Option<Selection>>,
    /// 各连接的编号和发往它的消息。
    conns: Mutex<Vec<(u64, Sender<String>)>>,
    next_conn: AtomicU64,
    stop: AtomicBool,
}

fn lock_of<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 运行中的服务；丢弃时停止并删除锁文件。
pub struct Server {
    port: u16,
    lock: Option<PathBuf>,
    shared: Arc<Shared>,
    requests: Receiver<Request>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("port", &self.port)
            .field("lock", &self.lock)
            .finish_non_exhaustive()
    }
}

impl Server {
    /// 在 `127.0.0.1` 的随机端口上启动服务并写入锁文件。有请求等界面处理时调用 `wake`
    /// （在后台线程上）。
    ///
    /// # Errors
    ///
    /// 端口无法监听或锁文件无法写入时返回错误。
    pub fn start(
        options: Options,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Server> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let token = new_token();
        let lock = lock::write(port, &options.folders, &options.ide_name, &token)?;
        Ok(Server::with_listener(
            listener,
            Some(lock),
            token,
            options,
            Arc::new(wake),
        ))
    }

    fn with_listener(
        listener: TcpListener,
        lock: Option<PathBuf>,
        token: String,
        options: Options,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Server {
        let port = listener.local_addr().map_or(0, |a| a.port());
        let shared = Arc::new(Shared {
            token,
            name: options.ide_name,
            version: options.version,
            folders: Mutex::new(options.folders),
            selection: Mutex::new(None),
            conns: Mutex::new(Vec::new()),
            next_conn: AtomicU64::new(1),
            stop: AtomicBool::new(false),
        });
        let (tx, requests) = channel();
        let accept_shared = shared.clone();
        let _ = std::thread::Builder::new()
            .name("agent-accept".to_owned())
            .spawn(move || accept(listener, accept_shared, tx, wake));
        Server {
            port,
            lock,
            shared,
            requests,
        }
    }

    /// 监听的端口：注入终端的 `CLAUDE_CODE_SSE_PORT`。
    pub fn port(&self) -> u16 {
        self.port
    }

    /// 已连上的客户端个数。
    pub fn clients(&self) -> usize {
        lock_of(&self.shared.conns).len()
    }

    /// 取一个等界面处理的请求。
    pub fn try_recv(&self) -> Option<Request> {
        self.requests.try_recv().ok()
    }

    /// 答复请求；发请求的连接已断开时什么也不做。
    pub fn reply(&self, key: RequestKey, reply: Reply) {
        let message = mcp::reply_message(key.id, reply);
        let conns = lock_of(&self.shared.conns);
        if let Some((_, tx)) = conns.iter().find(|(id, _)| *id == key.conn) {
            let _ = tx.send(message);
        }
    }

    /// 记下编辑器当前的选区；与上次不同时推送给各客户端。
    pub fn set_selection(&self, selection: Option<Selection>) {
        let mut current = lock_of(&self.shared.selection);
        if *current == selection {
            return;
        }
        // 切到没有文件的标签时保留最近的选区（`getLatestSelection` 要的就是它），不推送。
        let Some(selection) = selection else { return };
        self.broadcast(&mcp::selection_notification(&selection));
        *current = Some(selection);
    }

    /// 把文件 `path`（及第 `lines` 行，从 0 起）引用进各客户端的对话。
    pub fn at_mention(&self, path: &Path, lines: Option<(u32, u32)>) {
        self.broadcast(&mcp::at_mentioned(path, lines));
    }

    /// 工作区的目录变了：更新锁文件。
    pub fn set_folders(&self, folders: Vec<PathBuf>) {
        let mut current = lock_of(&self.shared.folders);
        if *current == folders {
            return;
        }
        if self.lock.is_some() {
            let _ = lock::write(self.port, &folders, &self.shared.name, &self.shared.token);
        }
        *current = folders;
    }

    fn broadcast(&self, message: &str) {
        for (_, tx) in lock_of(&self.shared.conns).iter() {
            let _ = tx.send(message.to_owned());
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(lock) = &self.lock {
            lock::remove(lock);
        }
        // 接受连接的线程停在 `accept` 上：连一下让它醒来看到停止标记。
        let _ = TcpStream::connect_timeout(
            &(Ipv4Addr::LOCALHOST, self.port).into(),
            Duration::from_millis(200),
        );
    }
}

fn accept(
    listener: TcpListener,
    shared: Arc<Shared>,
    requests: Sender<Request>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    for stream in listener.incoming() {
        if shared.stop.load(Ordering::SeqCst) {
            return;
        }
        let Ok(stream) = stream else { continue };
        let (shared, requests, wake) = (shared.clone(), requests.clone(), wake.clone());
        let _ = std::thread::Builder::new()
            .name("agent-conn".to_owned())
            .spawn(move || serve(stream, &shared, &requests, &*wake));
    }
}

fn serve(
    stream: TcpStream,
    shared: &Shared,
    requests: &Sender<Request>,
    wake: &(dyn Fn() + Send + Sync),
) {
    let token = shared.token.as_str();
    let check =
        |request: &HttpRequest, mut response: Response| -> Result<Response, ErrorResponse> {
            let given = request
                .headers()
                .get(AUTH_HEADER)
                .and_then(|v| v.to_str().ok());
            match given == Some(token) {
                true => {
                    // `claude` 握手时请求子协议 `mcp`，服务端不回这个头时它会断开连接。
                    if offers_mcp(request) {
                        response
                            .headers_mut()
                            .insert(PROTOCOL_HEADER, HeaderValue::from_static(SUBPROTOCOL));
                    }
                    Ok(response)
                }
                false => {
                    let mut denied = ErrorResponse::new(Some("unauthorized".to_owned()));
                    *denied.status_mut() = tungstenite::http::StatusCode::UNAUTHORIZED;
                    Err(denied)
                }
            }
        };
    let _ = stream.set_nodelay(true);
    let Ok(mut ws) = tungstenite::accept_hdr(stream, check) else {
        return;
    };
    if ws.get_ref().set_read_timeout(Some(POLL)).is_err() {
        return;
    }
    let conn = shared.next_conn.fetch_add(1, Ordering::SeqCst);
    let (tx, outgoing) = channel::<String>();
    lock_of(&shared.conns).push((conn, tx));
    // 新连上的客户端先收到当前的选区。
    if let Some(selection) = lock_of(&shared.selection).as_ref() {
        let _ = ws.send(Message::text(mcp::selection_notification(selection)));
    }
    while !shared.stop.load(Ordering::SeqCst) {
        match ws.read() {
            Ok(Message::Text(text)) => {
                let incoming = {
                    let folders = lock_of(&shared.folders);
                    let selection = lock_of(&shared.selection);
                    let ctx = Context {
                        folders: &folders,
                        selection: selection.as_ref(),
                        name: &shared.name,
                        version: &shared.version,
                    };
                    mcp::handle(text.as_str(), &ctx)
                };
                match incoming {
                    Incoming::Respond(reply) => {
                        if ws.send(Message::text(reply)).is_err() {
                            break;
                        }
                    }
                    Incoming::Call(id, call) => {
                        let key = RequestKey { conn, id };
                        if requests.send(Request { key, call }).is_err() {
                            break;
                        }
                        wake();
                    }
                    Incoming::Ignore => {}
                }
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
        let mut failed = false;
        while let Ok(message) = outgoing.try_recv() {
            if ws.send(Message::text(message)).is_err() {
                failed = true;
                break;
            }
        }
        // 收到 ping 时 tungstenite 排好了 pong，这里送出。
        match ws.flush() {
            Ok(()) => {}
            Err(Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => failed = true,
        }
        if failed {
            break;
        }
    }
    lock_of(&shared.conns).retain(|(id, _)| *id != conn);
    let _ = ws.close(None);
    let _ = ws.flush();
}

#[cfg(test)]
pub(crate) fn start_for_test(
    folders: Vec<PathBuf>,
    wake: impl Fn() + Send + Sync + 'static,
) -> (Server, String) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let token = new_token();
    let options = Options {
        folders,
        ide_name: "Winc".to_owned(),
        version: "test".to_owned(),
    };
    let server = Server::with_listener(listener, None, token.clone(), options, Arc::new(wake));
    (server, token)
}
