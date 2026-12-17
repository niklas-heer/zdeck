//! Acceptance tests for built-in offline subcommand and flag completions.
//!
//! Exercises both the pure `info::complete` engine and the full `Deck` state
//! machine without any external completion engine (Carapace, Zsh, or Cobra).

use std::collections::BTreeMap;

use zdeck_core::info::{builtin_candidates, builtin_candidates_with_names};
use zdeck_core::syntax::cursor_context;
use zdeck_core::{
    Candidate, CandidateKind, Deck, DeckConfig, DrawerView, Effect, Event, Mode, QueryData,
    QueryReply, Seq, ShellFrame, ShellMeta, ShellNames, ShellRequest, Size, SourceId, Suffix,
    TimerId,
};

const NONCE: &str = "4a8b1c2d3e4f5a6b7c8d9e0f1a2b3c4d";
const EMPTY: [&str; 0] = [];

struct H {
    deck: Deck,
    seq: u64,
}

impl H {
    fn new(config: DeckConfig) -> Self {
        Self {
            deck: Deck::new(config, Size::new(100, 24)),
            seq: 0,
        }
    }

    fn default_prompt() -> Self {
        let mut h = Self::new(DeckConfig {
            session_nonce: NONCE.into(),
            show_info_panel: true,
            ..DeckConfig::default()
        });
        h.boot();
        h
    }

    fn feed(&mut self, event: Event) -> Vec<Effect> {
        let mut fx = Vec::new();
        self.deck.handle(event, &mut fx);
        fx
    }

    fn stdin(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.feed(Event::Stdin(bytes.to_vec()))
    }

    fn pty(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.feed(Event::Pty(bytes.to_vec()))
    }

    fn boot(&mut self) {
        self.seq = self.seq.saturating_add(1);
        let seq = self.seq;
        self.feed(Event::Shell(ShellFrame::State(ShellMeta {
            seq: Seq(seq),
            cwd: "/home/me".into(),
            ..ShellMeta::default()
        })));
        let end = format!("\x1b]7734;{NONCE};end;{seq};0;1000.000000\x07");
        let ready = format!("\x1b]7734;{NONCE};ready;{seq}\x07");
        self.pty(end.as_bytes());
        self.pty(ready.as_bytes());
        self.feed(Event::Shell(ShellFrame::Sync {
            typeahead: Vec::new(),
        }));
        self.stdin(b"\x1b[5;1R");
        assert_eq!(self.deck.mode(), Mode::Prompt);
    }

    fn debounce(&mut self) -> Vec<Effect> {
        self.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE))
    }

    fn reply(&mut self, source: SourceId, items: Vec<Candidate>) -> Vec<Effect> {
        self.feed(Event::Query(QueryReply {
            generation: self.deck.generation(),
            source,
            outcome: Ok(QueryData::Candidates(items)),
        }))
    }
}

fn submits(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::SendShell(ShellRequest::Submit { text }) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn values_for(line: &str) -> Vec<String> {
    let ctx = cursor_context(line, line.len());
    builtin_candidates(&ctx)
        .into_iter()
        .map(|cand| cand.value)
        .collect()
}

fn menu_values(h: &H) -> Vec<String> {
    h.deck
        .menu()
        .items()
        .iter()
        .map(|ranked| ranked.candidate.value.clone())
        .collect()
}

#[test]
fn tar_dash_offers_flags_descriptions_and_matching_examples_offline() {
    let mut h = H::default_prompt();
    h.stdin(b"tar -");
    // Before debounce or Tab, speculative menu stays closed.
    assert!(!h.deck.is_menu_open());

    h.debounce();
    assert!(h.deck.is_menu_open());
    assert_eq!(
        h.deck.menu().selected(),
        None,
        "speculative menu must stay unselected"
    );

    let items = h.deck.menu().items();
    for flag in [
        "-c",
        "--create",
        "-x",
        "--extract",
        "-f",
        "--file",
        "-z",
        "--gzip",
    ] {
        let found = items
            .iter()
            .find(|r| r.candidate.value == flag)
            .unwrap_or_else(|| panic!("missing tar flag {flag}"));
        assert_eq!(found.candidate.kind, CandidateKind::Flag);
        assert_eq!(found.candidate.source, SourceId::Builtin);
        assert!(
            found
                .candidate
                .description
                .as_deref()
                .is_some_and(|d| !d.is_empty()),
            "missing description for {flag}"
        );
    }

    // Type `c` so `-c` is highlighted after Down, and verify the info panel shows matching example.
    h.stdin(b"c");
    h.debounce();
    assert_eq!(menu_values(&h), ["-c"]);
    h.stdin(b"\x1b[B"); // Down selects `-c`
    assert_eq!(h.deck.menu().selected(), Some(0));

    let DrawerView::Completion {
        info: Some(info), ..
    } = &h.deck.view().drawer
    else {
        panic!("expected completion menu paired with info panel");
    };
    assert_eq!(
        info.active_flag.as_deref(),
        Some("-c, --create — Create a new archive")
    );
    assert_eq!(
        info.examples.first().map(String::as_str),
        Some("tar -czf backup.tar.gz src/")
    );

    // Enter accepts the selected flag without submitting.
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), EMPTY);
    assert_eq!(h.deck.mode(), Mode::Prompt);
    assert!(!h.deck.is_menu_open());
    assert_eq!(h.deck.editor_text(), "tar -c ");
}

