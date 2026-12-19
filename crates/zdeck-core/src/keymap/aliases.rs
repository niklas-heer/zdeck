//! Optional user key aliases for picker shortcuts (`[keys]` in `config.toml`).
//!
//! Aliases only *add* keys. They never replace a built-in binding, so the
//! invariants of [`super::resolve`] keep holding with any alias set:
//!
//! - Only `F1`..`F12`, `Ctrl-<letter>` and `Alt-<letter or digit>` can be aliased.
//!   `Enter`, `Tab`, `Escape`, arrows, printable text and paste are never touched.
//! - Keys the terminal or shell needs (`Ctrl-C`, `Ctrl-D`, `Ctrl-Z`, the C0
//!   spellings of `Enter`, `Tab` and `Backspace`, and XON/XOFF flow control)
//!   are reserved.
//! - A key that already has a built-in meaning in any prompt or picker context
//!   is a conflict and is rejected.
//! - Every alias target is a navigation or display action that also appears in
//!   the `F4` action list, so an alias can never submit or replace a line.
//!
//! ```
//! use zdeck_core::keymap::{KeyAliases, KeymapContext, Shortcut, resolve_with};
//! use zdeck_core::{Action, InputEvent, Key, KeyCode};
//!
//! let (aliases, issues) = KeyAliases::build([("history", "F5"), ("tasks", "ctrl-c")]);
//! assert_eq!(aliases.lookup(&Key::plain(KeyCode::F(5))), Some(Shortcut::History));
//! assert_eq!(issues.len(), 1); // Ctrl-C stays the interrupt key.
//!
//! let f5 = InputEvent::Key(Key::plain(KeyCode::F(5)));
//! let ctx = KeymapContext::default();
//! assert_eq!(resolve_with(&f5, ctx, &aliases), Action::OpenHistoryOverlay);
//! ```

use std::fmt;

use super::{KeymapContext, resolve_overlay, resolve_prompt};
use crate::proto::{Action, Key, KeyCode, Modifiers, WorkspacePage};

/// Upper bound on accepted aliases, so a runaway config cannot bloat lookups.
pub const MAX_KEY_ALIASES: usize = 32;

/// A picker or display shortcut that a user key alias may trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Shortcut {
    /// `F4` action list.
    Actions,
    /// `Ctrl-R` history search.
    History,
    /// History search limited to failed commands.
    Failed,
    /// `Alt-C` directory jump.
    Directories,
    /// `Ctrl-T` file search.
    Files,
    /// `Alt-O` output reuse.
    Output,
    /// `F3` project tasks.
    Tasks,
    /// `F2` theme and status bar picker.
    Themes,
    /// `Alt-P` repository plugin review.
    Trust,
    /// `F1` command help panel.
    Info,
    /// Next-command suggestions.
    Suggestions,
    /// Quiet focus mode.
    Focus,
    /// Project overview.
    Project,
    /// Offline assistant.
    Ask,
    /// `Alt-H` past output search.
    Runs,
    /// Compare two runs.
    Compare,
    /// Problems from the last failure.
    Problems,
    /// Review the last failure before retrying.
    Retry,
    /// Branches and changed files.
    Git,
    /// Managed background jobs.
    Jobs,
    /// Offline extension browser.
    Extensions,
    /// Saved workflows and sessions.
    Workflows,
    /// Saved output.
    Saved,
}

impl Shortcut {
    /// Every shortcut, in documentation order.
    pub const ALL: [Self; 23] = [
        Self::Actions,
        Self::History,
        Self::Failed,
        Self::Directories,
        Self::Files,
        Self::Output,
        Self::Tasks,
        Self::Themes,
        Self::Trust,
        Self::Info,
        Self::Suggestions,
        Self::Focus,
        Self::Project,
        Self::Ask,
        Self::Runs,
        Self::Compare,
        Self::Problems,
        Self::Retry,
        Self::Git,
        Self::Jobs,
        Self::Extensions,
        Self::Workflows,
        Self::Saved,
    ];

