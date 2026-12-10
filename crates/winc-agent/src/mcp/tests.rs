use super::*;

fn ctx<'a>(folders: &'a [PathBuf], selection: Option<&'a Selection>) -> Context<'a> {
    Context {
        folders,
        selection,
        name: "Winc",
        version: "1",
    }
}

fn respond(text: &str, ctx: &Context<'_>) -> Json {
    match handle(text, ctx) {
        Incoming::Respond(reply) => Json::parse(&reply).unwrap(),
        other => panic!("expected a response, got {other:?}"),
    }
}

/// 工具结果里第 `n` 段文字。
fn content_text(reply: &Json, n: usize) -> String {
    let content = reply.get("result").and_then(|r| r.get("content")).unwrap();
    content.as_array().unwrap()[n]
        .get("text")
        .and_then(Json::as_str)
        .unwrap()
        .to_owned()
}

#[test]
fn initialize_and_list_tools() {
    let ctx = ctx(&[], None);
    let init = respond(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        &ctx,
    );
    let result = init.get("result").unwrap();
    assert_eq!(
        result.get("protocolVersion").and_then(Json::as_str),
        Some(PROTOCOL_VERSION)
    );
    assert_eq!(init.get("id").and_then(Json::as_number), Some(1.0));

    let list = respond(r#"{"jsonrpc":"2.0","id":"a","method":"tools/list"}"#, &ctx);
    let tools = list
        .get("result")
        .and_then(|r| r.get("tools"))
        .and_then(Json::as_array)
        .unwrap();
    let names: Vec<_> = tools
        .iter()
        .filter_map(|t| t.get("name").and_then(Json::as_str))
        .collect();
    for want in [
        "openFile",
        "openDiff",
        "getDiagnostics",
        "getCurrentSelection",
    ] {
        assert!(names.contains(&want), "{want} missing");
    }
    assert_eq!(list.get("id").and_then(Json::as_str), Some("a"));
}

#[test]
fn notifications_are_not_answered_and_unknown_methods_are_errors() {
    let ctx = ctx(&[], None);
    let note = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    assert_eq!(handle(note, &ctx), Incoming::Ignore);
    let reply = respond(r#"{"jsonrpc":"2.0","id":2,"method":"nope"}"#, &ctx);
    assert_eq!(
        reply
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(Json::as_number),
        Some(-32601.0)
    );
}

#[test]
fn open_diff_goes_to_the_ui() {
    let ctx = ctx(&[], None);
    let text = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"openDiff","arguments":{"old_file_path":"/w/a.rs","new_file_path":"/w/a.rs","new_file_contents":"fn main() {}\n","tab_name":"✻ [Claude Code] a.rs"}}}"#;
    let Incoming::Call(id, call) = handle(text, &ctx) else {
        panic!("expected a call")
    };
    assert_eq!(id, Json::Number(7.0));
    assert_eq!(
        call,
        Call::OpenDiff {
            old_path: PathBuf::from("/w/a.rs"),
            new_path: PathBuf::from("/w/a.rs"),
            contents: "fn main() {}\n".to_owned(),
            tab_name: "✻ [Claude Code] a.rs".to_owned(),
        }
    );
}

#[test]
fn diff_replies_carry_the_protocol_markers() {
    let accepted = Json::parse(&reply_message(
        Json::Number(1.0),
        Reply::DiffAccepted("x".into()),
    ))
    .unwrap();
    assert_eq!(content_text(&accepted, 0), "FILE_SAVED");
    assert_eq!(content_text(&accepted, 1), "x");
    let rejected = Json::parse(&reply_message(
        Json::Number(1.0),
        Reply::DiffRejected("t".into()),
    ))
    .unwrap();
    assert_eq!(content_text(&rejected, 0), "DIFF_REJECTED");
}

#[test]
fn selection_is_answered_locally() {
    let selection = Selection {
        path: PathBuf::from("/w/a.rs"),
        text: "main".to_owned(),
        start: Position {
            line: 0,
            character: 3,
        },
        end: Position {
            line: 0,
            character: 7,
        },
    };
    let ctx = ctx(&[], Some(&selection));
    let text = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"getCurrentSelection","arguments":{}}}"#;
    let reply = respond(text, &ctx);
    let inner = Json::parse(&content_text(&reply, 0)).unwrap();
    assert_eq!(inner.get("text").and_then(Json::as_str), Some("main"));
    assert_eq!(inner.get("success").and_then(Json::as_bool), Some(true));
}

#[test]
fn missing_arguments_are_tool_errors() {
    let ctx = ctx(&[], None);
    let text = r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"openFile","arguments":{}}}"#;
    let reply = respond(text, &ctx);
    let result = reply.get("result").unwrap();
    assert_eq!(result.get("isError").and_then(Json::as_bool), Some(true));
}

#[test]
fn file_urls_round_trip() {
    for path in ["/home/me/a b.rs", "C:\\work\\x#1.rs"] {
        let url = file_url(Path::new(path));
        assert!(url.starts_with("file:///"), "{url}");
        let back = path_from(&url);
        assert_eq!(back, PathBuf::from(path.replace('\\', "/")));
    }
    assert_eq!(path_from("/plain/path"), PathBuf::from("/plain/path"));
}
