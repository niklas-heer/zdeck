//! Suggestions are requested explicitly. Only catalog constants can become
//! commands. Never interpolate shell output, arbitrary history or repo text.
use super::Deck;
use crate::{HistoryEntry, ProjectTask};

// Common complete invocations, with no free-form arguments. Small enough to
// search on demand without building or persisting a second history index.
pub(super) const COMMANDS: &[&str] = &[
    "git status",
    "git diff",
    "git log",
    "git branch",
    "git show",
    "git diff --staged",
    "cargo check",
    "cargo build",
    "cargo test",
    "cargo clippy",
    "cargo fmt --check",
    "npm test",
    "npm run build",
    "npm run test",
    "npm run lint",
    "pnpm test",
    "yarn test",
    "mise tasks",
    "mise run test",
    "mise run check",
    "just --list",
    "just test",
    "just check",
    "make test",
    "make check",
    "go test ./...",
    "pytest",
    "ls",
    "ls -a",
    "pwd",
];

type Choice = (&'static str, &'static str);

impl Deck {
    /// Corrections only for failed, plain commands. Never replay a different
    /// directory's command or infer a spelling from terminal output.
    pub(super) fn recovery(&self) -> Option<Choice> {
        if self.last_exit == 0 || self.last_exit >= 128 {
            return None;
        }
        let last = self.history.records().last()?;
        if last.exit_code != Some(self.last_exit)
            || last.cwd.as_deref()? != self.last_meta.cwd
            || last.command.len() > 256
            || last.command != self.submitted_text()
        {
            return None;
        }
        let line = last.command.as_str();
        if line.starts_with(char::is_whitespace) {
            return None;
        }
        if let Some(command) = correction(line) {
            return Some((command, "Possible typo in the failed command"));
        }
        match line.split_once(' ').map_or(line, |(name, _)| name) {
            "cd" => Some(("ls -a", "Directory change failed. Check names here")),
            "git" if self.last_exit != 127 => Some((
                "git status --short --branch",
                "Git failed. Check branch and changes",
            )),
            "cargo" if self.last_exit == 101 => Some((
                "cargo check",
                "Check for build errors without running tests",
            )),
            "npm" if line.starts_with("npm run ") && self.last_exit != 127 => {
                Some(("npm run", "List available package scripts"))
            }
            _ => None,
        }
        .filter(|(cmd, _)| *cmd != line)
    }

    pub(super) fn recommended_actions(&self) -> Vec<(crate::Action, &'static str)> {
        use crate::{Action, WorkspacePage as Page};
        let cwd = self.last_meta.cwd.as_str();
        let archive = &self.workspace.archive;
        let mut actions = Vec::new();
        let failed = archive.failed(cwd);
        // Cargo reports 101 for build failures. Put source diagnostics first in that case.
        if self.recovery().is_some() && self.last_exit != 101 {
            actions.push((Action::OpenSuggestions, "Check the last command"));
        }
        if failed.is_some_and(|run| {
            self.workspace
                .resumed
                .as_ref()
                .is_some_and(|v| v.id == run.id)
        }) {
            actions.push((Action::Workspace(Page::Retry), "Back from editing"));
        }
        if failed.is_some_and(|r| r.command == self.submitted_text()) {
            if self.hints.output_hint {
                actions.push((Action::Workspace(Page::Problems), "Inspect the failure"));
            }
            actions.push((Action::Workspace(Page::Ask), "Explain the failure"));
            actions.push((Action::Workspace(Page::Retry), "Failed here"));
        }
        if archive.just_repeated(cwd, self.submitted_text()) {
            actions.push((Action::Workspace(Page::Compare), "You ran it again"));
        }
        if self.git.as_ref().is_some_and(|git| !git.is_clean()) {
            actions.push((Action::Workspace(Page::Git), "Changes here"));
        }
        if self.config.task_picker_enabled && self.task_manifest_cwd.as_deref() == Some(cwd) {
            actions.push((Action::Workspace(Page::Project), "Project detected"));
            actions.push((Action::OpenTasksOverlay, "Tasks here"));
        }
        if !self.workspace.private
            && !super::workspace::patterns::discover(
                self.history.records(),
                cwd,
                &self.workspace.exclude,
            )
            .is_empty()
        {
            actions.push((Action::Workspace(Page::Workflows), "Repeated steps here"));
        }
        if actions.is_empty() && !self.editor.is_empty() {
            actions.push((Action::OpenFilesOverlay, "Insert into draft"));
        }
        actions
    }

