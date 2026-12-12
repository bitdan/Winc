//! Codex 发起的审批与提问。

use winc_config::Json;

use super::{Session, decision};
use crate::chat::{
    Approval, ApprovalKind, Decision, Event, Handled, Permission, Question, QuestionItem,
    QuestionOption, Remember,
};

#[derive(Debug)]
pub(super) struct PendingApproval {
    decisions: Vec<Decision>,
    /// 只有额外权限请求需要以完整的、已检查的权限对象答复。
    grant: Option<Json>,
}

impl Session {
    pub(super) fn clear_turn_requests(&mut self) -> Vec<String> {
        self.approvals.clear();
        self.questions.clear();
        // A discarded card must never leave the server waiting.
        self.elicitations
            .drain()
            .map(|(_, form)| super::elicitation::answer(&form, None))
            .collect()
    }

    pub(super) fn resolve_request(&mut self, params: &Json, out: &mut Handled) {
        let Some(id @ (Json::Number(_) | Json::String(_))) = params.get("requestId") else {
            return;
        };
        let key = id.compact();
        if self.approvals.remove(&key).is_some()
            || self.questions.remove(&key).is_some()
            || self.elicitations.remove(&key).is_some()
        {
            out.events.push(Event::Resolved(id.clone()));
        }
    }

