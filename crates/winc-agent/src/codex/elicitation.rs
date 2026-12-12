//! MCP form requests share the question card but use a typed RPC response.

use super::{Event, Handled, Json, Question, QuestionItem, QuestionOption, Session};

impl Session {
    pub(super) fn elicit(&mut self, id: &Json, params: &Json, out: &mut Handled) {
        if let Some(question) = form(id, params) {
            self.elicitations.insert(id.compact(), question.clone());
            out.events.push(Event::Question(question));
        } else {
            out.send.push(reply(id, "decline", Json::Null));
            out.events.push(Event::ElicitationUnsupported);
        }
    }
}

fn text<'a>(object: &'a Json, key: &str) -> Option<&'a str> {
    object.get(key)?.as_str().filter(|s| !s.trim().is_empty())
}

fn form(id: &Json, params: &Json) -> Option<Question> {
    let schema = params.get("requestedSchema")?;
    if text(params, "mode")? != "form" || text(schema, "type")? != "object" {
        return None;
    }
    let server = text(params, "serverName")?;
    let message = text(params, "message")?;
    let fields = schema.get("properties")?.as_object()?;
    if fields.is_empty()
        || schema
            .as_object()?
            .keys()
            .any(|key| !matches!(key.as_str(), "$schema" | "type" | "properties" | "required"))
    {
        return None;
    }
    if let Some(required) = schema.get("required") {
        for key in required.as_array()? {
            fields.get(key.as_str()?)?;
        }
    }
    let mut items = Vec::new();
    for (key, field) in fields {
        // No hidden input, validation constraints, nested data or implicit defaults.
        if key.trim().is_empty()
            || text(field, "type")? != "string"
            || field
                .as_object()?
                .keys()
                .any(|k| !matches!(k.as_str(), "type" | "title" | "description" | "enum"))
        {
            return None;
        }
        let mut options = Vec::new();
        if let Some(values) = field.get("enum") {
            for value in values.as_array()? {
                let label = value.as_str()?.trim();
                if label.is_empty() || Some(label) != value.as_str() {
                    return None;
                }
                options.push(QuestionOption {
                    label: label.to_owned(),
                    description: String::new(),
                });
            }
            if options.is_empty() {
                return None;
            }
        }
        let title = text(field, "title").unwrap_or(key);
        let mut question = format!("{message}\n{title}");
        if let Some(detail) = text(field, "description") {
            question.push_str(&format!(" — {detail}"));
        }
        items.push(QuestionItem {
            header: format!("MCP · {server} / {key}"),
            question,
            other: options.is_empty(),
            options,
            multi: false,
            key: key.clone(),
        });
    }
    Some(Question {
        id: id.clone(),
        items,
    })
}

fn reply(id: &Json, action: &str, content: Json) -> String {
    let result = Json::object([
        ("action", Json::String(action.into())),
        ("content", content),
        ("_meta", Json::Null),
    ]);
    Json::object([("id", id.clone()), ("result", result)]).compact()
}

pub(super) fn answer(form: &Question, answers: Option<Vec<Vec<String>>>) -> String {
    let Some(answers) = answers else {
        return reply(&form.id, "cancel", Json::Null);
    };
    let mut content = std::collections::BTreeMap::new();
    if answers.len() == form.items.len() {
        for (item, answer) in form.items.iter().zip(answers) {
            let [value] = answer.as_slice() else { break };
            if !item.other && !item.options.iter().any(|o| o.label == *value) {
                break;
            }
            content.insert(item.key.clone(), Json::String(value.clone()));
        }
    }
    if content.len() == form.items.len() {
        reply(&form.id, "accept", Json::Object(content))
    } else {
        reply(&form.id, "decline", Json::Null)
    }
}
