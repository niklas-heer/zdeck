//! Pure settings state and key handling, free of terminal I/O.
//!
//! [`Model`] holds the values loaded from `config.toml`, the values being
//! edited, and the cursor. [`Model::handle_key`] returns a [`Command`] when the
//! caller must act (save or quit); everything else is a state change the view
//! renders. Saving produces a [`ConfigPatch`] with only the changed settings.

use std::collections::BTreeMap;

use zdeck_core::{DeckConfig, Key, KeyCode};

use super::statusbar::{
    self, CUSTOM_LAYOUT, Lanes, POSITIONS, PRESETS, SEPARATORS, find_builtin, find_preset,
    lane_text, matching_preset, parse_lane, permission_granted,
};
use crate::config::{CobraSetting, FileConfig, StatusBarConfig, UpKeySetting, is_abbr_name};
use crate::config_write::{ConfigPatch, StatusBarPatch};

/// Smallest `max_menu_rows` the settings screen offers.
pub const MENU_ROWS_MIN: u16 = 4;
/// Largest `max_menu_rows` the settings screen offers.
pub const MENU_ROWS_MAX: u16 = 16;
/// `duration_threshold_ms` choices, in milliseconds.
pub const DURATION_CHOICES: [u64; 4] = [500, 1_000, 2_000, 5_000];
/// `shell` choices offered by the selector, before any custom path.
pub const SHELL_CHOICES: [&str; 3] = ["zsh", "bash", "auto"];
/// Shell used when `config.toml` does not set `shell`.
pub const DEFAULT_SHELL: &str = "auto";

/// A tab of the settings screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// Theme, icons, info panel, and menu size.
    Appearance,
    /// Keys, completion probes, the duration badge, and the hosted shell.
    Behavior,
    /// The `[abbr]` table.
    Abbreviations,
    /// The `[statusbar]` table: placement, layout, lanes, separator, and icons.
    StatusBar,
}

impl Section {
    /// Every section, in tab order.
    pub const ALL: [Self; 4] = [
        Self::Appearance,
        Self::Behavior,
        Self::Abbreviations,
        Self::StatusBar,
    ];

    /// Returns the tab title.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Behavior => "Behavior",
            Self::Abbreviations => "Abbreviations",
            Self::StatusBar => "Status bar",
        }
    }

    /// Returns the next tab, wrapping around.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Appearance => Self::Behavior,
            Self::Behavior => Self::Abbreviations,
            Self::Abbreviations => Self::StatusBar,
            Self::StatusBar => Self::Appearance,
        }
    }

    /// Returns the previous tab, wrapping around.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Appearance => Self::StatusBar,
            Self::Behavior => Self::Appearance,
            Self::Abbreviations => Self::Behavior,
            Self::StatusBar => Self::Abbreviations,
        }
    }

    /// Returns the editable fields of a settings section (none for abbreviations).
    #[must_use]
    pub const fn fields(self) -> &'static [Field] {
        match self {
            Self::Appearance => &[
                Field::Theme,
                Field::Icons,
                Field::InfoPanel,
                Field::MenuRows,
            ],
            Self::Behavior => &[
                Field::UpKey,
                Field::Cobra,
                Field::Discovery,
                Field::Duration,
                Field::LocalHistory,
                Field::Shell,
            ],
            Self::Abbreviations => &[],
            Self::StatusBar => &[
                Field::BarPosition,
                Field::BarLayout,
                Field::BarLeft,
                Field::BarCenter,
                Field::BarRight,
                Field::BarSeparator,
                Field::BarIcons,
            ],
        }
    }
}

/// One editable setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// `theme`.
    Theme,
    /// `icons`.
    Icons,
    /// `show_info_panel`.
    InfoPanel,
    /// Save runs across sessions.
    LocalHistory,
    /// `max_menu_rows`.
    MenuRows,
    /// `up_key_mode`.
    UpKey,
    /// `cobra_complete`.
    Cobra,
    /// `command_discovery`.
    Discovery,
    /// `duration_threshold_ms`.
    Duration,
    /// `shell`.
    Shell,
    /// `[statusbar] position`.
    BarPosition,
    /// Layout preset for the three `[statusbar]` lanes.
    BarLayout,
    /// `[statusbar] left`.
    BarLeft,
    /// `[statusbar] center`.
    BarCenter,
    /// `[statusbar] right`.
    BarRight,
    /// `[statusbar] separator`.
    BarSeparator,
    /// `[statusbar] icons`.
    BarIcons,
}

impl Field {
    /// Returns the row label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Theme => "Theme",
            Self::Icons => "Icons",
            Self::InfoPanel => "Info panel",
            Self::LocalHistory => "Save history",
            Self::MenuRows => "Menu rows",
            Self::UpKey => "Up key",
            Self::Cobra => "Cobra completion",
            Self::Discovery => "Command discovery",
            Self::Duration => "Duration badge",
            Self::Shell => "Shell",
            Self::BarPosition => "Placement",
            Self::BarLayout => "Layout",
            Self::BarLeft => "Left lane",
            Self::BarCenter => "Center lane",
            Self::BarRight => "Right lane",
            Self::BarSeparator => "Separator",
            Self::BarIcons => "Segment icons",
        }
    }

    /// Returns whether the value is an on/off toggle (drawn as a pill).
    #[must_use]
    pub const fn is_toggle(self) -> bool {
        matches!(
            self,
            Self::Icons | Self::LocalHistory | Self::InfoPanel | Self::Discovery | Self::BarIcons
        )
    }

    /// Returns the status bar lane this field edits, if it is a lane.
    #[must_use]
    pub const fn lane(self) -> Option<Lane> {
        match self {
            Self::BarLeft => Some(Lane::Left),
            Self::BarCenter => Some(Lane::Center),
            Self::BarRight => Some(Lane::Right),
            _ => None,
        }
    }
}

/// One of the three `[statusbar]` lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// `left`.
    Left,
    /// `center`.
    Center,
    /// `right`.
    Right,
}

impl Lane {
    /// Returns the lane's config key.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
        }
    }

    /// Returns the lane's names in `config`.
    #[must_use]
    pub fn names(self, config: &StatusBarConfig) -> &[String] {
        match self {
            Self::Left => &config.left,
            Self::Center => &config.center,
            Self::Right => &config.right,
        }
    }

    const fn names_mut(self, config: &mut StatusBarConfig) -> &mut Vec<String> {
        match self {
            Self::Left => &mut config.left,
            Self::Center => &mut config.center,
            Self::Right => &mut config.right,
        }
    }
}

/// Inline editor for one status bar lane, typed as names separated by commas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneEditor {
    /// Lane being edited.
    pub lane: Lane,
    /// Typed names.
    pub text: String,
}

/// Light/dark flavor of a theme choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeTag {
    /// Designed for dark backgrounds.
    Dark,
    /// Designed for light backgrounds.
    Light,
    /// Follows the terminal or desktop.
    Adaptive,
}

impl ThemeTag {
    /// Returns the short tag text.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Adaptive => "live",
        }
    }
}

/// One theme the selector cycles through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeChoice {
    /// Value written to `theme`.
    pub name: String,
    /// One-line description.
    pub subtitle: String,
    /// Light/dark flavor.
    pub tag: ThemeTag,
}

