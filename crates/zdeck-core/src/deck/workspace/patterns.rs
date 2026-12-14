//! Repeated successful steps become reviewable workflow proposals. Only the
//! active shell's bounded history participates, never imported run records.
use super::{row, runs};
use crate::{HistoryEntry, ProjectTask};

pub(super) const BADGE: &str = "Repeated here";

fn step<'a>(entry: &'a HistoryEntry, cwd: &str, exclude: &[String]) -> Option<&'a str> {
    let line = entry.command.as_str();
    if entry.exit_code != Some(0)
        || entry.cwd.as_deref() != Some(cwd)
        || line.len() > 160
        || !runs::eligible(entry, exclude)
    {
        return None;
    }
    if super::super::suggestions::COMMANDS.contains(&line) {
        return Some(line);
    }
    // Also recognize simple named tasks. No arbitrary flags, shell syntax,
    // paths, or values extracted from command output.
    let (runner, name) = line.rsplit_once(' ')?;
    (matches!(
        runner,
        "make"
            | "mise run"
            | "just"
            | "task"
            | "npm run"
            | "pnpm run"
            | "bun run"
            | "yarn run"
            | "deno task"
            | "poe"
            | "gradle"
            | "mask"
            | "xc"
            | "cargo make"
    ) && !name.is_empty()
        && !name.starts_with('-')
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.')))
    .then_some(line)
}

pub(in crate::deck) fn discover(
    history: &[HistoryEntry],
    cwd: &str,
    exclude: &[String],
) -> Vec<ProjectTask> {
    let mut pairs = std::collections::BTreeMap::new();
    let mut rows = Vec::new();
    let mut next = None;
    for entry in history.iter().rev().take(256) {
        let current = step(entry, cwd, exclude);
        if let (Some(a), Some(b)) = (current, next)
            && a != b
        {
            let count = pairs.entry((a, b)).or_insert(0_u16);
            *count = count.saturating_add(1);
            if *count == 2 {
                let mut task = row(
                    &format!("{a} && {b}"),
                    "Repeated successfully · Alt-S prepare save",
                );
                task.workspace = Some(BADGE.into());
                rows.push(task);
                if rows.len() == 8 {
                    break;
                }
            }
        }
        next = current;
    }
    rows
}

pub(in crate::deck) fn save(task: &ProjectTask) -> Option<String> {
    if task.workspace.as_deref() != Some(BADGE) {
        return None;
    }
    let name = task
        .command
        .split(" && ")
        .filter_map(|s| s.split_whitespace().next_back())
        .collect::<Vec<_>>()
        .join("-")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(50)
        .collect::<String>();
    Some(format!(
        "zdeck workflow save run-{name} --here -- {}",
        crate::output::quote_literal_word(&task.command)?
    ))
}
