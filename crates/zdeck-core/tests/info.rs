//! Acceptance tests for the contextual command info panel engine.

use zdeck_core::info::builtin::{BUILTIN_SPECS, lookup};
use zdeck_core::info::{MAX_EXAMPLES, build_info_view};
use zdeck_core::syntax::cursor_context;
use zdeck_core::{
    Candidate, CandidateKind, CommandInfoData, CursorContext, CursorPositionKind, InfoView,
    SourceId, Suffix,
};

/// Builds the info view for `line` with the cursor at the end of the buffer.
fn info_at_end(
    line: &str,
    selected: Option<&Candidate>,
    provider: Option<&CommandInfoData>,
) -> Option<InfoView> {
    let ctx = cursor_context(line, line.len());
    build_info_view(&ctx, selected, provider)
}

fn candidate(value: &str, kind: CandidateKind, description: Option<&str>) -> Candidate {
    Candidate {
        value: value.to_owned(),
        display: value.to_owned(),
        description: description.map(str::to_owned),
        tag: None,
        kind,
        source: SourceId::Carapace,
        weight: None,
        suffix: Suffix::default(),
    }
}

#[test]
fn git_checkout_dash_b_explains_the_flag() {
    let view = info_at_end("git checkout -b", None, None).expect("git checkout has info");
    assert_eq!(view.title, "git checkout");
    assert_eq!(
        view.summary,
        "Switch branches or restore working tree files"
    );
    assert_eq!(
        view.active_flag.as_deref(),
        Some("-b <new-branch> — Create and switch to a new branch")
    );
    assert_eq!(view.expected_arg.as_deref(), Some("<new-branch>"));
    assert_eq!(
        view.examples.first().map(String::as_str),
        Some("git checkout -b fix/pty-eof")
    );
    assert!(view.examples.len() <= MAX_EXAMPLES);
}

#[test]
fn git_checkout_flag_stays_active_while_typing_its_value() {
    let view = info_at_end("git checkout -b fix/pt", None, None).expect("info");
    assert_eq!(view.title, "git checkout");
    assert_eq!(
        view.active_flag.as_deref(),
        Some("-b <new-branch> — Create and switch to a new branch")
    );
    assert_eq!(view.expected_arg.as_deref(), Some("<new-branch>"));
}

#[test]
fn git_checkout_without_flag_shows_positional_hint() {
    let view = info_at_end("git checkout ", None, None).expect("info");
    assert_eq!(view.title, "git checkout");
    assert_eq!(view.active_flag, None);
    assert_eq!(view.expected_arg.as_deref(), Some("<branch | path>"));
    assert_eq!(view.examples.len(), 2);
}

#[test]
fn cargo_clippy_all_targets() {
    let view = info_at_end("cargo clippy --all-targets", None, None).expect("info");
    assert_eq!(view.title, "cargo clippy");
    assert_eq!(view.summary, "Run Clippy lints over the package");
    assert_eq!(
        view.active_flag.as_deref(),
        Some("--all-targets — Lint lib, bins, tests, benches, and examples")
    );
    assert_eq!(
        view.examples.first().map(String::as_str),
        Some("cargo clippy --all-targets --all-features -- -D warnings")
    );
}

#[test]
fn partial_long_flag_resolves_by_unique_prefix() {
    let view = info_at_end("cargo clippy --all-t", None, None).expect("info");
    assert_eq!(
        view.active_flag.as_deref(),
        Some("--all-targets — Lint lib, bins, tests, benches, and examples")
    );
}

#[test]
fn highlighted_flag_candidate_wins_over_typed_prefix() {
    let selected = candidate("--all-features", CandidateKind::Flag, None);
    let view = info_at_end("cargo clippy --all", Some(&selected), None).expect("info");
    assert_eq!(
        view.active_flag.as_deref(),
        Some("--all-features — Activate all available features")
    );
}

#[test]
fn rg_dash_n() {
    let view = info_at_end("rg -n", None, None).expect("info");
    assert_eq!(view.title, "rg");
    assert_eq!(view.summary, "Recursively search files for a regex pattern");
    assert_eq!(
        view.active_flag.as_deref(),
        Some("-n, --line-number — Show line numbers")
    );
    assert_eq!(view.expected_arg.as_deref(), Some("<pattern> [<path>...]"));
    assert!(
        view.examples
            .first()
            .is_some_and(|e| e.starts_with("rg -n "))
    );
}