impl ThemeChoice {
    /// Builds the selector list: `auto`, `omarchy` when available, then every preset.
    #[must_use]
    pub fn catalog(omarchy_available: bool) -> Vec<Self> {
        let infos = zdeck_tui::Theme::preset_infos();
        zdeck_tui::Theme::available_theme_entries(omarchy_available)
            .into_iter()
            .map(|(name, subtitle)| {
                let tag = infos.iter().find(|info| info.name == name).map_or(
                    ThemeTag::Adaptive,
                    |info| {
                        if info.is_light {
                            ThemeTag::Light
                        } else {
                            ThemeTag::Dark
                        }
                    },
                );
                Self {
                    name,
                    subtitle,
                    tag,
                }
            })
            .collect()
    }
}

/// Every value the settings screen edits.
#[allow(clippy::struct_excessive_bools)] // Independent on/off settings from the TOML schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Values {
    /// `theme`.
    pub theme: String,
    /// `icons` (Nerd Font glyphs).
    pub icons: bool,
    /// `show_info_panel`.
    pub show_info_panel: bool,
    /// Persist local command history.
    pub local_history: bool,
    /// `max_menu_rows`.
    pub max_menu_rows: u16,
    /// `up_key_mode`.
    pub up_key: UpKeySetting,
    /// `cobra_complete`.
    pub cobra: CobraSetting,
    /// `command_discovery`.
    pub command_discovery: bool,
    /// `duration_threshold_ms`.
    pub duration_ms: u64,
    /// `shell`: `zsh`, `bash`, `auto`, or an executable path.
    pub shell: String,
    /// `[abbr]`.
    pub abbrs: BTreeMap<String, String>,
    /// `[statusbar]`, permission flags included (they are shown, never edited).
    pub statusbar: StatusBarConfig,
}

impl Values {
    /// Reads the effective values of a loaded config, filling in defaults.
    #[must_use]
    pub fn from_config(config: &FileConfig) -> Self {
        let mut deck = DeckConfig::default();
        config.apply_to(&mut deck);
        Self {
            theme: config.theme_spec().to_owned(),
            icons: config.nerd_font_icons(),
            show_info_panel: deck.show_info_panel,
            local_history: config.local_history,
            max_menu_rows: deck.max_menu_rows,
            up_key: config.up_key_setting(),
            cobra: config.cobra_setting(),
            command_discovery: config.command_discovery_enabled(),
            duration_ms: deck.duration_threshold_ms,
            shell: config
                .shell
                .clone()
                .unwrap_or_else(|| DEFAULT_SHELL.to_owned()),
            abbrs: config.abbr.clone(),
            statusbar: config.statusbar.clone(),
        }
    }
}

/// Which input of the abbreviation editor has focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorFocus {
    /// The typed word.
    Name,
    /// The text it expands to.
    Expansion,
}

/// Inline editor for one `[abbr]` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbbrEditor {
    /// Typed word.
    pub name: String,
    /// Expansion text.
    pub expansion: String,
    /// Focused input.
    pub focus: EditorFocus,
    /// Name of the entry being edited, `None` when adding.
    pub original: Option<String>,
}

/// Feedback line shown above the key bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// Settings were saved to this file.
    Saved(String),
    /// Something needs attention.
    Warning(String),
    /// Neutral information.
    Info(String),
}

/// What the caller must do after a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Nothing beyond redrawing.
    None,
    /// Persist this patch, then report back with [`Model::on_saved`].
    Save(Box<ConfigPatch>),
    /// Leave the settings screen.
    Quit,
}

/// Settings screen state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    themes: Vec<ThemeChoice>,
    /// Shell values the selector cycles through: [`SHELL_CHOICES`] plus a custom
    /// path loaded from `config.toml`, so stepping away from it can step back.
    shells: Vec<String>,
    /// Whether `cobra_allowlist` lists any command, which makes `allowlist` selectable.
    allowlist_available: bool,
    /// Values as last saved (or loaded).
    saved: Values,
    /// Values being edited.
    values: Values,
    section: Section,
    appearance_row: usize,
    behavior_row: usize,
    abbr_row: usize,
    editor: Option<AbbrEditor>,
    /// Open status bar lane editor.
    lane_editor: Option<LaneEditor>,
    /// Separators the selector cycles through: [`SEPARATORS`] plus a custom
    /// value loaded from `config.toml`.
    separators: Vec<String>,
    /// Placements the selector cycles through: [`POSITIONS`] plus an unknown
    /// loaded value, so it can be stepped back to.
    positions: Vec<String>,
    /// Last lanes that match no preset, so cycling layouts can return to them.
    custom_lanes: Option<Lanes>,
    status_row: usize,
    notice: Option<Notice>,
    /// The next quit key discards unsaved changes.
    confirm_quit: bool,
    /// Where the last successful save wrote.
    saved_to: Option<String>,
}

impl Model {
    /// Creates the model for a loaded config and the available theme choices.
    #[must_use]
    pub fn new(config: &FileConfig, themes: Vec<ThemeChoice>) -> Self {
        let values = Values::from_config(config);
        let mut shells: Vec<String> = SHELL_CHOICES.iter().map(|&name| name.to_owned()).collect();
        if !shells.contains(&values.shell) {
            shells.push(values.shell.clone());
        }
        let bar = &values.statusbar;
        let mut separators: Vec<String> = SEPARATORS.iter().map(|&sep| sep.to_owned()).collect();
        if !separators.contains(&bar.separator) {
            separators.push(bar.separator.clone());
        }
        let mut positions: Vec<String> = POSITIONS.iter().map(|&pos| pos.to_owned()).collect();
        if !positions.contains(&bar.position) {
            positions.push(bar.position.clone());
        }
        let lanes = Lanes::of(bar);
        let custom_lanes = matching_preset(&lanes).is_none().then_some(lanes);
        Self {
            themes,
            shells,
            allowlist_available: !config.allowlist().is_empty(),
            saved: values.clone(),
            values,
            section: Section::Appearance,
            appearance_row: 0,
            behavior_row: 0,
            abbr_row: 0,
            editor: None,
            lane_editor: None,
            separators,
            positions,
            custom_lanes,
            status_row: 0,
            notice: None,
            confirm_quit: false,
            saved_to: None,
        }
    }

    /// Returns the values being edited.
    #[must_use]
    pub const fn values(&self) -> &Values {
        &self.values
    }

    /// Returns the theme choices.
    #[cfg(test)]
    #[must_use]
    pub fn themes(&self) -> &[ThemeChoice] {
        &self.themes
    }

    /// Returns the active tab.
    #[must_use]
    pub const fn section(&self) -> Section {
        self.section
    }

    /// Returns the highlighted row of the active tab.
    #[must_use]
    pub const fn row(&self) -> usize {
        match self.section {
            Section::Appearance => self.appearance_row,
            Section::Behavior => self.behavior_row,
            Section::Abbreviations => self.abbr_row,
            Section::StatusBar => self.status_row,
        }
    }

    /// Returns the highlighted field, if the active tab has fields.
    #[must_use]
    pub fn selected_field(&self) -> Option<Field> {
        self.section.fields().get(self.row()).copied()
    }

    /// Returns the abbreviation editor, while open.
    #[must_use]
    pub const fn editor(&self) -> Option<&AbbrEditor> {
        self.editor.as_ref()
    }

    /// Returns the status bar lane editor, while open.
    #[must_use]
    pub const fn lane_editor(&self) -> Option<&LaneEditor> {
        self.lane_editor.as_ref()
    }

