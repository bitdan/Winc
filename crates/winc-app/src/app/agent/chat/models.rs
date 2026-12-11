//! 模型列表：先用上次记下的，同时照样向 Agent 要最新的。
//!
//! Agent 要启动、握手之后才给出模型列表（Claude 要好几秒），每次都等着它，模型菜单会卡住。所以
//! 每个 Agent 上一次给出的列表记在缓存目录的 `agent-models.json`：打开面板或换 Agent 时先显示它，
//! 菜单底下注明「正在更新」；Agent 给出最新的列表后整个换掉并重新记下。记下的选择不在最新列表里
//! 时（模型下线、换了服务商）改回 Agent 的默认，免得一直用旧的。

use std::path::PathBuf;

use winc_agent::chat::{Backend, ModelInfo, Settings};
use winc_config::Json;

use super::ChatState;

/// 缓存文件。
fn cache_file() -> Option<PathBuf> {
    winc_config::files::cache_dir().map(|dir| dir.join("agent-models.json"))
}

/// 缓存文件里 Agent 的键。
fn key(backend: Backend) -> &'static str {
    match backend {
        Backend::Claude => "claude",
        Backend::Codex => "codex",
    }
}

/// 读出缓存的整个文件。
#[allow(
    clippy::disallowed_methods,
    reason = "只访问本机：缓存在本机的缓存目录里"
)]
fn read_cache() -> Option<Json> {
    let text = std::fs::read_to_string(cache_file()?).ok()?;
    Json::parse(&text)
}

/// 上次记下的 `backend` 的模型列表；没有时为空。
pub(super) fn cached(backend: Backend) -> Vec<ModelInfo> {
    let Some(cache) = read_cache() else {
        return Vec::new();
    };
    let list = cache
        .get(key(backend))
        .and_then(Json::as_array)
        .unwrap_or(&[]);
    list.iter().filter_map(from_json).collect()
}

/// 记下 `backend` 最新的模型列表。写不进去就算了：下次照样向 Agent 要。
#[allow(
    clippy::disallowed_methods,
    reason = "只访问本机：缓存在本机的缓存目录里"
)]
pub(super) fn remember(backend: Backend, models: &[ModelInfo]) {
    let Some(path) = cache_file() else {
        return;
    };
    let mut entries: Vec<(String, Json)> = Vec::new();
    for other in Backend::ALL {
        if other == backend {
            continue;
        }
        if let Some(list) = read_cache().and_then(|c| c.get(key(other)).cloned()) {
            entries.push((key(other).to_owned(), list));
        }
    }
    entries.push((
        key(backend).to_owned(),
        Json::Array(models.iter().map(to_json).collect()),
    ));
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, Json::object(entries).compact());
}

fn to_json(m: &ModelInfo) -> Json {
    let text = |s: &str| Json::String(s.to_owned());
    Json::object([
        ("id", text(&m.id)),
        ("name", text(&m.name)),
        ("description", text(&m.description)),
        (
            "efforts",
            Json::Array(m.efforts.iter().map(|e| text(e)).collect()),
        ),
        (
            "defaultEffort",
            m.default_effort.as_deref().map_or(Json::Null, text),
        ),
        ("isDefault", Json::Bool(m.is_default)),
    ])
}

fn from_json(json: &Json) -> Option<ModelInfo> {
    let text = |key: &str| json.get(key).and_then(Json::as_str).map(str::to_owned);
    let efforts = (json.get("efforts").and_then(Json::as_array))
        .unwrap_or(&[])
        .iter()
        .filter_map(|e| e.as_str().map(str::to_owned))
        .collect();
    Some(ModelInfo {
        id: text("id").filter(|id| !id.is_empty())?,
        name: text("name").unwrap_or_default(),
        description: text("description").unwrap_or_default(),
        efforts,
        default_effort: text("defaultEffort"),
        is_default: json.get("isDefault").and_then(Json::as_bool) == Some(true),
    })
}

impl ChatState {
    /// 换成 `backend` 时：先用上次记下的列表，等 Agent 给出最新的。
    pub(super) fn load_cached_models(&mut self) {
        self.models = cached(self.backend);
        self.models_fresh = false;
    }

    /// Agent 给出了最新的列表：换掉显示的，记下来；选了的模型不在里面时改回默认。
    pub(super) fn fresh_models(&mut self, models: Vec<ModelInfo>) {
        remember(self.backend, &models);
        self.models = models;
        self.models_fresh = true;
        let settings = self.settings.entry(self.backend).or_default();
        drop_missing(settings, &self.models);
    }
}

/// 选了的模型不在 `models` 里时改回 Agent 的默认（连同思考强度）。
fn drop_missing(settings: &mut Settings, models: &[ModelInfo]) {
    let gone = (settings.model.as_ref()).is_some_and(|id| !models.iter().any(|m| m.id == *id));
    if gone {
        settings.model = None;
        settings.effort = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_round_trip_through_json() {
        let model = ModelInfo {
            id: "opus".into(),
            name: "Opus".into(),
            description: "最强".into(),
            efforts: vec!["low".into(), "high".into()],
            default_effort: Some("high".into()),
            is_default: true,
        };
        assert_eq!(from_json(&to_json(&model)), Some(model));
        assert_eq!(
            from_json(&Json::object([("name", Json::String("x".into()))])),
            None
        );
    }

    #[test]
    fn a_chosen_model_that_is_gone_falls_back_to_the_default() {
        let model = |id: &str| ModelInfo {
            id: id.into(),
            name: id.into(),
            description: String::new(),
            efforts: Vec::new(),
            default_effort: None,
            is_default: false,
        };
        let mut settings = Settings {
            model: Some("old".into()),
            effort: Some("high".into()),
            mode: None,
        };
        drop_missing(&mut settings, &[model("old"), model("new")]);
        assert_eq!(settings.model.as_deref(), Some("old"));
        drop_missing(&mut settings, &[model("new")]);
        assert_eq!(settings.model, None);
        assert_eq!(settings.effort, None);
    }
}
