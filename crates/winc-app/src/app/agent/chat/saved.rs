//! 聊天面板记下来的东西，重启 Winc 后还在：选的 Agent、各 Agent 的设置（权限模式、模型、思考
//! 强度），以及每个目录上一次的会话（哪个 Agent、会话编号）。
//!
//! 存在状态文件 `state.json` 旁边的 `agent-chat.json`（本机的路径，不随账户漫游）。读不出来就当
//! 没有：用 Agent 自己的默认。
//!
//! 上一次的会话：打开面板时，对话是空的、这个目录记着会话，就续上它，已有的消息放回对话里；对话
//! 还在（关掉标签又打开）时也续上同一个会话，Agent 才记得前面说过什么。点「新对话」就忘掉它。

use std::path::{Path, PathBuf};

use winc_agent::chat::{Backend, Settings};
use winc_config::Json;

use super::ChatState;
use crate::app::App;

/// 存放的文件。
fn file() -> Option<PathBuf> {
    let state = winc_config::state_path()?;
    Some(state.parent()?.join("agent-chat.json"))
}

fn key(backend: Backend) -> &'static str {
    match backend {
        Backend::Claude => "claude",
        Backend::Codex => "codex",
    }
}

fn backend_of(key: &str) -> Option<Backend> {
    Backend::ALL.into_iter().find(|b| self::key(*b) == key)
}

/// 记下来的全部内容。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Saved {
    /// 选的 Agent。
    pub backend: Option<Backend>,
    /// 各 Agent 的设置。
    pub settings: Vec<(Backend, Settings)>,
    /// 各目录上一次的会话：目录、Agent、会话编号。
    pub last: Vec<(String, Backend, String)>,
}

/// 各目录最多记这么多个。
const LAST_LIMIT: usize = 50;

impl Saved {
    fn to_json(&self) -> Json {
        let text = |s: &str| Json::String(s.to_owned());
        let opt = |s: &Option<String>| s.as_deref().map_or(Json::Null, text);
        let settings = (self.settings.iter())
            .map(|(b, s)| {
                let value = Json::object([
                    ("mode", opt(&s.mode)),
                    ("model", opt(&s.model)),
                    ("effort", opt(&s.effort)),
                ]);
                (key(*b).to_owned(), value)
            })
            .collect::<Vec<_>>();
        let last = (self.last.iter())
            .map(|(dir, b, id)| {
                Json::object([
                    ("dir", text(dir)),
                    ("backend", text(key(*b))),
                    ("session", text(id)),
                ])
            })
            .collect();
        Json::object([
            ("backend", self.backend.map_or(Json::Null, |b| text(key(b)))),
            ("settings", Json::object(settings)),
            ("last", Json::Array(last)),
        ])
    }

    fn from_json(json: &Json) -> Self {
        let text = |j: &Json, k: &str| j.get(k).and_then(Json::as_str).map(str::to_owned);
        let backend = text(json, "backend").and_then(|k| backend_of(&k));
        let settings = (Backend::ALL.into_iter())
            .filter_map(|b| {
                let s = json.get("settings")?.get(key(b))?;
                let settings = Settings {
                    mode: text(s, "mode"),
                    model: text(s, "model"),
                    effort: text(s, "effort"),
                };
                Some((b, settings))
            })
            .collect();
        let last = (json
            .get("last")
            .and_then(Json::as_array)
            .unwrap_or(&[])
            .iter())
        .filter_map(|l| {
            let backend = backend_of(&text(l, "backend")?)?;
            Some((text(l, "dir")?, backend, text(l, "session")?))
        })
        .collect();
        Saved {
            backend,
            settings,
            last,
        }
    }

