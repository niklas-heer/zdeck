//! Validated records for saved workflows and project sessions, plus safe
//! parameter rendering. Nothing here touches the file system or a shell.

use std::path::Path;

use serde::{Deserialize, Serialize};
use zdeck_core::output::{is_invisible, quote_literal_word, sensitive_script};

/// Longest workflow or session name, in bytes.
pub const MAX_NAME_BYTES: usize = 64;
/// Longest workflow template, draft or recent command, in bytes.
pub const MAX_COMMAND_BYTES: usize = 4096;
/// Longest description or context label, in bytes.
pub const MAX_LABEL_BYTES: usize = 200;
/// Longest saved directory, in bytes.
pub const MAX_DIR_BYTES: usize = 4096;
/// Longest parameter name, in bytes.
pub const MAX_PARAM_NAME_BYTES: usize = 32;
/// Longest parameter value, in bytes.
pub const MAX_PARAM_VALUE_BYTES: usize = 1024;
/// Most parameters one workflow declares.
pub const MAX_PARAMS: usize = 16;
/// Most recent commands kept with one session.
pub const MAX_RECENT: usize = 10;
/// Most workflows kept in the file.
pub const MAX_WORKFLOWS: usize = 128;
/// Most sessions kept in the file.
pub const MAX_SESSIONS: usize = 64;
/// Most pinned commands kept with one session.
pub const MAX_PINNED: usize = 16;
/// Most notes kept with one session.
pub const MAX_NOTES: usize = 16;

/// One declared workflow parameter and its editable default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Param {
    /// Placeholder name, written `{name}` in the template.
    pub name: String,
    /// Value used when the caller gives none. `None` renders a fill-in marker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

/// A named command template with safely quoted parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workflow {
    /// Unique name.
    pub name: String,
    /// Command text with `{param}` placeholders for declared parameters.
    pub template: String,
    /// Declared parameters in template order of declaration.
    #[serde(default)]
    pub params: Vec<Param>,
    /// Display-only note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Absolute project directory the workflow belongs to; `None` is global.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
}

/// An explicitly saved project session. Resuming never runs anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSession {
    /// Unique name.
    pub name: String,
    /// Absolute working directory.
    pub cwd: String,
    /// Command line restored into the editor for review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    /// Optional label describing what the session was about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// Filtered recent commands from this directory, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent: Vec<String>,
    /// Unix seconds when the session was saved.
    #[serde(default)]
    pub saved_at: u64,
    /// Commands the user pinned to this project, in the order pinned. They
    /// survive `session save --force` and `session update`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned: Vec<String>,
    /// Short display-only notes about the project, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Unix seconds when the session was last saved, updated or resumed.
    /// `session resume -` picks the highest.
    #[serde(default)]
    pub used_at: u64,
}

/// Checks a workflow or session name: ASCII letters, digits, `.`, `_`, `-`.
///
/// # Errors
///
/// Returns a user-facing message when the name is empty, too long, or holds
/// other characters.
pub fn check_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && !name.starts_with(['-', '.'])
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err(format!(
            "invalid name '{}': use up to {MAX_NAME_BYTES} letters, digits, '.', '_' or '-', not starting with '-' or '.'",
            name.escape_default()
        ))
    }
}

fn check_param_name(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let ok = name.len() <= MAX_PARAM_NAME_BYTES
        && chars
            .next()
            .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err(format!(
            "invalid parameter name '{}': start with a letter or '_', then letters, digits, '_' or '-'",
            name.escape_default()
        ))
    }
}

/// True when `text` holds no control or invisible characters. With
/// `multiline`, newlines and tabs are allowed.
fn clean(text: &str, multiline: bool) -> bool {
    text.chars().all(|ch| {
        (multiline && matches!(ch, '\n' | '\t'))
            || !(ch.is_control() || is_invisible(ch) || matches!(ch, '\u{2028}' | '\u{2029}'))
    })
}

fn check_text(what: &str, text: &str, max: usize, multiline: bool) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err(format!("{what} is empty"));
    }
    if text.len() > max {
        return Err(format!("{what} is longer than {max} bytes"));
    }
    if !clean(text, multiline) {
        return Err(format!("{what} holds control or invisible characters"));
    }
    Ok(())
}

fn check_secret_free(what: &str, text: &str) -> Result<(), String> {
    if sensitive_script(text) {
        Err(format!(
            "{what} looks like it holds a secret; refer to an environment variable instead"
        ))
    } else {
        Ok(())
    }
}

/// Checks a saved directory: absolute, bounded, printable.
///
/// # Errors
///
/// Returns a user-facing message for a relative, oversized or unsafe path.
pub fn check_dir(dir: &str) -> Result<(), String> {
    check_text("directory", dir, MAX_DIR_BYTES, false)?;
    if !Path::new(dir).is_absolute() {
        return Err("directory must be an absolute path".to_owned());
    }
    check_secret_free("directory", dir)
}