    /// Returns the name used in the `[keys]` table.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Actions => "actions",
            Self::History => "history",
            Self::Failed => "failed",
            Self::Directories => "directories",
            Self::Files => "files",
            Self::Output => "output",
            Self::Tasks => "tasks",
            Self::Themes => "themes",
            Self::Trust => "trust",
            Self::Info => "info",
            Self::Suggestions => "suggestions",
            Self::Focus => "focus",
            Self::Project => "project",
            Self::Ask => "ask",
            Self::Runs => "runs",
            Self::Compare => "compare",
            Self::Problems => "problems",
            Self::Retry => "retry",
            Self::Git => "git",
            Self::Jobs => "jobs",
            Self::Extensions => "extensions",
            Self::Workflows => "workflows",
            Self::Saved => "saved",
        }
    }

    /// Parses a `[keys]` table name, ignoring ASCII case.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim();
        Self::ALL
            .into_iter()
            .find(|shortcut| shortcut.name().eq_ignore_ascii_case(name))
    }

    /// Returns the action the shortcut triggers. None of them submit a line.
    #[must_use]
    pub const fn action(self) -> Action {
        match self {
            Self::Actions => Action::OpenActionsOverlay,
            Self::History => Action::OpenHistoryOverlay,
            Self::Failed => Action::OpenFailedHistory,
            Self::Directories => Action::OpenDirectoryOverlay,
            Self::Files => Action::OpenFilesOverlay,
            Self::Output => Action::OpenOutputOverlay,
            Self::Tasks => Action::OpenTasksOverlay,
            Self::Themes => Action::OpenThemeOverlay,
            Self::Trust => Action::OpenTrustOverlay,
            Self::Info => Action::ToggleInfoPanel,
            Self::Suggestions => Action::OpenSuggestions,
            Self::Focus => Action::ToggleFocus,
            Self::Project => Action::Workspace(WorkspacePage::Project),
            Self::Ask => Action::Workspace(WorkspacePage::Ask),
            Self::Runs => Action::Workspace(WorkspacePage::Runs),
            Self::Compare => Action::Workspace(WorkspacePage::Compare),
            Self::Problems => Action::Workspace(WorkspacePage::Problems),
            Self::Retry => Action::Workspace(WorkspacePage::Retry),
            Self::Git => Action::Workspace(WorkspacePage::Git),
            Self::Jobs => Action::Workspace(WorkspacePage::Jobs),
            Self::Extensions => Action::Workspace(WorkspacePage::Extensions),
            Self::Workflows => Action::Workspace(WorkspacePage::Workflows),
            Self::Saved => Action::Workspace(WorkspacePage::Saved),
        }
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Why one `[keys]` entry was not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyAliasProblem {
    /// The table name is not a known [`Shortcut`].
    UnknownShortcut,
    /// The key spelling is not `F1`..`F12`, `Ctrl-<letter>` or `Alt-<letter or digit>`.
    InvalidKey,
    /// The key belongs to the terminal or shell, for the given reason.
    Reserved {
        /// The parsed key.
        key: Key,
        /// What the key is needed for.
        reason: &'static str,
    },
    /// The key already has a built-in binding.
    Builtin {
        /// The parsed key.
        key: Key,
        /// The built-in action it keeps.
        action: Action,
    },
    /// An earlier entry already claimed this key.
    Duplicate {
        /// The parsed key.
        key: Key,
        /// The shortcut that keeps the key.
        first: Shortcut,
    },
    /// More than [`MAX_KEY_ALIASES`] aliases were given.
    TooMany,
}

/// One rejected `[keys]` entry, ready to show as a config warning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyAliasIssue {
    /// The table name as written.
    pub shortcut: String,
    /// The key spelling as written.
    pub spec: String,
    /// Why it was skipped.
    pub problem: KeyAliasProblem,
}

impl fmt::Display for KeyAliasIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "keys.{} = {:?}: ", self.shortcut, self.spec)?;
        match &self.problem {
            KeyAliasProblem::UnknownShortcut => {
                write!(f, "unknown shortcut; use one of ")?;
                for (index, shortcut) in Shortcut::ALL.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    f.write_str(shortcut.name())?;
                }
                Ok(())
            }
            KeyAliasProblem::InvalidKey => {
                f.write_str("use F1-F12, Ctrl-<letter> or Alt-<letter or digit>")
            }
            KeyAliasProblem::Reserved { key, reason } => {
                write!(f, "{} is reserved for {reason}", key_label(key))
            }
            KeyAliasProblem::Builtin { key, action } => write!(
                f,
                "{} already does {}; pick a free key",
                key_label(key),
                action_label(action)
            ),
            KeyAliasProblem::Duplicate { key, first } => {
                write!(f, "{} is already an alias for {first}", key_label(key))
            }
            KeyAliasProblem::TooMany => write!(f, "more than {MAX_KEY_ALIASES} aliases"),
        }
    }
}

/// Validated user key aliases. Built only through [`KeyAliases::build`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyAliases {
    bindings: Vec<(Key, Shortcut)>,
}

