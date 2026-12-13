//! Translate diagnostics into reviewable editor commands. A parser can
//! supply a location or a message, never executable text.
use std::collections::BTreeSet;
use std::path::Path;
use zdeck_core::deck::SavedOutput;
use zdeck_core::output::{action_command, scan_output, sensitive_script};
use zdeck_core::{OutputToken, OutputTokenKind, ProjectTask};
use zdeck_providers::diagnostics::{CommandOutput, DiagnosticParser};
use zdeck_providers::plugin::fs_safe::{self, Probe};

pub fn rows(run: &SavedOutput, editor: &str, dir: Option<&Path>) -> Vec<ProjectTask> {
    let mut tasks = Vec::new();
    let mut seen = BTreeSet::new();
    let mut add = |token: Option<OutputToken>, message: &str| {
        let cmd = token.as_ref().and_then(|t| action_command(t, editor));
        let description = if cmd.is_some() {
            message.to_owned()
        } else {
            format!("Retry · {message}")
        };
        let command = cmd.unwrap_or_else(|| run.command.clone());
        if tasks.len() < 256
            && !sensitive_script(&description)
            && seen.insert((command.clone(), description.clone()))
        {
            tasks.push(ProjectTask {
                command,
                description: Some(description),
                preview: None,
                workspace: None,
            });
        }
    };
    for line in &run.lines {
        for token in scan_output(line.as_bytes())
            .tokens
            .into_iter()
            .filter(|t| t.kind == OutputTokenKind::Location)
        {
            add(Some(token), line);
        }
    }
    if let Some(dir) = dir {
        let input = CommandOutput {
            command: run.command.clone(),
            lines: run.lines.clone(),
            exit_code: run.exit,
        };
        for parser in parsers(dir) {
            if !parser.matches_command(input.command_name()) {
                continue;
            }
            if let Ok(report) = parser.diagnose(&input) {
                for item in report.diagnostics {
                    let token = item.location().map(|value| OutputToken {
                        value,
                        kind: if item.line.is_some() {
                            OutputTokenKind::Location
                        } else {
                            OutputTokenKind::Path
                        },
                    });
                    add(token, &item.message);
                }
            }
        }
    }
    if tasks.is_empty() {
        for line in run
            .lines
            .iter()
            .filter(|line| line.to_ascii_lowercase().contains("error"))
            .take(5)
        {
            tasks.push(ProjectTask {
                command: run.command.clone(),
                description: Some(format!("Retry · {line}")),
                preview: None,
                workspace: None,
            });
        }
    }
    tasks
}

/// Only the user's diagnostic directory participates. Read through the
/// directory handle, even if an entry changes between listing and opening.
fn parsers(path: &Path) -> Vec<DiagnosticParser> {
    let Some(parent) = path.parent().and_then(fs_safe::open_dir) else {
        return Vec::new();
    };
    if !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let Ok(items) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    let mut files = items
        .take(128)
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|s| Path::new(s).extension().is_some_and(|ext| ext == "mr") && !s.starts_with('.'))
        .collect::<Vec<_>>();
    files.sort();
    files
        .into_iter()
        .take(8)
        .filter_map(|file| {
            let Probe::Found(fd) = fs_safe::open_confined_regular(&parent, &["diagnostics", &file])
            else {
                return None;
            };
            let source = fs_safe::read_capped_text(&fd, 65536)?;
            DiagnosticParser::compile(file.strip_suffix(".mr")?, &source).ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installed_git_parser_finds_conflict_without_interpreting_filename() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("diagnostics");
        std::fs::create_dir(&dir).unwrap();
        let parser = zdeck_providers::registry::find_diagnostic_parser("git_conflicts").unwrap();
        std::fs::write(dir.join(parser.file), parser.source).unwrap();
        let cmd = SavedOutput {
            command: "git merge feature".into(),
            cwd: "/tmp".into(),
            exit: 1,
            lines: vec!["CONFLICT (content): Merge conflict in src/lib.rs".into()],
        };
        assert_eq!(rows(&cmd, "nvim", None), Vec::<ProjectTask>::new());
        assert!(
            rows(&cmd, "nvim", Some(&dir))
                .iter()
                .any(|r| r.command == "nvim -- src/lib.rs")
        );
    }
}
