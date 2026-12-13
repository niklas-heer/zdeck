//! Build commands for the output picker. Literal insertion accepts a wider
//! range of tokens than an editor can safely interpret as a file name.

use super::{quote_literal_word, render};
use crate::proto::{OutputToken, OutputTokenKind};

/// Allowlisted canonical editor basenames supported by [`action_command`].
pub const SUPPORTED_EDITORS: &[&str] = &[
    "nvim",
    "vim",
    "vi",
    "nano",
    "hx",
    "helix",
    "micro",
    "code",
    "codium",
    "cursor",
    "zed",
    "zeditor",
    "subl",
    "emacs",
    "emacsclient",
    "kak",
];

/// Resolves a single clean executable token to its allowlisted canonical
/// basename, or `None` when empty, flagged, relative, unsafe, or unrecognized.
///
/// Never copies editor flags, relative paths, or shell fragments into a
/// command; only static allowlisted names are ever returned.
#[must_use]
pub fn canonical_editor_name(raw: &str) -> Option<&'static str> {
    let candidate = raw.trim_matches(' ');
    if candidate.is_empty()
        || candidate.starts_with(['-', '+'])
        || candidate.starts_with("//")
        || candidate.ends_with('/')
        || !candidate
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-'))
        || candidate.split('/').any(|seg| seg == ".." || seg == ".")
    {
        return None;
    }
    if candidate.contains('/') && !candidate.starts_with('/') {
        return None;
    }
    let basename = candidate.rsplit('/').next()?;
    match basename {
        "vi" => Some("vi"),
        "vim" => Some("vim"),
        "nvim" => Some("nvim"),
        "nano" => Some("nano"),
        "hx" => Some("hx"),
        "helix" => Some("helix"),
        "micro" => Some("micro"),
        "code" => Some("code"),
        "codium" => Some("codium"),
        "cursor" => Some("cursor"),
        "zed" => Some("zed"),
        "zeditor" => Some("zeditor"),
        "subl" => Some("subl"),
        "emacs" => Some("emacs"),
        "emacsclient" => Some("emacsclient"),
        "kak" => Some("kak"),
        _ => None,
    }
}

/// Builds an editable shell command for one selected output token, without
/// submitting it or performing any side effects.
///
/// - [`OutputTokenKind::Location`] opens the file at the line (and column where
///   the editor supports it) using an allowlisted canonical editor basename,
///   returning `None` when `editor` is empty, flagged, unsafe, or unrecognized.
/// - [`OutputTokenKind::Path`] opens the path in the resolved editor.
/// - [`OutputTokenKind::HexId`] produces `git show <id>` only when the token is
///   7–40 ASCII hexadecimal characters, regardless of `editor`.
/// - [`OutputTokenKind::Url`], [`OutputTokenKind::Ip`],
///   [`OutputTokenKind::Uuid`], and any malformed or suspicious input return
///   `None`.
///
/// ```
/// use zdeck_core::output::action_command;
/// use zdeck_core::proto::{OutputToken, OutputTokenKind};
///
/// let loc = OutputToken {
///     kind: OutputTokenKind::Location,
///     value: "src/main.rs:42:7".into(),
/// };
/// assert_eq!(
///     action_command(&loc, "/usr/bin/vim").as_deref(),
///     Some("vim +42 -- src/main.rs")
/// );
/// assert_eq!(
///     action_command(&loc, "code").as_deref(),
///     Some("code --goto src/main.rs:42:7")
/// );
/// assert_eq!(action_command(&loc, ""), None);
///
/// let sha = OutputToken {
///     kind: OutputTokenKind::HexId,
///     value: "3f2a9c1".into(),
/// };
/// assert_eq!(action_command(&sha, "").as_deref(), Some("git show 3f2a9c1"));
/// ```
#[must_use]
pub fn action_command(token: &OutputToken, editor: &str) -> Option<String> {
    let raw = token.value.as_str();
    let (path, position) = match token.kind {
        OutputTokenKind::HexId => {
            return is_git_hex_id(raw).then(|| format!("git show {raw}"));
        }
        OutputTokenKind::Location => {
            let (path, line, col) = parse_location(raw)?;
            (path, Some((line, col)))
        }
        OutputTokenKind::Path => (raw, None),
        OutputTokenKind::Url | OutputTokenKind::Ip | OutputTokenKind::Uuid => return None,
    };
    if !is_safe_path(path) {
        return None;
    }
    let cmd = canonical_editor_name(editor)?;
    match cmd {
        "code" | "codium" | "cursor" => {
            let quoted = quote_literal_word(if position.is_some() { raw } else { path })?;
            Some(if position.is_some() {
                format!("{cmd} --goto {quoted}")
            } else {
                format!("{cmd} {quoted}")
            })
        }
        "zed" | "zeditor" | "subl" => {
            let quoted = quote_literal_word(if position.is_some() { raw } else { path })?;
            Some(format!("{cmd} {quoted}"))
        }
        "hx" | "helix" => {
            let quoted = quote_literal_word(if position.is_some() { raw } else { path })?;
            Some(format!("{cmd} -- {quoted}"))
        }
        "nano" => {
            let quoted = quote_literal_word(path)?;
            Some(match position {
                Some((line, Some(col))) => format!("nano +{line},{col} -- {quoted}"),
                Some((line, None)) => format!("nano +{line} -- {quoted}"),
                None => format!("nano -- {quoted}"),
            })
        }
        "micro" | "emacs" | "emacsclient" | "kak" => {
            let quoted = quote_literal_word(path)?;
            Some(match position {
                Some((line, Some(col))) => format!("{cmd} +{line}:{col} -- {quoted}"),
                Some((line, None)) => format!("{cmd} +{line} -- {quoted}"),
                None => format!("{cmd} -- {quoted}"),
            })
        }
        _ => {
            let quoted = quote_literal_word(path)?;
            Some(match position {
                Some((line, _)) => format!("{cmd} +{line} -- {quoted}"),
                None => format!("{cmd} -- {quoted}"),
            })
        }
    }
}