    /// Returns the layout name of the edited lanes: a preset name or `custom`.
    #[must_use]
    pub fn layout_name(&self) -> &'static str {
        matching_preset(&Lanes::of(&self.values.statusbar))
            .map_or(CUSTOM_LAYOUT, |preset| preset.name)
    }

    /// Returns the feedback line, if any.
    #[must_use]
    pub const fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// Returns `true` when edits are not saved yet.
    #[must_use]
    pub fn dirty(&self) -> bool {
        self.values != self.saved
    }

    /// Returns the theme choice matching the edited `theme`, if it is not a custom file.
    #[must_use]
    pub fn current_theme(&self) -> Option<&ThemeChoice> {
        self.themes
            .iter()
            .find(|choice| choice.name == self.values.theme)
    }

    /// Returns the text shown for `field`'s value.
    #[must_use]
    pub fn value_label(&self, field: Field) -> String {
        let on_off = |on: bool| if on { "On" } else { "Off" }.to_owned();
        match field {
            Field::Theme => self.values.theme.clone(),
            Field::Icons => if self.values.icons {
                "Nerd Font"
            } else {
                "Unicode"
            }
            .to_owned(),
            Field::LocalHistory => on_off(self.values.local_history),
            Field::InfoPanel => on_off(self.values.show_info_panel),
            Field::MenuRows => format!("{} rows", self.values.max_menu_rows),
            Field::UpKey => match self.values.up_key {
                UpKeySetting::Search => "Search",
                UpKeySetting::Cycle => "Cycle",
            }
            .to_owned(),
            Field::Cobra => match self.values.cobra {
                CobraSetting::Explicit => "On Tab",
                CobraSetting::Off => "Off",
                CobraSetting::Allowlist => "Allowlist",
            }
            .to_owned(),
            Field::Discovery => on_off(self.values.command_discovery),
            Field::Duration => duration_label(self.values.duration_ms),
            Field::Shell => self.values.shell.clone(),
            Field::BarPosition => statusbar::position_label(&self.values.statusbar.position),
            Field::BarLayout => capitalize(self.layout_name()),
            Field::BarLeft | Field::BarCenter | Field::BarRight => {
                let names = field
                    .lane()
                    .map_or(&[][..], |lane| lane.names(&self.values.statusbar));
                if names.is_empty() {
                    "empty".to_owned()
                } else {
                    lane_text(names)
                }
            }
            Field::BarSeparator => statusbar::separator_label(&self.values.statusbar.separator),
            Field::BarIcons => on_off(self.values.statusbar.icons),
        }
    }

    /// Returns the help line for `field`, reflecting its current value.
    #[must_use]
    pub fn description(&self, field: Field) -> String {
        match field {
            Field::Theme => self.current_theme().map_or_else(
                || "Custom theme file".to_owned(),
                |choice| choice.subtitle.clone(),
            ),
            Field::Icons => if self.values.icons {
                "Nerd Font glyphs; needs a patched font"
            } else {
                "Portable symbols that render in any font"
            }
            .to_owned(),
            Field::LocalHistory => "Save commands and directories on disk from next launch. A leading space skips a command.".to_owned(),
            Field::InfoPanel => "Command help beside completions (F1 toggles)".to_owned(),
            Field::MenuRows => "Completion rows visible at once".to_owned(),
            Field::UpKey => match self.values.up_key {
                UpKeySetting::Search => "Up opens history filtered by what you typed",
                UpKeySetting::Cycle => "Up steps through matching history in place",
            }
            .to_owned(),
            Field::Cobra => match self.values.cobra {
                CobraSetting::Explicit => "Ask trusted Go CLIs for completions on Tab",
                CobraSetting::Off => "Never run __complete probes",
                CobraSetting::Allowlist => "Probe only commands in cobra_allowlist",
            }
            .to_owned(),
            Field::Discovery => if self.values.command_discovery {
                "Learn options of other CLIs from their sandboxed --help"
            } else {
                "Never run commands to read their --help"
            }
            .to_owned(),
            Field::Duration => "Show how long commands took past this time".to_owned(),
            Field::Shell if SHELL_CHOICES.contains(&self.values.shell.as_str()) => {
                "Shell wrapped by zdeck (zsh, bash 3.2+, or auto from $SHELL or PATH); applies on next launch"
                    .to_owned()
            }
            Field::Shell => "Custom shell executable; applies on next launch".to_owned(),
            Field::BarPosition => match self.values.statusbar.position.as_str() {
                "top" => "Status bar above the prompt",
                "bottom" => "Status bar below the prompt",
                "both" => "Status bars above and below the prompt",
                "hidden" => "No status bar; the prompt stands alone",
                _ => "Unknown placement from config.toml",
            }
            .to_owned(),
            Field::BarLayout => match find_preset(self.layout_name()) {
                Some(preset)
                    if preset.name == "classic"
                        && matches!(self.values.statusbar.position.as_str(), "bottom" | "both") =>
                {
                    "Empty lanes: zdeck picks segments for this placement".to_owned()
                }
                Some(preset) => preset.description.to_owned(),
                None => "Your own lanes; edit them below".to_owned(),
            },
            Field::BarLeft | Field::BarCenter | Field::BarRight => {
                field.lane().map_or_else(String::new, |lane| self.lane_hint(lane))
            }
            Field::BarSeparator => "Drawn between segments in a lane".to_owned(),
            Field::BarIcons => "Icon before each segment (follows the Icons style)".to_owned(),
        }
    }

    /// Help line for a lane: a permission warning, an unknown name, or how to edit.
    fn lane_hint(&self, lane: Lane) -> String {
        let bar = &self.values.statusbar;
        let names = lane.names(bar);
        for name in names {
            match find_builtin(name) {
                Some(builtin) => {
                    if let Some(flag) = builtin.permission
                        && !permission_granted(bar, flag)
                    {
                        return format!("{name} stays hidden until {flag} = true in config.toml");
                    }
                }
                None => return format!("{name} is not built in; a widget plugin must provide it"),
            }
        }
        if Lanes::of(bar) != Lanes::default() {
            "Enter to edit the segments in this lane".to_owned()
        } else if matches!(bar.position.as_str(), "bottom" | "both") {
            "All lanes empty: zdeck picks segments for this placement".to_owned()
        } else {
            "All lanes empty: the classic status line; Enter to edit".to_owned()
        }
    }

    /// Returns the text a successful quit should print, if any.
    #[must_use]
    pub fn exit_message(&self) -> Option<String> {
        if self.dirty() {
            return Some("zdeck settings: discarded unsaved changes".to_owned());
        }
        self.saved_to
            .as_ref()
            .map(|path| format!("zdeck settings: saved to {path}"))
    }

    /// Handles one key press.
    pub fn handle_key(&mut self, key: Key) -> Command {
        if self.editor.is_some() {
            self.editor_key(key);
            return Command::None;
        }
        if self.lane_editor.is_some() {
            self.lane_editor_key(key);
            return Command::None;
        }
        let ctrl = key.modifiers.ctrl;
        let quit_key = matches!(key.code, KeyCode::Escape | KeyCode::Char('q')) && !ctrl;
        if !quit_key {
            self.confirm_quit = false;
        }
        match key.code {
            KeyCode::Char('c') if ctrl => Command::Quit,
            KeyCode::Char('s') if ctrl => self.save(),
            _ if ctrl => Command::None,
            _ if quit_key => self.quit(),
            KeyCode::Char('s') => self.save(),
            KeyCode::Tab => self.switch_section(self.section.next()),
            KeyCode::BackTab => self.switch_section(self.section.prev()),
            KeyCode::Char('1') => self.switch_section(Section::Appearance),
            KeyCode::Char('2') => self.switch_section(Section::Behavior),
            KeyCode::Char('3') => self.switch_section(Section::Abbreviations),
            KeyCode::Char('4') => self.switch_section(Section::StatusBar),
            KeyCode::Up | KeyCode::Char('k') => self.move_row(false),
            KeyCode::Down | KeyCode::Char('j') => self.move_row(true),
            _ if self.section == Section::Abbreviations => self.abbr_key(key.code),
            KeyCode::Right | KeyCode::Char(' ' | 'e') | KeyCode::Enter
                if self.selected_field().and_then(Field::lane).is_some() =>
            {
                self.open_lane_editor()
            }
            KeyCode::Left | KeyCode::Char('h') => self.change(false),
            KeyCode::Right | KeyCode::Char('l' | ' ') | KeyCode::Enter => self.change(true),
            _ => Command::None,
        }
    }

    /// Inserts pasted text into the open abbreviation or lane editor.
    pub fn paste(&mut self, text: &str) {
        if let Some(editor) = &mut self.lane_editor {
            editor.text.extend(text.chars().filter(|c| !c.is_control()));
        }
        if let Some(editor) = &mut self.editor {
            let field = match editor.focus {
                EditorFocus::Name => &mut editor.name,
                EditorFocus::Expansion => &mut editor.expansion,
            };
            field.extend(text.chars().filter(|c| !c.is_control()));
        }
    }

    /// Shows a warning, for example about a config file that failed to load.
    pub fn warn(&mut self, message: String) {
        self.notice = Some(Notice::Warning(message));
    }

    /// Records the outcome of a [`Command::Save`].
    pub fn on_saved(&mut self, result: Result<String, String>) {
        match result {
            Ok(path) => {
                self.saved = self.values.clone();
                self.notice = Some(Notice::Saved(path.clone()));
                self.saved_to = Some(path);
            }
            Err(message) => self.notice = Some(Notice::Warning(message)),
        }
    }

    /// Returns a patch with every value that differs from the saved one.
    #[must_use]
    pub fn patch(&self) -> ConfigPatch {
        let (old, new) = (&self.saved, &self.values);
        ConfigPatch {
            theme: (old.theme != new.theme).then(|| new.theme.clone()),
            shell: (old.shell != new.shell).then(|| new.shell.clone()),
            up_key_mode: (old.up_key != new.up_key).then_some(new.up_key),
            icons: (old.icons != new.icons).then_some(new.icons),
            cobra_complete: (old.cobra != new.cobra).then_some(new.cobra),
            command_discovery: (old.command_discovery != new.command_discovery)
                .then_some(new.command_discovery),
            local_history: (old.local_history != new.local_history).then_some(new.local_history),
            show_info_panel: (old.show_info_panel != new.show_info_panel)
                .then_some(new.show_info_panel),
            max_menu_rows: (old.max_menu_rows != new.max_menu_rows).then_some(new.max_menu_rows),
            duration_threshold_ms: (old.duration_ms != new.duration_ms).then_some(new.duration_ms),
            abbrs: (old.abbrs != new.abbrs).then(|| new.abbrs.clone()),
            statusbar: Some(statusbar_patch(&old.statusbar, &new.statusbar))
                .filter(|patch| !patch.is_empty()),
        }
    }

    fn save(&mut self) -> Command {
        if self.dirty() {
            Command::Save(Box::new(self.patch()))
        } else {
            self.notice = Some(Notice::Info("Nothing to save".to_owned()));
            Command::None
        }
    }

    fn quit(&mut self) -> Command {
        if self.dirty() && !self.confirm_quit {
            self.confirm_quit = true;
            self.notice = Some(Notice::Warning(
                "Unsaved changes: press Esc again to discard, or s to save".to_owned(),
            ));
            return Command::None;
        }
        Command::Quit
    }

    const fn switch_section(&mut self, section: Section) -> Command {
        self.section = section;
        Command::None
    }

    /// Number of rows in the active tab (abbreviations plus the "add" row).
    fn row_count(&self) -> usize {
        match self.section {
            Section::Abbreviations => self.values.abbrs.len().saturating_add(1),
            section => section.fields().len(),
        }
    }

    fn move_row(&mut self, down: bool) -> Command {
        let last = self.row_count().saturating_sub(1);
        let row = self.row();
        let next = match (down, row) {
            (true, row) if row >= last => 0,
            (true, row) => row.saturating_add(1),
            (false, 0) => last,
            (false, row) => row.saturating_sub(1),
        };
        self.set_row(next);
        Command::None
    }

    const fn set_row(&mut self, row: usize) {
        match self.section {
            Section::Appearance => self.appearance_row = row,
            Section::Behavior => self.behavior_row = row,
            Section::Abbreviations => self.abbr_row = row,
            Section::StatusBar => self.status_row = row,
        }
    }

    /// Steps the highlighted field's value forward or backward.
    fn change(&mut self, forward: bool) -> Command {
        let Some(field) = self.selected_field() else {
            return Command::None;
        };
        self.step_field(field, forward);
        Command::None
    }

    /// Setup only offers available shells, preserving an existing custom choice.
    pub(super) fn available_shells(&mut self, available: impl Fn(&str) -> bool) {
        self.shells
            .retain(|name| name == "auto" || name == &self.saved.shell || available(name));
    }

    pub(super) fn step_field(&mut self, field: Field, forward: bool) {
        let values = &mut self.values;
        match field {
            Field::Theme => {
                let names: Vec<String> = self.themes.iter().map(|t| t.name.clone()).collect();
                values.theme = step_name(&names, &values.theme, forward);
            }
            Field::Icons => values.icons = !values.icons,
            Field::LocalHistory => values.local_history = !values.local_history,
            Field::InfoPanel => values.show_info_panel = !values.show_info_panel,
            Field::MenuRows => values.max_menu_rows = step_rows(values.max_menu_rows, forward),
            Field::UpKey => {
                values.up_key = match values.up_key {
                    UpKeySetting::Search => UpKeySetting::Cycle,
                    UpKeySetting::Cycle => UpKeySetting::Search,
                };
            }
            Field::Cobra => {
                let allowlist =
                    self.allowlist_available || self.saved.cobra == CobraSetting::Allowlist;
                values.cobra = step_cobra(values.cobra, allowlist, forward);
            }
            Field::Discovery => values.command_discovery = !values.command_discovery,
            Field::Duration => values.duration_ms = step_duration(values.duration_ms, forward),
            Field::Shell => values.shell = step_name(&self.shells, &values.shell, forward),
            Field::BarPosition => {
                let bar = &mut values.statusbar;
                bar.position = step_name(&self.positions, &bar.position, forward);
            }
            Field::BarLayout => self.step_layout(forward),
            Field::BarLeft | Field::BarCenter | Field::BarRight => {}
            Field::BarSeparator => {
                let bar = &mut values.statusbar;
                bar.separator = step_name(&self.separators, &bar.separator, forward);
            }
            Field::BarIcons => values.statusbar.icons = !values.statusbar.icons,
        }
        self.notice = None;
    }

    /// Steps the lanes through the presets, then the last custom lanes.
    fn step_layout(&mut self, forward: bool) {
        let mut names: Vec<String> = PRESETS.iter().map(|p| p.name.to_owned()).collect();
        if self.custom_lanes.is_some() {
            names.push(CUSTOM_LAYOUT.to_owned());
        }
        let next = step_name(&names, self.layout_name(), forward);
        let lanes = find_preset(&next)
            .map(statusbar::Preset::lanes)
            .or_else(|| self.custom_lanes.clone());
        if let Some(lanes) = lanes {
            lanes.apply(&mut self.values.statusbar);
        }
    }

    fn open_lane_editor(&mut self) -> Command {
        if let Some(lane) = self.selected_field().and_then(Field::lane) {
            self.notice = None;
            self.lane_editor = Some(LaneEditor {
                lane,
                text: lane_text(lane.names(&self.values.statusbar)),
            });
        }
        Command::None
    }

    fn lane_editor_key(&mut self, key: Key) {
        let Some(editor) = &mut self.lane_editor else {
            return;
        };
        if key.modifiers.ctrl {
            if key.code == KeyCode::Char('c') {
                self.lane_editor = None;
            }
            return;
        }
        match key.code {
            KeyCode::Escape => self.lane_editor = None,
            KeyCode::Enter => self.commit_lane_editor(),
            KeyCode::Backspace => {
                editor.text.pop();
            }
            KeyCode::Char(c) if !c.is_control() => editor.text.push(c),
            _ => {}
        }
    }

    /// Validates the lane editor and stores its names.
    fn commit_lane_editor(&mut self) {
        let Some(editor) = &self.lane_editor else {
            return;
        };
        let lane = editor.lane;
        let names = match parse_lane(&editor.text) {
            Ok(names) => names,
            Err(message) => {
                self.notice = Some(Notice::Warning(message));
                return;
            }
        };
        *lane.names_mut(&mut self.values.statusbar) = names;
        let lanes = Lanes::of(&self.values.statusbar);
        if matching_preset(&lanes).is_none() {
            self.custom_lanes = Some(lanes);
        }
        self.lane_editor = None;
        self.notice = None;
    }

    /// Keys on the abbreviations tab: open the editor, or delete an entry.
    fn abbr_key(&mut self, code: KeyCode) -> Command {
        let selected = self
            .values
            .abbrs
            .iter()
            .nth(self.abbr_row)
            .map(|(name, expansion)| (name.clone(), expansion.clone()));
        match (code, selected) {
            (KeyCode::Char('a' | '+'), _)
            | (KeyCode::Enter | KeyCode::Right | KeyCode::Char(' '), None) => {
                self.open_editor(None);
            }
            (KeyCode::Enter | KeyCode::Right | KeyCode::Char('e'), Some(entry)) => {
                self.open_editor(Some(entry));
            }
            (KeyCode::Char('d' | 'x') | KeyCode::Delete | KeyCode::Backspace, Some((name, _))) => {
                self.values.abbrs.remove(&name);
                self.abbr_row = self.abbr_row.min(self.values.abbrs.len());
                self.notice = Some(Notice::Info(format!("Removed abbreviation '{name}'")));
            }
            _ => {}
        }
        Command::None
    }

    fn open_editor(&mut self, entry: Option<(String, String)>) {
        self.notice = None;
        self.editor = Some(match entry {
            Some((name, expansion)) => AbbrEditor {
                original: Some(name.clone()),
                name,
                expansion,
                focus: EditorFocus::Expansion,
            },
            None => AbbrEditor {
                name: String::new(),
                expansion: String::new(),
                focus: EditorFocus::Name,
                original: None,
            },
        });
    }

    fn editor_key(&mut self, key: Key) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        if key.modifiers.ctrl {
            if key.code == KeyCode::Char('c') {
                self.editor = None;
            }
            return;
        }
        let field = match editor.focus {
            EditorFocus::Name => &mut editor.name,
            EditorFocus::Expansion => &mut editor.expansion,
        };
        match key.code {
            KeyCode::Escape => self.editor = None,
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                editor.focus = match editor.focus {
                    EditorFocus::Name => EditorFocus::Expansion,
                    EditorFocus::Expansion => EditorFocus::Name,
                };
            }
            KeyCode::Enter if editor.focus == EditorFocus::Name => {
                editor.focus = EditorFocus::Expansion;
            }
            KeyCode::Enter => self.commit_editor(),
            KeyCode::Backspace => {
                field.pop();
            }
            KeyCode::Char(c) if !c.is_control() => field.push(c),
            _ => {}
        }
    }

    /// Validates the editor and stores its entry.
    fn commit_editor(&mut self) {
        let Some(editor) = &self.editor else {
            return;
        };
        let name = editor.name.trim().to_owned();
        let expansion = editor.expansion.trim().to_owned();
        if !is_abbr_name(&name) {
            self.notice = Some(Notice::Warning(
                "An abbreviation is one word without spaces".to_owned(),
            ));
            return;
        }
        if expansion.is_empty() {
            self.notice = Some(Notice::Warning("The expansion cannot be empty".to_owned()));
            return;
        }
        if editor.original.as_deref() != Some(name.as_str())
            && self.values.abbrs.contains_key(&name)
        {
            self.notice = Some(Notice::Warning(format!("'{name}' already exists")));
            return;
        }
        if let Some(original) = &editor.original {
            self.values.abbrs.remove(original);
        }
        self.values.abbrs.insert(name.clone(), expansion);
        self.abbr_row = self
            .values
            .abbrs
            .keys()
            .position(|key| *key == name)
            .unwrap_or_default();
        self.editor = None;
        self.notice = None;
    }
}