#[test]
fn tar_double_dash_short_bundles_and_used_flag_filtering() {
    let long_only = values_for("tar --");
    assert!(long_only.iter().all(|v| v.starts_with("--")));
    assert!(long_only.contains(&"--create".to_owned()));
    assert!(long_only.contains(&"--extract".to_owned()));
    assert!(long_only.contains(&"--strip-components".to_owned()));

    // Short-flag bundle continuation: `tar -xz` offers `-xzf`, `-xzv`, `-xzC`, ...
    let bundled = values_for("tar -xz");
    assert!(bundled.contains(&"-xzf".to_owned()));
    assert!(bundled.contains(&"-xzv".to_owned()));
    assert!(!bundled.contains(&"-xzx".to_owned()));
    assert!(!bundled.contains(&"-xzz".to_owned()));

    // Once `-f` (value-taking) ends the bundle, never suggest `-xzfv`.
    assert_eq!(values_for("tar -xzf"), EMPTY);
    // While typing the archive value after `-xzf `, never offer flags/subcommands.
    assert_eq!(values_for("tar -xzf "), EMPTY);

    // After `-xzf a.tar.gz -`, already-used non-repeatable flags (`-x`, `-z`, `-f`) are omitted,
    // while remaining and repeatable flags (`-C`, `--exclude`, `-v`) stay available.
    let after = values_for("tar -xzf a.tar.gz -");
    assert!(!after.contains(&"-x".to_owned()));
    assert!(!after.contains(&"--extract".to_owned()));
    assert!(!after.contains(&"-z".to_owned()));
    assert!(!after.contains(&"-f".to_owned()));
    assert!(after.contains(&"-C".to_owned()));
    assert!(after.contains(&"--exclude".to_owned()));
    assert!(after.contains(&"-v".to_owned()));

    // Repeatable `--exclude` remains offered even after being used once.
    let repeat = values_for("tar --exclude '*.o' --ex");
    assert!(repeat.contains(&"--exclude".to_owned()));

    // Single-dash typo recovery for long flags.
    assert_eq!(values_for("tar -extr"), vec!["--extract".to_owned()]);
}

#[test]
fn git_subcommands_checkout_flags_and_contextual_matching() {
    // Subcommand prefix matching + LCP without noisy mid-word fuzzy matches (`branch`, `fetch`).
    assert_eq!(values_for("git ch"), vec!["checkout", "cherry-pick"]);

    // Word-boundary acronym matching when no prefix matches.
    assert_eq!(values_for("git cp"), vec!["cherry-pick"]);

    // Alias matching (`co` matches `commit` by prefix and `checkout` by alias).
    let co = values_for("git co");
    assert!(co.contains(&"commit".to_owned()));
    assert!(co.contains(&"checkout".to_owned()));

    // After `git checkout `, no top-level git subcommands leak into branch/path position.
    assert_eq!(values_for("git checkout "), EMPTY);

    // `git checkout -` offers checkout-specific flags, never global pre-subcommand `-C`.
    let co_flags = values_for("git checkout -");
    assert!(co_flags.contains(&"-b".to_owned()));
    assert!(co_flags.contains(&"-B".to_owned()));
    assert!(co_flags.contains(&"--detach".to_owned()));
    assert!(co_flags.contains(&"--force".to_owned()));
    assert!(!co_flags.contains(&"-C".to_owned()));
    assert!(!co_flags.contains(&"--no-pager".to_owned()));

    // Case-sensitive short flag distinction: `-b` does not pull in `-B`.
    assert_eq!(values_for("git checkout -b"), vec!["-b"]);
    assert_eq!(values_for("git checkout -B"), vec!["-B"]);

    // Alias descent (`git co -`) resolves to `checkout` flags.
    assert!(values_for("git co -").contains(&"--detach".to_owned()));

    // Global flag before subcommand (`git -C ../other ch`) still completes subcommands.
    assert_eq!(
        values_for("git -C ../other ch"),
        vec!["checkout", "cherry-pick"]
    );

    // Value-taking flag (`git checkout -b `) suppresses flag/subcommand completion.
    assert_eq!(values_for("git checkout -b "), EMPTY);

    // After `--`, no flags or subcommands are offered.
    assert_eq!(values_for("git checkout -- -"), EMPTY);
    assert_eq!(values_for("git -- ch"), EMPTY);

    // Nested subcommands (`git stash `, `git stash push -`, `git stash pop -`).
    let stash_subs = values_for("git stash ");
    assert!(stash_subs.contains(&"push".to_owned()));
    assert!(stash_subs.contains(&"pop".to_owned()));
    assert!(values_for("git stash push -").contains(&"--include-untracked".to_owned()));
    assert!(!values_for("git stash pop -").contains(&"--message".to_owned()));
}

