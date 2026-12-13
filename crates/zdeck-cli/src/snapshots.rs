//! User-requested, redacted output snapshots. This store is separate from
//! command history, even when both features share the private state directory.
use crate::history_store::{lock, open_dir, open_file, remove, rewrite_named, state_dir};
use rustix::fs::OFlags;
use serde::{Deserialize, Serialize};
use std::io::{self, Read};
use zdeck_core::ProjectTask;
use zdeck_core::deck::SavedOutput;
use zdeck_core::output::{is_invisible, sensitive_script};

const FILE: &str = "output.json";
const TMP: &str = "output.json.tmp";
const MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    cwd: String,
    command: String,
    exit: i32,
    lines: Vec<String>,
}

fn valid(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 4096
        && !sensitive_script(text)
        && !text
            .chars()
            .any(|c| c.is_control() || is_invisible(c) || matches!(c, '\u{2028}' | '\u{2029}'))
}

impl Snapshot {
    fn valid(&self) -> bool {
        self.cwd.starts_with('/')
            && valid(&self.cwd)
            && valid(&self.command)
            && self.lines.len() <= 2048
            && !self.lines.is_empty()
            && self.lines.iter().all(|l| valid(l))
    }
}

fn read(fd: &std::os::fd::OwnedFd) -> io::Result<Vec<Snapshot>> {
    let Some(file) = open_file(fd, FILE, OFlags::RDONLY)? else {
        return Ok(Vec::new());
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > usize::try_from(MAX_BYTES).unwrap_or_default() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let saved: Vec<Snapshot> = serde_json::from_slice(&bytes)?;
    if saved.len() > 16 || !saved.iter().all(Snapshot::valid) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(saved)
}

pub fn save(run: SavedOutput) -> io::Result<()> {
    let path = state_dir().ok_or(io::ErrorKind::NotFound)?;
    let fd = open_dir(&path, true)?.ok_or(io::ErrorKind::NotFound)?;
    let _guard = lock(&fd)?;
    let mut entries = read(&fd)?;
    let row = Snapshot {
        cwd: run.cwd,
        command: run.command,
        exit: run.exit,
        lines: run.lines,
    };
    if !row.valid() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    entries.insert(0, row);
    entries.truncate(16);
    while !entries.is_empty() {
        let bytes = serde_json::to_vec(&entries)?;
        if bytes.len() <= usize::try_from(MAX_BYTES).unwrap_or_default() {
            return rewrite_named(&fd, &[bytes], FILE, TMP);
        }
        entries.pop();
    }
    Err(io::ErrorKind::InvalidInput.into())
}

pub fn list(cwd: &str) -> Vec<ProjectTask> {
    let Some(dir) = state_dir().and_then(|path| open_dir(&path, false).ok().flatten()) else {
        return Vec::new();
    };
    let Ok(runs) = read(&dir) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for (i, run) in runs.into_iter().filter(|r| r.cwd == cwd).enumerate() {
        let label = format!(
            "#{} · {} · exit {}",
            i.saturating_add(1),
            run.command.chars().take(80).collect::<String>(),
            run.exit
        );
        for line in run.lines {
            rows.push(ProjectTask {
                command: line,
                description: Some(label.clone()),
                preview: None,
                workspace: None,
            });
        }
    }
    rows
}

pub fn clear() -> io::Result<()> {
    if let Some(path) = state_dir()
        && let Some(dir) = open_dir(&path, false)?
    {
        let _guard = lock(&dir)?;
        remove(&dir, FILE)?;
    }
    Ok(())
}