#[test]
fn unknown_command_uses_carapace_provider_info() {
    let provider = CommandInfoData {
        synopsis: "zork [OPTIONS] <ROOM>".to_owned(),
        summary: "Explore the great underground empire".to_owned(),
        active_flag: Some("--lamp — Bring a light source".to_owned()),
        expected_arg: Some("<ROOM>".to_owned()),
        examples: vec!["zork --lamp cellar".to_owned()],
    };
    let view = info_at_end("zork --lamp", None, Some(&provider)).expect("provider info");
    assert_eq!(view.title, "zork [OPTIONS] <ROOM>");
    assert_eq!(view.summary, "Explore the great underground empire");
    assert_eq!(
        view.active_flag.as_deref(),
        Some("--lamp — Bring a light source")
    );
    assert_eq!(view.expected_arg.as_deref(), Some("<ROOM>"));
    assert_eq!(view.examples, vec!["zork --lamp cellar".to_owned()]);
}

#[test]
fn provider_info_takes_precedence_but_builtin_fills_gaps() {
    let provider = CommandInfoData {
        synopsis: "git checkout [<options>] <branch>".to_owned(),
        summary: "Carapace: switch branches".to_owned(),
        active_flag: None,
        expected_arg: None,
        examples: Vec::new(),
    };
    let view = info_at_end("git checkout -b", None, Some(&provider)).expect("info");
    assert_eq!(view.title, "git checkout");
    assert_eq!(view.summary, "Carapace: switch branches");
    assert_eq!(
        view.active_flag.as_deref(),
        Some("-b <new-branch> — Create and switch to a new branch")
    );
    assert_eq!(view.expected_arg.as_deref(), Some("<new-branch>"));
    assert_eq!(
        view.examples.first().map(String::as_str),
        Some("git checkout -b fix/pty-eof")
    );
}

#[test]
fn unknown_command_with_only_selected_candidate_description() {
    let selected = candidate(
        "--verbose",
        CandidateKind::Flag,
        Some("Print more diagnostic output"),
    );
    let view = info_at_end("zork --ver", Some(&selected), None).expect("candidate info");
    assert_eq!(view.title, "zork");
    assert_eq!(view.summary, "Print more diagnostic output");
    assert_eq!(
        view.active_flag.as_deref(),
        Some("--verbose — Print more diagnostic output")
    );
    assert_eq!(view.expected_arg, None);
    assert_eq!(view.examples, Vec::<String>::new());
}

#[test]
fn unknown_command_without_any_source_returns_none() {
    assert_eq!(info_at_end("zork --lamp", None, None), None);
    let silent = candidate("--lamp", CandidateKind::Flag, None);
    assert_eq!(info_at_end("zork --la", Some(&silent), None), None);
    let blank = CommandInfoData {
        synopsis: "  ".to_owned(),
        summary: String::new(),
        active_flag: Some(String::new()),
        expected_arg: None,
        examples: vec![String::new()],
    };
    assert_eq!(info_at_end("zork --lamp", None, Some(&blank)), None);
}

#[test]
fn empty_buffer_returns_none() {
    assert_eq!(info_at_end("", None, None), None);
    assert_eq!(info_at_end("   ", None, None), None);
    assert_eq!(build_info_view(&CursorContext::default(), None, None), None);
}

#[test]
fn highlighted_command_candidate_previews_its_spec() {
    let selected = candidate("git", CandidateKind::Command, None);
    let view = info_at_end("gi", Some(&selected), None).expect("info");
    assert_eq!(view.title, "git");
    assert_eq!(view.summary, "Distributed version control system");
}

#[test]
fn highlighted_subcommand_candidate_previews_its_spec() {
    let selected = candidate("rebase", CandidateKind::Subcommand, Some("from carapace"));
    let view = info_at_end("git re", Some(&selected), None).expect("info");
    assert_eq!(view.title, "git rebase");
    assert_eq!(view.summary, "Reapply commits on top of another base");
}

#[test]
fn completed_alias_resolves_but_partial_cursor_word_does_not() {
    let view = info_at_end("git co -b", None, None).expect("info");
    assert_eq!(view.title, "git checkout");
    let partial = info_at_end("cargo c", None, None).expect("info");
    assert_eq!(partial.title, "cargo");
}

#[test]
fn nested_subcommands_resolve() {
    let view = info_at_end("docker compose up -d", None, None).expect("info");
    assert_eq!(view.title, "docker compose up");
    assert_eq!(
        view.active_flag.as_deref(),
        Some("-d, --detach — Run in the background")
    );
    let nextest = info_at_end("cargo nextest run ", None, None).expect("info");
    assert_eq!(nextest.title, "cargo nextest run");
}

#[test]
fn wrappers_and_assignments_are_skipped() {
    let view = info_at_end("sudo systemctl restart ", None, None).expect("info");
    assert_eq!(view.title, "systemctl restart");
    let env = info_at_end("RUST_LOG=debug cargo test ", None, None).expect("info");
    assert_eq!(env.title, "cargo test");
}

#[test]
fn flags_between_command_and_subcommand_do_not_stop_descent() {
    let view = info_at_end("git -C ../other log --oneline", None, None).expect("info");
    assert_eq!(view.title, "git log");
    assert_eq!(
        view.active_flag.as_deref(),
        Some("--oneline — Show each commit on a single line")
    );
}