#[test]
fn common_tools_nested_subcommands_inherited_flags_and_wrappers() {
    // Nested subcommands (`docker compose`, `gh pr`, `kubectl rollout`, `ip addr`).
    assert!(values_for("docker compose ").contains(&"up".to_owned()));
    assert!(values_for("docker compose up -").contains(&"--detach".to_owned()));
    assert!(values_for("gh pr ").contains(&"merge".to_owned()));
    assert!(values_for("gh pr merge -").contains(&"--squash".to_owned()));
    // Inherited global flags (`gh -R`, `kubectl --context`, `systemctl --user`, `mise -C`).
    assert!(values_for("gh pr merge -").contains(&"--repo".to_owned()));
    assert!(values_for("kubectl get -").contains(&"--context".to_owned()));
    assert!(values_for("kubectl rollout status -").contains(&"--namespace".to_owned()));
    assert!(values_for("systemctl status -").contains(&"--no-pager".to_owned()));
    assert!(values_for("mise run -").contains(&"--cd".to_owned()));

    // Precommand wrappers and environment assignments.
    assert_eq!(values_for("sudo systemctl res"), vec!["restart"]);
    assert!(
        values_for("RUST_LOG=debug cargo clippy --all-t").contains(&"--all-targets".to_owned())
    );
    assert_eq!(
        values_for("cargo clippy --at"),
        vec!["--all-targets".to_owned()]
    );

    // Common Unix tools (`ls`, `grep`, `find`, `rg`, `curl`, `ssh`, `rsync`, `journalctl`, `ss`, `ip`, `python`).
    assert!(values_for("ls -").contains(&"-l".to_owned()));
    assert!(values_for("ls -la").contains(&"-lah".to_owned()));
    assert!(values_for("grep -").contains(&"--invert-match".to_owned()));
    assert_eq!(values_for("find -m"), vec!["-maxdepth", "-mtime"]);
    assert!(values_for("rg -").contains(&"--smart-case".to_owned()));
    assert!(values_for("curl -").contains(&"--location".to_owned()));
    assert!(values_for("ssh -").contains(&"-J".to_owned()));
    assert!(values_for("rsync -").contains(&"--dry-run".to_owned()));
    assert!(values_for("journalctl -").contains(&"--unit".to_owned()));
    assert!(values_for("ss -").contains(&"--listening".to_owned()));
    assert!(values_for("ip addr ").contains(&"show".to_owned()));
    assert!(values_for("python -").contains(&"-m".to_owned()));
    assert!(values_for("make -").contains(&"--jobs".to_owned()));
    assert!(values_for("just -").contains(&"--list".to_owned()));
}

