//! Tests covering the expanded built-in offline completion catalog (0.8+).
//!
//! Verifies catalog integrity, nested subcommands, inherited vs. scoped flags,
//! single-dash long flags, aliases, info-panel example ranking, and full
//! determinism across every spec and nested subcommand example.

use std::collections::BTreeSet;

use zdeck_core::info::builtin::{BUILTIN_SPECS, lookup};
use zdeck_core::info::{
    CommandSpec, MAX_EXAMPLES, build_info_view, builtin_candidates, builtin_candidates_with_names,
};
use zdeck_core::syntax::cursor_context;
use zdeck_core::{
    CandidateKind, Deck, DeckConfig, DrawerView, Effect, Event, Mode, Seq, ShellFrame, ShellMeta,
    ShellNames, ShellRequest, Size, SourceId, TimerId,
};

const NONCE: &str = "9f1e2d3c4b5a69788796a5b4c3d2e1f0";

fn values_for(line: &str) -> Vec<String> {
    let ctx = cursor_context(line, line.len());
    builtin_candidates(&ctx)
        .into_iter()
        .map(|cand| cand.value)
        .collect()
}

#[test]
fn top_level_builtin_names_and_aliases_are_globally_unique() {
    let mut seen = BTreeSet::new();
    for spec in BUILTIN_SPECS {
        assert!(
            seen.insert(spec.name),
            "duplicate top-level builtin command name: {}",
            spec.name
        );
        for &alias in spec.aliases {
            assert!(
                seen.insert(alias),
                "duplicate top-level builtin alias {alias:?} on {}",
                spec.name
            );
        }
    }
}

#[test]
fn expanded_catalog_covers_all_added_high_value_tools_and_aliases() {
    let expected = [
        ("uv", "uv"),
        ("npm", "npm"),
        ("pnpm", "pnpm"),
        ("bun", "bun"),
        ("go", "go"),
        ("rustup", "rustup"),
        ("pip", "pip"),
        ("pip3", "pip"),
        ("pytest", "pytest"),
        ("ruff", "ruff"),
        ("cmake", "cmake"),
        ("ninja", "ninja"),
        ("bat", "bat"),
        ("batcat", "bat"),
        ("fzf", "fzf"),
        ("eza", "eza"),
        ("exa", "eza"),
        ("zoxide", "zoxide"),
        ("helm", "helm"),
        ("podman", "podman"),
        ("terraform", "terraform"),
        ("tofu", "terraform"),
        ("psql", "psql"),
        ("sqlite3", "sqlite3"),
        ("openssl", "openssl"),
        ("gpg", "gpg"),
        ("fd", "fd"),
        ("jq", "jq"),
        ("tmux", "tmux"),
        ("brew", "brew"),
        ("/opt/homebrew/bin/brew", "brew"),
        ("/home/linuxbrew/.linuxbrew/bin/brew", "brew"),
    ];

    for (query, canonical) in expected {
        let spec = lookup(query).unwrap_or_else(|| panic!("missing spec for {query}"));
        assert_eq!(
            spec.name, canonical,
            "unexpected canonical name for {query}"
        );
        assert!(
            !spec.examples.is_empty(),
            "missing top-level examples for {canonical}"
        );
        assert!(
            !spec.flags.is_empty() || !spec.subcommands.is_empty(),
            "{canonical} has neither flags nor subcommands"
        );
    }
}

