use super::*;

fn session() -> Session {
    Session::default()
}

#[test]
fn a_question_is_one_user_line() {
    let mut s = session();
    let opening = s.opening(Path::new("F:/w"), None);
    assert_eq!(opening.len(), 1);
    assert!(opening[0].contains(r#""subtype":"initialize""#));
    let sent = s.ask(vec![
        Input::Text("看看这个".into()),
        Input::Image("F:/a.png".into()),
    ]);
    assert_eq!(sent.len(), 1);
    let line = Json::parse(&sent[0]).unwrap();
    assert_eq!(field(&line, "type"), "user");
    let text = &blocks(&line)[0];
    assert_eq!(field(text, "type"), "text");
    assert!(field(text, "text").contains("看看这个") && field(text, "text").contains("a.png"));
    assert!(s.busy());
}

#[test]
fn a_turn_streams_text_tools_and_the_result() {
    let mut s = session();
    s.ask(vec![Input::Text("hi".into())]);
    let lines = [
        r#"{"type":"system","subtype":"hook_started"}"#,
        r#"{"type":"system","subtype":"init","model":"claude-opus-5-5","cwd":"F:\\w"}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"thinking"}}}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"hmm"}}}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_stop"}}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"PowerShell","input":{"command":"echo hi"}}]}}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t2","name":"Read","input":{"file_path":"src/a.rs"}}]}}"#,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"hi","is_error":false}]}}"#,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","content":"x","is_error":true}]}}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"text"}}}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"O"}}}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"K"}}}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_stop"}}"#,
        r#"{"type":"result","subtype":"success","is_error":false,"result":"OK"}"#,
    ];
    let events: Vec<Event> = lines.iter().flat_map(|l| s.handle(l).events).collect();
    assert_eq!(
        events,
        vec![
            Event::Ready {
                model: "claude-opus-5-5".into()
            },
            Event::Thinking(String::new()),
            Event::Thinking("hmm".into()),
            Event::ThinkingDone,
            Event::CommandDone {
                command: "echo hi".into(),
                exit: None,
                status: "completed".into(),
                output: "hi".into()
            },
            Event::Step {
                text: "Read src/a.rs".into(),
                ok: false,
                output: "x".into()
            },
            Event::Text("O".into()),
            Event::Text("K".into()),
            Event::MessageDone,
            Event::TurnDone {
                status: "completed".into(),
                error: None
            },
        ]
    );
    assert!(!s.busy());
    assert!(s.interrupt().is_empty());
}

#[test]
fn permission_requests_round_trip() {
    let mut s = session();
    s.ask(vec![Input::Text("edit".into())]);
    let asked = s.handle(
        r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Edit","input":{"file_path":"a.rs","old_string":"x","new_string":"y"}}}"#,
    );
    let Some(Event::Approval(approval)) = asked.events.first() else {
        panic!("{asked:?}");
    };
    assert_eq!(
        approval.what,
        ApprovalKind::Files {
            reason: None,
            changes: vec![FileChange {
                path: "a.rs".into(),
                kind: "update".into(),
                diff: "-x\n+y".into(),
                written: None,
                original: None
            }]
        }
    );
    let allow = s.approve(&approval.id, Decision::Allow);
    let reply = Json::parse(&allow[0]).unwrap();
    let response = reply.get("response").unwrap();
    assert_eq!(field(&reply, "type"), "control_response");
    assert_eq!(field(response, "request_id"), "r1");
    let inner = response.get("response").unwrap();
    assert_eq!(field(inner, "behavior"), "allow");
    assert_eq!(field(inner.get("updatedInput").unwrap(), "new_string"), "y");

    let command = s.handle(
        r#"{"type":"control_request","request_id":"r2","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"rm x","description":"clean"}}}"#,
    );
    let Some(Event::Approval(approval)) = command.events.first() else {
        panic!("{command:?}");
    };
    assert_eq!(
        approval.what,
        ApprovalKind::Command {
            command: "rm x".into(),
            reason: Some("clean".into())
        }
    );
    let deny = s.approve(&approval.id, Decision::Deny);
    assert!(deny[0].contains(r#""behavior":"deny""#));

    let fetch = s.handle(
        r#"{"type":"control_request","request_id":"r3","request":{"subtype":"can_use_tool","tool_name":"WebFetch","input":{"url":"https://x"}}}"#,
    );
    assert!(matches!(
        &fetch.events[0],
        Event::Approval(Approval { what: ApprovalKind::Tool { name, detail }, .. })
            if name == "WebFetch" && detail == "https://x"
    ));
}

#[test]
fn interrupts_and_unknown_control_requests() {
    let mut s = session();
    s.ask(vec![Input::Text("long".into())]);
    let stop = s.interrupt();
    assert!(stop[0].contains(r#""subtype":"interrupt""#));
    let other = s.handle(
        r#"{"type":"control_request","request_id":"h1","request":{"subtype":"hook_callback"}}"#,
    );
    assert!(other.events.is_empty());
    assert!(other.send[0].contains(r#""subtype":"error""#) && other.send[0].contains("h1"));
    let failed =
        s.handle(r#"{"type":"result","subtype":"error_during_execution","is_error":true}"#);
    assert_eq!(
        failed.events,
        vec![Event::TurnDone {
            status: "failed".into(),
            error: Some("error_during_execution".into())
        }]
    );
}

#[test]
fn writing_to_an_existing_empty_file_is_an_update() {
    let mut change = FileChange {
        path: "empty".into(),
        kind: "add".into(),
        written: None,
        original: None,
        diff: String::new(),
    };
    apply_result(
        &mut change,
        &Json::parse(r#"{"type":"update","originalFile":""}"#).unwrap(),
    );
    assert_eq!(change.kind, "update");
    assert_eq!(change.original.as_deref(), Some(""));
}

#[test]
fn edits_carry_the_original_file_and_the_real_patch() {
    let mut s = session();
    s.ask(vec![Input::Text("edit".into())]);
    s.handle(r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"e1","name":"Edit","input":{"file_path":"a.txt","old_string":"beta","new_string":"gamma"}}]}}"#);
    let done = s.handle(
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"e1","content":"ok"}]},"tool_use_result":{"filePath":"F:\\w\\a.txt","originalFile":"alpha\nbeta\n","structuredPatch":[{"oldStart":1,"oldLines":2,"newStart":1,"newLines":2,"lines":[" alpha","-beta","+gamma"]}]}}"#,
    );
    assert_eq!(
        done.events,
        vec![Event::Files(vec![FileChange {
            path: "F:\\w\\a.txt".into(),
            kind: "update".into(),
            diff: "@@ -1,2 +1,2 @@\n alpha\n-beta\n+gamma".into(),
            written: None,
            original: Some("alpha\nbeta\n".into())
        }])]
    );
    s.handle(r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"w1","name":"Write","input":{"file_path":"b.txt","content":"hi"}}]}}"#);
    let created = s.handle(
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"w1","content":"ok"}]},"tool_use_result":{"type":"create","filePath":"b.txt","content":"hi","structuredPatch":[],"originalFile":null}}"#,
    );
    let Event::Files(changes) = &created.events[0] else {
        panic!("{created:?}");
    };
    assert_eq!(changes[0].kind, "add");
    assert_eq!(changes[0].written.as_deref(), Some("hi"));
    assert_eq!(changes[0].original.as_deref(), Some(""));
}

