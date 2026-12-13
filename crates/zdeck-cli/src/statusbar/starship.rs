//! Optional external prompt adapter. Only the user's explicit permission
//! allows execution. A child always runs in its own bounded process group.

use std::{
    ffi::OsStr,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

use zdeck_providers::{CancelToken, pool::run_subprocess_bounded, widgets::WidgetContext};

/// Use the launcher environment. Relative entries would select a different
/// executable on every directory change.
pub(super) fn resolve(path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("starship"))
        .find(|bin| {
            bin.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

pub(super) fn read(
    bin: &Path,
    ctx: &WidgetContext,
    cols: u16,
    cancel: &CancelToken,
) -> Option<String> {
    let args = [
        "prompt",
        "--status",
        &ctx.exit_code.to_string(),
        "--cmd-duration",
        &ctx.duration_ms.to_string(),
        "--jobs",
        &ctx.jobs.to_string(),
        "--terminal-width",
        &cols.to_string(),
        "--path",
        &ctx.cwd,
        "--logical-path",
        &ctx.cwd,
    ];
    let env = [
        ("STARSHIP_SHELL", "unknown"),
        ("PWD", ctx.cwd.as_str()),
        ("GIT_CONFIG_COUNT", "2"),
        ("GIT_CONFIG_KEY_0", "core.fsmonitor"),
        ("GIT_CONFIG_VALUE_0", "false"),
        ("GIT_CONFIG_KEY_1", "core.hooksPath"),
        ("GIT_CONFIG_VALUE_1", "/dev/null"),
        ("GIT_TERMINAL_PROMPT", "0"),
    ];
    let bytes = run_subprocess_bounded(
        bin.to_str()?,
        &args,
        Some(Path::new(&ctx.cwd)),
        &env,
        Duration::from_millis(450),
        16384,
        cancel,
    )
    .ok()?;
    first_line(&bytes)
}

/// SGR, OSC links, DCS payloads and cursor motion never enter the renderer.
#[derive(Default)]
struct Line {
    text: String,
    done: bool,
}

impl vte::Perform for Line {
    fn print(&mut self, c: char) {
        if !self.done
            && !c.is_control()
            && !zdeck_core::output::is_invisible(c)
            && !matches!(c, '\u{2028}' | '\u{2029}')
        {
            self.text.push(c);
        }
    }

    fn execute(&mut self, byte: u8) {
        if matches!(byte, b'\r' | b'\n') && !self.text.trim().is_empty() {
            self.done = true;
        }
    }
}

fn first_line(bytes: &[u8]) -> Option<String> {
    let mut line = Line::default();
    vte::Parser::new().advance(&mut line, bytes);
    let text = line.text.trim();
    (!text.is_empty() && !zdeck_core::output::sensitive_script(text))
        .then(|| text.chars().take(240).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_first_visible_line_survives() {
        let data=b"\n\x1b[31mred\x1b[0m\x1b]8;;https://private\x07 link\x1b]8;;\x1b\\\x1b[4A\x07\r\nnext";
        assert_eq!(first_line(data).as_deref(), Some("red link"));
        assert_eq!(first_line(b"\x1b]0;title\x07\n"), None);
        assert_eq!(first_line(b"TOKEN=hidden"), None);
    }

    #[test]
    fn launcher_path_ignores_relative_entries() {
        assert!(resolve(OsStr::new(":.::bin:../tools")).is_none());
    }
}