/// Parses a validated `path:LINE` or `path:LINE:COL` location token.
fn parse_location(raw: &str) -> Option<(&str, u32, Option<u32>)> {
    if raw.is_empty() || has_forbidden_char(raw) {
        return None;
    }
    let mut parts = raw.split(':');
    let path = parts.next()?;
    let line_str = parts.next()?;
    let col_str = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let line = parse_positive_u32(line_str)?;
    let col = match col_str {
        Some(col_str) => Some(parse_positive_u32(col_str)?),
        None => None,
    };
    Some((path, line, col))
}

fn parse_positive_u32(text: &str) -> Option<u32> {
    if text.is_empty() || !text.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    let value = text.parse::<u32>().ok()?;
    (value > 0).then_some(value)
}

/// Returns `true` when `raw` is a 7–40 character ASCII hex identifier suitable
/// for `git show <id>`.
fn is_git_hex_id(raw: &str) -> bool {
    (7..=40).contains(&raw.len()) && raw.chars().all(|ch| ch.is_ascii_hexdigit())
}

/// Returns `true` when `path` is a conservative, safe local file or directory
/// path (never a flag, Ex command, URI scheme, UNC path, or control sequence).
fn is_safe_path(path: &str) -> bool {
    if is_suspicious_path(path) || !path.chars().any(char::is_alphabetic) {
        return false;
    }
    path.contains('/') || has_file_extension(path)
}

/// Returns `true` when `path` exhibits any suspicious shape that should never
/// be classified as or opened as a local path.
///
/// Rejects empty strings, leading/trailing whitespace, control/invisible/bidi
/// or Unicode line-separator characters, leading `-` or `+` (option and Ex
/// command injection), UNC/network prefixes (`//`, `\\`), and colons (URI
/// schemes such as `https://`, `file:`, `scp://`, Vim `zipfile:`/`tarfile:`/
/// `term:` handlers, `host:path` targets, and container image tags).
fn is_suspicious_path(path: &str) -> bool {
    path.is_empty()
        || path.trim() != path
        || has_forbidden_char(path)
        || path.starts_with('-')
        || path.starts_with('+')
        || path.starts_with("//")
        || path.starts_with("\\\\")
        || path.contains(':')
}