#[test]
fn settings_and_the_model_list_use_control_requests() {
    let mut s = session();
    let settings = crate::chat::Settings {
        mode: Some("plan".into()),
        model: Some("sonnet".into()),
        effort: Some("high".into()),
    };
    let sent = s.configure(&settings);
    assert_eq!(sent.len(), 3);
    assert!(
        sent[0].contains(r#""subtype":"set_permission_mode""#)
            && sent[0].contains(r#""mode":"plan""#)
    );
    assert!(
        sent[1].contains(r#""subtype":"set_model""#) && sent[1].contains(r#""model":"sonnet""#)
    );
    assert!(sent[2].contains(r#""effortLevel":"high""#));
    assert!(s.configure(&crate::chat::Settings::default()).is_empty());

    let init = s.handle(
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"winc-init","response":{"models":[{"value":"default","displayName":"Default","description":"Opus","supportedEffortLevels":["low","high"]},{"value":"haiku","displayName":"Haiku","description":"Fast"}],"current_permission_mode":"default"}}}"#,
    );
    let Some(Event::Models(models)) = init.events.first() else {
        panic!("{init:?}");
    };
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].efforts, ["low", "high"]);
    assert!(models[0].is_default && !models[1].is_default);
    assert_eq!(init.events[1], Event::Mode("default".into()));
    let failed = s.handle(
        r#"{"type":"control_response","response":{"subtype":"error","request_id":"winc-3","error":"bad model"}}"#,
    );
    assert_eq!(failed.events, vec![Event::Error("bad model".into())]);
}

#[test]
fn todos_tasks_and_sub_agents_become_plan_and_agent_events() {
    use crate::chat::{PlanStep, StepStatus};
    let mut s = Session::default();
    let todo = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"TodoWrite","input":{"todos":[{"content":"读代码","status":"completed"},{"content":"改代码","status":"in_progress"}]}}]}}"#;
    let events = s.handle(todo).events;
    assert_eq!(
        events,
        vec![Event::Plan(vec![
            PlanStep {
                text: "读代码".into(),
                status: StepStatus::Done
            },
            PlanStep {
                text: "改代码".into(),
                status: StepStatus::Active
            },
        ])]
    );
    // TaskCreate 依次编号，TaskUpdate 按编号改。
    let create = |id: &str, subject: &str| {
        format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"{id}","name":"TaskCreate","input":{{"subject":"{subject}"}}}}]}}}}"#
        )
    };
    s.handle(&create("c1", "一"));
    s.handle(&create("c2", "二"));
    let update = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"u1","name":"TaskUpdate","input":{"taskId":"2","status":"completed"}}]}}"#;
    let Event::Plan(plan) = &s.handle(update).events[0] else {
        panic!("plan");
    };
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[1].status, StepStatus::Done);
    assert_eq!(plan[0].status, StepStatus::Pending);
    // 子代理：调用时开始，结果来时结束。
    let agent = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"a1","name":"Agent","input":{"description":"查调用方","prompt":"…"}}]}}"#;
    assert_eq!(
        s.handle(agent).events,
        vec![Event::SubAgent {
            id: "a1".into(),
            title: "查调用方".into(),
            done: None
        }]
    );
    let result = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a1","content":"找到了"}]}}"#;
    let events = s.handle(result).events;
    assert_eq!(
        events[0],
        Event::SubAgent {
            id: "a1".into(),
            title: "查调用方".into(),
            done: Some(true)
        }
    );
}

