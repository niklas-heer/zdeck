//! Measure keypress to visible filter text in a real PTY during task discovery.
//! Run with `mise run bench-input`. No project task is ever accepted or run.

use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, thread};
use zdeck_e2e::Session;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_micros(100);

// The general E2E wait polls every 10 ms. Discovery can finish in that gap.
fn wait_for_text(s: &Session, text: &str) -> Result<()> {
    let start = Instant::now();
    while !s.screen_rows().iter().any(|row| row.contains(text)) {
        if start.elapsed() > TIMEOUT {
            return Err(format!("Picker did not show {text:?}").into());
        }
        thread::sleep(POLL);
    }
    Ok(())
}

fn fixture(root: &Path) -> Result<()> {
    fs::create_dir(root.join(".git"))?;
    fs::write(
        root.join("package.json"),
        r#"{"workspaces":["packages/*"],"scripts":{"verify":"echo ok"}}"#,
    )?;
    fs::write(
        root.join("mise.toml"),
        "[tasks.verify]\nrun='echo checked'\n",
    )?;
    fs::write(root.join("justfile"), "verify:\n    echo checked\n")?;
    fs::write(root.join("Makefile"), "verify:\n\techo checked\n")?;
    for n in 0..2000 {
        let dir = root.join(format!("packages/p{n}"));
        fs::create_dir_all(&dir)?;
        fs::write(
            dir.join("package.json"),
            r#"{"scripts":{"verify":"echo checked","build":"echo build"}}"#,
        )?;
    }
    Ok(())
}

fn measure(
    s: &Session,
    text: &str,
    scanning: &mut Vec<Duration>,
    idle: &mut Vec<Duration>,
) -> Result<()> {
    let mut query = String::from("> ");
    for ch in text.chars() {
        let pending = s.screen_rows().iter().any(|row| row.contains("scanning…"));
        query.push(ch);
        let start = Instant::now();
        s.send_bytes(ch.encode_utf8(&mut [0; 4]).as_bytes())?;
        wait_for_text(s, &query)?;
        let latency = start.elapsed();
        if pending {
            scanning.push(latency);
        } else {
            idle.push(latency);
        }
    }
    Ok(())
}

fn report(label: &str, samples: &mut [Duration]) -> Result<()> {
    samples.sort_unstable();
    let percentile = |pct: usize| {
        samples
            .get(samples.len().saturating_sub(1).saturating_mul(pct) / 100)
            .ok_or("no samples")
    };
    println!(
        "{label} ({} keys)  median {:.2?}  p95 {:.2?}",
        samples.len(),
        percentile(50)?,
        percentile(95)?
    );
    Ok(())
}

fn main() -> Result<()> {
    let binary = fs::canonicalize(
        std::env::args_os()
            .nth(1)
            .ok_or("pass the release binary path")?,
    )?;
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    for shell in ["bash", "zsh"] {
        let mut scanning = Vec::new();
        let mut idle = Vec::new();
        for _ in 0..5 {
            let mut s = Session::builder()
                .arg("--shell")
                .arg(shell)
                .cwd(root.path())
                .spawn_binary(&binary)?;
            s.wait_for_prompt(TIMEOUT)?;
            for wait in [false, true] {
                s.send_bytes(b"\x1bOR")?;
                let ready = if wait {
                    "mise run verify"
                } else {
                    "Project tasks"
                };
                wait_for_text(&s, ready)?;
                measure(&s, "verify", &mut scanning, &mut idle)?;
                s.wait_for_screen_contains("mise run verify", TIMEOUT)?;
                s.send_bytes(b"\x03")?;
                s.wait_for_screen_lacks("Project tasks", TIMEOUT)?;
            }
            s.send_bytes(b"\x04")?;
            s.wait_exit(TIMEOUT)?;
        }
        if scanning.is_empty() {
            println!("{shell} during discovery (0 keys)  scan finished before typing began");
        } else {
            report(&format!("{shell} during discovery"), &mut scanning)?;
        }
        report(&format!("{shell} after discovery"), &mut idle)?;
    }
    Ok(())
}
