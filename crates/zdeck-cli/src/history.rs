//! Opt-in run history. The writer only receives completed, eligible submissions.

use std::io;
use std::process::ExitCode;
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};
use zdeck_core::HistoryEntry;
use zdeck_core::output::{is_invisible, sensitive_script};

use crate::{config::FileConfig, history_store};

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Status,
    Clear,
    Forget(String),
}

fn limit(config: &FileConfig) -> usize {
    config
        .history_limit
        .unwrap_or(zdeck_core::session::MAX_LOCAL_HISTORY)
        .clamp(1, zdeck_core::session::MAX_LOCAL_HISTORY)
}

pub fn manage(command: Command) -> ExitCode {
    let result = match command {
        Command::Status => {
            let (cfg, warning) = FileConfig::load_default();
            if let Some(message) = warning {
                eprintln!("zdeck: config: {message}");
            }
            println!(
                "Local history is {} (default config). Keep up to {} runs.",
                if cfg.local_history { "on" } else { "off" },
                limit(&cfg)
            );
            if let Some(path) = history_store::path() {
                println!("File {}", path.display().to_string().escape_default());
            }
            println!("Change Save history in zdeck settings under Behavior.");
            Ok(())
        }
        Command::Clear => history_store::clear().map(|()| println!("Cleared saved zdeck runs.")),
        Command::Forget(line) => {
            history_store::forget(&line).map(|n| println!("Removed {n} saved zdeck runs."))
        }
    };
    if let Err(err) = result {
        eprintln!("zdeck: local history: {err}");
        return ExitCode::FAILURE;
    }
    println!("Open sessions, shell history and Atuin keep their own copies.");
    ExitCode::SUCCESS
}

fn eligible(entry: &HistoryEntry, exclude: &[String]) -> bool {
    let line = entry.command.as_str();
    if line.is_empty()
        || line.len() > history_store::MAX_COMMAND_BYTES
        || line.starts_with(char::is_whitespace)
        || line.contains('!')
        || line.starts_with('^')
        || line
            .chars()
            .any(|ch| ch.is_control() || is_invisible(ch) || matches!(ch, '\u{2028}' | '\u{2029}'))
        || sensitive_script(line)
        || entry.exit_code.is_none()
        || entry.cwd.as_deref().is_some_and(sensitive_script)
    {
        return false;
    }
    // A forget invocation can itself contain a copy of the deleted command.
    !line
        .split_whitespace()
        .any(|word| matches!(word.trim_matches([';', '\'', '"']), "history" | "fc"))
        && !exclude.iter().any(|part| {
            !part.is_empty()
                && (line.contains(part)
                    || entry.cwd.as_deref().is_some_and(|cwd| cwd.contains(part)))
        })
}

pub struct Journal {
    sender: SyncSender<HistoryEntry>,
    worker: JoinHandle<io::Result<()>>,
    exclude: Vec<String>,
    dropped: bool,
}

impl Journal {
    pub fn start(config: &FileConfig, private: bool) -> (Option<Self>, Vec<HistoryEntry>) {
        if private || !config.local_history {
            return (None, Vec::new());
        }
        match Self::open(config) {
            Ok((journal, runs)) => (Some(journal), runs),
            Err(error) => {
                eprintln!("zdeck: local history disabled for this session: {error}");
                (None, Vec::new())
            }
        }
    }

    fn open(config: &FileConfig) -> io::Result<(Self, Vec<HistoryEntry>)> {
        let count = limit(config);
        let mut runs = history_store::load(count)?;
        runs.retain(|entry| eligible(entry, &config.history_exclude));
        let (sender, rx) = mpsc::sync_channel(64);
        let worker = thread::Builder::new()
            .name("zdeck-history".into())
            .spawn(move || {
                for entry in rx {
                    history_store::append(&entry, count)?;
                }
                Ok(())
            })?;
        Ok((
            Self {
                sender,
                worker,
                exclude: config.history_exclude.clone(),
                dropped: false,
            },
            runs,
        ))
    }

    pub fn record(&mut self, entry: HistoryEntry) {
        if eligible(&entry, &self.exclude) && self.sender.try_send(entry).is_err() {
            self.dropped = true;
        }
    }

    pub fn finish(self) {
        drop(self.sender);
        match self.worker.join() {
            Ok(Err(err)) => eprintln!("zdeck: could not save local history: {err}"),
            Err(_) | Ok(Ok(())) if self.dropped => {
                eprintln!("zdeck: local history missed some runs");
            }
            Err(_) => eprintln!("zdeck: local history writer stopped"),
            Ok(Ok(())) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filter_before_writing_and_after_loading() {
        let mut row = HistoryEntry {
            command: "cargo test".into(),
            cwd: Some("/work".into()),
            exit_code: Some(1),
            duration_ms: Some(4),
            age_secs: None,
        };
        assert!(eligible(&row, &[]));
        assert!(!eligible(&row, &["/work".into()]));
        for line in [
            " skip",
            "sudo !!",
            "^x^y",
            "TOKEN=example make",
            "curl --password pass",
            "echo x\ny",
            "zdeck history forget foo",
            "zdeck  history clear",
            "curl https://a:b@example.org",
            "echo \u{202e}",
            "internal-tool run",
        ] {
            row.command = line.into();
            assert!(!eligible(&row, &["internal-tool".into()]), "{line:?}");
        }
    }
}
