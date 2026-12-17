//! Optional external prompt adapter. Only the user's explicit permission
//! allows execution. A child always runs in its own bounded process group.

use std::{ffi::OsStr, path::Path, time::Duration};

use zdeck_providers::{
    CancelToken, knowledge::shared_path::PathSnapshot, pool::BoundedCommand, resolve_trusted_tool,
    trusted_child_path, widgets::WidgetContext,
};

/// Renders the prompt with the first trusted `starship` on the shell's `$PATH`.
///
/// The lookup runs for every prompt and costs a few `stat` calls, so nothing
/// remembers a missing binary, and no binary found in one directory is run in
/// a repository that controls it. Starship looks up tools such as `git` itself
/// and gets a `PATH` without the entries that repository controls.
pub(super) fn prompt(
    path: &PathSnapshot,
    ctx: &WidgetContext,
    cols: u16,
    cancel: &CancelToken,
) -> Option<String> {
    let cwd = Some(Path::new(&ctx.cwd));
    let bin = resolve_trusted_tool("starship", path, cwd)?;
    let child_path = trusted_child_path(path, cwd);
    read(&bin, &child_path, ctx, cols, cancel)
}

fn read(
    bin: &Path,
    child_path: &OsStr,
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
    let bytes = BoundedCommand::new(bin.as_os_str(), &args, Duration::from_millis(450), 16384)
        .cwd(Some(Path::new(&ctx.cwd)))
        .env(&env)
        .path(Some(child_path))
        .stdout(cancel)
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
    use std::os::unix::fs::PermissionsExt as _;

    use zdeck_providers::knowledge::shared_path::SharedPath;

    #[test]
    fn only_first_visible_line_survives() {
        let data=b"\n\x1b[31mred\x1b[0m\x1b]8;;https://private\x07 link\x1b]8;;\x1b\\\x1b[4A\x07\r\nnext";
        assert_eq!(first_line(data).as_deref(), Some("red link"));
        assert_eq!(first_line(b"\x1b]0;title\x07\n"), None);
        assert_eq!(first_line(b"TOKEN=hidden"), None);
    }

    /// Installs a `starship` in `dir` that prints `name` and its `PATH`.
    fn install(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("starship");
        let script = format!("#!/bin/sh\nprintf '%s' \"{name} $PATH\"\n");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn starship_follows_the_live_path_but_never_into_the_repository() {
        let root = tempfile::tempdir().unwrap();
        let tools = root.path().join("tools");
        let repo = root.path().join("repo");
        let planted = repo.join("bin");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        install(&planted, "planted");
        let ctx = WidgetContext {
            cwd: repo.to_str().unwrap().into(),
            ..WidgetContext::default()
        };
        let shared = SharedPath::with_dirs(vec![planted.clone(), tools.clone()]);
        let render = || prompt(&shared.snapshot(), &ctx, 80, &CancelToken::new());
        assert_eq!(render(), None);

        // Installed into a directory that was already on `PATH`.
        install(&tools, "live");
        let expected = format!("live {}", tools.display());
        assert_eq!(render(), Some(expected.clone()));

        shared.update_from_shell(&format!(":.:{}", planted.display()), None);
        assert_eq!(render(), None);
        let restored = format!("bin:{}:{}", planted.display(), tools.display());
        shared.update_from_shell(&restored, None);
        assert_eq!(render(), Some(expected));
    }
}
