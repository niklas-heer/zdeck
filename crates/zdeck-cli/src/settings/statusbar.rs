//! Pure catalog behind the settings screen's status bar tab: placements,
//! layout presets, separators, built-in segments, and lane parsing.
//!
//! Presets only use segments that need no permission. The `allow_*` flags of
//! `[statusbar]` stay config-only: nothing here turns them on.

use crate::config::StatusBarConfig;

/// `position` values, in selector order.
pub const POSITIONS: [&str; 4] = ["top", "bottom", "both", "hidden"];

/// `separator` choices offered by the selector, before any custom value.
pub const SEPARATORS: [&str; 4] = [" · ", " │ ", "  ", " / "];

/// Layout name shown when the lanes match no preset.
pub const CUSTOM_LAYOUT: &str = "custom";

/// One built-in segment a lane can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Builtin {
    /// Name used in `left`, `center`, and `right`.
    pub name: &'static str,
    /// One-line description.
    pub description: &'static str,
    /// `[statusbar]` flag that must be `true` before the segment shows.
    pub permission: Option<&'static str>,
}

const fn builtin(name: &'static str, description: &'static str) -> Builtin {
    Builtin {
        name,
        description,
        permission: None,
    }
}

const fn gated(name: &'static str, description: &'static str, flag: &'static str) -> Builtin {
    Builtin {
        name,
        description,
        permission: Some(flag),
    }
}

/// Every built-in segment, in catalog order.
pub const BUILTINS: [Builtin; 15] = [
    builtin("shell", "Hosted shell name"),
    builtin("directory", "Working directory"),
    builtin("git", "Branch and change counts"),
    builtin("venv", "Active Python virtual environment"),
    builtin("ssh", "Shown over SSH"),
    builtin("exit", "Last exit status"),
    builtin("duration", "Last command duration"),
    builtin("jobs", "Background jobs"),
    builtin("clock", "Local time"),
    builtin("project", "Project tools and runners"),
    builtin("languages", "Declared language versions"),
    gated("kubernetes", "Kubernetes context", "allow_kubernetes"),
    gated("cpu", "CPU usage", "allow_resources"),
    gated("memory", "Memory usage", "allow_resources"),
    gated("starship", "Starship prompt modules", "allow_starship"),
];

/// Returns the built-in segment called `name`.
#[must_use]
pub fn find_builtin(name: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|builtin| builtin.name == name)
}

/// Returns whether `config` grants the permission `flag`.
#[must_use]
pub fn permission_granted(config: &StatusBarConfig, flag: &str) -> bool {
    match flag {
        "allow_kubernetes" => config.allow_kubernetes,
        "allow_resources" => config.allow_resources,
        "allow_starship" => config.allow_starship,
        _ => false,
    }
}

/// Returns whether the segment `name` may show under `config`. Unknown names
/// (plugin widgets) are left to the renderer.
#[must_use]
pub fn segment_allowed(config: &StatusBarConfig, name: &str) -> bool {
    find_builtin(name)
        .and_then(|builtin| builtin.permission)
        .is_none_or(|flag| permission_granted(config, flag))
}

/// The three lanes of a layout.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lanes {
    /// `left`.
    pub left: Vec<String>,
    /// `center`.
    pub center: Vec<String>,
    /// `right`.
    pub right: Vec<String>,
}

impl Lanes {
    /// Reads the lanes of `config`.
    #[must_use]
    pub fn of(config: &StatusBarConfig) -> Self {
        Self {
            left: config.left.clone(),
            center: config.center.clone(),
            right: config.right.clone(),
        }
    }

    /// Writes these lanes into `config`.
    pub fn apply(self, config: &mut StatusBarConfig) {
        config.left = self.left;
        config.center = self.center;
        config.right = self.right;
    }
}

/// A named layout the selector cycles through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    /// Name shown in the selector.
    pub name: &'static str,
    /// One-line description.
    pub description: &'static str,
    /// `left` segments.
    pub left: &'static [&'static str],
    /// `center` segments.
    pub center: &'static [&'static str],
    /// `right` segments.
    pub right: &'static [&'static str],
}

impl Preset {
    /// Returns the preset's lanes.
    #[must_use]
    pub fn lanes(&self) -> Lanes {
        let owned = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect();
        Lanes {
            left: owned(self.left),
            center: owned(self.center),
            right: owned(self.right),
        }
    }
}