#[test]
fn dedupes_with_carapace_zsh_and_untyped_bash_results_and_enriches_descriptions() {
    // 1. Carapace rich result overrides Builtin description/tag/suffix and produces ONE row.
    let mut h = H::default_prompt();
    h.stdin(b"tar --ex");
    h.debounce();
    assert_eq!(menu_values(&h), ["--exclude", "--extract"]);

    h.reply(
        SourceId::Carapace,
        vec![Candidate {
            value: "--extract".into(),
            display: "--extract".into(),
            description: Some("Carapace extract".into()),
            tag: Some("actions".into()),
            kind: CandidateKind::Flag,
            source: SourceId::Carapace,
            weight: None,
            suffix: Suffix::Space,
        }],
    );
    let items = h.deck.menu().items();
    let extract_rows: Vec<_> = items
        .iter()
        .filter(|r| r.candidate.value == "--extract")
        .collect();
    assert_eq!(extract_rows.len(), 1, "must dedupe Carapace + Builtin");
    assert_eq!(extract_rows[0].candidate.source, SourceId::Carapace);
    assert_eq!(
        extract_rows[0].candidate.description.as_deref(),
        Some("Carapace extract")
    );

    // 2. Untyped Bash COMPREPLY (`kind: Value`, `description: None`, trailing `=`) dedupes and gets enriched.
    let mut h = H::default_prompt();
    h.stdin(b"tar --ex");
    h.debounce();
    h.feed(Event::Shell(ShellFrame::Candidates {
        generation: h.deck.generation(),
        items: vec![
            Candidate {
                value: "--extract".into(),
                display: "--extract".into(),
                description: None,
                tag: None,
                kind: CandidateKind::Value,
                source: SourceId::Zsh,
                weight: None,
                suffix: Suffix::Space,
            },
            Candidate {
                value: "--exclude=".into(),
                display: "--exclude=".into(),
                description: None,
                tag: None,
                kind: CandidateKind::Value,
                source: SourceId::Zsh,
                weight: None,
                suffix: Suffix::None,
            },
        ],
    }));
    let items = h.deck.menu().items();
    assert_eq!(
        items.len(),
        2,
        "must dedupe both --extract and --exclude= with built-in flags: {items:?}"
    );
    for row in items {
        assert_eq!(row.candidate.kind, CandidateKind::Flag);
        assert_eq!(row.candidate.source, SourceId::Zsh);
        assert!(row.candidate.description.is_some());
    }

    // 3. Nested Carapace subcommand (`kind: Value` at word_index >= 2) dedupes with Builtin Subcommand.
    let mut h = H::default_prompt();
    h.stdin(b"docker compose u");
    h.debounce();
    h.reply(
        SourceId::Carapace,
        vec![Candidate {
            value: "up".into(),
            display: "up".into(),
            description: Some("Carapace up".into()),
            tag: Some("commands".into()),
            kind: CandidateKind::Value,
            source: SourceId::Carapace,
            weight: None,
            suffix: Suffix::Space,
        }],
    );
    let items = h.deck.menu().items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].candidate.kind, CandidateKind::Subcommand);
    assert_eq!(items[0].candidate.source, SourceId::Carapace);
    assert_eq!(
        items[0].candidate.description.as_deref(),
        Some("Carapace up")
    );
}

#[test]
fn respects_user_aliases_config_preferences_and_enter_expectations() {
    // 1. User aliases expand cleanly, respect cycles, and never force wrong specs on shadowed names.
    let names = ShellNames {
        aliases: vec![
            "g".into(),
            "gco".into(),
            "ls".into(),
            "tar".into(),
            "a".into(),
            "b".into(),
        ],
        alias_values: BTreeMap::from([
            ("g".into(), "git".into()),
            ("gco".into(), "git checkout".into()),
            ("ls".into(), "ls --color=auto".into()),
            ("tar".into(), "my-custom-archiver".into()),
            ("a".into(), "b".into()),
            ("b".into(), "a".into()),
        ]),
        ..ShellNames::default()
    };
    let check = |line: &str| -> Vec<String> {
        let ctx = cursor_context(line, line.len());
        builtin_candidates_with_names(&ctx, &names)
            .into_iter()
            .map(|c| c.value)
            .collect()
    };
    assert_eq!(check("g ch"), vec!["checkout", "cherry-pick"]);
    assert!(check("gco -").contains(&"-b".to_owned()));
    let ls_flags = check("ls -");
    assert!(ls_flags.contains(&"-l".to_owned()));
    assert!(!ls_flags.contains(&"--color".to_owned()));
    // User shadowed `tar` with a custom command -> no wrong GNU tar flags.
    assert_eq!(check("tar -"), EMPTY);
    // Explicit `command tar -` bypasses the alias and gets real `tar` flags.
    assert!(check("command tar -").contains(&"--create".to_owned()));
    // Cyclic aliases terminate cleanly.
    assert_eq!(check("a -"), EMPTY);

    // 2. Config preferences (`show_info_panel = false`, `max_menu_rows = 3`) are respected.
    let mut h = H::new(DeckConfig {
        session_nonce: NONCE.into(),
        show_info_panel: false,
        max_menu_rows: 3,
        ..DeckConfig::default()
    });
    h.boot();
    h.stdin(b"tar -");
    h.debounce();
    let DrawerView::Completion { menu, info } = &h.deck.view().drawer else {
        panic!("expected completion menu");
    };
    assert!(info.is_none(), "show_info_panel=false must stay hidden");
    assert_eq!(menu.rows.len(), 3, "max_menu_rows=3 must cap visible rows");
    assert!(menu.total_count > 3);

    // 3. Enter invariant (I1): Enter submits immediately when menu is unselected,
    //    accepts without submitting when a row is selected, then submits on next Enter.
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), ["tar -"]);
    assert_eq!(h.deck.mode(), Mode::Submitting);

    let mut h = H::default_prompt();
    h.stdin(b"git ch");
    h.stdin(b"\t"); // opens menu (unselected)
    assert!(h.deck.is_menu_open());
    assert_eq!(h.deck.menu().selected(), None);
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), ["git ch"]);

    let mut h = H::default_prompt();
    h.stdin(b"git ch");
    h.debounce();
    h.stdin(b"\x1b[B"); // Down selects first match (`checkout`)
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), EMPTY, "Enter must accept, never submit");
    assert_eq!(h.deck.editor_text(), "git checkout ");
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), ["git checkout "]);
}