/// Checks a parameter value given on the command line or saved as a default.
///
/// # Errors
///
/// Returns a user-facing message for an empty, oversized, unsafe or
/// secret-looking value.
pub fn check_value(name: &str, value: &str) -> Result<(), String> {
    let what = format!("value for '{name}'");
    if value.is_empty() {
        return Err(format!("{what} is empty"));
    }
    if value.len() > MAX_PARAM_VALUE_BYTES {
        return Err(format!(
            "{what} is longer than {MAX_PARAM_VALUE_BYTES} bytes"
        ));
    }
    if !clean(value, false) {
        return Err(format!("{what} holds control or invisible characters"));
    }
    check_secret_free(&what, value)
}

/// Checks a recent command collected from history. Unlike user-given text,
/// unsafe commands are dropped silently by the caller.
#[must_use]
pub fn safe_recent(command: &str) -> bool {
    !command.trim().is_empty()
        && command.len() <= MAX_COMMAND_BYTES
        && !command.starts_with(char::is_whitespace)
        && clean(command, false)
        && !sensitive_script(command)
}

impl Workflow {
    /// Checks every field.
    ///
    /// # Errors
    ///
    /// Returns the first problem as a user-facing message.
    pub fn validate(&self) -> Result<(), String> {
        check_name(&self.name)?;
        check_text("template", &self.template, MAX_COMMAND_BYTES, false)?;
        check_secret_free("template", &self.template)?;
        self.check_positions()?;
        if self.params.len() > MAX_PARAMS {
            return Err(format!("a workflow takes at most {MAX_PARAMS} parameters"));
        }
        for (index, param) in self.params.iter().enumerate() {
            check_param_name(&param.name)?;
            if self
                .params
                .iter()
                .take(index)
                .any(|other| other.name == param.name)
            {
                return Err(format!("parameter '{}' is declared twice", param.name));
            }
            if !placeholders(&self.template).any(|name| name == param.name) {
                return Err(format!(
                    "parameter '{}' does not appear as {{{}}} in the template",
                    param.name, param.name
                ));
            }
            if let Some(value) = &param.default {
                check_value(&param.name, value)?;
            }
        }
        if let Some(description) = &self.description {
            check_text("description", description, MAX_LABEL_BYTES, false)?;
        }
        if let Some(dir) = &self.dir {
            check_dir(dir)?;
        }
        Ok(())
    }

    // A quoted value can only be spliced into ordinary shell text.
    // Avoid trying to guess at nested shell grammars.
    fn check_positions(&self) -> Result<(), String> {
        for (start, _, name) in placeholder_spans(&self.template) {
            if !self.params.iter().any(|p| p.name == name) {
                continue;
            }
            let prefix = self.template.get(..start).unwrap_or_default();
            if prefix.contains(['\\', '\'', '"', '`', '(', ')'])
                || prefix.contains("<<")
                || prefix
                    .rsplit_once("${")
                    .is_some_and(|(_, tail)| !tail.contains('}'))
                || prefix
                    .rsplit_once('[')
                    .is_some_and(|(_, tail)| !tail.contains(']'))
            {
                return Err(format!(
                    "Put {{{name}}} in an unquoted argument outside shell expressions"
                ));
            }
        }
        Ok(())
    }

    /// Renders the command with each declared `{param}` replaced by its quoted
    /// value from `values`, else its default, else a quoted `<name>` marker.
    ///
    /// Values are always quoted as one literal shell word, so they can never
    /// add commands, redirections or expansions.
    ///
    /// # Errors
    ///
    /// Fails when `values` names an undeclared parameter or holds an unsafe
    /// value.
    pub fn render(&self, values: &[(String, String)]) -> Result<String, String> {
        self.check_positions()?;
        for (name, value) in values {
            if !self.params.iter().any(|param| &param.name == name) {
                return Err(format!(
                    "workflow '{}' has no parameter '{}'",
                    self.name,
                    name.escape_default()
                ));
            }
            check_value(name, value)?;
        }
        let lookup = |name: &str| -> Option<String> {
            let param = self.params.iter().find(|param| param.name == name)?;
            let value = values
                .iter()
                .rev()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
                .or(param.default.as_deref());
            let word = value.map_or_else(|| format!("<{name}>"), str::to_owned);
            quote_literal_word(&word)
        };
        Ok(substitute(&self.template, lookup))
    }

    /// True when this workflow applies in `cwd`: global, or scoped to `cwd` or
    /// one of its parents.
    #[must_use]
    pub fn applies_in(&self, cwd: &str) -> bool {
        self.dir
            .as_deref()
            .is_none_or(|dir| Path::new(cwd).starts_with(dir))
    }
}