/// Returns the `[statusbar]` keys that differ between `old` and `new`. The
/// `allow_*` permission flags are never part of a patch.
fn statusbar_patch(old: &StatusBarConfig, new: &StatusBarConfig) -> StatusBarPatch {
    let changed = |a: &Vec<String>, b: &Vec<String>| (a != b).then(|| b.clone());
    StatusBarPatch {
        position: (old.position != new.position).then(|| new.position.clone()),
        left: changed(&old.left, &new.left),
        center: changed(&old.center, &new.center),
        right: changed(&old.right, &new.right),
        separator: (old.separator != new.separator).then(|| new.separator.clone()),
        icons: (old.icons != new.icons).then_some(new.icons),
    }
}

/// Upper-cases the first letter of `text`.
fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// Formats a duration threshold as `500 ms` or `2 s`.
#[must_use]
pub fn duration_label(ms: u64) -> String {
    if ms >= 1_000 && ms.is_multiple_of(1_000) {
        format!("{} s", ms / 1_000)
    } else {
        format!("{ms} ms")
    }
}

/// Returns the name after (or before) `current` in `names`, wrapping around. A
/// value not in the list (a custom theme file) steps onto the first (or last) entry.
fn step_name(names: &[String], current: &str, forward: bool) -> String {
    let len = names.len();
    let index = names.iter().position(|name| name == current);
    let next = match (index, forward) {
        (Some(index), true) if index.saturating_add(1) < len => index.saturating_add(1),
        (_, true) => 0,
        (Some(0) | None, false) => len.saturating_sub(1),
        (Some(index), false) => index.saturating_sub(1),
    };
    names
        .get(next)
        .map_or_else(|| current.to_owned(), Clone::clone)
}