#[test]
fn language_and_package_manager_completions_work_offline() {
    // uv: subcommands, nested subcommands, inherited global flags
    assert!(values_for("uv ").contains(&"sync".to_owned()));
    assert!(values_for("uv pip ").contains(&"compile".to_owned()));
    assert!(values_for("uv tool ").contains(&"install".to_owned()));
    assert!(values_for("uv python ").contains(&"pin".to_owned()));
    let uv_run_flags = values_for("uv run -");
    assert!(uv_run_flags.contains(&"--with".to_owned()));
    assert!(uv_run_flags.contains(&"--locked".to_owned()));
    assert!(uv_run_flags.contains(&"--offline".to_owned()));

    // npm: aliases, subcommand flags, non-inherited top flags
    assert!(values_for("npm ").contains(&"ci".to_owned()));
    let npm_i_flags = values_for("npm i -");
    assert!(npm_i_flags.contains(&"-D".to_owned()));
    assert!(npm_i_flags.contains(&"--save-dev".to_owned()));
    assert!(!npm_i_flags.contains(&"-l".to_owned()));
    assert!(values_for("npm cache ").contains(&"verify".to_owned()));

    // pnpm: aliases, workspace flags inherited across subcommands
    assert!(values_for("pnpm ").contains(&"dlx".to_owned()));
    let pnpm_add_flags = values_for("pnpm add -");
    assert!(pnpm_add_flags.contains(&"--save-dev".to_owned()));
    assert!(pnpm_add_flags.contains(&"--filter".to_owned()));
    assert!(values_for("pnpm store ").contains(&"prune".to_owned()));

    // bun: aliases and subcommand flags
    assert!(values_for("bun ").contains(&"build".to_owned()));
    assert!(values_for("bun a -").contains(&"--dev".to_owned()));
    assert!(values_for("bun test -").contains(&"--coverage".to_owned()));
    assert!(values_for("bun pm ").contains(&"untrusted".to_owned()));

    // go: single-dash long flags and nested `go mod` / `go work`
    assert_eq!(values_for("go test -ra"), vec!["-race"]);
    assert!(values_for("go test -r").contains(&"-run".to_owned()));
    assert!(values_for("go build -").contains(&"-trimpath".to_owned()));
    assert!(values_for("go mod ").contains(&"tidy".to_owned()));
    assert!(values_for("go work ").contains(&"sync".to_owned()));

    // rustup: nested toolchains/targets/components and inherited `-v`
    assert!(values_for("rustup target ").contains(&"add".to_owned()));
    assert!(values_for("rustup component add -").contains(&"--verbose".to_owned()));
    assert!(values_for("rustup doc -").contains(&"--std".to_owned()));

    // pip / pip3: alias lookup and inherited flags
    let pip3_flags = values_for("pip3 install -");
    assert!(pip3_flags.contains(&"--requirement".to_owned()));
    assert!(pip3_flags.contains(&"--no-cache-dir".to_owned()));
    assert!(values_for("pip cache ").contains(&"purge".to_owned()));

    // pytest and ruff
    assert!(values_for("pytest -").contains(&"--last-failed".to_owned()));
    assert!(values_for("pytest --tb").contains(&"--tb".to_owned()));
    let ruff_check = values_for("ruff check -");
    assert!(ruff_check.contains(&"--fix".to_owned()));
    assert!(ruff_check.contains(&"--config".to_owned()));
    assert!(values_for("ruff format -").contains(&"--check".to_owned()));
}

#[test]
fn build_modern_cli_and_infra_completions_work_offline() {
    // cmake and ninja
    assert!(values_for("cmake -").contains(&"--build".to_owned()));
    assert!(values_for("cmake -S . -B build -G Ninja -").contains(&"-D".to_owned()));
    // Attached `-D...` value is consumed cleanly and does not block subsequent flags.
    assert!(values_for("cmake -DCMAKE_BUILD_TYPE=Release --").contains(&"--fresh".to_owned()));
    assert!(values_for("ninja -").contains(&"-C".to_owned()));
    assert!(values_for("ninja -C build -").contains(&"--verbose".to_owned()));

    // bat / batcat, fzf, eza / exa, zoxide
    assert!(values_for("bat -").contains(&"--line-range".to_owned()));
    assert!(values_for("batcat -").contains(&"--diff".to_owned()));
    assert!(values_for("fzf --pre").contains(&"--preview".to_owned()));
    assert!(values_for("eza -").contains(&"--git".to_owned()));
    assert!(values_for("exa -la").contains(&"-lah".to_owned()));
    assert!(values_for("zoxide ").contains(&"query".to_owned()));
    assert!(values_for("zoxide query -").contains(&"--score".to_owned()));

    // helm and podman
    let helm_up = values_for("helm upgrade -");
    assert!(helm_up.contains(&"--atomic".to_owned()));
    assert!(helm_up.contains(&"--namespace".to_owned()));
    assert!(values_for("helm repo ").contains(&"update".to_owned()));
    assert!(values_for("helm ls -").contains(&"--all-namespaces".to_owned()));

    let podman_run = values_for("podman run -");
    assert!(podman_run.contains(&"--userns".to_owned()));
    assert!(!podman_run.contains(&"--connection".to_owned()));
    assert!(values_for("podman pod ").contains(&"create".to_owned()));
    assert!(values_for("podman system ").contains(&"prune".to_owned()));

    // terraform / tofu, psql, sqlite3, openssl, gpg
    assert!(values_for("terraform ").contains(&"plan".to_owned()));
    assert!(values_for("tofu plan -").contains(&"-var-file".to_owned()));
    assert!(values_for("terraform state ").contains(&"list".to_owned()));
    assert!(values_for("terraform workspace ").contains(&"select".to_owned()));
    assert!(values_for("psql -").contains(&"--single-transaction".to_owned()));
    assert!(values_for("sqlite3 -j").contains(&"-json".to_owned()));
    assert!(values_for("sqlite3 -re").contains(&"-readonly".to_owned()));
    assert!(values_for("openssl ").contains(&"s_client".to_owned()));
    assert!(values_for("openssl x509 -no").contains(&"-noout".to_owned()));
    assert!(values_for("openssl s_client -sh").contains(&"-showcerts".to_owned()));
    assert!(values_for("gpg -").contains(&"--detach-sign".to_owned()));
    assert!(values_for("gpg --li").contains(&"--list-secret-keys".to_owned()));

    // Enriched fd, jq, tmux
    assert!(values_for("fd --ch").contains(&"--changed-within".to_owned()));
    assert!(values_for("fd -").contains(&"--print0".to_owned()));
    assert!(values_for("jq -").contains(&"--from-file".to_owned()));
    assert!(values_for("jq --raw").contains(&"--rawfile".to_owned()));
    assert!(values_for("tmux ").contains(&"capture-pane".to_owned()));
    assert!(values_for("tmux lsw -").contains(&"-F".to_owned()));
    assert!(values_for("tmux send -").contains(&"-t".to_owned()));
    assert!(!values_for("tmux send -").contains(&"-L".to_owned()));
}