    pub(super) fn server_request(
        &mut self,
        method: &str,
        id: &Json,
        params: &Json,
        out: &mut Handled,
    ) {
        let error = |code, message| {
            let error = Json::object([
                ("code", Json::Number(code)),
                ("message", Json::String(message)),
            ]);
            Json::object([("id", id.clone()), ("error", error)]).compact()
        };
        let key = id.compact();
        if !matches!(id, Json::String(_) | Json::Number(_))
            || self.approvals.contains_key(&key)
            || self.questions.contains_key(&key)
            || self.elicitations.contains_key(&key)
        {
            out.send
                .push(error(-32600.0, "Invalid or duplicate request id".into()));
            return;
        }
        if method == "mcpServer/elicitation/request" {
            self.elicit(id, params, out);
            return;
        }
        if method == "item/tool/requestUserInput" {
            self.ask_user(id, params, out);
            return;
        }

        let mut reason = params
            .get("reason")
            .and_then(Json::as_str)
            .map(str::to_owned);
        let mut grant = None;
        let mut decisions = choices(params);
        let what = match method {
            "item/commandExecution/requestApproval" => {
                // 命令之外的联网、临时权限也必须随请求显示，不隐去具体范围。
                for field in ["networkApprovalContext", "additionalPermissions"] {
                    if let Some(value) = params.get(field).filter(|v| **v != Json::Null) {
                        let note = reason.get_or_insert_default();
                        if !note.is_empty() {
                            note.push('\n');
                        }
                        note.push_str(&format!("{field} = {}", value.compact()));
                    }
                }
                ApprovalKind::Command {
                    command: params
                        .get("command")
                        .and_then(Json::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    reason,
                }
            }
            "item/fileChange/requestApproval" => {
                let item = params.get("itemId").and_then(Json::as_str).unwrap_or("");
                if let Some(root) = params.get("grantRoot").and_then(Json::as_str) {
                    reason = Some(format!(
                        "grantRoot = {root}\n{}",
                        reason.unwrap_or_default()
                    ));
                }
                ApprovalKind::Files {
                    reason,
                    changes: self.changes.get(item).cloned().unwrap_or_default(),
                }
            }
            "item/permissions/requestApproval" => {
                let Some((permissions, profile)) = params.get("permissions").and_then(profile)
                else {
                    out.send.push(permission_reply(id, None));
                    out.events.push(Event::ApprovalUnsupported);
                    return;
                };
                grant = Some(profile);
                decisions.retain(|d| matches!(d, Decision::Allow | Decision::Deny));
                ApprovalKind::Permissions {
                    permissions,
                    reason,
                }
            }
            _ => {
                out.send
                    .push(error(-32601.0, format!("Winc 不支持 {method}")));
                return;
            }
        };
        if decisions.is_empty() {
            out.send.push(if grant.is_some() {
                permission_reply(id, None)
            } else {
                error(-32602.0, "No supported approval decisions".into())
            });
            out.events.push(Event::ApprovalUnsupported);
            return;
        }
        let remember = if decisions.contains(&Decision::AllowAndRemember) {
            Remember::Session
        } else {
            Remember::No
        };
        self.approvals.insert(
            key,
            PendingApproval {
                decisions: decisions.clone(),
                grant,
            },
        );
        out.events.push(Event::Approval(Approval {
            id: id.clone(),
            what,
            remember,
            decisions,
        }));
    }

    pub(super) fn reply_to_approval(&mut self, id: &Json, choice: Decision) -> Vec<String> {
        let key = id.compact();
        if !self
            .approvals
            .get(&key)
            .is_some_and(|p| p.decisions.contains(&choice))
        {
            return Vec::new();
        }
        let grant = self.approvals.remove(&key).and_then(|p| p.grant);
        let reply = match grant {
            Some(profile) => permission_reply(id, (choice == Decision::Allow).then_some(profile)),
            None => decision(id, choice),
        };
        vec![reply]
    }

    /// `item/tool/requestUserInput`：把问题交给界面；答复是问题编号 → `{ answers: [...] }`。
    fn ask_user(&mut self, id: &Json, params: &Json, out: &mut Handled) {
        let questions = params
            .get("questions")
            .and_then(Json::as_array)
            .unwrap_or(&[]);
        // 普通输入框会显示、保留、导出答案。含保密问题的整组请求在进入界面前跳过。
        if questions.iter().any(|q| {
            q.get("isSecret")
                .is_some_and(|s| s.as_bool() != Some(false))
        }) {
            let result = Json::object([("answers", Json::object::<&str>([]))]);
            out.send
                .push(Json::object([("id", id.clone()), ("result", result)]).compact());
            out.events.push(Event::SecretSkipped);
            return;
        }
        let text = |q: &Json, key: &str| q.get(key).and_then(Json::as_str).unwrap_or("").to_owned();
        let items: Vec<QuestionItem> = (questions.iter())
            .map(|q| {
                let options: Vec<QuestionOption> = (q
                    .get("options")
                    .and_then(Json::as_array)
                    .unwrap_or(&[])
                    .iter())
                .map(|o| QuestionOption {
                    label: text(o, "label"),
                    description: text(o, "description"),
                })
                .collect();
                QuestionItem {
                    header: text(q, "header"),
                    question: text(q, "question"),
                    // 没有选项时只能自己写。
                    other: options.is_empty()
                        || q.get("isOther").and_then(Json::as_bool) == Some(true),
                    options,
                    multi: false,
                    key: text(q, "id"),
                }
            })
            .collect();
        let keys = items.iter().map(|q| q.key.clone()).collect();
        self.questions.insert(id.compact(), keys);
        out.events.push(Event::Question(Question {
            id: id.clone(),
            items,
        }));
    }
}

/// 旧服务器没有提供列表时沿用原来的三个选项。显式空列表或无法理解的规则不能扩大授权。
fn choices(params: &Json) -> Vec<Decision> {
    let Some(list) = params
        .get("availableDecisions")
        .filter(|v| **v != Json::Null)
    else {
        return vec![Decision::Allow, Decision::AllowAndRemember, Decision::Deny];
    };
    let mut choices = Vec::new();
    for item in list.as_array().unwrap_or(&[]) {
        let choice = match item.as_str() {
            Some("accept") => Decision::Allow,
            Some("acceptForSession") => Decision::AllowAndRemember,
            Some("decline") => Decision::Deny,
            Some("cancel") => Decision::Cancel,
            _ => continue,
        };
        if !choices.contains(&choice) {
            choices.push(choice);
        }
    }
    choices
}

fn permission_reply(id: &Json, grant: Option<Json>) -> String {
    let result = Json::object([
        (
            "permissions",
            grant.unwrap_or_else(|| Json::object::<&str>([])),
        ),
        ("scope", Json::String("turn".into())),
    ]);
    Json::object([("id", id.clone()), ("result", result)]).compact()
}

/// 逐层验证，展示的权限与交回的权限必须一致。未知键、特殊路径、通配规则都拒绝。
fn profile(value: &Json) -> Option<(Vec<Permission>, Json)> {
    let mut shown = Vec::new();
    let mut grant = Vec::new();
    for (key, field) in value.as_object()? {
        match (key.as_str(), field) {
            ("network" | "fileSystem", Json::Null) => continue,
            ("network", _)
                if field.as_object()?.len() == 1 && field.get("enabled")?.as_bool()? =>
            {
                shown.push(Permission::Network);
            }
            ("fileSystem", _) => file_permissions(field, &mut shown)?,
            _ => return None,
        }
        grant.push((key, field.clone()));
    }
    (!shown.is_empty()).then(|| (shown, Json::object(grant)))
}

fn file_permissions(value: &Json, shown: &mut Vec<Permission>) -> Option<()> {
    let mut add = |access: &str, path: &Json| {
        let path = path.as_str()?;
        // 服务端和界面可能使用不同的平台。没有明确根目录，或显示时会改变方向的路径不予授权。
        let rooted = path.starts_with('/')
            || path.starts_with(r"\\")
            || matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic());
        if !rooted
            || path.split(['/', '\\']).any(|part| part == "..")
            || path.chars().any(|c| {
                c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
        {
            return None;
        }
        shown.push(match access {
            "read" => Permission::Read(path.to_owned()),
            "write" => Permission::Write(path.to_owned()),
            _ => return None,
        });
        Some(())
    };
    for (key, field) in value.as_object()? {
        match (key.as_str(), field) {
            ("read" | "write", Json::Null) => {}
            ("read" | "write", _) => {
                for path in field.as_array()? {
                    add(key, path)?;
                }
            }
            ("entries", _) => {
                for entry in field.as_array()? {
                    let path = entry.get("path")?;
                    if entry.as_object()?.len() != 2
                        || path.as_object()?.len() != 2
                        || path.get("type")?.as_str()? != "path"
                    {
                        return None;
                    }
                    add(entry.get("access")?.as_str()?, path.get("path")?)?;
                }
            }
            _ => return None,
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::chat::{Permission, Remember};

    #[test]
    fn restricted_approvals_cannot_be_escalated_or_replayed() {
        let mut session = Session::default();
        let out = session.handle(
            r#"{"id":1,"method":"item/commandExecution/requestApproval","params":{"command":"ls","availableDecisions":["decline","cancel"]}}"#,
        );
        let [Event::Approval(approval)] = out.events.as_slice() else {
            panic!("{out:?}");
        };
        assert_eq!(approval.remember, Remember::No);
        assert_eq!(approval.decisions, [Decision::Deny, Decision::Cancel]);
        assert!(session.approve(&approval.id, Decision::Allow).is_empty());
        assert!(
            session
                .approve(&approval.id, Decision::AllowAndRemember)
                .is_empty()
        );
        assert_eq!(
            session.approve(&approval.id, Decision::Deny),
            [r#"{"id":1,"result":{"decision":"decline"}}"#]
        );
        assert!(session.approve(&approval.id, Decision::Deny).is_empty());
    }

    #[test]
    fn supported_choices_keep_server_order_and_cancel_is_not_decline() {
        let mut session = Session::default();
        let out = session.handle(r#"{"id":"cmd","method":"item/commandExecution/requestApproval","params":{"command":"ls","availableDecisions":["cancel",{"acceptWithExecpolicyAmendment":{}},"acceptForSession","cancel"]}}"#);
        let [Event::Approval(approval)] = out.events.as_slice() else {
            panic!("{out:?}");
        };
        assert_eq!(
            approval.decisions,
            [Decision::Cancel, Decision::AllowAndRemember]
        );
        assert_eq!(approval.remember, Remember::Session);
        assert!(session.approve(&approval.id, Decision::Deny).is_empty());
        assert_eq!(
            session.approve(&approval.id, Decision::Cancel),
            [r#"{"id":"cmd","result":{"decision":"cancel"}}"#]
        );
    }

    #[test]
    fn no_supported_choice_never_offers_a_default_grant() {
        let mut session = Session::default();
        for list in [
            r#"[]"#,
            r#"[{"acceptWithExecpolicyAmendment":{}}]"#,
            r#""accept""#,
        ] {
            let out = session.handle(&format!(
                r#"{{"id":9,"method":"item/commandExecution/requestApproval","params":{{"availableDecisions":{list}}}}}"#
            ));
            assert!(!out.events.iter().any(|e| matches!(e, Event::Approval(_))));
            assert!(out.send[0].contains(r#""error""#));
        }
    }

    #[test]
    fn resolution_uses_the_typed_request_id_for_both_kinds_of_card() {
        let mut session = Session {
            thread: Some("t".into()),
            ..Session::default()
        };
        session.handle(r#"{"id":"1","method":"item/commandExecution/requestApproval","params":{"threadId":"child","command":"ls"}}"#);
        session.handle(r#"{"id":1,"method":"item/tool/requestUserInput","params":{"questions":[{"id":"x","question":"Name?"}]}}"#);
        let out = session.handle(
            r#"{"method":"serverRequest/resolved","params":{"threadId":"t","requestId":1}}"#,
        );
        assert_eq!(out.events, [Event::Resolved(Json::Number(1.0))]);
        assert!(
            session
                .answer(&Json::Number(1.0), Some(vec![vec!["late".into()]]))
                .is_empty()
        );
        let out = session.handle(
            r#"{"method":"serverRequest/resolved","params":{"threadId":"child","requestId":"1"}}"#,
        );
        assert_eq!(out.events, [Event::Resolved(Json::String("1".into()))]);
        assert!(
            session
                .approve(&Json::String("1".into()), Decision::Allow)
                .is_empty()
        );
    }

    #[test]
    fn completing_a_turn_invalidates_pending_responses() {
        let mut session = Session::default();
        session.handle(r#"{"method":"turn/started","params":{"turn":{"id":"t"}}}"#);
        session.handle(
            r#"{"id":7,"method":"item/fileChange/requestApproval","params":{"itemId":"a"}}"#,
        );
        session.handle(r#"{"id":8,"method":"item/tool/requestUserInput","params":{"questions":[{"id":"x","question":"Name?"}]}}"#);
        session.handle(
            r#"{"method":"turn/completed","params":{"turn":{"id":"t","status":"interrupted"}}}"#,
        );
        assert!(
            session
                .approve(&Json::Number(7.0), Decision::Allow)
                .is_empty()
        );
        assert!(session.answer(&Json::Number(8.0), None).is_empty());
    }

    #[test]
    fn secret_input_is_skipped_before_it_can_reach_the_chat_or_exports() {
        let mut session = Session::default();
        let out = session.handle(r#"{"id":4,"method":"item/tool/requestUserInput","params":{"questions":[{"id":"name","question":"Name?"},{"id":"password","isSecret":true,"question":"hidden prompt","options":[{"label":"private option"}]}]}}"#);
        assert_eq!(out.send, [r#"{"id":4,"result":{"answers":{}}}"#]);
        assert_eq!(out.events, [Event::SecretSkipped]);
        assert!(
            session
                .answer(&Json::Number(4.0), Some(vec![vec!["token".into()]]))
                .is_empty()
        );
    }

    #[test]
    fn explicit_permissions_can_only_be_granted_for_this_turn() {
        let mut session = Session::default();
        let out = session.handle(r#"{"id":"p","method":"item/permissions/requestApproval","params":{"permissions":{"network":{"enabled":true},"fileSystem":{"read":["C:/src"],"write":null,"entries":[{"path":{"type":"path","path":"C:/out"},"access":"write"}]}}}}"#);
        let [Event::Approval(approval)] = out.events.as_slice() else {
            panic!("{out:?}");
        };
        assert_eq!(approval.remember, Remember::No);
        assert_eq!(approval.decisions, [Decision::Allow, Decision::Deny]);
        let ApprovalKind::Permissions { permissions, .. } = &approval.what else {
            panic!("{out:?}");
        };
        assert!(permissions.contains(&Permission::Network));
        assert!(permissions.contains(&Permission::Read("C:/src".into())));
        assert!(permissions.contains(&Permission::Write("C:/out".into())));
        assert!(
            session
                .approve(&approval.id, Decision::AllowAndRemember)
                .is_empty()
        );
        let allowed = session.approve(&approval.id, Decision::Allow);
        assert_eq!(
            Json::parse(&allowed[0]),
            Json::parse(
                r#"{"id":"p","result":{"permissions":{"network":{"enabled":true},"fileSystem":{"read":["C:/src"],"write":null,"entries":[{"path":{"type":"path","path":"C:/out"},"access":"write"}]}},"scope":"turn"}}"#
            )
        );
    }

    #[test]
    fn denial_or_an_unrecognized_profile_grants_nothing() {
        let mut session = Session::default();
        let denied = r#"{"id":5,"result":{"permissions":{},"scope":"turn"}}"#;
        for permissions in [
            r#"{"network":{"enabled":true},"future":true}"#,
            r#"{"fileSystem":{"entries":[{"path":{"type":"special","value":"root"},"access":"read"}]}}"#,
            r#"{"fileSystem":{"write":["C:/src"],"unrecognized":true}}"#,
            r#"{"network":{"enabled":"true"}}"#,
            r#"{"fileSystem":{"read":[""]}}"#,
            r#"{"fileSystem":{"read":["../secrets"]}}"#,
            r#"{"fileSystem":{"write":["C:/folder/\u202etxt"]}}"#,
            r#"{}"#,
        ] {
            let out = session.handle(&format!(r#"{{"id":5,"method":"item/permissions/requestApproval","params":{{"permissions":{permissions}}}}}"#));
            assert_eq!(out.send, [denied]);
            assert!(!out.events.iter().any(|e| matches!(e, Event::Approval(_))));
        }
        let out = session.handle(r#"{"id":5,"method":"item/permissions/requestApproval","params":{"permissions":{"network":{"enabled":true},"fileSystem":null}}}"#);
        assert!(out.send.is_empty());
        assert_eq!(
            session.approve(&Json::Number(5.0), Decision::Deny),
            [denied]
        );
    }
}