    /// 读出记下来的；没有或读不出来时为空。
    #[allow(
        clippy::disallowed_methods,
        reason = "只访问本机：状态文件在本机的用户目录里"
    )]
    pub(crate) fn load() -> Self {
        (file().and_then(|f| std::fs::read_to_string(f).ok()))
            .and_then(|text| Json::parse(&text))
            .map(|json| Self::from_json(&json))
            .unwrap_or_default()
    }

    /// 写下来；写不进去就算了。
    #[allow(
        clippy::disallowed_methods,
        reason = "只访问本机：状态文件在本机的用户目录里"
    )]
    fn store(&self) {
        let Some(path) = file() else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, self.to_json().compact());
    }

    /// 目录 `dir` 上一次的会话。
    pub(crate) fn last_session(&self, dir: &str) -> Option<(Backend, String)> {
        (self.last.iter())
            .find(|(d, _, _)| d == dir)
            .map(|(_, b, id)| (*b, id.clone()))
    }

    /// 记下（`session` 为 `None` 时忘掉）目录 `dir` 上一次的会话；最近的放最前。
    fn set_last(&mut self, dir: &str, session: Option<(Backend, String)>) {
        self.last.retain(|(d, _, _)| d != dir);
        if let Some((backend, id)) = session {
            self.last.insert(0, (dir.to_owned(), backend, id));
            self.last.truncate(LAST_LIMIT);
        }
    }
}

impl ChatState {
    /// 用记下来的选择：Agent 和各 Agent 的设置。
    pub(super) fn apply_saved(&mut self, saved: &Saved) {
        if let Some(backend) = saved.backend {
            self.backend = backend;
        }
        for (backend, settings) in &saved.settings {
            self.settings.insert(*backend, settings.clone());
        }
    }

    /// 现在的选择，连同各目录上一次的会话（从 `saved` 来）。
    fn to_saved(&self, saved: &Saved) -> Saved {
        let mut settings: Vec<(Backend, Settings)> = (self.settings.iter())
            .map(|(b, s)| (*b, s.clone()))
            .collect();
        settings.sort_by_key(|(b, _)| key(*b));
        Saved {
            backend: Some(self.backend),
            settings,
            last: saved.last.clone(),
        }
    }
}

impl App {
    /// 第一次打开面板时读出记下来的选择。
    pub(super) fn load_agent_saved(&mut self) {
        if self.agent.chat.saved_loaded {
            return;
        }
        self.agent.chat.saved_loaded = true;
        let saved = Saved::load();
        self.agent.chat.apply_saved(&saved);
    }

    /// 选择变了：写下来。
    pub(super) fn save_agent_choices(&self) {
        let chat = &self.agent.chat;
        if !chat.saved_loaded {
            return;
        }
        chat.to_saved(&Saved::load()).store();
    }

    /// 记下（`session` 为 `None` 时忘掉）这个目录上一次的会话。
    pub(super) fn save_agent_session(&self, session: Option<(Backend, String)>) {
        let mut saved = Saved::load();
        saved.set_last(&dir_key(&self.agent_cwd()), session);
        self.agent.chat.to_saved(&saved).store();
    }

    /// 这个目录上一次的会话，Agent 是现在选的那个时。
    pub(super) fn saved_agent_session(&self) -> Option<String> {
        let saved = Saved::load();
        let (backend, id) = saved.last_session(&dir_key(&self.agent_cwd()))?;
        (backend == self.agent.chat.backend).then_some(id)
    }
}

/// 目录作为键的写法。
fn dir_key(dir: &Path) -> String {
    dir.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_choices_round_trip_and_the_latest_session_comes_first() {
        let mut saved = Saved {
            backend: Some(Backend::Codex),
            settings: vec![(
                Backend::Claude,
                Settings {
                    mode: Some("plan".into()),
                    model: None,
                    effort: Some("high".into()),
                },
            )],
            last: Vec::new(),
        };
        saved.set_last("F:/a", Some((Backend::Claude, "1".into())));
        saved.set_last("F:/b", Some((Backend::Codex, "2".into())));
        saved.set_last("F:/a", Some((Backend::Claude, "3".into())));
        assert_eq!(saved.last[0], ("F:/a".into(), Backend::Claude, "3".into()));
        assert_eq!(saved.last.len(), 2);
        assert_eq!(Saved::from_json(&saved.to_json()), saved);
        saved.set_last("F:/a", None);
        assert_eq!(saved.last_session("F:/a"), None);
        assert_eq!(
            saved.last_session("F:/b"),
            Some((Backend::Codex, "2".into()))
        );
    }
}