impl KeyAliases {
    /// Validates `(shortcut name, key spelling)` pairs in order.
    ///
    /// Accepted pairs become aliases. Every rejected pair yields one issue; a
    /// rejected pair never changes any binding.
    #[must_use]
    pub fn build<'a, I>(entries: I) -> (Self, Vec<KeyAliasIssue>)
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        let mut aliases = Self::default();
        let mut issues = Vec::new();
        for (name, spec) in entries {
            let issue = |problem| KeyAliasIssue {
                shortcut: name.to_owned(),
                spec: spec.to_owned(),
                problem,
            };
            match aliases.check(name, spec) {
                Ok((key, shortcut)) => aliases.bindings.push((key, shortcut)),
                Err(problem) => issues.push(issue(problem)),
            }
        }
        (aliases, issues)
    }

    fn check(&self, name: &str, spec: &str) -> Result<(Key, Shortcut), KeyAliasProblem> {
        let shortcut = Shortcut::from_name(name).ok_or(KeyAliasProblem::UnknownShortcut)?;
        let key = parse_key(spec).ok_or(KeyAliasProblem::InvalidKey)?;
        if let Some(reason) = reserved_reason(&key) {
            return Err(KeyAliasProblem::Reserved { key, reason });
        }
        if let Some(action) = builtin_action(&key) {
            return Err(KeyAliasProblem::Builtin { key, action });
        }
        if let Some(first) = self.lookup(&key) {
            return Err(KeyAliasProblem::Duplicate { key, first });
        }
        if self.bindings.len() >= MAX_KEY_ALIASES {
            return Err(KeyAliasProblem::TooMany);
        }
        Ok((key, shortcut))
    }

    /// Returns the shortcut aliased to `key`, if any.
    #[must_use]
    pub fn lookup(&self, key: &Key) -> Option<Shortcut> {
        self.bindings
            .iter()
            .find(|(bound, _)| bound == key)
            .map(|(_, shortcut)| *shortcut)
    }

    /// Returns the accepted `(key, shortcut)` pairs in config order.
    #[must_use]
    pub fn bindings(&self) -> &[(Key, Shortcut)] {
        &self.bindings
    }

    /// Returns whether no alias was accepted.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    /// Returns display labels (`"F5"`, `"Ctrl-G"`) of the aliases triggering `action`.
    #[must_use]
    pub fn labels_for(&self, action: &Action) -> Vec<String> {
        self.bindings
            .iter()
            .filter(|(_, shortcut)| shortcut.action() == *action)
            .map(|(key, _)| key_label(key))
            .collect()
    }
}

/// Parses `F5`, `ctrl-g`, `Ctrl+G`, `alt-x` or `meta+1` into a [`Key`].
///
/// Returns `None` for any other spelling, including modifier-only, multi-modifier,
/// `Shift`, and named keys such as `Enter` or `Tab`.
#[must_use]
pub fn parse_key(spec: &str) -> Option<Key> {
    let spec = spec.trim().to_ascii_lowercase();
    let (modifier, rest) = match spec.split_once(['-', '+']) {
        Some((modifier, rest)) if !rest.is_empty() => (Some(modifier), rest),
        _ => (None, spec.as_str()),
    };
    let mut chars = rest.chars();
    let single = match (chars.next(), chars.next()) {
        (Some(ch), None) => Some(ch),
        _ => None,
    };
    match (modifier, single) {
        (None, _) => {
            let number = rest.strip_prefix('f')?.parse::<u8>().ok()?;
            ((1..=12).contains(&number) && !rest.starts_with("f0"))
                .then(|| Key::plain(KeyCode::F(number)))
        }
        (Some("ctrl" | "control" | "c"), Some(ch)) if ch.is_ascii_lowercase() => {
            Some(Key::ctrl(ch))
        }
        (Some("alt" | "meta" | "option" | "m"), Some(ch))
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() =>
        {
            Some(Key {
                code: KeyCode::Char(ch),
                modifiers: Modifiers {
                    ctrl: false,
                    alt: true,
                    shift: false,
                },
            })
        }
        _ => None,
    }
}

/// Formats a key the way the docs and the `F4` list spell it (`Ctrl-G`, `Alt-X`, `F5`).
#[must_use]
pub fn key_label(key: &Key) -> String {
    let base = match key.code {
        KeyCode::Char(ch) => ch.to_ascii_uppercase().to_string(),
        KeyCode::F(n) => format!("F{n}"),
        KeyCode::Enter => "Enter".to_owned(),
        KeyCode::Tab => "Tab".to_owned(),
        KeyCode::BackTab => "Shift-Tab".to_owned(),
        KeyCode::Backspace => "Backspace".to_owned(),
        KeyCode::Delete => "Delete".to_owned(),
        KeyCode::Escape => "Esc".to_owned(),
        KeyCode::Left => "Left".to_owned(),
        KeyCode::Right => "Right".to_owned(),
        KeyCode::Up => "Up".to_owned(),
        KeyCode::Down => "Down".to_owned(),
        KeyCode::Home => "Home".to_owned(),
        KeyCode::End => "End".to_owned(),
        KeyCode::PageUp => "PageUp".to_owned(),
        KeyCode::PageDown => "PageDown".to_owned(),
    };
    let Modifiers { ctrl, alt, shift } = key.modifiers;
    let mut label = String::new();
    for (on, name) in [(ctrl, "Ctrl-"), (alt, "Alt-"), (shift, "Shift-")] {
        if on {
            label.push_str(name);
        }
    }
    label.push_str(&base);
    label
}