/// Returns `true` when a bare filename (no `/`) has a non-empty stem and an
/// ASCII alphanumeric extension containing at least one letter.
fn has_file_extension(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && !stem.chars().all(|ch| ch == '.')
            && !ext.is_empty()
            && ext.chars().all(|ch| ch.is_ascii_alphanumeric())
            && ext.chars().any(|ch| ch.is_ascii_alphabetic())
    })
}

/// Returns `true` when `text` contains control characters, invisible/bidi
/// formatting characters, or Unicode line/paragraph separators.
fn has_forbidden_char(text: &str) -> bool {
    text.chars().any(|ch| {
        ch.is_control() || render::is_invisible(ch) || matches!(ch, '\u{2028}' | '\u{2029}')
    })
}

#[cfg(test)]
mod tests {
    use super::{SUPPORTED_EDITORS, action_command, canonical_editor_name};
    use crate::output::scan_output;
    use crate::proto::{OutputToken, OutputTokenKind};

    fn tok(kind: OutputTokenKind, value: &str) -> OutputToken {
        OutputToken {
            kind,
            value: value.into(),
        }
    }

    // -----------------------------------------------------------------------
    // Allowlisted editors: Location (line+col, line-only) and Path
    // -----------------------------------------------------------------------

    #[test]
    fn allowlisted_editors_format_location_with_line_and_column() {
        let loc = tok(OutputTokenKind::Location, "src/main.rs:42:7");
        let cases = [
            ("vim", "vim +42 -- src/main.rs"),
            ("vi", "vi +42 -- src/main.rs"),
            ("nvim", "nvim +42 -- src/main.rs"),
            ("nano", "nano +42,7 -- src/main.rs"),
            ("hx", "hx -- src/main.rs:42:7"),
            ("helix", "helix -- src/main.rs:42:7"),
            ("micro", "micro +42:7 -- src/main.rs"),
            ("code", "code --goto src/main.rs:42:7"),
            ("codium", "codium --goto src/main.rs:42:7"),
            ("cursor", "cursor --goto src/main.rs:42:7"),
            ("zed", "zed src/main.rs:42:7"),
            ("zeditor", "zeditor src/main.rs:42:7"),
            ("subl", "subl src/main.rs:42:7"),
            ("emacs", "emacs +42:7 -- src/main.rs"),
            ("emacsclient", "emacsclient +42:7 -- src/main.rs"),
            ("kak", "kak +42:7 -- src/main.rs"),
            ("/usr/bin/vim", "vim +42 -- src/main.rs"),
            ("/bin/vi", "vi +42 -- src/main.rs"),
            ("/usr/local/bin/nvim", "nvim +42 -- src/main.rs"),
            ("/usr/bin/nano", "nano +42,7 -- src/main.rs"),
            ("/opt/homebrew/bin/hx", "hx -- src/main.rs:42:7"),
            ("/usr/bin/helix", "helix -- src/main.rs:42:7"),
            ("/usr/bin/micro", "micro +42:7 -- src/main.rs"),
            ("/usr/bin/code", "code --goto src/main.rs:42:7"),
            ("/usr/bin/codium", "codium --goto src/main.rs:42:7"),
            ("/usr/local/bin/cursor", "cursor --goto src/main.rs:42:7"),
            ("/usr/bin/zeditor", "zeditor src/main.rs:42:7"),
            ("/usr/bin/subl", "subl src/main.rs:42:7"),
            ("/usr/bin/emacs", "emacs +42:7 -- src/main.rs"),
        ];
        for (editor, expected) in cases {
            assert_eq!(
                action_command(&loc, editor).as_deref(),
                Some(expected),
                "editor={editor}"
            );
        }
        for editor in SUPPORTED_EDITORS {
            assert_eq!(canonical_editor_name(editor), Some(*editor));
        }
    }