impl SavedSession {
    /// Checks every field.
    ///
    /// # Errors
    ///
    /// Returns the first problem as a user-facing message.
    pub fn validate(&self) -> Result<(), String> {
        check_name(&self.name)?;
        check_dir(&self.cwd)?;
        if let Some(draft) = &self.draft {
            check_text("draft", draft, MAX_COMMAND_BYTES, true)?;
            check_secret_free("draft", draft)?;
        }
        if let Some(context) = &self.context {
            check_text("context", context, MAX_LABEL_BYTES, false)?;
            check_secret_free("context", context)?;
        }
        if self.recent.len() > MAX_RECENT {
            return Err(format!(
                "a session keeps at most {MAX_RECENT} recent commands"
            ));
        }
        if !self.recent.iter().all(|command| safe_recent(command)) {
            return Err("a recent command is unsafe to restore".to_owned());
        }
        if self.pinned.len() > MAX_PINNED {
            return Err(format!(
                "a session keeps at most {MAX_PINNED} pinned commands"
            ));
        }
        for command in &self.pinned {
            check_pin(command)?;
        }
        if self.notes.len() > MAX_NOTES {
            return Err(format!("a session keeps at most {MAX_NOTES} notes"));
        }
        for note in &self.notes {
            check_note(note)?;
        }
        Ok(())
    }

    /// When the session was last used, falling back to when it was saved.
    #[must_use]
    pub fn last_used(&self) -> u64 {
        self.used_at.max(self.saved_at)
    }
}

/// Checks a command the user pins to a session: one line, bounded, printable
/// and free of secrets.
///
/// # Errors
///
/// Returns a user-facing message for an unsafe command.
pub fn check_pin(command: &str) -> Result<(), String> {
    check_text("pinned command", command, MAX_COMMAND_BYTES, false)?;
    check_secret_free("pinned command", command)
}

/// Checks a session note: one line, bounded, printable and free of secrets.
///
/// # Errors
///
/// Returns a user-facing message for an unsafe note.
pub fn check_note(note: &str) -> Result<(), String> {
    check_text("note", note, MAX_LABEL_BYTES, false)?;
    check_secret_free("note", note)
}

/// Byte ranges of `{name}` placeholders whose `{` is not preceded by `$`.
pub(super) fn placeholder_spans(template: &str) -> impl Iterator<Item = (usize, usize, &str)> {
    let mut search = 0;
    std::iter::from_fn(move || {
        loop {
            let rest = template.get(search..)?;
            let open = search.checked_add(rest.find('{')?)?;
            let after = open.checked_add(1)?;
            search = after;
            let tail = template.get(after..)?;
            let len = tail.find('}')?;
            let name = tail.get(..len)?;
            let dollar = template
                .get(..open)
                .is_some_and(|before| before.ends_with('$'));
            if dollar || check_param_name(name).is_err() {
                continue;
            }
            let end = after.checked_add(len)?.checked_add(1)?;
            search = end;
            return Some((open, end, name));
        }
    })
}

/// Names of every `{name}` placeholder in `template`, declared or not.
pub fn placeholders(template: &str) -> impl Iterator<Item = &str> {
    placeholder_spans(template).map(|(_, _, name)| name)
}

