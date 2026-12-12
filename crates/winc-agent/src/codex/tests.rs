use super::*;

fn opened() -> Session {
    let mut session = Session::default();
    session.opening(Path::new("F:/w"), None);
    session
}

fn ready(session: &mut Session) -> Handled {
    // 第 2 个请求是 thread/start。
    session.handle(r#"{"id":2,"result":{"thread":{"id":"t1"},"model":"gpt-x"}}"#)
}

#[test]
fn switching_back_to_config_restores_the_actual_thread_policy() {
    let mut s = opened();
    s.handle(r#"{"id":2,"result":{"thread":{"id":"t1"},"model":"x","approvalPolicy":{"reject":{"rules":true}},"sandbox":{"type":"readOnly","networkAccess":false}}}"#);
    s.configure(&Settings {
        mode: Some("full-access".into()),
        ..Settings::default()
    });
    assert!(s.ask(vec![])[0].contains("dangerFullAccess"));
    s.handle(r#"{"id":4,"result":{"turn":{"id":"a"}}}"#);
    s.handle(r#"{"method":"turn/completed","params":{"turn":{"id":"a","status":"completed"}}}"#);
    s.configure(&Settings::default());
    let request = Json::parse(&s.ask(vec![])[0]).unwrap();
    let params = request.get("params").unwrap();
    assert_eq!(
        params.get("approvalPolicy"),
        Json::parse(r#"{"reject":{"rules":true}}"#).as_ref()
    );
    assert_eq!(
        params.get("sandboxPolicy"),
        Json::parse(r#"{"type":"readOnly","networkAccess":false}"#).as_ref()
    );
}

#[test]
fn config_restores_named_permission_profiles_without_a_legacy_sandbox_override() {
    let mut s = opened();
    s.handle(r#"{"id":2,"result":{"thread":{"id":"t1"},"model":"x","approvalPolicy":"on-request","activePermissionProfile":{"id":"custom","extends":null},"sandbox":{"type":"workspaceWrite"}}}"#);
    s.configure(&Settings {
        mode: Some("full-access".into()),
        ..Settings::default()
    });
    s.ask(vec![]);
    s.handle(r#"{"id":4,"result":{"turn":{"id":"a"}}}"#);
    s.handle(r#"{"method":"turn/completed","params":{"turn":{"id":"a","status":"completed"}}}"#);
    s.configure(&Settings::default());
    let request = Json::parse(&s.ask(vec![])[0]).unwrap();
    let params = request.get("params").unwrap();
    assert_eq!(
        params.get("permissions").and_then(Json::as_str),
        Some("custom")
    );
    assert!(params.get("sandboxPolicy").is_none());
}

#[test]
fn interrupt_during_start_is_sent_as_soon_as_the_turn_id_arrives() {
    let mut s = opened();
    ready(&mut s);
    s.ask(vec![Input::Text("one".into())]);
    assert!(s.busy());
    assert!(s.interrupt().is_empty());
    let ack = s.handle(r#"{"id":4,"result":{"turn":{"id":"a"}}}"#);
    assert!(
        ack.send
            .iter()
            .any(|m| m.contains("turn/interrupt") && m.contains(r#""turnId":"a""#))
    );
    assert!(
        s.handle(r#"{"method":"turn/started","params":{"turn":{"id":"a"}}}"#)
            .send
            .is_empty()
    );
    s.handle(r#"{"method":"turn/completed","params":{"threadId":"other","turn":{"id":"b","status":"completed"}}}"#);
    assert!(s.busy());
}

#[test]
fn missing_resume_is_a_connection_failure_and_not_a_turn_error() {
    let mut s = Session::default();
    s.opening(Path::new("F:/example"), Some("gone"));
    let failed = s.handle(r#"{"id":2,"error":{"code":-32600,"message":"no rollout found"}}"#);
    assert_eq!(
        failed.events,
        vec![Event::OpenFailed("no rollout found".into())]
    );
    assert!(!s.busy());
}

#[test]
fn proposed_plan_stream_and_history_are_not_progress_steps() {
    let mut s = opened();
    let past = s.handle(r#"{"id":2,"result":{"thread":{"id":"t1","turns":[{"status":"completed","items":[{"id":"p","type":"plan","text":"history plan"}]}]},"model":"x"}}"#);
    assert!(past.events.contains(&Event::History(vec![Past::Proposal {
        text: "history plan".into(),
        actionable: true
    }])));
    for (line, text, done) in [
        (
            r#"{"method":"item/plan/delta","params":{"threadId":"t1","turnId":"u","itemId":"p","delta":"draft"}}"#,
            "draft",
            false,
        ),
        (
            r#"{"method":"item/completed","params":{"threadId":"t1","turnId":"u","item":{"type":"plan","id":"p","text":"final"}}}"#,
            "final",
            true,
        ),
    ] {
        let events = s.handle(line).events;
        assert_eq!(
            events,
            vec![Event::Proposal {
                id: "p".into(),
                text: text.into(),
                done
            }]
        );
    }
}

#[test]
fn steering_targets_only_the_active_turn_and_rejection_preserves_attachments() {
    let mut s = opened();
    ready(&mut s);
    let prompt = vec![Input::Text("补充".into()), Input::Image("a.png".into())];
    assert!(s.steer(&prompt).is_none());
    s.handle(r#"{"method":"turn/started","params":{"threadId":"t1","turn":{"id":"a"}}}"#);
    let line = s.steer(&prompt).unwrap();
    assert!(line.contains(r#""expectedTurnId":"a""#) && line.contains("localImage"));
    let error = s.handle(r#"{"id":4,"error":{"message":"turn ended"}}"#);
    assert_eq!(
        error.events,
        vec![Event::InputRejected {
            input: prompt,
            error: "turn ended".into()
        }]
    );
    assert!(error.send.is_empty());
}

#[test]
fn opening_initializes_then_starts_a_thread() {
    let mut session = Session::default();
    let sent = session.opening(Path::new("F:/w"), None);
    assert_eq!(sent.len(), 4);
    assert!(sent[0].contains(r#""method":"initialize""#));
    assert!(sent[0].contains(r#""name":"winc""#));
    assert_eq!(sent[1], r#"{"method":"initialized"}"#);
    assert!(sent[2].contains(r#""method":"thread/start""#));
    assert!(sent[2].contains(r#""cwd":"F:/w""#));
    assert!(sent[3].contains(r#""method":"model/list""#));
    assert!(!sent.iter().any(|line| line.contains("jsonrpc")));
}

#[test]
fn questions_wait_for_the_thread_then_go_out() {
    let mut session = opened();
    assert!(session.ask(vec![Input::Text("hi".into())]).is_empty());
    let handled = ready(&mut session);
    assert_eq!(
        handled.events,
        vec![
            Event::Ready {
                model: "gpt-x".into()
            },
            Event::Session("t1".into())
        ]
    );
    assert_eq!(handled.send.len(), 1);
    let turn = &handled.send[0];
    assert!(turn.contains(r#""method":"turn/start""#));
    assert!(turn.contains(r#""threadId":"t1""#));
    assert!(turn.contains(r#""type":"text""#) && turn.contains(r#""text":"hi""#));

    let image = session.ask(vec![Input::Image("F:/a.png".into())]);
    assert!(image[0].contains(r#""type":"localImage""#));
}

#[test]
fn a_turn_streams_text_commands_and_files() {
    let mut session = opened();
    ready(&mut session);
    let lines = [
        r#"{"method":"turn/started","params":{"threadId":"t1","turn":{"id":"u1"}}}"#,
        r#"{"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"Hel"}}"#,
        r#"{"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"lo"}}"#,
        r#"{"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m","text":"Hello"}}}"#,
        r#"{"method":"item/started","params":{"item":{"type":"commandExecution","id":"c","command":"cargo test","status":"inProgress"}}}"#,
        r#"{"method":"item/completed","params":{"item":{"type":"commandExecution","id":"c","command":"cargo test","status":"completed","exitCode":0}}}"#,
        r#"{"method":"item/completed","params":{"item":{"type":"fileChange","id":"f","status":"completed","changes":[{"path":"a.rs","kind":{"type":"update","move_path":null},"diff":"@@"}]}}}"#,
    ];
    let events: Vec<Event> = (lines.iter())
        .flat_map(|line| session.handle(line).events)
        .collect();
    assert!(session.busy());
    assert_eq!(
        events,
        vec![
            Event::TurnStarted,
            Event::Text("Hel".into()),
            Event::Text("lo".into()),
            Event::MessageDone,
            Event::ToolActivity {
                id: "c".into(),
                action: crate::chat::ToolAction::Command("cargo test".into()),
                outcome: None,
            },
            Event::ToolActivity {
                id: "c".into(),
                action: crate::chat::ToolAction::Command("cargo test".into()),
                outcome: Some(crate::chat::ToolOutcome {
                    exit: Some(0),
                    status: "completed".into(),
                    output: String::new(),
                }),
            },
            Event::Files(vec![FileChange {
                path: "a.rs".into(),
                kind: "update".into(),
                diff: "@@".into(),
                written: None,
                original: None
            }]),
        ]
    );
    let interrupt = session.interrupt();
    assert!(interrupt[0].contains(r#""turnId":"u1""#));

    let done = session.handle(
        r#"{"method":"turn/completed","params":{"threadId":"t1","turn":{"id":"u1","status":"failed","error":{"message":"boom"}}}}"#,
    );
    assert_eq!(
        done.events,
        vec![Event::TurnDone {
            status: "failed".into(),
            error: Some("boom".into())
        }]
    );
    assert!(!session.busy());
    assert!(session.interrupt().is_empty());
}

#[test]
fn add_and_delete_carry_raw_contents_including_trailing_whitespace() {
    let changes = file_changes(&Json::parse(r#"{"changes":[{"path":"a","kind":{"type":"add"},"diff":"+new\n \n"},{"path":"b","kind":{"type":"delete"},"diff":"---old\r\n "}]}"#).unwrap());
    assert_eq!(changes[0].diff, "++new\n+ \n");
    assert_eq!(changes[0].written.as_deref(), Some("+new\n \n"));
    assert_eq!(changes[1].diff, "----old\r\n- ");
    assert_eq!(changes[1].original.as_deref(), Some("---old\r\n "));
}

#[test]
fn approvals_carry_the_request_and_the_pending_changes() {
    let mut session = opened();
    ready(&mut session);
    session.handle(r#"{"method":"item/started","params":{"item":{"type":"fileChange","id":"f","status":"inProgress","changes":[{"path":"b.rs","kind":{"type":"add"},"diff":"x"}]}}}"#);
    let files = session.handle(
        r#"{"id":"r1","method":"item/fileChange/requestApproval","params":{"itemId":"f","reason":"outside"}}"#,
    );
    let Some(Event::Approval(approval)) = files.events.first() else {
        panic!("{files:?}");
    };
    assert_eq!(approval.id, Json::String("r1".into()));
    assert_eq!(
        approval.what,
        ApprovalKind::Files {
            reason: Some("outside".into()),
            changes: vec![FileChange {
                path: "b.rs".into(),
                kind: "add".into(),
                diff: "+x".into(),
                written: Some("x".into()),
                original: Some(String::new())
            }]
        }
    );
    assert_eq!(
        decision(&approval.id, Decision::Allow),
        r#"{"id":"r1","result":{"decision":"accept"}}"#
    );

    let command = session.handle(
        r#"{"id":7,"method":"item/commandExecution/requestApproval","params":{"itemId":"c","command":"rm -rf x"}}"#,
    );
    let Some(Event::Approval(approval)) = command.events.first() else {
        panic!("{command:?}");
    };
    assert!(
        matches!(&approval.what, ApprovalKind::Command { command, .. } if command == "rm -rf x")
    );
    assert_eq!(
        decision(&approval.id, Decision::Deny),
        r#"{"id":7,"result":{"decision":"decline"}}"#
    );
}

#[test]
fn unknown_server_requests_are_refused_and_errors_reported() {
    let mut session = opened();
    let other = session.handle(r#"{"id":9,"method":"item/tool/call","params":{}}"#);
    assert!(other.events.is_empty());
    assert!(other.send[0].contains(r#""id":9"#) && other.send[0].contains("-32601"));

    let retry = session.handle(
        r#"{"method":"error","params":{"willRetry":true,"error":{"message":"Reconnecting... 2/5","additionalDetails":"502 Bad Gateway"}}}"#,
    );
    assert_eq!(
        retry.events,
        vec![Event::Retrying(
            "Reconnecting... 2/5：502 Bad Gateway".into()
        )]
    );
    let fatal = session
        .handle(r#"{"method":"error","params":{"willRetry":false,"error":{"message":"quota"}}}"#);
    assert_eq!(fatal.events, vec![Event::Error("quota".into())]);

    let failed = session.handle(r#"{"id":2,"error":{"code":1,"message":"no auth"}}"#);
    assert_eq!(failed.events, vec![Event::OpenFailed("no auth".into())]);
}

/// 真的启动本机的 `codex app-server`，等到会话建立（不提问，不耗额度）。需要装好并登录 Codex：
/// `cargo test -p winc-agent -- --ignored codex_starts`。
#[test]
#[ignore = "需要本机的 codex"]
fn codex_starts_and_opens_a_thread() {
    let dir = std::env::temp_dir();
    let codex = crate::chat::Chat::start(
        crate::chat::Backend::Codex,
        &dir,
        &Default::default(),
        None,
        || {},
    )
    .expect("start codex");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        match codex.try_recv() {
            Some(Event::Ready { model }) => {
                assert!(!model.is_empty());
                return;
            }
            Some(Event::Exited(error)) => panic!("exited: {error:?}"),
            Some(Event::Error(error) | Event::OpenFailed(error)) => panic!("error: {error}"),
            _ => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
    panic!("no thread within 30s");
}

#[test]
fn models_are_listed_and_settings_go_with_each_turn() {
    let mut session = opened();
    ready(&mut session);
    // 第 3 个请求是 model/list。
    let listed = session.handle(
        r#"{"id":3,"result":{"data":[{"model":"gpt-a","displayName":"GPT A","description":"d","hidden":false,"isDefault":true,"defaultReasoningEffort":"medium","supportedReasoningEfforts":[{"reasoningEffort":"low","description":""},{"reasoningEffort":"high","description":""}]},{"model":"secret","hidden":true}],"nextCursor":null}}"#,
    );
    let Some(Event::Models(models)) = listed.events.first() else {
        panic!("{listed:?}");
    };
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "gpt-a");
    assert_eq!(models[0].efforts, ["low", "high"]);
    assert_eq!(models[0].default_effort.as_deref(), Some("medium"));

    let settings = crate::chat::Settings {
        mode: Some("full-access".into()),
        model: Some("gpt-a".into()),
        effort: Some("high".into()),
    };
    assert!(Protocol::configure(&mut session, &settings).is_empty());
    let sent = session.ask(vec![Input::Text("hi".into())]);
    let turn = &sent[0];
    assert!(turn.contains(r#""model":"gpt-a""#));
    assert!(turn.contains(r#""effort":"high""#));
    assert!(turn.contains(r#""approvalPolicy":"never""#));
    assert!(turn.contains(r#""type":"dangerFullAccess""#));
    assert!(
        turn.contains(r#""collaborationMode":{"mode":"default""#),
        "{turn}"
    );
}

#[test]
fn plan_mode_turns_on_codex_plan_collaboration() {
    let mut session = opened();
    ready(&mut session);
    let settings = crate::chat::Settings {
        mode: Some("plan".into()),
        ..Default::default()
    };
    Protocol::configure(&mut session, &settings);
    let turn = &session.ask(vec![Input::Text("hi".into())])[0];
    // 没选模型时用会话的模型（ready 里是 gpt-x）。
    assert!(
        turn.contains(r#""collaborationMode":{"mode":"plan","settings":{"developer_instructions":null,"model":"gpt-x","reasoning_effort":null}}"#),
        "{turn}"
    );
    assert!(turn.contains(r#""type":"readOnly""#));
}

#[test]
fn resuming_lists_history_and_plans_and_sessions_come_through() {
    let mut session = Session::default();
    let sent = session.opening(Path::new("F:/w"), Some("th1"));
    assert!(sent[2].contains("\"thread/resume\"") && sent[2].contains("\"th1\""));
    let reply = r#"{"id":2,"result":{"model":"gpt","thread":{"id":"th1","turns":[{"items":[{"type":"userMessage","content":[{"type":"text","text":"问"}]},{"type":"commandExecution","command":"ls"},{"type":"agentMessage","text":"答"}]}]}}}"#;
    let events = session.handle(reply).events;
    assert!(events.contains(&Event::History(vec![
        Past::User("问".into()),
        Past::Step("$ ls".into()),
        Past::Assistant("答".into()),
    ])));
    let plan = r#"{"method":"turn/plan/updated","params":{"plan":[{"step":"a","status":"inProgress"},{"step":"b","status":"pending"}]}}"#;
    let Event::Plan(steps) = &session.handle(plan).events[0] else {
        panic!("plan");
    };
    assert_eq!(steps[0].status, StepStatus::Active);
    let list = session.sessions(Path::new("F:/w"));
    assert!(list[0].contains("\"thread/list\""));
    let id = session.next_id;
    let reply = format!(
        r#"{{"id":{id},"result":{{"data":[{{"id":"x","preview":"第一行\n第二行","name":null,"updatedAt":5,"parentThreadId":null}},{{"id":"sub","preview":"子","updatedAt":6,"parentThreadId":"x"}}]}}}}"#
    );
    assert_eq!(
        session.handle(&reply).events,
        vec![Event::Sessions(vec![SessionInfo {
            id: "x".into(),
            title: "第一行".into(),
            updated: 5
        }])]
    );
}

#[test]
fn reasoning_and_user_input_requests() {
    let mut session = opened();
    ready(&mut session);
    let sent = session.ask(vec![Input::Text("hi".into())]);
    assert!(sent[0].contains(r#""summary":"auto""#));
    let mut events = Vec::new();
    for line in [
        r#"{"method":"item/started","params":{"item":{"type":"reasoning","id":"r1","summary":[],"content":[]}}}"#,
        r#"{"method":"item/reasoning/summaryTextDelta","params":{"itemId":"r1","delta":"look","summaryIndex":0}}"#,
        r#"{"method":"item/reasoning/summaryPartAdded","params":{"itemId":"r1","summaryIndex":1}}"#,
        r#"{"method":"item/completed","params":{"item":{"type":"reasoning","id":"r1","summary":[],"content":[]}}}"#,
    ] {
        events.extend(session.handle(line).events);
    }
    assert_eq!(
        events,
        vec![
            Event::Thinking(String::new()),
            Event::Thinking("look".into()),
            Event::Thinking("\n\n".into()),
            Event::ThinkingDone,
        ]
    );
    let asked = session.handle(
        r#"{"id":7,"method":"item/tool/requestUserInput","params":{"threadId":"t1","turnId":"u","itemId":"i","isBlocking":true,"questions":[{"id":"color","header":"Color","question":"Which?","isOther":false,"isSecret":false,"options":[{"label":"Red","description":""}]},{"id":"name","header":"Name","question":"Name?","isOther":false,"isSecret":false,"options":null}]}}"#,
    );
    let Some(Event::Question(question)) = asked.events.first() else {
        panic!("{asked:?}");
    };
    assert!(!question.items[0].other && question.items[1].other);
    let reply = session.answer(
        &question.id,
        Some(vec![vec!["Red".into()], vec!["Ann".into()]]),
    );
    assert_eq!(
        reply[0],
        r#"{"id":7,"result":{"answers":{"color":{"answers":["Red"]},"name":{"answers":["Ann"]}}}}"#
    );
}

#[test]
fn async_questions_are_answered_by_steering_the_turn() {
    let mut session = opened();
    ready(&mut session);
    session.ask(vec![Input::Text("ask me".into())]);
    session.handle(r#"{"method":"turn/started","params":{"turn":{"id":"u1"}}}"#);
    let said = session.handle(
        r#"{"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m","text":"Red or blue?","delivery":"async","questions":[{"title":"Red or blue?","options":["Red","Blue"]}]}}}"#,
    );
    let Some(Event::Question(question)) = said.events.get(1) else {
        panic!("{said:?}");
    };
    assert_eq!(question.id, Json::Null);
    assert_eq!(question.items[0].options[1].label, "Blue");
    let sent = session.answer(&question.id, Some(vec![vec!["Blue".into()]]));
    assert!(sent[0].contains(r#""method":"turn/steer""#), "{}", sent[0]);
    assert!(sent[0].contains(r#""expectedTurnId":"u1""#) && sent[0].contains(r#""text":"Blue""#));
    // 这一轮结束了就另起一轮；跳过不发东西。
    session.handle(r#"{"method":"turn/completed","params":{"turn":{"status":"completed"}}}"#);
    let sent = session.answer(&Json::Null, Some(vec![vec!["Red".into()]]));
    assert!(sent[0].contains(r#""method":"turn/start""#), "{}", sent[0]);
    assert!(session.answer(&Json::Null, None).is_empty());
}

#[test]
fn hints_are_single_line_and_unique_across_turns() {
    let mut s = opened();
    ready(&mut s);
    for (method, expected) in [
        ("warning", Event::Hint("a b".into())),
        ("configWarning", Event::Hint("configWarning".into())),
        ("deprecationNotice", Event::Hint("deprecationNotice".into())),
        ("model/rerouted", Event::ModelRerouted("actual".into())),
        (
            "mcpServer/startupStatus/updated",
            Event::McpStartupFailed("srv: offline".into()),
        ),
    ] {
        let line = format!(
            r#"{{"method":"{method}","params":{{"message":"a\nb","summary":"{method}","toModel":"actual","name":"srv","status":"failed","error":"offline"}}}}"#
        );
        assert_eq!(s.handle(&line).events, [expected]);
        s.handle(r#"{"method":"turn/started","params":{"turn":{"id":"next"}}}"#);
        assert!(s.handle(&line).events.is_empty());
    }
    assert!(s.handle(r#"{"method":"mcpServer/startupStatus/updated","params":{"status":"ready","name":"ok"}}"#).events.is_empty());
}

#[test]
fn inline_review_tracks_a_turn_and_reports_findings() {
    let mut s = opened();
    assert!(s.review().is_none());
    ready(&mut s);
    let request = Json::parse(&s.review().unwrap()).unwrap();
    assert_eq!(
        request.get("method").and_then(Json::as_str),
        Some("review/start")
    );
    assert_eq!(
        request.get("params"),
        Json::parse(
            r#"{"threadId":"t1","delivery":"inline","target":{"type":"uncommittedChanges"}}"#
        )
        .as_ref()
    );
    assert!(s.busy() && s.review().is_none());
    s.handle(r#"{"id":4,"result":{"turn":{"id":"review"}}}"#);
    assert_eq!(s.turn.as_deref(), Some("review"));
    for (kind, done) in [("enteredReviewMode", false), ("exitedReviewMode", true)] {
        let line = format!(
            r#"{{"method":"item/completed","params":{{"item":{{"type":"{kind}","review":"details"}}}}}}"#
        );
        assert_eq!(
            s.handle(&line).events,
            [Event::Review {
                done,
                text: "details".into()
            }]
        );
    }
    s.handle(
        r#"{"method":"turn/completed","params":{"turn":{"id":"review","status":"completed"}}}"#,
    );
    assert!(!s.busy());
}

#[test]
fn manual_compaction_accepts_both_completion_formats() {
    let mut s = opened();
    ready(&mut s);
    let req = Json::parse(&s.compact_context().unwrap()).unwrap();
    assert_eq!(
        req.get("method").and_then(Json::as_str),
        Some("thread/compact/start")
    );
    assert_eq!(
        req.get("params"),
        Json::parse(r#"{"threadId":"t1"}"#).as_ref()
    );
    assert!(s.compact_context().is_none());
    s.handle(r#"{"id":4,"result":{}}"#);
    assert!(!s.busy());
    assert_eq!(s.handle(r#"{"method":"item/started","params":{"turnId":"a","item":{"type":"contextCompaction","id":"c"}}}"#).events,[Event::Compaction(false)]);
    assert_eq!(s.handle(r#"{"method":"item/completed","params":{"turnId":"a","item":{"type":"contextCompaction","id":"c"}}}"#).events,[Event::Compaction(true)]);
    assert!(
        s.handle(r#"{"method":"thread/compacted","params":{"turnId":"a"}}"#)
            .events
            .is_empty()
    );
    assert_eq!(
        s.handle(r#"{"method":"thread/compacted","params":{"turnId":"b"}}"#)
            .events,
        [Event::Compaction(true)]
    );
}

#[test]
fn additional_tools_track_ids_without_echoing_binary_or_prompt_data() {
    use crate::chat::ToolAction;
    let mut s = opened();
    for (kind, expected) in [
        ("imageView", ToolAction::ImageView("a.png".into())),
        (
            "imageGeneration",
            ToolAction::ImageGeneration("b.png".into()),
        ),
        ("hookPrompt", ToolAction::HookPrompt),
        ("dynamicToolCall", ToolAction::Dynamic("lookup".into())),
        ("sleep", ToolAction::Sleep(250)),
    ] {
        for stage in ["started", "completed"] {
            let line = format!(
                r#"{{"method":"item/{stage}","params":{{"item":{{"type":"{kind}","id":"i","durationMs":250,"path":"a.png","savedPath":"b.png","tool":"lookup","result":"binary"}}}}}}"#
            );
            let out = s.handle(&line);
            let [
                Event::ToolActivity {
                    id,
                    action,
                    outcome,
                },
            ] = out.events.as_slice()
            else {
                panic!("{kind}")
            };
            assert_eq!(id, "i");
            assert_eq!(action, &expected);
            assert_eq!(outcome.is_some(), stage == "completed");
            assert!(outcome.as_ref().is_none_or(|o| o.output.is_empty()));
        }
    }
}

#[test]
fn mcp_form_answers_preserve_keys_ids_and_choices() {
    let mut s = opened();
    let line = r#"{"id":"x","method":"mcpServer/elicitation/request","params":{"mode":"form","serverName":"docs","message":"Publish?","requestedSchema":{"type":"object","properties":{"name":{"type":"string"},"color":{"type":"string","enum":["red","blue"]}},"required":["name"]}}}"#;
    let out = s.handle(line);
    let [Event::Question(q)] = out.events.as_slice() else {
        panic!()
    };
    assert!(out.send.is_empty());
    assert_eq!(q.items[0].options[1].label, "blue");
    assert!(q.items[1].other && q.items[1].header.contains("docs"));
    let reply = s.answer(&q.id, Some(vec![vec!["blue".into()], vec!["Ada".into()]]));
    assert_eq!(
        Json::parse(&reply[0]),
        Json::parse(
            r#"{"id":"x","result":{"action":"accept","content":{"color":"blue","name":"Ada"},"_meta":null}}"#
        )
    );
    assert!(s.answer(&q.id, None).is_empty());
    s.handle(line);
    assert!(s.answer(&q.id, None)[0].contains(r#""action":"cancel""#));
    s.handle(line);
    assert!(s.interrupt()[0].contains(r#""action":"cancel""#));
    s.handle(line);
    s.handle(r#"{"method":"serverRequest/resolved","params":{"requestId":"x"}}"#);
    assert!(s.answer(&q.id, None).is_empty());
}

#[test]
fn unsupported_elicitations_decline_the_entire_request() {
    let mut s = opened();
    for (mode, field) in [
        ("url", r#"{"type":"string"}"#),
        ("form", r#"{"type":"number"}"#),
        ("form", r#"{"type":"string","format":"password"}"#),
        ("form", r#"{"type":"string","enum":[]}"#),
    ] {
        let line = format!(
            r#"{{"id":7,"method":"mcpServer/elicitation/request","params":{{"mode":"{mode}","message":"Choose","serverName":"m","requestedSchema":{{"type":"object","properties":{{"ok":{{"type":"string"}},"other":{field}}}}}}}}}"#
        );
        let out = s.handle(&line);
        assert_eq!(out.events, [Event::ElicitationUnsupported]);
        assert_eq!(
            Json::parse(&out.send[0]),
            Json::parse(r#"{"id":7,"result":{"action":"decline","content":null,"_meta":null}}"#)
        );
    }
}
