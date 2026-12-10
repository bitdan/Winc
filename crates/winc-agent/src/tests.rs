//! 走一遍真实的 WebSocket：握手校验令牌、MCP 请求、交给界面的调用和推送。

use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tungstenite::client::IntoClientRequest;
use tungstenite::{Message, WebSocket};
use winc_config::Json;

use crate::server::start_for_test;
use crate::{Call, Position, Reply, Selection};

fn connect(port: u16, token: &str) -> tungstenite::Result<WebSocket<TcpStream>> {
    let mut request = format!("ws://127.0.0.1:{port}").into_client_request()?;
    request
        .headers_mut()
        .insert("x-claude-code-ide-authorization", token.parse().unwrap());
    // 和 `claude` 一样请求子协议 `mcp`：服务端不回时客户端拒绝握手。
    request
        .headers_mut()
        .insert("sec-websocket-protocol", "mcp".parse().unwrap());
    let stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    Ok(tungstenite::client(request, stream)
        .map_err(|e| match e {
            tungstenite::HandshakeError::Failure(e) => e,
            tungstenite::HandshakeError::Interrupted(_) => tungstenite::Error::ConnectionClosed,
        })?
        .0)
}

fn next_json(ws: &mut WebSocket<TcpStream>) -> Json {
    loop {
        if let Message::Text(text) = ws.read().unwrap() {
            return Json::parse(text.as_str()).unwrap();
        }
    }
}

fn wait_for<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = f() {
            return value;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn wrong_token_is_refused() {
    let (server, _) = start_for_test(vec![], || {});
    assert!(connect(server.port(), "wrong").is_err());
}

#[test]
fn round_trip_through_the_ui_queue() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let (server, token) = start_for_test(vec![PathBuf::from("/w")], move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let mut ws = connect(server.port(), &token).unwrap();
    wait_for(|| (server.clients() == 1).then_some(()));

    ws.send(Message::text(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    ))
    .unwrap();
    let init = next_json(&mut ws);
    assert!(init.get("result").is_some());

    ws.send(Message::text(
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"openFile","arguments":{"filePath":"/w/a.rs"}}}"#,
    ))
    .unwrap();
    let request = wait_for(|| server.try_recv());
    assert!(wakes.load(Ordering::SeqCst) >= 1);
    assert_eq!(
        request.call,
        Call::OpenFile {
            path: PathBuf::from("/w/a.rs"),
            start_text: None,
            end_text: None
        }
    );
    server.reply(request.key, Reply::Opened(PathBuf::from("/w/a.rs")));
    let reply = next_json(&mut ws);
    assert_eq!(reply.get("id").and_then(Json::as_number), Some(2.0));

    server.set_selection(Some(Selection {
        path: PathBuf::from("/w/a.rs"),
        text: String::new(),
        start: Position {
            line: 1,
            character: 0,
        },
        end: Position {
            line: 1,
            character: 0,
        },
    }));
    let note = next_json(&mut ws);
    assert_eq!(
        note.get("method").and_then(Json::as_str),
        Some("selection_changed")
    );

    drop(ws);
    wait_for(|| (server.clients() == 0).then_some(()));
}