    #[test]
    fn allowlisted_editors_format_location_without_column() {
        let loc = tok(OutputTokenKind::Location, "src/main.rs:42");
        let cases = [
            ("vim", "vim +42 -- src/main.rs"),
            ("vi", "vi +42 -- src/main.rs"),
            ("nvim", "nvim +42 -- src/main.rs"),
            ("nano", "nano +42 -- src/main.rs"),
            ("hx", "hx -- src/main.rs:42"),
            ("helix", "helix -- src/main.rs:42"),
            ("micro", "micro +42 -- src/main.rs"),
            ("code", "code --goto src/main.rs:42"),
            ("codium", "codium --goto src/main.rs:42"),
            ("cursor", "cursor --goto src/main.rs:42"),
            ("zed", "zed src/main.rs:42"),
            ("zeditor", "zeditor src/main.rs:42"),
            ("subl", "subl src/main.rs:42"),
            ("emacs", "emacs +42 -- src/main.rs"),
            ("emacsclient", "emacsclient +42 -- src/main.rs"),
            ("kak", "kak +42 -- src/main.rs"),
        ];
        for (editor, expected) in cases {
            assert_eq!(
                action_command(&loc, editor).as_deref(),
                Some(expected),
                "editor={editor}"
            );
        }
    }

    #[test]
    fn allowlisted_editors_format_paths() {
        let path = tok(OutputTokenKind::Path, "src/main.rs");
        let cases = [
            ("vim", "vim -- src/main.rs"),
            ("vi", "vi -- src/main.rs"),
            ("nvim", "nvim -- src/main.rs"),
            ("nano", "nano -- src/main.rs"),
            ("hx", "hx -- src/main.rs"),
            ("helix", "helix -- src/main.rs"),
            ("micro", "micro -- src/main.rs"),
            ("code", "code src/main.rs"),
            ("codium", "codium src/main.rs"),
            ("cursor", "cursor src/main.rs"),
            ("zed", "zed src/main.rs"),
            ("zeditor", "zeditor src/main.rs"),
            ("subl", "subl src/main.rs"),
            ("emacs", "emacs -- src/main.rs"),
            ("emacsclient", "emacsclient -- src/main.rs"),
            ("kak", "kak -- src/main.rs"),
        ];
        for (editor, expected) in cases {
            assert_eq!(
                action_command(&path, editor).as_deref(),
                Some(expected),
                "editor={editor}"
            );
        }
    }

    #[test]
    fn unknown_flagged_empty_relative_and_hostile_editors_return_none() {
        let loc = tok(OutputTokenKind::Location, "src/main.rs:42:7");
        let path = tok(OutputTokenKind::Path, "src/main.rs");
        let rejected = [
            "",
            "   ",
            "gedit",
            "sh",
            "omarchy-launch-editor",
            "omarchy-launch-editor --inline",
            "VIM",
            "NVIM",
            "vim -u NONE",
            "nvim --clean",
            "code --wait",
            "nano -w",
            "hx --health",
            "/usr/bin/vim -c '!id'",
            "-vim",
            "--vim",
            "+vim",
            "vim;id",
            "vim && id",
            "$(id)/nvim",
            "`id`/nvim",
            "nvim\nid",
            "nvim\tid",
            "nvim\u{202E}",
            "nvim/",
            "./nvim",
            "bin/nvim",
            "../bin/nvim",
            "/usr/./bin/nvim",
            "//server/bin/nvim",
            "file:///usr/bin/nvim",
        ];
        for editor in rejected {
            assert_eq!(canonical_editor_name(editor), None, "editor={editor:?}");
            assert_eq!(
                action_command(&loc, editor),
                None,
                "loc rejected for editor={editor:?}"
            );
            assert_eq!(
                action_command(&path, editor),
                None,
                "path rejected for editor={editor:?}"
            );
        }
    }

    // -----------------------------------------------------------------------
    // HexId -> git show <id> (7..=40 hex only) and other kinds -> None
    // -----------------------------------------------------------------------