#[test]
fn offline_tab_lcp_and_accept_workflow_for_git_checkout_and_tar_bundle() {
    let mut h = H::default_prompt();
    h.stdin(b"git ch");
    h.stdin(b"\t"); // opens menu with `checkout` + `cherry-pick`, unselected
    assert!(h.deck.is_menu_open());
    assert_eq!(h.deck.menu().selected(), None);
    assert_eq!(menu_values(&h), ["checkout", "cherry-pick"]);

    // Second Tab extends LCP to `che` and keeps menu open.
    h.stdin(b"\t");
    assert_eq!(h.deck.editor_text(), "git che");
    assert!(h.deck.is_menu_open());

    // Typing `c` ranks `checkout` first immediately; after debounce, contextual
    // prefix matching narrows to `checkout` so Tab accepts `git checkout `.
    h.stdin(b"c");
    assert_eq!(
        menu_values(&h).first().map(String::as_str),
        Some("checkout")
    );
    h.debounce();
    assert_eq!(menu_values(&h), ["checkout"]);
    h.stdin(b"\t"); // asks Zsh and selects `checkout`
    h.stdin(b"\t"); // single item -> accepts immediately
    assert_eq!(h.deck.editor_text(), "git checkout ");
    assert!(!h.deck.is_menu_open());

    // Typing `-b` then Tab accepts `-b ` with matching info panel example.
    h.stdin(b"-b");
    h.debounce();
    assert_eq!(menu_values(&h), ["-b"]);
    h.stdin(b"\x1b[B");
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), EMPTY);
    assert_eq!(h.deck.editor_text(), "git checkout -b ");

    // Tar short-flag bundle acceptance (`tar -xz` -> highlight `-xzf` -> Enter -> `tar -xzf `).
    let mut h = H::default_prompt();
    h.stdin(b"tar -xz");
    h.debounce();
    let idx = h
        .deck
        .menu()
        .items()
        .iter()
        .position(|r| r.candidate.value == "-xzf")
        .expect("tar -xz should offer -xzf");
    for _ in 0..=idx {
        h.stdin(b"\x1b[B");
    }
    let DrawerView::Completion {
        info: Some(info), ..
    } = &h.deck.view().drawer
    else {
        panic!("expected info panel for tar -xzf");
    };
    assert_eq!(
        info.active_flag.as_deref(),
        Some("-f, --file <archive> — Archive file to use")
    );
    assert_eq!(
        info.examples.first().map(String::as_str),
        Some("tar -xzf release.tar.gz -C /opt")
    );
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), EMPTY);
    assert_eq!(h.deck.editor_text(), "tar -xzf ");
}