/// Steps the menu row count within the offered range, wrapping at the ends.
const fn step_rows(rows: u16, forward: bool) -> u16 {
    if forward {
        if rows < MENU_ROWS_MIN || rows >= MENU_ROWS_MAX {
            MENU_ROWS_MIN
        } else {
            rows.saturating_add(1)
        }
    } else if rows <= MENU_ROWS_MIN || rows > MENU_ROWS_MAX {
        MENU_ROWS_MAX
    } else {
        rows.saturating_sub(1)
    }
}

/// Steps the duration threshold through [`DURATION_CHOICES`], wrapping around.
fn step_duration(ms: u64, forward: bool) -> u64 {
    let [first, .., last] = DURATION_CHOICES;
    if forward {
        DURATION_CHOICES
            .into_iter()
            .find(|choice| *choice > ms)
            .unwrap_or(first)
    } else {
        DURATION_CHOICES
            .into_iter()
            .rev()
            .find(|choice| *choice < ms)
            .unwrap_or(last)
    }
}

/// Steps the Cobra setting; `allowlist` is offered only when `allowlist` is true.
const fn step_cobra(current: CobraSetting, allowlist: bool, forward: bool) -> CobraSetting {
    match (current, forward, allowlist) {
        (CobraSetting::Explicit, true, _) | (CobraSetting::Allowlist, false, _) => {
            CobraSetting::Off
        }
        (CobraSetting::Off, true, true) | (CobraSetting::Explicit, false, true) => {
            CobraSetting::Allowlist
        }
        _ => CobraSetting::Explicit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(source: &str) -> Model {
        let config = FileConfig::from_toml(source).expect("valid config");
        Model::new(&config, ThemeChoice::catalog(false))
    }

    fn press(model: &mut Model, code: KeyCode) -> Command {
        model.handle_key(Key::plain(code))
    }

    fn type_text(model: &mut Model, text: &str) {
        for c in text.chars() {
            press(model, KeyCode::Char(c));
        }
    }

    #[test]
    fn defaults_match_the_v0_2_config_defaults() {
        let model = model("");
        let values = model.values();
        assert_eq!(values.theme, "auto");
        assert_eq!(values.up_key, UpKeySetting::Search);
        assert!(!values.icons);
        assert_eq!(values.cobra, CobraSetting::Explicit);
        assert!(values.show_info_panel);
        assert_eq!(values.max_menu_rows, 8);
        assert_eq!(values.duration_ms, 2_000);
        assert_eq!(values.shell, "auto");
        assert!(!values.local_history);
        assert!(!model.dirty());
    }

    #[test]
    fn tab_and_arrows_navigate_sections_and_rows() {
        let mut model = model("");
        assert_eq!(model.selected_field(), Some(Field::Theme));
        press(&mut model, KeyCode::Down);
        press(&mut model, KeyCode::Char('j'));
        assert_eq!(model.selected_field(), Some(Field::InfoPanel));
        press(&mut model, KeyCode::Up);
        assert_eq!(model.selected_field(), Some(Field::Icons));
        press(&mut model, KeyCode::Tab);
        assert_eq!(model.section(), Section::Behavior);
        assert_eq!(model.selected_field(), Some(Field::UpKey));
        press(&mut model, KeyCode::Char('k'));
        assert_eq!(model.selected_field(), Some(Field::Shell), "wraps to last");
        press(&mut model, KeyCode::Tab);
        assert_eq!(model.section(), Section::Abbreviations);
        press(&mut model, KeyCode::BackTab);
        press(&mut model, KeyCode::BackTab);
        assert_eq!(model.section(), Section::Appearance);
        assert_eq!(
            model.selected_field(),
            Some(Field::Icons),
            "row is kept per tab"
        );
        press(&mut model, KeyCode::Char('3'));
        assert_eq!(model.section(), Section::Abbreviations);
    }

    #[test]
    fn theme_cycles_through_the_catalog_both_ways() {
        let mut model = model("");
        let themes: Vec<String> = model.themes().iter().map(|t| t.name.clone()).collect();
        assert_eq!(themes.first().map(String::as_str), Some("auto"));
        press(&mut model, KeyCode::Right);
        assert_eq!(model.values().theme, themes[1]);
        assert!(model.dirty());
        press(&mut model, KeyCode::Left);
        press(&mut model, KeyCode::Left);
        assert_eq!(Some(&model.values().theme), themes.last());
        press(&mut model, KeyCode::Right);
        assert_eq!(model.values().theme, "auto");
        assert!(!model.dirty());
        let tags: Vec<ThemeTag> = model.themes().iter().map(|t| t.tag).collect();
        assert!(tags.contains(&ThemeTag::Light) && tags.contains(&ThemeTag::Dark));
    }

    #[test]
    fn custom_theme_files_step_onto_the_catalog() {
        let mut model = model("theme = \"/home/me/mine.toml\"");
        assert!(model.current_theme().is_none());
        assert_eq!(model.description(Field::Theme), "Custom theme file");
        press(&mut model, KeyCode::Enter);
        assert_eq!(model.values().theme, "auto");
    }

    #[test]
    fn toggles_and_steppers_change_values() {
        let mut model = model("");
        press(&mut model, KeyCode::Down);
        press(&mut model, KeyCode::Char(' '));
        assert!(model.values().icons);
        assert_eq!(model.value_label(Field::Icons), "Nerd Font");
        press(&mut model, KeyCode::Down);
        press(&mut model, KeyCode::Enter);
        assert!(!model.values().show_info_panel);
        press(&mut model, KeyCode::Down);
        press(&mut model, KeyCode::Right);
        assert_eq!(model.values().max_menu_rows, 9);
        for _ in 0..8 {
            press(&mut model, KeyCode::Right);
        }
        assert_eq!(model.values().max_menu_rows, MENU_ROWS_MIN, "wraps at 16");

        press(&mut model, KeyCode::Tab);
        press(&mut model, KeyCode::Right);
        assert_eq!(model.values().up_key, UpKeySetting::Cycle);
        press(&mut model, KeyCode::Down);
        press(&mut model, KeyCode::Right);
        assert_eq!(model.values().cobra, CobraSetting::Off);
        press(&mut model, KeyCode::Right);
        assert_eq!(
            model.values().cobra,
            CobraSetting::Explicit,
            "no allowlist configured, so it is skipped"
        );
        press(&mut model, KeyCode::Down);
        assert!(model.values().command_discovery, "on by default");
        press(&mut model, KeyCode::Right);
        assert!(!model.values().command_discovery);
        assert_eq!(model.value_label(Field::Discovery), "Off");
        assert_eq!(model.patch().command_discovery, Some(false));
        press(&mut model, KeyCode::Right);
        assert!(model.values().command_discovery);
        press(&mut model, KeyCode::Down);
        press(&mut model, KeyCode::Right);
        assert_eq!(model.values().duration_ms, 5_000);
        press(&mut model, KeyCode::Right);
        assert_eq!(model.values().duration_ms, 500);
        assert_eq!(model.value_label(Field::Duration), "500 ms");
    }

    fn shell_patch(value: &str) -> ConfigPatch {
        ConfigPatch {
            shell: Some(value.to_owned()),
            ..ConfigPatch::default()
        }
    }

    /// Moves to the Behavior tab's `Shell` row.
    fn select_shell(model: &mut Model) {
        press(model, KeyCode::Char('2'));
        while model.selected_field() != Some(Field::Shell) {
            press(model, KeyCode::Down);
        }
    }

    #[test]
    fn saving_history_only_writes_the_explicit_opt_in() {
        let mut model = model("");
        select_shell(&mut model);
        press(&mut model, KeyCode::Up);
        assert_eq!(model.selected_field(), Some(Field::LocalHistory));
        assert!(model.description(Field::LocalHistory).contains("disk"));
        press(&mut model, KeyCode::Enter);
        assert_eq!(
            model.patch(),
            ConfigPatch {
                local_history: Some(true),
                ..ConfigPatch::default()
            }
        );
        press(&mut model, KeyCode::Enter);
        assert!(!model.dirty());
    }

    #[test]
    fn shell_cycles_through_zsh_bash_and_auto() {
        let mut model = model("");
        select_shell(&mut model);
        assert_eq!(model.value_label(Field::Shell), "auto");
        assert!(model.description(Field::Shell).contains("bash 3.2+"));
        assert!(
            model
                .description(Field::Shell)
                .ends_with("applies on next launch")
        );
        press(&mut model, KeyCode::Right);
        assert_eq!(model.values().shell, "zsh");
        press(&mut model, KeyCode::Right);
        assert_eq!(model.values().shell, "bash");
        press(&mut model, KeyCode::Enter);
        assert_eq!(model.values().shell, "auto", "wraps around");
        assert!(!model.dirty(), "back to the default");
        press(&mut model, KeyCode::Left);
        assert_eq!(model.values().shell, "bash");
        let Command::Save(patch) = press(&mut model, KeyCode::Char('s')) else {
            panic!("expected a save");
        };
        assert_eq!(*patch, shell_patch("bash"));
    }

    #[test]
    fn custom_shell_paths_stay_in_the_cycle() {
        let mut model = model("shell = \"/opt/homebrew/bin/bash\"");
        select_shell(&mut model);
        assert_eq!(model.value_label(Field::Shell), "/opt/homebrew/bin/bash");
        assert_eq!(
            model.description(Field::Shell),
            "Custom shell executable; applies on next launch"
        );
        press(&mut model, KeyCode::Right);
        assert_eq!(model.values().shell, "zsh");
        assert_eq!(model.patch(), shell_patch("zsh"));
        press(&mut model, KeyCode::Left);
        assert_eq!(model.values().shell, "/opt/homebrew/bin/bash");
        assert!(!model.dirty(), "the custom path can be restored");
        for _ in 0..4 {
            press(&mut model, KeyCode::Right);
        }
        assert_eq!(model.values().shell, "/opt/homebrew/bin/bash");
    }

    #[test]
    fn allowlist_is_offered_when_configured() {
        let mut model = model("cobra_allowlist = [\"kubectl\"]");
        assert_eq!(model.values().cobra, CobraSetting::Allowlist);
        press(&mut model, KeyCode::Tab);
        press(&mut model, KeyCode::Down);
        press(&mut model, KeyCode::Right);
        assert_eq!(model.values().cobra, CobraSetting::Explicit);
        press(&mut model, KeyCode::Right);
        press(&mut model, KeyCode::Right);
        assert_eq!(model.values().cobra, CobraSetting::Allowlist);
    }

    #[test]
    fn abbreviations_can_be_added_edited_and_removed() {
        let mut model = model("[abbr]\ngs = \"git status -sb\"\n");
        press(&mut model, KeyCode::Char('3'));
        // Add a new entry from the "add" row.
        press(&mut model, KeyCode::Char('a'));
        type_text(&mut model, "gp");
        press(&mut model, KeyCode::Enter);
        type_text(&mut model, "git push");
        press(&mut model, KeyCode::Enter);
        assert!(model.editor().is_none());
        assert_eq!(
            model.values().abbrs.get("gp").map(String::as_str),
            Some("git push")
        );
        assert_eq!(model.row(), 0, "cursor follows the new entry");

        // Edit it: the expansion has focus.
        press(&mut model, KeyCode::Enter);
        press(&mut model, KeyCode::Backspace);
        type_text(&mut model, "h --force-with-lease");
        press(&mut model, KeyCode::Enter);
        assert_eq!(
            model.values().abbrs.get("gp").map(String::as_str),
            Some("git push --force-with-lease")
        );

        // Invalid names are refused with a notice.
        press(&mut model, KeyCode::Char('a'));
        type_text(&mut model, "two words");
        press(&mut model, KeyCode::Tab);
        type_text(&mut model, "x");
        press(&mut model, KeyCode::Enter);
        assert!(model.editor().is_some());
        assert!(matches!(model.notice(), Some(Notice::Warning(_))));
        press(&mut model, KeyCode::Escape);
        assert!(model.editor().is_none());

        // Delete the highlighted entry.
        press(&mut model, KeyCode::Char('d'));
        assert!(!model.values().abbrs.contains_key("gp"));
        assert_eq!(model.values().abbrs.len(), 1);
    }

    #[test]
    fn saving_produces_a_patch_of_changed_values_only() {
        let mut model = model("theme = \"nord\"\n[abbr]\ngs = \"git status\"\n");
        assert_eq!(press(&mut model, KeyCode::Char('s')), Command::None);
        assert!(matches!(model.notice(), Some(Notice::Info(_))));
        press(&mut model, KeyCode::Right);
        press(&mut model, KeyCode::Tab);
        press(&mut model, KeyCode::Right);
        let Command::Save(patch) = model.handle_key(Key::ctrl('s')) else {
            panic!("expected a save");
        };
        let expected_theme = model.values().theme.clone();
        assert_eq!(
            *patch,
            ConfigPatch {
                theme: Some(expected_theme),
                up_key_mode: Some(UpKeySetting::Cycle),
                ..ConfigPatch::default()
            }
        );
        model.on_saved(Ok("/cfg/zdeck/config.toml".to_owned()));
        assert!(!model.dirty());
        assert_eq!(
            model.exit_message().as_deref(),
            Some("zdeck settings: saved to /cfg/zdeck/config.toml")
        );
        assert_eq!(press(&mut model, KeyCode::Escape), Command::Quit);
    }

    #[test]
    fn failed_saves_keep_the_changes_dirty() {
        let mut model = model("");
        press(&mut model, KeyCode::Right);
        model.on_saved(Err("read-only file system".to_owned()));
        assert!(model.dirty());
        assert!(matches!(model.notice(), Some(Notice::Warning(_))));
    }

    #[test]
    fn escape_discards_without_saving_after_a_confirmation() {
        let mut model = model("");
        press(&mut model, KeyCode::Right);
        assert_eq!(press(&mut model, KeyCode::Escape), Command::None);
        assert!(matches!(model.notice(), Some(Notice::Warning(_))));
        assert_eq!(press(&mut model, KeyCode::Escape), Command::Quit);
        assert_eq!(
            model.exit_message().as_deref(),
            Some("zdeck settings: discarded unsaved changes")
        );

        let mut clean = super::tests::model("");
        assert_eq!(press(&mut clean, KeyCode::Char('q')), Command::Quit);
        assert_eq!(clean.exit_message(), None);
        assert_eq!(clean.handle_key(Key::ctrl('c')), Command::Quit);
    }

    #[test]
    fn another_key_cancels_a_pending_quit_confirmation() {
        let mut model = model("");
        press(&mut model, KeyCode::Right);
        press(&mut model, KeyCode::Escape);
        press(&mut model, KeyCode::Down);
        assert_eq!(press(&mut model, KeyCode::Escape), Command::None);
    }

    #[test]
    fn paste_fills_the_focused_editor_input() {
        let mut model = model("");
        press(&mut model, KeyCode::Char('3'));
        press(&mut model, KeyCode::Enter);
        model.paste("ll\n");
        press(&mut model, KeyCode::Tab);
        model.paste("ls -lah");
        press(&mut model, KeyCode::Enter);
        assert_eq!(
            model.values().abbrs.get("ll").map(String::as_str),
            Some("ls -lah")
        );
    }

    /// Moves to the status bar tab's `field` row.
    fn select_bar_field(model: &mut Model, field: Field) {
        press(model, KeyCode::Char('4'));
        while model.selected_field() != Some(field) {
            press(model, KeyCode::Down);
        }
    }

    #[test]
    fn status_bar_tab_defaults_to_the_classic_top_line() {
        let mut model = model("");
        press(&mut model, KeyCode::Char('4'));
        assert_eq!(model.section(), Section::StatusBar);
        assert_eq!(model.selected_field(), Some(Field::BarPosition));
        assert_eq!(model.value_label(Field::BarPosition), "Top");
        assert_eq!(model.value_label(Field::BarLayout), "Classic");
        assert_eq!(model.value_label(Field::BarLeft), "empty");
        assert_eq!(model.value_label(Field::BarSeparator), "\"␣·␣\"");
        assert_eq!(model.value_label(Field::BarIcons), "On");
        assert!(model.description(Field::BarLeft).contains("classic"));
        press(&mut model, KeyCode::Tab);
        assert_eq!(model.section(), Section::Appearance, "tabs wrap around");
        press(&mut model, KeyCode::BackTab);
        assert_eq!(model.section(), Section::StatusBar);
    }

    #[test]
    fn placement_cycles_and_saves_only_the_position() {
        let mut model = model("");
        select_bar_field(&mut model, Field::BarPosition);
        let mut seen = Vec::new();
        for _ in 0..4 {
            press(&mut model, KeyCode::Right);
            seen.push(model.values().statusbar.position.clone());
        }
        assert_eq!(seen, ["bottom", "both", "hidden", "top"]);
        press(&mut model, KeyCode::Left);
        assert_eq!(model.value_label(Field::BarPosition), "Hidden");
        let Command::Save(patch) = press(&mut model, KeyCode::Char('s')) else {
            panic!("expected a save");
        };
        assert_eq!(
            *patch,
            ConfigPatch {
                statusbar: Some(StatusBarPatch {
                    position: Some("hidden".to_owned()),
                    ..StatusBarPatch::default()
                }),
                ..ConfigPatch::default()
            }
        );
    }

    #[test]
    fn layout_cycles_presets_and_returns_to_custom_lanes() {
        let mut model = model("[statusbar]\nleft = [\"clock\"]\nright = [\"exit\"]\n");
        select_bar_field(&mut model, Field::BarLayout);
        assert_eq!(model.layout_name(), CUSTOM_LAYOUT);
        assert_eq!(model.value_label(Field::BarLayout), "Custom");
        press(&mut model, KeyCode::Right);
        assert_eq!(model.layout_name(), "classic");
        press(&mut model, KeyCode::Right);
        assert_eq!(model.layout_name(), "minimal");
        assert_eq!(model.values().statusbar.left, ["directory", "git"]);
        press(&mut model, KeyCode::Left);
        press(&mut model, KeyCode::Left);
        assert_eq!(model.values().statusbar.left, ["clock"]);
        assert!(!model.dirty(), "the custom lanes can be restored");
        let presets: Vec<&str> = PRESETS.iter().map(|preset| preset.name).collect();
        let mut seen = Vec::new();
        for _ in 0..=presets.len() {
            press(&mut model, KeyCode::Right);
            seen.push(model.layout_name());
        }
        assert_eq!(seen.last(), Some(&CUSTOM_LAYOUT));
        assert_eq!(&seen[..presets.len()], presets.as_slice());
    }

    #[test]
    fn lanes_are_edited_inline_and_become_a_custom_layout() {
        let mut model = model("");
        select_bar_field(&mut model, Field::BarLayout);
        press(&mut model, KeyCode::Right);
        assert_eq!(model.layout_name(), "minimal");
        press(&mut model, KeyCode::Down);
        assert_eq!(model.selected_field(), Some(Field::BarLeft));
        press(&mut model, KeyCode::Enter);
        let editor = model.lane_editor().expect("editor open");
        assert_eq!(editor.lane, Lane::Left);
        assert_eq!(editor.text, "directory, git");
        type_text(&mut model, ", venv");
        assert_eq!(
            press(&mut model, KeyCode::Char('q')),
            Command::None,
            "q types into the editor instead of quitting"
        );
        press(&mut model, KeyCode::Backspace);
        press(&mut model, KeyCode::Enter);
        assert!(model.lane_editor().is_none());
        assert_eq!(model.values().statusbar.left, ["directory", "git", "venv"]);
        assert_eq!(model.layout_name(), CUSTOM_LAYOUT);

        // Invalid input keeps the editor open with a warning.
        press(&mut model, KeyCode::Down);
        press(&mut model, KeyCode::Enter);
        model.paste("git; rm");
        press(&mut model, KeyCode::Enter);
        assert!(model.lane_editor().is_some());
        assert!(matches!(model.notice(), Some(Notice::Warning(_))));
        press(&mut model, KeyCode::Escape);
        assert!(model.lane_editor().is_none());
        assert!(model.values().statusbar.center.is_empty(), "Esc discards");

        // Cycling presets away and back returns to the edited lanes.
        press(&mut model, KeyCode::Up);
        press(&mut model, KeyCode::Up);
        assert_eq!(model.selected_field(), Some(Field::BarLayout));
        press(&mut model, KeyCode::Left);
        assert_eq!(model.layout_name(), "full");
        press(&mut model, KeyCode::Right);
        assert_eq!(model.values().statusbar.left, ["directory", "git", "venv"]);

        let patch = model.patch().statusbar.expect("status bar patch");
        assert_eq!(
            patch.left,
            Some(vec!["directory".into(), "git".into(), "venv".into()])
        );
        assert_eq!(patch.right, Some(vec!["exit".into()]));
        assert_eq!(patch.center, None, "unchanged lanes stay out of the patch");
    }

    #[test]
    fn gated_segments_warn_and_never_grant_their_permission() {
        let mut model = model("");
        select_bar_field(&mut model, Field::BarRight);
        press(&mut model, KeyCode::Enter);
        type_text(&mut model, "exit, kubernetes");
        press(&mut model, KeyCode::Enter);
        assert_eq!(
            model.description(Field::BarRight),
            "kubernetes stays hidden until allow_kubernetes = true in config.toml"
        );
        assert!(!model.values().statusbar.allow_kubernetes);
        press(&mut model, KeyCode::Enter);
        for _ in 0.."exit, kubernetes".len() {
            press(&mut model, KeyCode::Backspace);
        }
        type_text(&mut model, "my-widget");
        press(&mut model, KeyCode::Enter);
        assert!(model.description(Field::BarRight).contains("plugin"));

        let allowed =
            super::tests::model("[statusbar]\nright = [\"kubernetes\"]\nallow_kubernetes = true\n");
        assert_eq!(
            allowed.description(Field::BarRight),
            "Enter to edit the segments in this lane"
        );
    }

    #[test]
    fn separator_and_icons_step_and_keep_a_custom_separator() {
        let mut model = model("[statusbar]\nseparator = \" > \"\n");
        select_bar_field(&mut model, Field::BarSeparator);
        press(&mut model, KeyCode::Right);
        assert_eq!(model.values().statusbar.separator, " · ");
        press(&mut model, KeyCode::Left);
        assert_eq!(model.values().statusbar.separator, " > ");
        press(&mut model, KeyCode::Left);
        assert_eq!(model.values().statusbar.separator, " / ");
        press(&mut model, KeyCode::Down);
        press(&mut model, KeyCode::Char(' '));
        assert!(!model.values().statusbar.icons);
        let patch = model.patch().statusbar.expect("status bar patch");
        assert_eq!(patch.separator.as_deref(), Some(" / "));
        assert_eq!(patch.icons, Some(false));
        assert_eq!(patch.position, None);
    }
}