#[test]
fn user_text_skips_tool_results_meta_and_command_output() {
    let user = |content: &str| {
        Json::parse(&format!(
            r#"{{"type":"user","message":{{"content":{content}}}}}"#
        ))
        .unwrap()
    };
    assert_eq!(user_text(&user(r#""你好""#)).as_deref(), Some("你好"));
    assert_eq!(
        user_text(&user(r#"[{"type":"text","text":"看看"}]"#)).as_deref(),
        Some("看看")
    );
    assert_eq!(
        user_text(&user(r#"[{"type":"tool_result","content":"x"}]"#)),
        None
    );
    assert_eq!(
        user_text(&user(r#""<command-name>/clear</command-name>""#)),
        None
    );
}

#[test]
#[ignore = "读本机的 Claude Code 会话文件"]
fn lists_this_machines_sessions() {
    let list = sessions(Path::new("F:\\project\\Winc"));
    assert!(!list.is_empty());
    for s in list.iter().take(5) {
        println!("{} {} {}", s.updated, s.id, s.title);
    }
    let past = history(Path::new("F:\\project\\Winc"), &list[0].id);
    println!("history items: {}", past.len());
}

#[test]
fn always_allow_hands_back_claudes_suggested_rules() {
    let mut s = session();
    let asked = s.handle(
        r#"{"type":"control_request","request_id":"r9","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"git status"},"permission_suggestions":[{"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"git status"}],"behavior":"allow","destination":"localSettings"}]}}"#,
    );
    let Some(Event::Approval(approval)) = asked.events.first() else {
        panic!("{asked:?}");
    };
    assert_eq!(approval.remember, Remember::Always);
    let reply = s.approve(&approval.id, Decision::AllowAndRemember);
    assert!(reply[0].contains("updatedPermissions"), "{}", reply[0]);
    // 没有建议的不能记住；只允许一次时不带规则。
    let plain = s.handle(
        r#"{"type":"control_request","request_id":"r10","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"}}}"#,
    );
    let Some(Event::Approval(approval)) = plain.events.first() else {
        panic!("{plain:?}");
    };
    assert_eq!(approval.remember, Remember::No);
    assert!(!s.approve(&approval.id, Decision::Allow)[0].contains("updatedPermissions"));
}

#[test]
fn thinking_streams_between_start_and_stop() {
    let mut s = session();
    let event = |e: &str| format!(r#"{{"type":"stream_event","event":{e}}}"#);
    let mut events = Vec::new();
    for e in [
        r#"{"type":"content_block_start","content_block":{"type":"thinking","thinking":""}}"#,
        r#"{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"factor it"}}"#,
        r#"{"type":"content_block_delta","delta":{"type":"signature_delta","signature":"x"}}"#,
        r#"{"type":"content_block_stop"}"#,
    ] {
        events.extend(s.handle(&event(e)).events);
    }
    assert_eq!(
        events,
        vec![
            Event::Thinking(String::new()),
            Event::Thinking("factor it".into()),
            Event::ThinkingDone,
        ]
    );
}

#[test]
fn ask_user_question_hands_the_answers_back_in_the_input() {
    let mut s = session();
    let asked = s.handle(
        r#"{"type":"control_request","request_id":"q1","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Which color?","header":"Color","multiSelect":false,"options":[{"label":"Red","description":"r"},{"label":"Blue","description":"b"}]}]}}}"#,
    );
    let Some(Event::Question(question)) = asked.events.first() else {
        panic!("{asked:?}");
    };
    let item = &question.items[0];
    assert_eq!(
        (item.header.as_str(), item.question.as_str()),
        ("Color", "Which color?")
    );
    assert_eq!(item.options[1].label, "Blue");
    assert!(item.other && !item.multi);
    let reply = s.answer(&question.id, Some(vec![vec!["Blue".into()]]));
    assert!(reply[0].contains(r#""behavior":"allow""#), "{}", reply[0]);
    assert!(
        reply[0].contains(r#""answers":{"Which color?":"Blue"}"#),
        "{}",
        reply[0]
    );
    assert!(reply[0].contains(r#""questions":"#), "{}", reply[0]);
    // 不回答是拒绝。
    s.handle(
        r#"{"type":"control_request","request_id":"q2","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[]}}}"#,
    );
    let reply = s.answer(&Json::String("q2".into()), None);
    assert!(reply[0].contains(r#""behavior":"deny""#), "{}", reply[0]);
}