/// Replaces each placeholder for which `lookup` returns text; other text,
/// including undeclared `{word}` and `${var}`, is kept verbatim.
fn substitute(template: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut copied = 0;
    for (start, end, name) in placeholder_spans(template) {
        if let Some(word) = lookup(name) {
            out.push_str(template.get(copied..start).unwrap_or_default());
            out.push_str(&word);
            copied = end;
        }
    }
    out.push_str(template.get(copied..).unwrap_or_default());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workflow(template: &str, params: &[(&str, Option<&str>)]) -> Workflow {
        Workflow {
            name: "deploy".into(),
            template: template.into(),
            params: params
                .iter()
                .map(|(name, default)| Param {
                    name: (*name).into(),
                    default: default.map(str::to_owned),
                })
                .collect(),
            description: None,
            dir: None,
        }
    }

    fn values(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn rejects_placeholders_inside_shell_syntax() {
        for template in [
            r#"echo "{msg}""#,
            "echo '{msg}'",
            "echo $(echo {msg})",
            "echo `echo {msg}`",
            "cat <<{msg}",
            r"echo \{msg}",
            "echo ${x:-{msg}}",
        ] {
            let flow = workflow(template, &[("msg", None)]);
            assert!(flow.validate().is_err(), "{template}");
            assert!(flow.render(&values(&[("msg", "$(id)")])).is_err());
        }
    }

    #[test]
    fn values_render_as_one_literal_word() {
        let flow = workflow(
            "kubectl -n {ns} rollout restart {app}",
            &[("ns", Some("prod")), ("app", None)],
        );
        assert_eq!(flow.validate(), Ok(()));
        assert_eq!(
            flow.render(&[]).as_deref(),
            Ok("kubectl -n prod rollout restart '<app>'")
        );
        assert_eq!(
            flow.render(&values(&[("app", "web; rm -rf ~"), ("ns", "$(id)")]))
                .as_deref(),
            Ok("kubectl -n '$(id)' rollout restart 'web; rm -rf ~'")
        );
        assert_eq!(
            flow.render(&values(&[("app", "it's")])).as_deref(),
            Ok("kubectl -n prod rollout restart 'it'\\''s'")
        );
    }

    #[test]
    fn undeclared_braces_and_shell_variables_stay_literal() {
        let flow = workflow(
            "git log @{u}..HEAD ${ref} {ref} {}",
            &[("ref", Some("main"))],
        );
        assert_eq!(
            flow.render(&[]).as_deref(),
            Ok("git log @{u}..HEAD ${ref} main {}")
        );
    }

    #[test]
    fn rendering_rejects_unknown_or_unsafe_values() {
        let flow = workflow("echo {x}", &[("x", None)]);
        assert!(flow.render(&values(&[("y", "1")])).is_err());
        assert!(flow.render(&values(&[("x", "a\nb")])).is_err());
        assert!(flow.render(&values(&[("x", "")])).is_err());
        assert!(flow.render(&values(&[("x", "\u{202e}x")])).is_err());
    }

    #[test]
    fn validation_catches_bad_workflows() {
        assert!(workflow("echo hi", &[("x", None)]).validate().is_err());
        assert!(
            workflow("echo {x} {x}", &[("x", None), ("x", None)])
                .validate()
                .is_err()
        );
        assert!(workflow("echo ${x}", &[("x", None)]).validate().is_err());
        assert!(workflow("echo\nrm", &[]).validate().is_err());
        assert!(
            workflow("git clone https://user:pw@host/r", &[])
                .validate()
                .is_err()
        );
        assert!(
            workflow("echo {t}", &[("t", Some("ghp_abcdefghijklmnopqrstuvwxyz"))])
                .validate()
                .is_err()
        );
        let mut bad_name = workflow("echo", &[]);
        bad_name.name = "../x".into();
        assert!(bad_name.validate().is_err());
        let mut relative = workflow("echo", &[]);
        relative.dir = Some("proj".into());
        assert!(relative.validate().is_err());
    }

    #[test]
    fn scope_matches_whole_path_components() {
        let mut flow = workflow("make", &[]);
        assert!(flow.applies_in("/anywhere"));
        flow.dir = Some("/src/app".into());
        assert!(flow.applies_in("/src/app"));
        assert!(flow.applies_in("/src/app/web"));
        assert!(!flow.applies_in("/src/application"));
        assert!(!flow.applies_in("/src"));
    }

    #[test]
    fn sessions_refuse_secrets_and_control_characters() {
        let base = SavedSession {
            name: "bug-42".into(),
            cwd: "/src/app".into(),
            draft: Some("cargo test login\n  --nocapture".into()),
            context: Some("login bug".into()),
            recent: vec!["git status".into()],
            saved_at: 0,
            pinned: vec!["cargo nextest run".into()],
            notes: vec!["ask about the retry flag".into()],
            used_at: 0,
        };
        assert_eq!(base.validate(), Ok(()));
        let mut pin = base.clone();
        pin.pinned = vec!["curl https://u:p@host/".into()];
        assert!(pin.validate().is_err(), "secret pin");
        pin.pinned = vec!["make\nrm -rf ~".into()];
        assert!(pin.validate().is_err(), "multi-line pin");
        let mut note = base.clone();
        note.notes = vec!["\u{202e}reversed".into()];
        assert!(note.validate().is_err(), "invisible note");
        note.notes = vec!["n".into(); MAX_NOTES.saturating_add(1)];
        assert!(note.validate().is_err(), "too many notes");
        let mut escape = base.clone();
        escape.draft = Some("echo \u{1b}[2J".into());
        assert!(escape.validate().is_err());
        let mut secret = base.clone();
        secret.draft = Some("git clone https://me:hunter2@example.com/r".into());
        assert!(secret.validate().is_err());
        let mut recent = base;
        recent.recent = vec![" hidden".into()];
        assert!(recent.validate().is_err());
    }

    #[test]
    fn recent_filter_drops_secret_looking_commands() {
        assert!(safe_recent("cargo build"));
        assert!(!safe_recent("curl https://u:p@host/"));
        assert!(!safe_recent(" leading-space"));
        assert!(!safe_recent("a\u{7}"));
    }
}
