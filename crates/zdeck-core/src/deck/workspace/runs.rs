//! Previous output stays in RAM. Rendering, filtering and comparing are
//! on demand. A run identifier always names the same immutable snapshot.
use std::collections::{BTreeMap, VecDeque};

use crate::output::{OutputCapture, is_invisible, sensitive_script};
use crate::{HistoryEntry, ProjectTask};

const RUNS: usize = 16;
const BYTE_LIMIT: usize = 1_048_576;
const MAX_ROWS: usize = 4096;

/// Redacted text explicitly requested for a private snapshot. Never executable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedOutput {
    /// Shell directory when the command started.
    pub cwd: String,
    /// Single-line command label.
    pub command: String,
    /// Command exit status.
    pub exit: i32,
    /// Rendered plain text.
    pub lines: Vec<String>,
}

#[derive(Clone, Debug)]
pub(in crate::deck) struct Run {
    pub id: u64,
    pub cwd: String,
    pub command: String,
    pub exit: i32,
    pub capture: OutputCapture,
    // At most one eligible failure per directory, bounded by the run ring.
    retryable: bool,
}

impl Run {
    pub const fn retry_id(&self) -> Option<u64> {
        if self.retryable { Some(self.id) } else { None }
    }

    pub fn snapshot(&self) -> SavedOutput {
        SavedOutput {
            cwd: self.cwd.clone(),
            command: self.command.clone(),
            exit: self.exit,
            lines: self.capture.safe_lines(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(in crate::deck) struct Archive {
    runs: VecDeque<Run>,
    pub pin: Option<u64>,
    next_id: u64,
}

fn acceptable(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 4096
        && !text.starts_with(char::is_whitespace)
        && !text
            .chars()
            .any(|c| c.is_control() || is_invisible(c) || matches!(c, '\u{2028}' | '\u{2029}'))
        && !sensitive_script(text)
}

impl Archive {
    pub fn record(&mut self, entry: &HistoryEntry, output: &OutputCapture) {
        let Some(cwd) = entry.cwd.as_deref().filter(|cwd| acceptable(cwd)) else {
            return;
        };
        let Some(exit) = entry.exit_code else { return };
        let retryable = (1..128).contains(&exit);
        // Even a full-screen or oversized rerun supersedes the old error.
        let retain = !output.is_suppressed() && output.len() <= BYTE_LIMIT;
        for run in &mut self.runs {
            if run.cwd == cwd && (run.command == entry.command || (retain && retryable)) {
                run.retryable = false;
            }
        }
        if !retain {
            return;
        }
        let mut bytes = self
            .runs
            .iter()
            .fold(output.len(), |sum, r| sum.saturating_add(r.capture.len()));
        while self.runs.len() >= RUNS || bytes > BYTE_LIMIT {
            let Some(index) = self.runs.iter().position(|run| Some(run.id) != self.pin) else {
                return;
            };
            let Some(evicted) = self.runs.remove(index) else {
                return;
            };
            bytes = bytes.saturating_sub(evicted.capture.len());
        }
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        self.runs.push_front(Run {
            id,
            retryable,
            cwd: cwd.to_owned(),
            command: entry.command.clone(),
            exit,
            capture: output.clone(),
        });
    }

    pub fn get(&self, id: u64) -> Option<&Run> {
        self.runs.iter().find(|r| r.id == id)
    }

    pub fn failed(&self, cwd: &str) -> Option<&Run> {
        self.runs.iter().find(|run| run.retryable && run.cwd == cwd)
    }

    pub fn rows(&self, cwd: &str) -> (Vec<ProjectTask>, Vec<u64>) {
        let mut rows = Vec::new();
        let mut ids = Vec::new();
        let local = self.runs.iter().filter(|run| run.cwd == cwd);
        for run in local
            .clone()
            .filter(|r| Some(r.id) == self.pin)
            .chain(local.filter(|r| Some(r.id) != self.pin))
        {
            let pin = if self.pin == Some(run.id) { "★ " } else { "" };
            let label = format!(
                "{pin}#{} · {} · exit {}",
                run.id,
                run.command.chars().take(80).collect::<String>(),
                run.exit
            );
            let lines = run.capture.safe_lines();
            let start = lines.len().saturating_sub(512);
            for line in lines.into_iter().skip(start) {
                rows.push(super::row(&line, &label));
                ids.push(run.id);
                if rows.len() == MAX_ROWS {
                    return (rows, ids);
                }
            }
        }
        (rows, ids)
    }

    pub fn just_repeated(&self, cwd: &str, command: &str) -> bool {
        let mut local = self.runs.iter().filter(|r| r.cwd == cwd);
        local.next().is_some_and(|run| run.command == command)
            && local.any(|run| run.command == command)
    }

    pub fn comparison(&self, cwd: &str) -> (Vec<ProjectTask>, String) {
        let mut local = self.runs.iter().filter(|r| r.cwd == cwd);
        let pin = self
            .pin
            .and_then(|id| self.get(id))
            .filter(|r| r.cwd == cwd);
        let pair = if let Some(old) = pin {
            local.find(|r| r.id != old.id).map(|new| (old, new))
        } else {
            local.clone().find_map(|new| {
                local
                    .clone()
                    .find(|r| r.id < new.id && r.command == new.command)
                    .map(|old| (old, new))
            })
        };
        let Some((old, new)) = pair else {
            return (
                Vec::new(),
                "Run a command twice here or pin a baseline in Alt-H".into(),
            );
        };
        let before = old.capture.safe_lines();
        let after = new.capture.safe_lines();
        let mut rows = Vec::new();
        removed(&before, &after, "−", old.id, &mut rows);
        removed(&after, &before, "+", new.id, &mut rows);
        let detail = if before == after {
            "Same visible output"
        } else if rows.is_empty() {
            "Same lines, different order"
        } else {
            "Line changes"
        };
        let label = format!(
            "{detail} · #{} → #{} · exit {} → {}",
            old.id, new.id, old.exit, new.exit
        );
        (rows, label)
    }
}

/// Compare counts, keeping repeats and source order. No quadratic edit matrix.
fn removed(a: &[String], b: &[String], prefix: &str, id: u64, rows: &mut Vec<ProjectTask>) {
    let mut counts = BTreeMap::<&str, usize>::new();
    for line in b {
        let n = counts.entry(line).or_default();
        *n = n.saturating_add(1);
    }
    for line in a {
        if let Some(n) = counts.get_mut(line.as_str()).filter(|n| **n > 0) {
            *n = n.saturating_sub(1);
        } else if rows.len() < MAX_ROWS {
            rows.push(super::row(
                &format!("{prefix} {line}"),
                &format!("run #{id}"),
            ));
        }
    }
}

pub(super) fn eligible(entry: &HistoryEntry, exclude: &[String]) -> bool {
    let line = entry.command.as_str();
    let cwd = entry.cwd.as_deref().unwrap_or_default();
    if !acceptable(line)
        || !acceptable(cwd)
        || line.contains('!')
        || line.starts_with('^')
        || exclude
            .iter()
            .any(|key| !key.is_empty() && (line.contains(key) || cwd.contains(key)))
    {
        return false;
    }
    !line.split_whitespace().any(|word| {
        let word = word.trim_matches([';', '\'', '"']);
        matches!(
            word.rsplit('/').next(),
            Some(
                "env"
                    | "printenv"
                    | "history"
                    | "fc"
                    | "export"
                    | "set"
                    | "pass"
                    | "op"
                    | "token"
                    | "credentials"
            )
        ) || word.contains(".env")
            || word.contains("id_rsa")
            || word.contains("id_ed25519")
    })
}
