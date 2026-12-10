//! 交给 Agent 的诊断：本窗口使用的各语言服务器最近报告的问题（见 `crate::app::agent`）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use winc_lsp::Severity;

use crate::app::App;

impl App {
    /// 本窗口使用的语言服务器报告的诊断，按文件分组；给了 `only` 时只取这个文件的。
    ///
    /// 位置是服务器给出的原样（行、列从 0 起，列按与服务器协商的编码）。
    pub(in crate::app) fn agent_diagnostics(
        &self,
        only: Option<&Path>,
    ) -> Vec<winc_agent::DiagnosticFile> {
        let hub = self.lsp_hub();
        let hub = hub.borrow();
        let owner = self.lsp_owner();
        let mut files: BTreeMap<PathBuf, Vec<winc_agent::Diagnostic>> = BTreeMap::new();
        for (key, server) in hub.servers() {
            if server.stopping || !hub.uses(key, owner) {
                continue;
            }
            for diagnostics in server.diagnostics.values() {
                let Some(path) = winc_lsp::file_path(&diagnostics.uri) else {
                    continue;
                };
                if only.is_some_and(|only| only != path && !winc_editor::same_folder(only, &path)) {
                    continue;
                }
                let items = diagnostics.items.iter().map(|d| winc_agent::Diagnostic {
                    message: d.message.clone(),
                    severity: match d.severity {
                        Some(Severity::Error) | None => 1,
                        Some(Severity::Warning) => 2,
                        Some(Severity::Information) => 3,
                        Some(Severity::Hint) => 4,
                    },
                    start: position(d.range.start),
                    end: position(d.range.end),
                    source: d.source.clone(),
                    code: d.code.clone(),
                });
                files.entry(path).or_default().extend(items);
            }
        }
        (files.into_iter())
            .map(|(path, items)| winc_agent::DiagnosticFile { path, items })
            .collect()
    }
}

fn position(p: winc_lsp::Position) -> winc_agent::Position {
    winc_agent::Position {
        line: u32::try_from(p.line).unwrap_or(u32::MAX),
        character: u32::try_from(p.character).unwrap_or(u32::MAX),
    }
}