    #[test]
    fn git_like_hex_ids_return_git_show_for_7_to_40_hex_only() {
        let valid = [
            "a1b2c3d",
            "0123456",
            "deadbeefcafe",
            "3F2A9C1E7B6D",
            "3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8e9f0a1b2",
        ];
        for id in valid {
            let expected = format!("git show {id}");
            assert_eq!(
                action_command(&tok(OutputTokenKind::HexId, id), "code").as_deref(),
                Some(expected.as_str()),
                "id={id}"
            );
        }

        let sha41 = "a".repeat(41);
        let sha64 = "0123456789abcdef".repeat(4);
        let invalid = [
            "",
            "a1b2c3",
            sha41.as_str(),
            sha64.as_str(),
            "g1b2c3d",
            "0x1a2b3c4",
            "-a1b2c3d",
            "--stat",
            "a1b2c3d;id",
            "a1b2c3d\nid",
            "a1b2c3d\u{200B}",
            "HEAD",
        ];
        for id in invalid {
            assert_eq!(
                action_command(&tok(OutputTokenKind::HexId, id), "vim"),
                None,
                "invalid id={id:?}"
            );
        }
    }

    #[test]
    fn non_actionable_token_kinds_return_none() {
        assert_eq!(
            action_command(&tok(OutputTokenKind::Url, "https://example.com/a"), "vim"),
            None
        );
        assert_eq!(
            action_command(&tok(OutputTokenKind::Ip, "192.168.1.20"), "vim"),
            None
        );
        assert_eq!(
            action_command(
                &tok(
                    OutputTokenKind::Uuid,
                    "123e4567-e89b-12d3-a456-426614174000"
                ),
                "vim"
            ),
            None
        );
    }

    // -----------------------------------------------------------------------
    // Shell quoting and safe special filenames
    // -----------------------------------------------------------------------

    #[test]
    fn hostile_shell_metacharacters_in_paths_are_quoted_literally() {
        let cases = [
            ("src/my file.rs", "vim -- 'src/my file.rs'"),
            ("src/it's.rs", "vim -- 'src/it'\\''s.rs'"),
            ("src/$(whoami).rs", "vim -- 'src/$(whoami).rs'"),
            ("src/`id`.rs", "vim -- 'src/`id`.rs'"),
            ("src/a;rm -rf /.rs", "vim -- 'src/a;rm -rf /.rs'"),
            ("~/notes/today.md", "vim -- '~/notes/today.md'"),
            ("./-weird.rs", "vim -- ./-weird.rs"),
            ("./+page.svelte", "vim -- ./+page.svelte"),
            ("src/routes/+page.svelte", "vim -- src/routes/+page.svelte"),
            ("Cargo.toml", "vim -- Cargo.toml"),
        ];
        for (raw, expected) in cases {
            assert_eq!(
                action_command(&tok(OutputTokenKind::Path, raw), "vim").as_deref(),
                Some(expected),
                "raw={raw}"
            );
        }

        // Locations with spaces/quotes quote the combined file:line:col argument
        // for hx and code, and the file path alone for vim/nano.
        let loc_space = tok(OutputTokenKind::Location, "src/my file.rs:42:7");
        assert_eq!(
            action_command(&loc_space, "vim").as_deref(),
            Some("vim +42 -- 'src/my file.rs'")
        );
        assert_eq!(
            action_command(&loc_space, "nano").as_deref(),
            Some("nano +42,7 -- 'src/my file.rs'")
        );
        assert_eq!(
            action_command(&loc_space, "hx").as_deref(),
            Some("hx -- 'src/my file.rs:42:7'")
        );
        assert_eq!(
            action_command(&loc_space, "code").as_deref(),
            Some("code --goto 'src/my file.rs:42:7'")
        );

        let loc_plus = tok(OutputTokenKind::Location, "./+page.svelte:12:3");
        assert_eq!(
            action_command(&loc_plus, "nvim").as_deref(),
            Some("nvim +12 -- ./+page.svelte")
        );
        assert_eq!(
            action_command(&loc_plus, "code").as_deref(),
            Some("code --goto ./+page.svelte:12:3")
        );

        let loc_dash = tok(OutputTokenKind::Location, "./-weird.rs:12:3");
        assert_eq!(
            action_command(&loc_dash, "code").as_deref(),
            Some("code --goto ./-weird.rs:12:3")
        );
    }

    // -----------------------------------------------------------------------
    // Suspicious paths, injection attempts, URI schemes, control chars
    // -----------------------------------------------------------------------

