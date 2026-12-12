use super::{Event, Handled, Json, Session};

impl Session {
    pub(super) fn hint(&mut self, method: &str, params: &Json, out: &mut Handled) {
        let field = |key| params.get(key).and_then(Json::as_str).unwrap_or("");
        let (kind, value, event): (_, _, fn(String) -> Event) = match method {
            "warning" => ("warning", field("message").to_owned(), Event::Hint),
            "configWarning" | "deprecationNotice" => {
                ("warning", field("summary").to_owned(), Event::Hint)
            }
            "model/rerouted" => ("model", field("toModel").to_owned(), Event::ModelRerouted),
            "mcpServer/startupStatus/updated" if field("status") == "failed" => {
                let mut name = field("name").to_owned();
                if !field("error").is_empty() {
                    name.push_str(": ");
                    name.push_str(field("error"));
                }
                ("mcp", name, Event::McpStartupFailed)
            }
            _ => return,
        };
        let line = value.split_whitespace().collect::<Vec<_>>().join(" ");
        if !line.is_empty() && self.hints.insert((kind, line.clone())) {
            out.events.push(event(line));
        }
    }
}
