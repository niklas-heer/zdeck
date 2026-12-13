//! Sample deck view used to preview themes outside a live session.
//!
//! `zdeck settings` renders this view with each candidate theme, so it exercises
//! every visible role family: the status line, a syntax-highlighted command with
//! ghost text, and a completion drawer with group header, tags, match
//! highlights, a selected row, descriptions, and the info panel.

use zdeck_core::Role;
use zdeck_core::view::{compute_desired_height, drawer_rows};
use zdeck_core::{
    CandidateKind, DeckConfig, DrawerView, EditorView, GitStatusInfo, InfoView, MenuRowView,
    MenuView, Mode, Size, StatusView, StyledLine, StyledSpan, ViewModel,
};

/// Command line shown in the sample editor, split into highlighted spans.
const COMMAND: [(&str, Role); 9] = [
    ("git", Role::SyntaxCommand),
    (" ", Role::Default),
    ("commit", Role::SyntaxSubcommand),
    (" ", Role::Default),
    ("-m", Role::SyntaxFlag),
    (" ", Role::Default),
    ("\"ship v0.2\"", Role::SyntaxString),
    (" ", Role::Default),
    ("--signoff", Role::SyntaxFlag),
];

/// Flag completions shown in the sample drawer: display, description.
const FLAGS: [(&str, &str); 5] = [
    ("--signoff", "Add a Signed-off-by trailer"),
    ("--squash", "Prepare a squash! commit for autosquash"),
    ("--status", "Include git status in the message template"),
    ("--short", "Show a short status as a dry run"),
    ("--gpg-sign", "Sign the commit with GPG"),
];

/// Returns a deterministic sample [`ViewModel`] for theme previews at `size`.
#[must_use]
pub fn sample_view(size: Size) -> ViewModel {
    let config = DeckConfig::default();
    let editor = sample_editor();
    let drawer = sample_drawer();
    let desired_height = compute_desired_height(
        size,
        u16::try_from(editor.lines.len()).unwrap_or(1),
        drawer_rows(&drawer, &config),
        &config,
    );
    ViewModel {
        mode: Mode::Prompt,
        size,
        status: sample_status(),
        editor,
        drawer,
        desired_height,
    }
}

fn sample_status() -> StatusView {
    StatusView {
        cwd: "~/projects/zdeck".to_owned(),
        git: Some(GitStatusInfo {
            branch: "main".to_owned(),
            detached: false,
            staged: 2,
            unstaged: 1,
            untracked: 0,
            ahead: 1,
            behind: 0,
        }),
        last_exit: 0,
        last_signal: None,
        duration_label: Some("1.4s".to_owned()),
        jobs: 0,
        venv: None,
        is_ssh: false,
        risk: None,
        plugin_badge: None,
        bar: zdeck_core::StatusBar::default(),
        shortcut_hint: None,
    }
}

fn sample_editor() -> EditorView {
    let spans: Vec<StyledSpan> = COMMAND
        .iter()
        .map(|(text, role)| StyledSpan::new(*text, *role))
        .collect();
    let width: usize = COMMAND.iter().map(|(text, _)| text.chars().count()).sum();
    EditorView {
        lines: vec![StyledLine::new(spans)],
        cursor_row: 0,
        cursor_col: u16::try_from(width).unwrap_or(u16::MAX),
        ghost_suffix: Some(" && git push".to_owned()),
        prompt_error: false,
        continuation_prefix: "· ".to_owned(),
    }
}

fn sample_drawer() -> DrawerView {
    let rows: Vec<MenuRowView> = (0usize..)
        .zip(FLAGS)
        .map(|(index, (display, description))| MenuRowView {
            display: display.to_owned(),
            description: Some(description.to_owned()),
            group: Some("options".to_owned()),
            kind: CandidateKind::Flag,
            match_indices: vec![0, 1, 2],
            selected: index == 0,
        })
        .collect();
    let total_count = rows.len().saturating_add(7);
    DrawerView::Completion {
        menu: MenuView {
            rows,
            selected: Some(0),
            total_count,
            scroll_offset: 0,
        },
        info: Some(InfoView {
            title: "git commit".to_owned(),
            summary: "Record changes to the repository".to_owned(),
            active_flag: Some("--signoff  add a Signed-off-by trailer".to_owned()),
            expected_arg: None,
            examples: vec!["git commit -m \"fix: typo\"".to_owned()],
            risk: Vec::new(),
            globs: Vec::new(),
            vars: Vec::new(),
        }),
    }
}