    pub(super) fn suggestions(&self) -> Vec<ProjectTask> {
        let mut rows = Vec::new();
        if let Some(choice) = self.recovery() {
            add(&mut rows, choice);
        }
        let records = self.history.records();
        let cwd = self.last_meta.cwd.as_str();
        if self.last_exit == 0
            && self.submitted_text().len() <= 40
            && let Some(last) = records
                .last()
                .filter(|r| r.command == self.submitted_text())
            && let Some(next) = following(records, cwd, last)
        {
            add(&mut rows, (next, "Often next here this session"));
        }
        if let Some(last) = records.last().and_then(|r| known(r, cwd))
            && last == self.submitted_text()
            && self.last_exit == 0
            && let Some(choice) = follow_up(last)
        {
            add(&mut rows, choice);
        }
        if let Some(git) = &self.git {
            if git.staged > 0 {
                add(&mut rows, ("git diff --staged", "Review staged changes"));
            }
            if git.unstaged > 0 {
                add(&mut rows, ("git diff", "Review unstaged changes"));
            }
            if git.untracked > 0 {
                add(&mut rows, ("git status --short", "See untracked files"));
            }
            if git.ahead > 0 {
                add(
                    &mut rows,
                    (
                        "git log --oneline '@{upstream}..HEAD'",
                        "Review local commits ahead of upstream",
                    ),
                );
            }
            if git.is_clean() {
                add(
                    &mut rows,
                    (
                        "git log -5 --oneline",
                        "See recent commits in this repository",
                    ),
                );
            }
        }
        for entry in records.iter().rev().take(256) {
            if let Some(command) = known(entry, cwd)
                && command != self.submitted_text()
            {
                add(&mut rows, (command, "Succeeded here this session"));
            }
            if rows.len() >= 8 {
                break;
            }
        }
        if rows.is_empty() {
            add(
                &mut rows,
                ("ls -a", "Explore this directory, including hidden files"),
            );
            add(&mut rows, ("pwd", "Show the working directory"));
        }
        rows
    }
}

// Keep follow-ups in the same fixed catalog as learned sequences.
fn follow_up(command: &str) -> Option<Choice> {
    Some(match command {
        "cargo check" | "cargo build" => ("cargo test", "Build passed · run the tests"),
        "cargo test" => ("cargo clippy", "Tests passed · check for lint warnings"),
        "cargo clippy" => (
            "cargo fmt --check",
            "Check formatting without writing files",
        ),
        "npm run build" | "npm run lint" => ("npm test", "Check the package tests"),
        "mise tasks" => ("mise run check", "Try the project check task if listed"),
        "git diff" | "git diff --staged" => ("git status", "Check remaining changes"),
        _ => return None,
    })
}

fn add(rows: &mut Vec<ProjectTask>, (command, reason): Choice) {
    if !rows.iter().any(|r| r.command == command) {
        rows.push(ProjectTask {
            command: command.to_owned(),
            description: Some(reason.to_owned()),
            workspace: None,
            preview: None,
        });
    }
}

fn known(entry: &HistoryEntry, cwd: &str) -> Option<&'static str> {
    if cwd.is_empty()
        || entry.exit_code != Some(0)
        || entry.cwd.as_deref()? != cwd
        || entry.command.len() > 40
    {
        return None;
    }
    COMMANDS.iter().copied().find(|&cmd| cmd == entry.command)
}

fn following(records: &[HistoryEntry], cwd: &str, last: &HistoryEntry) -> Option<&'static str> {
    let previous = known(last, cwd)?;
    let mut counts = std::collections::BTreeMap::new();
    let mut best = None;
    let mut maximum = 1;
    for pair in records.windows(2).rev().take(256) {
        if let [a, b] = pair
            && a.command == previous
            && known(a, cwd).is_some()
            && let Some(command) = known(b, cwd)
            && command != previous
        {
            let count = counts.entry(command).or_insert(0_u16);
            *count = count.saturating_add(1);
            if *count > maximum {
                best = Some(command);
                maximum = *count;
            }
        }
    }
    best
}

// Require one unchanged word and a single missing, extra, or transposed
// letter. Ambiguity, options, shell punctuation and extra arguments abstain.
fn correction(line: &str) -> Option<&'static str> {
    if line.len() > 40 || COMMANDS.contains(&line) {
        return None;
    }
    let (a, b) = line.split_once(' ')?;
    let word = |s: &str| s.len() >= 2 && s.bytes().all(|c| c.is_ascii_lowercase());
    if !word(a) || !word(b) {
        return None;
    }
    let mut hits = COMMANDS.iter().copied().filter(|cmd| {
        let Some((x, y)) = cmd.split_once(' ') else {
            return false;
        };
        word(y) && ((a == x && typo(b, y)) || (b == y && typo(a, x)))
    });
    let candidate = hits.next()?;
    hits.next().is_none().then_some(candidate)
}

fn typo(input: &str, target: &str) -> bool {
    let (long, short) = if input.len() >= target.len() {
        (input, target)
    } else {
        (target, input)
    };
    let prefix = long
        .bytes()
        .zip(short.bytes())
        .take_while(|(x, y)| x == y)
        .count();
    match (
        long.as_bytes().get(prefix..),
        short.as_bytes().get(prefix..),
    ) {
        (Some([_, rest @ ..]), Some(s)) if rest == s => true,
        (Some([x, y, rest @ ..]), Some([v, w, tail @ ..])) => x == w && y == v && rest == tail,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_fix_unique_whole_command_typos() {
        for example in ["git statsu", "git sttus", "gti status", "git statuss"] {
            assert_eq!(correction(example), Some("git status"));
        }
        for example in [
            "git status",
            "git push",
            "gti status;id",
            "git statsu -v",
            "git statsu\n",
            " gti status",
            "cd ..",
            "sudo gti status",
            "git status\u{202e}",
            "git dif$",
        ] {
            assert_eq!(correction(example), None);
        }
    }
}