#[test]
fn brew_covers_major_subcommands_aliases_and_flags() {
    let brew = lookup("brew").expect("brew spec");
    for name in [
        "install",
        "uninstall",
        "upgrade",
        "update",
        "search",
        "info",
        "list",
        "outdated",
        "cleanup",
        "doctor",
        "tap",
        "untap",
        "bundle",
        "services",
        "reinstall",
        "pin",
        "unpin",
        "link",
        "deps",
        "autoremove",
        "leaves",
    ] {
        let sub = brew
            .subcommand(name)
            .unwrap_or_else(|| panic!("missing brew {name}"));
        assert_eq!(sub.name, name);
        assert!(!sub.examples.is_empty(), "no examples for brew {name}");
        // Global flags work after every subcommand.
        let flags = values_for(&format!("brew {name} -"));
        for flag in ["-q", "--quiet", "-v", "--verbose"] {
            assert!(flags.contains(&flag.to_owned()), "brew {name} {flag}");
        }
    }
    for (alias, name) in [("rm", "uninstall"), ("remove", "uninstall"), ("ls", "list")] {
        assert_eq!(brew.subcommand(alias).map(|sub| sub.name), Some(name));
    }
    assert!(values_for("brew rm --").contains(&"--zap".to_owned()));
    assert!(values_for("brew ls --").contains(&"--versions".to_owned()));
    assert!(values_for("brew upgrade --g").contains(&"--greedy".to_owned()));
    assert!(values_for("brew bundle dump --").contains(&"--global".to_owned()));
    assert!(values_for("brew services ").contains(&"restart".to_owned()));
    // `--json` never swallows the package name that follows it.
    assert!(values_for("brew info --json ripgrep --").contains(&"--cask".to_owned()));
}

#[test]
fn info_panel_resolves_flags_and_ranks_matching_examples_for_new_tools() {
    let cases = [
        ("uv run --with", "uv run", "--with <pkg>"),
        ("cmake --build", "cmake", "--build <dir>"),
        ("go test -race", "go test", "-race"),
        ("bat -d", "bat", "-d, --diff"),
        ("terraform plan -out", "terraform plan", "-out <file>"),
        ("gpg --detach-sign", "gpg", "-b, --detach-sign"),
        ("openssl x509 -dates", "openssl x509", "-dates"),
        ("tmux capture-pane -p", "tmux capture-pane", "-p"),
        ("brew install --cask", "brew install", "--cask"),
        ("brew bundle --file", "brew bundle", "--file <path>"),
    ];

    for (line, expected_title, expected_flag_prefix) in cases {
        let ctx = cursor_context(line, line.len());
        let view = build_info_view(&ctx, None, None)
            .unwrap_or_else(|| panic!("expected info view for {line:?}"));
        assert_eq!(view.title, expected_title, "wrong title for {line:?}");
        assert!(
            view.active_flag
                .as_deref()
                .is_some_and(|flag| flag.starts_with(expected_flag_prefix)),
            "expected flag starting with {expected_flag_prefix:?} for {line:?}, got {:?}",
            view.active_flag
        );
        assert!(
            !view.examples.is_empty() && view.examples.len() <= MAX_EXAMPLES,
            "unexpected examples for {line:?}: {:?}",
            view.examples
        );
    }
}