/// Layout presets, in selector order. `classic` keeps every lane empty, which
/// selects the original status line.
pub const PRESETS: [Preset; 6] = [
    Preset {
        name: "classic",
        description: "The original status line: directory and Git left, badges right",
        left: &[],
        center: &[],
        right: &[],
    },
    Preset {
        name: "minimal",
        description: "Directory and Git, plus the exit status",
        left: &["directory", "git"],
        center: &[],
        right: &["exit"],
    },
    Preset {
        name: "developer",
        description: "Project context in the middle, command results on the right",
        left: &["directory", "git", "venv"],
        center: &["project", "languages"],
        right: &["exit", "duration", "jobs"],
    },
    Preset {
        name: "remote",
        description: "Keep SSH, shell and path together with jobs and local time",
        left: &["ssh", "shell", "directory"],
        center: &["git"],
        right: &["jobs", "duration", "clock"],
    },
    Preset {
        name: "toolchain",
        description: "See language versions and the active environment as you change directories",
        left: &["directory", "venv"],
        center: &["languages"],
        right: &["git", "duration"],
    },
    Preset {
        name: "full",
        description: "Every built-in that needs no permission",
        left: &["shell", "directory", "git", "venv", "ssh"],
        center: &["project", "languages"],
        right: &["exit", "duration", "jobs", "clock"],
    },
];

/// Returns the preset whose lanes equal `lanes`.
#[must_use]
pub fn matching_preset(lanes: &Lanes) -> Option<&'static Preset> {
    PRESETS.iter().find(|preset| preset.lanes() == *lanes)
}

/// Returns the preset called `name`.
#[must_use]
pub fn find_preset(name: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|preset| preset.name == name)
}

/// Parses a lane typed as names separated by commas or spaces.
///
/// # Errors
///
/// Returns a message naming the first entry that is not a valid segment name,
/// or a name listed twice.
pub fn parse_lane(text: &str) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = Vec::new();
    for name in text
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|name| !name.is_empty())
    {
        if names.len() >= 16 {
            return Err("A lane can contain up to 16 segments".to_owned());
        }
        if name.len() > 64 {
            return Err("A segment name can contain up to 64 characters".to_owned());
        }
        let valid = name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !valid {
            return Err(format!("'{name}' is not a segment name"));
        }
        if names.iter().any(|seen| seen == name) {
            return Err(format!("'{name}' is listed twice"));
        }
        names.push(name.to_owned());
    }
    Ok(names)
}

/// Formats a lane for display and for the lane editor.
#[must_use]
pub fn lane_text(names: &[String]) -> String {
    names.join(", ")
}

/// Returns the text shown for a `position` value.
#[must_use]
pub fn position_label(position: &str) -> String {
    match position {
        "top" => "Top".to_owned(),
        "bottom" => "Bottom".to_owned(),
        "both" => "Top & bottom".to_owned(),
        "hidden" => "Hidden".to_owned(),
        other => other.to_owned(),
    }
}

/// Returns the text shown for a `separator` value: visible spaces as `␣`.
#[must_use]
pub fn separator_label(separator: &str) -> String {
    format!("\"{}\"", separator.replace(' ', "␣"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_distinct_and_never_need_a_permission() {
        for (index, preset) in PRESETS.iter().enumerate() {
            let lanes = preset.lanes();
            assert_eq!(matching_preset(&lanes).map(|p| p.name), Some(preset.name));
            for name in preset.left.iter().chain(preset.center).chain(preset.right) {
                let builtin = find_builtin(name).expect("preset names a built-in");
                assert!(builtin.permission.is_none(), "{} is gated", builtin.name);
            }
            for other in PRESETS.iter().skip(index.saturating_add(1)) {
                assert_ne!(other.lanes(), lanes);
            }
        }
        assert_eq!(
            find_preset("classic").map(Preset::lanes),
            Some(Lanes::default())
        );
    }

    #[test]
    fn gated_segments_follow_their_flags() {
        let mut config = StatusBarConfig::default();
        assert!(segment_allowed(&config, "git"));
        assert!(
            segment_allowed(&config, "my-widget"),
            "plugins pass through"
        );
        for name in ["kubernetes", "cpu", "memory", "starship"] {
            assert!(!segment_allowed(&config, name), "{name}");
        }
        config.allow_resources = true;
        assert!(segment_allowed(&config, "cpu") && segment_allowed(&config, "memory"));
        assert!(!segment_allowed(&config, "kubernetes"));
    }

    #[test]
    fn lanes_parse_from_commas_or_spaces() {
        assert_eq!(
            parse_lane(" directory, git  venv,"),
            Ok(vec!["directory".into(), "git".into(), "venv".into()])
        );
        assert_eq!(parse_lane(""), Ok(Vec::new()));
        assert!(parse_lane("git, git").is_err());
        assert!(parse_lane("git;rm").is_err());
        assert_eq!(
            lane_text(&["a".into(), "b".into()]),
            "a, b",
            "round-trips through the editor"
        );
    }

    #[test]
    fn labels_are_readable() {
        assert_eq!(position_label("both"), "Top & bottom");
        assert_eq!(separator_label(" · "), "\"␣·␣\"");
    }
}