#[test]
fn bundled_short_flags_explain_the_last_one() {
    let view = info_at_end("tar -xzf", None, None).expect("info");
    assert_eq!(
        view.active_flag.as_deref(),
        Some("-f, --file <archive> — Archive file to use")
    );
    assert_eq!(view.expected_arg.as_deref(), Some("<archive>"));
}

#[test]
fn long_flag_with_inline_value_is_active() {
    let ctx = cursor_context("cargo build --features=se", 25);
    assert_eq!(
        ctx.position_kind,
        CursorPositionKind::FlagValue {
            flag: "--features".to_owned()
        }
    );
    let view = build_info_view(&ctx, None, None).expect("info");
    assert_eq!(view.title, "cargo build");
    assert_eq!(
        view.active_flag.as_deref(),
        Some("-F, --features <features> — Activate the listed features")
    );
    assert_eq!(view.expected_arg.as_deref(), Some("<features>"));
}

#[test]
fn every_required_command_has_a_builtin_spec() {
    let required = [
        "git",
        "cargo",
        "docker",
        "kubectl",
        "rg",
        "fd",
        "curl",
        "ssh",
        "tar",
        "rsync",
        "find",
        "systemctl",
        "tmux",
        "gh",
        "mise",
        "jq",
        "cd",
        "export",
        "chmod",
        "ln",
    ];
    for name in required {
        assert!(lookup(name).is_some(), "missing built-in spec for {name}");
    }
    assert_eq!(lookup("/usr/bin/git").map(|spec| spec.name), Some("git"));

    let subcommands: [(&str, &[&str]); 4] = [
        (
            "git",
            &[
                "status",
                "checkout",
                "switch",
                "commit",
                "push",
                "pull",
                "rebase",
                "log",
                "diff",
                "stash",
                "branch",
                "worktree",
                "bisect",
                "cherry-pick",
                "reset",
                "restore",
                "merge",
                "fetch",
            ],
        ),
        (
            "cargo",
            &[
                "build", "run", "test", "check", "clippy", "fmt", "add", "update", "doc", "bench",
                "clean", "nextest",
            ],
        ),
        (
            "docker",
            &[
                "run", "ps", "exec", "build", "compose", "logs", "images", "rm",
            ],
        ),
        (
            "kubectl",
            &["get", "describe", "logs", "apply", "exec", "delete", "ctx"],
        ),
    ];
    for (command, subs) in subcommands {
        let spec = lookup(command).expect("spec");
        for sub in subs {
            assert!(
                spec.subcommand(sub).is_some(),
                "missing built-in subcommand {command} {sub}"
            );
        }
    }
}

/// Every prefix of a set of realistic command lines must produce either no
/// view or a well-formed one, and the same input must always give the same output.
#[test]
fn every_cursor_position_yields_well_formed_deterministic_views() {
    let mut lines: Vec<String> = vec![
        "git checkout -b fix/pty-eof".to_owned(),
        "sudo -E RUST_LOG=trace cargo clippy --all-targets -- -D warnings".to_owned(),
        "docker compose -f dev.yml up -d --build api".to_owned(),
        "kubectl -n prod logs -f deploy/api --tail=50".to_owned(),
        "tar -xzvf release.tar.gz -C /opt && cd /opt".to_owned(),
        "find . -type f -name '*.rs' -exec rg -n TODO {} +".to_owned(),
        "zork --lamp cellar | jq -r '.x'".to_owned(),
        "gh pr create --fill --draft; mise run check".to_owned(),
        "   ".to_owned(),
        "-".to_owned(),
        "--".to_owned(),
        "git -- --".to_owned(),
    ];
    lines.extend(
        BUILTIN_SPECS
            .iter()
            .flat_map(|spec| spec.examples.iter().map(|e| (*e).to_owned())),
    );
    let flag = candidate("--help", CandidateKind::Flag, Some("Print help"));
    let sub = candidate("status", CandidateKind::Subcommand, None);
    let selections = [None, Some(&flag), Some(&sub)];

    for line in &lines {
        for cursor in (0..=line.len()).filter(|i| line.is_char_boundary(*i)) {
            let ctx = cursor_context(line, cursor);
            for selected in selections {
                let first = build_info_view(&ctx, selected, None);
                let second = build_info_view(&ctx, selected, None);
                assert_eq!(first, second, "non-deterministic for {line:?}@{cursor}");
                if let Some(view) = first {
                    assert!(
                        !view.title.trim().is_empty(),
                        "empty title for {line:?}@{cursor}"
                    );
                    assert!(view.examples.len() <= MAX_EXAMPLES);
                    assert!(
                        !view.summary.is_empty()
                            || view.active_flag.is_some()
                            || view.expected_arg.is_some()
                            || !view.examples.is_empty(),
                        "empty body for {line:?}@{cursor}"
                    );
                }
            }
        }
    }
}
