//! Stable `snake_case` names for every [`Role`], used by the TOML loader.

use zdeck_core::Role;

/// Every semantic role, in declaration order.
pub(super) const ROLES: [Role; 43] = [
    Role::Default,
    Role::PromptSymbol,
    Role::PromptSymbolError,
    Role::StatusCwd,
    Role::StatusGitClean,
    Role::StatusGitDirty,
    Role::StatusGitAheadBehind,
    Role::StatusExitOk,
    Role::StatusExitError,
    Role::StatusDuration,
    Role::StatusJobs,
    Role::StatusBadge,
    Role::SyntaxCommand,
    Role::SyntaxCommandInvalid,
    Role::SyntaxSubcommand,
    Role::SyntaxFlag,
    Role::SyntaxString,
    Role::SyntaxVariable,
    Role::SyntaxOperator,
    Role::SyntaxPath,
    Role::SyntaxComment,
    Role::GhostText,
    Role::MenuBorder,
    Role::MenuHeader,
    Role::MenuItem,
    Role::MenuItemSelected,
    Role::MenuDescription,
    Role::MenuMatchHighlight,
    Role::MenuTagSystem,
    Role::MenuTagUser,
    Role::MenuTagAlias,
    Role::MenuTagBuiltin,
    Role::MenuTagFunction,
    Role::MenuTagMuted,
    Role::InfoTitle,
    Role::InfoBody,
    Role::InfoExample,
    Role::OverlayPrompt,
    Role::Dimmed,
    Role::SelectionAccent,
    Role::OverlayMark,
    Role::RiskCaution,
    Role::RiskDanger,
];

/// Returns the TOML key for `role`.
///
/// The match has no wildcard arm, so adding a `Role` variant fails to compile
/// until it is named here.
pub(super) const fn role_name(role: Role) -> &'static str {
    match role {
        Role::Default => "default",
        Role::PromptSymbol => "prompt_symbol",
        Role::PromptSymbolError => "prompt_symbol_error",
        Role::StatusCwd => "status_cwd",
        Role::StatusGitClean => "status_git_clean",
        Role::StatusGitDirty => "status_git_dirty",
        Role::StatusGitAheadBehind => "status_git_ahead_behind",
        Role::StatusExitOk => "status_exit_ok",
        Role::StatusExitError => "status_exit_error",
        Role::StatusDuration => "status_duration",
        Role::StatusJobs => "status_jobs",
        Role::StatusBadge => "status_badge",
        Role::SyntaxCommand => "syntax_command",
        Role::SyntaxCommandInvalid => "syntax_command_invalid",
        Role::SyntaxSubcommand => "syntax_subcommand",
        Role::SyntaxFlag => "syntax_flag",
        Role::SyntaxString => "syntax_string",
        Role::SyntaxVariable => "syntax_variable",
        Role::SyntaxOperator => "syntax_operator",
        Role::SyntaxPath => "syntax_path",
        Role::SyntaxComment => "syntax_comment",
        Role::GhostText => "ghost_text",
        Role::MenuBorder => "menu_border",
        Role::MenuHeader => "menu_header",
        Role::MenuItem => "menu_item",
        Role::MenuItemSelected => "menu_item_selected",
        Role::MenuDescription => "menu_description",
        Role::MenuMatchHighlight => "menu_match_highlight",
        Role::MenuTagSystem => "menu_tag_system",
        Role::MenuTagUser => "menu_tag_user",
        Role::MenuTagAlias => "menu_tag_alias",
        Role::MenuTagBuiltin => "menu_tag_builtin",
        Role::MenuTagFunction => "menu_tag_function",
        Role::MenuTagMuted => "menu_tag_muted",
        Role::InfoTitle => "info_title",
        Role::InfoBody => "info_body",
        Role::InfoExample => "info_example",
        Role::OverlayPrompt => "overlay_prompt",
        Role::Dimmed => "dimmed",
        Role::SelectionAccent => "selection_accent",
        Role::OverlayMark => "overlay_mark",
        Role::RiskCaution => "risk_caution",
        Role::RiskDanger => "risk_danger",
    }
}

/// Looks up a role by its TOML key.
pub(super) fn role_from_name(name: &str) -> Option<Role> {
    ROLES.iter().copied().find(|role| role_name(*role) == name)
}