/// Keys that belong to the terminal, the TTY driver, or core line editing.
const fn reserved_reason(key: &Key) -> Option<&'static str> {
    if !key.modifiers.ctrl {
        return None;
    }
    match key.code {
        KeyCode::Char('c') => Some("interrupt"),
        KeyCode::Char('d') => Some("end of input"),
        KeyCode::Char('z') => Some("suspend"),
        KeyCode::Char('m' | 'j') => Some("Enter"),
        KeyCode::Char('i') => Some("Tab"),
        KeyCode::Char('h') => Some("Backspace"),
        KeyCode::Char('s' | 'q') => Some("terminal flow control"),
        _ => None,
    }
}

/// Returns the built-in action of `key` in the first prompt or picker context
/// where it does something.
fn builtin_action(key: &Key) -> Option<Action> {
    let base = KeymapContext::default();
    let prompt_contexts = [
        base,
        KeymapContext {
            buffer_empty: true,
            ..base
        },
        KeymapContext {
            has_ghost_at_eol: true,
            ..base
        },
        KeymapContext {
            menu_open: true,
            menu_has_selection: true,
            ..base
        },
        KeymapContext {
            multiline: true,
            ..base
        },
    ];
    prompt_contexts
        .into_iter()
        .map(|ctx| resolve_prompt(key, ctx))
        .chain(std::iter::once(resolve_overlay(key)))
        .find(|action| *action != Action::Noop)
}

/// Short human name of an action for conflict messages.
fn action_label(action: &Action) -> String {
    if let Some(shortcut) = Shortcut::ALL
        .into_iter()
        .find(|shortcut| shortcut.action() == *action)
    {
        return format!("the {shortcut} shortcut");
    }
    let debug = format!("{action:?}");
    let mut label = String::new();
    for ch in debug.chars().take_while(|ch| ch.is_alphanumeric()) {
        if ch.is_ascii_uppercase() && !label.is_empty() {
            label.push(' ');
        }
        label.push(ch.to_ascii_lowercase());
    }
    label
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_supported_spellings() {
        assert_eq!(parse_key("F5"), Some(Key::plain(KeyCode::F(5))));
        assert_eq!(parse_key(" f12 "), Some(Key::plain(KeyCode::F(12))));
        assert_eq!(parse_key("Ctrl+G"), Some(Key::ctrl('g')));
        assert_eq!(parse_key("control-x"), Some(Key::ctrl('x')));
        assert_eq!(parse_key("alt-1").map(|k| k.modifiers.alt), Some(true));
        assert_eq!(
            parse_key("Meta+X").map(|k| k.code),
            Some(KeyCode::Char('x'))
        );
    }

    #[test]
    fn rejects_unsupported_spellings() {
        for spec in [
            "",
            "f0",
            "f13",
            "f05",
            "enter",
            "tab",
            "esc",
            "g",
            "ctrl-",
            "ctrl-1",
            "ctrl-gg",
            "shift-f5",
            "ctrl-alt-x",
            "alt--",
            "super-x",
            "ctrl-enter",
        ] {
            assert_eq!(parse_key(spec), None, "{spec:?} should not parse");
        }
    }

    #[test]
    fn labels_round_trip() {
        for spec in ["F7", "Ctrl-G", "Alt-X", "Alt-1"] {
            let key = parse_key(spec).expect("parses");
            assert_eq!(key_label(&key), spec);
        }
    }

    #[test]
    fn conflict_messages_name_the_kept_binding() {
        let (_, issues) = KeyAliases::build([("files", "ctrl-r"), ("files", "alt-s")]);
        let text: Vec<String> = issues.iter().map(ToString::to_string).collect();
        assert_eq!(
            text,
            [
                "keys.files = \"ctrl-r\": Ctrl-R already does the history shortcut; pick a free key",
                "keys.files = \"alt-s\": Alt-S already does toggle sudo; pick a free key",
            ]
        );
    }

    #[test]
    fn caps_the_alias_count() {
        let specs: Vec<String> = ('a'..='z')
            .chain('0'..='9')
            .map(|ch| format!("alt-{ch}"))
            .chain((5..=12).map(|n| format!("f{n}")))
            .chain(["ctrl-g", "ctrl-v", "ctrl-x"].map(str::to_owned))
            .collect();
        let (aliases, issues) = KeyAliases::build(specs.iter().map(|s| ("git", s.as_str())));
        assert!(aliases.bindings().len() <= MAX_KEY_ALIASES);
        assert!(
            issues
                .iter()
                .any(|issue| issue.problem == KeyAliasProblem::TooMany)
        );
    }
}