#[test]
fn brew_completes_subcommands_flags_and_contextual_examples() {
    assert_eq!(values_for("brew inst"), ["install"]);
    assert_eq!(values_for("brew bun"), ["bundle"]);

    let flags = values_for("brew install --");
    for flag in ["--cask", "--formula", "--dry-run", "--quiet", "--verbose"] {
        assert!(flags.contains(&flag.to_owned()), "missing {flag}");
    }
    assert!(!flags.contains(&"--greedy".to_owned()));
    // Package names are never guessed.
    assert_eq!(values_for("brew install "), EMPTY);
    // The Brewfile path belongs to `--file`.
    assert_eq!(values_for("brew bundle --file "), EMPTY);

    let mut h = H::default_prompt();
    h.stdin(b"brew inst");
    h.debounce();
    assert_eq!(menu_values(&h), ["install"]);
    h.stdin(b"\x1b[B");
    assert_eq!(submits(&h.stdin(b"\r")), EMPTY);
    assert_eq!(h.deck.editor_text(), "brew install ");

    h.stdin(b"--ca");
    h.debounce();
    assert_eq!(menu_values(&h), ["--cask"]);
    h.stdin(b"\x1b[B");
    let DrawerView::Completion {
        info: Some(info), ..
    } = &h.deck.view().drawer
    else {
        panic!("expected completion info panel for brew install");
    };
    assert_eq!(info.title, "brew install");
    assert_eq!(
        info.examples.first().map(String::as_str),
        Some("brew install --cask firefox")
    );
}

#[test]
fn every_builtin_example_and_cursor_position_produces_well_formed_unique_candidates() {
    use zdeck_core::info::builtin::BUILTIN_SPECS;

    let names = ShellNames {
        aliases: vec!["g".into(), "ll".into()],
        alias_values: BTreeMap::from([("g".into(), "git".into()), ("ll".into(), "ls -la".into())]),
        ..ShellNames::default()
    };

    let mut lines: Vec<String> = vec![
        "tar -xzf release.tar.gz -C /opt".into(),
        "git -C ../repo checkout -b feat/x -- Cargo.toml".into(),
        "sudo systemctl --user restart pipewire".into(),
        "g ch".into(),
        "ll -".into(),
        "docker compose -f dev.yml up -d --build".into(),
        "find . -type f -name '*.rs' | xargs -0 rg -n TODO".into(),
        "echo $(tar -xz) && 'unclosed".into(),
        "   ".into(),
        "-".into(),
        "--".into(),
    ];
    lines.extend(
        BUILTIN_SPECS
            .iter()
            .flat_map(|spec| spec.examples.iter().map(|e| (*e).to_owned())),
    );

    for line in &lines {
        for cursor in (0..=line.len()).filter(|i| line.is_char_boundary(*i)) {
            let ctx = cursor_context(line, cursor);
            let first = builtin_candidates_with_names(&ctx, &names);
            let second = builtin_candidates_with_names(&ctx, &names);
            assert_eq!(first, second, "non-deterministic for {line:?}@{cursor}");
            let mut keys: Vec<(String, CandidateKind)> = Vec::with_capacity(first.len());
            for cand in &first {
                assert!(!cand.value.is_empty(), "empty value for {line:?}@{cursor}");
                assert_eq!(cand.display, cand.value);
                assert_eq!(cand.source, SourceId::Builtin);
                assert!(
                    matches!(cand.kind, CandidateKind::Flag | CandidateKind::Subcommand),
                    "unexpected kind {:?} for {line:?}@{cursor}",
                    cand.kind
                );
                assert!(
                    cand.description
                        .as_deref()
                        .is_some_and(|d| !d.trim().is_empty()),
                    "missing description for {:?} in {line:?}@{cursor}",
                    cand.value
                );
                keys.push((cand.value.clone(), cand.kind));
            }
            let total = keys.len();
            keys.sort();
            keys.dedup();
            assert_eq!(
                keys.len(),
                total,
                "duplicate built-in candidates for {line:?}@{cursor}"
            );
        }
    }
}

#[test]
fn offline_subcommands_are_visible_even_in_a_directory_full_of_files() {
    let mut h = H::default_prompt();
    h.stdin(b"git ");
    h.debounce();
    h.reply(
        SourceId::Filesystem,
        (0..40)
            .map(|n| Candidate {
                value: format!("a{n}"),
                display: format!("a{n}"),
                kind: CandidateKind::File,
                source: SourceId::Filesystem,
                description: None,
                tag: None,
                weight: None,
                suffix: Suffix::Space,
            })
            .collect(),
    );
    let menu = h.deck.menu().items();
    assert_eq!(menu[0].candidate.kind, CandidateKind::Subcommand);
    assert!(menu.iter().any(|row| row.candidate.value == "a39"));
}