#[test]
fn deck_offline_menu_completes_uv_and_cmake_end_to_end() {
    let mut deck = Deck::new(
        DeckConfig {
            session_nonce: NONCE.into(),
            show_info_panel: true,
            ..DeckConfig::default()
        },
        Size::new(100, 24),
    );
    let mut fx = Vec::new();
    deck.handle(
        Event::Shell(ShellFrame::State(ShellMeta {
            seq: Seq(1),
            cwd: "/home/me/app".into(),
            ..ShellMeta::default()
        })),
        &mut fx,
    );
    let boot_osc =
        format!("\x1b]7734;{NONCE};end;1;0;1000.000000\x07\x1b]7734;{NONCE};ready;1\x07");
    deck.handle(Event::Pty(boot_osc.into_bytes()), &mut fx);
    deck.handle(
        Event::Shell(ShellFrame::Sync {
            typeahead: Vec::new(),
        }),
        &mut fx,
    );
    deck.handle(Event::Stdin(b"\x1b[5;1R".to_vec()), &mut fx);
    assert_eq!(deck.mode(), Mode::Prompt);

    // Type `uv sy` -> debounce -> select `sync` -> Enter accepts without submitting.
    deck.handle(Event::Stdin(b"uv sy".to_vec()), &mut fx);
    deck.handle(Event::Timer(TimerId::COMPLETION_DEBOUNCE), &mut fx);
    assert!(deck.is_menu_open());
    assert_eq!(deck.menu().items()[0].candidate.value, "sync");
    assert_eq!(deck.menu().items()[0].candidate.source, SourceId::Builtin);

    deck.handle(Event::Stdin(b"\x1b[B".to_vec()), &mut fx);
    let DrawerView::Completion {
        info: Some(info), ..
    } = &deck.view().drawer
    else {
        panic!("expected completion info panel for uv sync");
    };
    assert_eq!(info.title, "uv sync");

    fx.clear();
    deck.handle(Event::Stdin(b"\r".to_vec()), &mut fx);
    assert!(
        !fx.iter()
            .any(|e| matches!(e, Effect::SendShell(ShellRequest::Submit { .. }))),
        "Enter on highlighted completion must accept, not submit"
    );
    assert_eq!(deck.editor_text(), "uv sync ");

    // Continue with `--lo` -> accept `--locked`.
    deck.handle(Event::Stdin(b"--lo".to_vec()), &mut fx);
    deck.handle(Event::Timer(TimerId::COMPLETION_DEBOUNCE), &mut fx);
    assert_eq!(deck.menu().items()[0].candidate.value, "--locked");
    deck.handle(Event::Stdin(b"\x1b[B".to_vec()), &mut fx);
    deck.handle(Event::Stdin(b"\r".to_vec()), &mut fx);
    assert_eq!(deck.editor_text(), "uv sync --locked ");
}

#[test]
fn every_nested_subcommand_example_is_deterministic_and_well_formed() {
    fn collect_examples<'a>(spec: &'a CommandSpec, out: &mut Vec<&'a str>) {
        out.extend(spec.examples.iter().copied());
        for sub in spec.subcommands {
            collect_examples(sub, out);
        }
    }

    let mut all_examples = Vec::new();
    for spec in BUILTIN_SPECS {
        collect_examples(spec, &mut all_examples);
    }
    assert!(
        all_examples.len() >= 150,
        "expected rich example coverage across built-in catalog, got {}",
        all_examples.len()
    );

    let names = ShellNames::default();
    for example in all_examples {
        for cursor in (0..=example.len()).filter(|i| example.is_char_boundary(*i)) {
            let ctx = cursor_context(example, cursor);
            let first = builtin_candidates_with_names(&ctx, &names);
            let second = builtin_candidates_with_names(&ctx, &names);
            assert_eq!(first, second, "non-deterministic for {example:?}@{cursor}");
            for cand in &first {
                assert_ne!(cand.value, "");
                assert_eq!(cand.source, SourceId::Builtin);
                assert!(matches!(
                    cand.kind,
                    CandidateKind::Flag | CandidateKind::Subcommand
                ));
                assert!(
                    cand.description
                        .as_deref()
                        .is_some_and(|d| !d.trim().is_empty()),
                    "missing description for {:?} in {example:?}@{cursor}",
                    cand.value
                );
            }
            let view_a = build_info_view(&ctx, None, None);
            let view_b = build_info_view(&ctx, None, None);
            assert_eq!(
                view_a, view_b,
                "non-deterministic info for {example:?}@{cursor}"
            );
            if let Some(view) = view_a {
                assert_ne!(view.title.trim(), "");
                assert!(view.examples.len() <= MAX_EXAMPLES);
            }
        }
    }
}