    #[test]
    fn rejects_flag_option_ex_injection_uri_schemes_and_control_chars_in_paths() {
        let hostile_paths = [
            "",
            "   ",
            " src/main.rs",
            "src/main.rs ",
            ".",
            "..",
            "/",
            "./",
            "../",
            "~",
            "~/",
            "1/2",
            "2024/01/02",
            "justaword",
            "v1.2.3",
            ".env",
            "..a",
            // Flag / option injection
            "-rf",
            "--help",
            "--cmd=!id",
            "-u/tmp/evil.vim",
            "-c/evil",
            "-I/usr/include",
            "--user-data-dir=/tmp/x",
            "-evil.rs",
            // Ex command injection
            "+!id",
            "+q",
            "+!sh/foo",
            "+page.svelte",
            "+set/foo",
            // URI schemes & remote/editor-handler targets
            "https://example.com/a",
            "http://example.com/a",
            "file:///etc/passwd",
            "file:/etc/passwd",
            "scp://host/etc/passwd",
            "sftp://host/file",
            "ftp://host/file",
            "s3://bucket/key",
            "vscode://file/etc/passwd",
            "term://bash",
            "term:/bin/sh",
            "zipfile:/tmp/a.zip::inner",
            "tarfile:/tmp/a.tar::inner",
            "mailto:user@example.com/x",
            "git@github.com:org/repo.git",
            "dir/http://evil.example/x",
            "ghcr.io/org/app:latest",
            "C:/Windows/System32",
            // UNC / network paths
            "//evil.host/share/file",
            "\\\\server\\share\\file",
            // Control, invisible/bidi, and Unicode line separators
            "src/a\0b.rs",
            "src/a\nb.rs",
            "src/a\rb.rs",
            "src/a\tb.rs",
            "src/a\x1b[31mb.rs",
            "src/a\x7fb.rs",
            "src/a\u{202E}b.rs",
            "src/a\u{200B}b.rs",
            "src/a\u{FEFF}b.rs",
            "src/a\u{2028}b.rs",
            "src/a\u{2029}b.rs",
        ];

        for editor in ["vim", "nano", "hx", "code"] {
            for path in hostile_paths {
                assert_eq!(
                    action_command(&tok(OutputTokenKind::Path, path), editor),
                    None,
                    "path={path:?} editor={editor}"
                );
            }
        }
    }

    #[test]
    fn rejects_hostile_and_malformed_locations() {
        let hostile_locations = [
            "",
            "src/main.rs",
            ":42",
            "src/main.rs:",
            "src/main.rs:0",
            "src/main.rs:42:0",
            "src/main.rs:42:",
            "src/main.rs:1:2:3",
            "src/main.rs:999999999999999999",
            "src/main.rs:-42",
            "src/main.rs:+42",
            "src/main.rs:+!id",
            "src/main.rs:42:+!id",
            "src/main.rs:42;id",
            "src/main.rs:42:7;id",
            "src/main.rs:42\nid",
            "src/main.rs:42\u{202E}",
            "-evil.rs:42",
            "-evil.rs:42:7",
            "--cmd=!id.rs:1",
            "+!id.rs:42",
            "+page.svelte:42:7",
            "localhost:3000",
            "file:///etc/passwd:10",
            "file:/etc/passwd:10",
            "scp://host/a.rs:10",
            "zipfile:/tmp/a.zip:10",
            "//server/share/a.rs:10",
            "src/a\nb.rs:10",
            "src/a\0b.rs:10",
        ];

        for editor in ["vim", "nano", "hx", "code"] {
            for loc in hostile_locations {
                assert_eq!(
                    action_command(&tok(OutputTokenKind::Location, loc), editor),
                    None,
                    "loc={loc:?} editor={editor}"
                );
            }
        }
    }

    #[test]
    fn literal_tokens_are_still_available_when_editor_actions_are_unsafe() {
        let tokens =
            scan_output(b"git@github.com:org/repo.git ghcr.io/org/app:latest +cmd.rs:5\n").tokens;
        assert_eq!(tokens.len(), 3);
        assert!(
            tokens
                .iter()
                .all(|token| action_command(token, "vim").is_none())
        );
    }
}
