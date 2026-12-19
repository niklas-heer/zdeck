//! Release hot-path benchmark runner for `zdeck`.
//!
//! Measures end-to-end keystroke latency, completion ranking, syntax
//! highlighting and command validity, input decoding, PTY scanning, the v0.2
//! `Ctrl-T` file filter and Up-key recall ranking, package name search, and
//! simulation throughput using the real production crates with no extra benchmark dependencies.

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::fs;
use std::hint::black_box;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use serde::Serialize;
use zdeck_core::complete::merge_and_rank;
use zdeck_core::input::InputDecoder;
use zdeck_core::overlay::OverlayState;
use zdeck_core::recall::RecallState;
use zdeck_core::syntax;
use zdeck_core::term::PtyScanner;
use zdeck_core::{
    Candidate, CandidateKind, CursorPositionKind, Deck, DeckConfig, Effect, Event, FileEntry,
    Generation, HistoryEntry, Mode, PackageManager, PackageQuery, PackageScope, PresentOp,
    QueryData, QueryReply, ShellFrame, ShellMeta, ShellNames, Size, SourceId, Suffix, TimerId,
};
use zdeck_providers::CancelToken;
use zdeck_providers::packages::{MAX_PACKAGE_RESULTS, PackageCatalog, PackageKind, PackageRecord};
use zdeck_sim::scenarios::run_seed;
use zdeck_tui::Presenter;
use zdeck_tui::Theme;

/// Number of warmup iterations executed before collecting timings.
const WARMUP_ITERS: usize = 5;

// v0.2 budgets sit at about 3-4x the p95 measured on a release build
// (2026-12-06), so they catch real regressions without flaking.

/// p95 budget for one multi-token refilter of 20,000 `Ctrl-T` paths plus
/// `to_view(8)` (measured p95 about 2.0 ms).
const BUDGET_FILES_REFILTER_NS: u64 = 8_000_000;
/// p95 budget for live command-validity highlighting against 5,000 known
/// commands (measured p95 about 15 µs).
const BUDGET_SYNTAX_VALIDITY_NS: u64 = 50_000;
/// p95 budget for finding a "did you mean" fix for a mistyped command among
/// 5,000 known commands (measured p95 about 220 µs). The deck caches the
/// answer per word, so only the first frame after a new typo pays this.
const BUDGET_COMMAND_FIX_NS: u64 = 2_000_000;
/// p95 budget for building and ranking recall over 500 history entries plus
/// `to_view(8)` (measured p95 about 90 µs).
const BUDGET_RECALL_RANK_NS: u64 = 350_000;
/// p95 budget for one keystroke through `Deck::handle` and the presenter
/// (measured p95 about 70 µs; was 5 ms).
const BUDGET_DECK_KEYSTROKE_NS: u64 = 300_000;
/// p95 budget for one search of 150,000 package names, the size of the Arch
/// repositories plus the AUR.
const BUDGET_PACKAGE_SEARCH_150K_NS: u64 = 5_000_000;
/// p95 budget for listing one whole repository of the 150,000 names, such as
/// `aur/` with no name yet: about 133,000 packages to rank (measured p95 about
/// 15 ms on a busy machine).
const BUDGET_PACKAGE_REPO_LISTING_150K_NS: u64 = 30_000_000;

#[derive(Debug, Default)]
struct Args {
    json_path: Option<PathBuf>,
    markdown_path: Option<PathBuf>,
    check_budgets: bool,
    scale: usize,
}

#[derive(Debug, Serialize)]
struct BenchRecord {
    name: &'static str,
    iters: usize,
    min_ns: u64,
    p50_ns: u64,
    p95_ns: u64,
    p99_ns: u64,
    budget_ns: u64,
    passed: bool,
}

#[derive(Debug, Serialize)]
struct BenchReport {
    benchmarks: Vec<BenchRecord>,
    all_passed: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        scale: 1,
        ..Args::default()
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => {
                let path = it
                    .next()
                    .ok_or_else(|| String::from("--json requires a file path"))?;
                args.json_path = Some(PathBuf::from(path));
            }
            "--markdown" => {
                let path = it
                    .next()
                    .ok_or_else(|| String::from("--markdown requires a file path"))?;
                args.markdown_path = Some(PathBuf::from(path));
            }
            "--check-budgets" => args.check_budgets = true,
            "--scale" => {
                let raw = it
                    .next()
                    .ok_or_else(|| String::from("--scale requires a positive integer"))?;
                let parsed: usize = raw
                    .parse()
                    .map_err(|_| format!("invalid --scale value: {raw}"))?;
                if parsed == 0 {
                    return Err(String::from("--scale must be at least 1"));
                }
                args.scale = parsed;
            }
            "-h" | "--help" => {
                println!(
                    "Usage: zdeck-bench [--json <path>] [--markdown <path>] [--check-budgets] [--scale <n>]"
                );
                return Err(String::new());
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(args)
}

fn measure<F>(name: &'static str, iters: usize, budget_ns: u64, mut f: F) -> BenchRecord
where
    F: FnMut(),
{
    for _ in 0..WARMUP_ITERS {
        f();
    }
    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let start = Instant::now();
        f();
        let elapsed = Instant::now()
            .checked_duration_since(start)
            .unwrap_or(Duration::ZERO);
        let ns = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        samples.push(ns);
    }
    samples.sort_unstable();
    let min_ns = samples.first().copied().unwrap_or(0);
    let p50_ns = percentile(&samples, 50);
    let p95_ns = percentile(&samples, 95);
    let p99_ns = percentile(&samples, 99);
    BenchRecord {
        name,
        iters,
        min_ns,
        p50_ns,
        p95_ns,
        p99_ns,
        budget_ns,
        passed: p95_ns <= budget_ns,
    }
}

fn percentile(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let last = sorted.len().saturating_sub(1);
    let idx = last.saturating_mul(pct) / 100;
    sorted.get(idx).copied().unwrap_or(0)
}

fn format_duration(ns: u64) -> String {
    if ns < 1_000 {
        format!("{ns} ns")
    } else if ns < 1_000_000 {
        let whole = ns / 1_000;
        let frac = (ns % 1_000) / 100;
        format!("{whole}.{frac} µs")
    } else {
        let whole = ns / 1_000_000;
        let frac = (ns % 1_000_000) / 10_000;
        format!("{whole}.{frac:02} ms")
    }
}

fn bench_input_decode(scale: usize) -> BenchRecord {
    let mut stream = Vec::with_capacity(10_240);
    let pattern: &[u8] = b"git checkout -b feat/telemetry\x1b[A\x1b[B\x1b[1;5C\x1b[200~hello world\x1b[201~\x1b[<0;10;5M\x7f";
    while stream.len() < 10_000 {
        stream.extend_from_slice(pattern);
    }
    measure(
        "input_decode_10k_bytes",
        60usize.saturating_mul(scale),
        2_000_000,
        || {
            let mut decoder = InputDecoder::new();
            let events = decoder.feed(&stream);
            black_box(events.events.len());
        },
    )
}

fn bench_pty_scan(scale: usize) -> BenchRecord {
    let mut stream = Vec::with_capacity(262_144);
    let chunk =
        b"\x1b[32mPASS\x1b[0m src/module/worker.rs:142 elapsed=1.2ms\r\n\x1b]0;zdeck-bench\x07";
    while stream.len() < 262_144 {
        stream.extend_from_slice(chunk);
    }
    stream.extend_from_slice(b"\x1b]7734;deadbeefdeadbeefdeadbeefdeadbeef;ready;42\x07");
    measure(
        "pty_scan_256k_bytes",
        40usize.saturating_mul(scale),
        10_000_000,
        || {
            let mut scanner = PtyScanner::new("deadbeefdeadbeefdeadbeefdeadbeef");
            let items = scanner.feed(&stream);
            black_box(items.len());
        },
    )
}

/// Measure the hot output ring separately from terminal mode parsing.
/// Stream enough build log data to force eviction and a split PEM header.
fn bench_output_capture(scale: usize) -> BenchRecord {
    const BYTES: usize = 256 * 1024;
    let line = b"Compiling zdeck-core v1.1.0 (src/lib.rs)\r\n";
    let mut log = line.repeat(BYTES.div_ceil(line.len()));
    log.truncate(BYTES - 5); // Split the marker after its five dashes.
    log.extend_from_slice(b"-----BEGIN PRIVATE KEY-----\r\n");
    measure(
        "output_capture_256k_bytes",
        80usize.saturating_mul(scale),
        500_000,
        || {
            let mut capture = zdeck_core::output::OutputCapture::default();
            capture.begin_command();
            for chunk in log.chunks(4096) {
                capture.push_bytes(black_box(chunk));
            }
            capture.finish_command();
            black_box(capture);
        },
    )
}

fn bench_syntax_highlight(scale: usize) -> BenchRecord {
    let line = "git log --pretty=format:\"%h %an %s\" --since='2 weeks ago' src/main.rs | rg --line-number $PATTERN # filter";
    measure(
        "syntax_highlight_pipeline",
        400usize.saturating_mul(scale),
        500_000,
        || {
            let spans = syntax::highlight(black_box(line));
            black_box(spans.len());
        },
    )
}

fn make_candidates(count: usize) -> Vec<Candidate> {
    let mut out = Vec::with_capacity(count);
    let kinds = [
        (CandidateKind::Alias, SourceId::Builtin, "aliases"),
        (
            CandidateKind::UserCommand,
            SourceId::PathCommands,
            "user commands",
        ),
        (CandidateKind::Command, SourceId::PathCommands, "system"),
        (
            CandidateKind::Subcommand,
            SourceId::Carapace,
            "main commands",
        ),
        (CandidateKind::Flag, SourceId::Carapace, "flags"),
    ];
    for idx in 0..count {
        let slot = idx.checked_rem(kinds.len()).unwrap_or(0);
        let (kind, source, tag) = kinds.get(slot).copied().unwrap_or((
            CandidateKind::Command,
            SourceId::PathCommands,
            "system",
        ));
        let prefix = match idx % 4 {
            0 => "git-check",
            1 => "cargo-clippy",
            2 => "checkout",
            _ => "deploy-tool",
        };
        let value = format!("{prefix}-{idx}");
        out.push(Candidate {
            display: value.clone(),
            value,
            description: Some(format!("Candidate description number {idx}")),
            tag: Some(tag.to_owned()),
            kind,
            source,
            weight: (kind == CandidateKind::UserCommand).then_some(1),
            suffix: Suffix::Space,
        });
    }
    out
}

fn bench_complete_rank(scale: usize) -> BenchRecord {
    let candidates = make_candidates(1_000);
    measure(
        "complete_rank_1000",
        60usize.saturating_mul(scale),
        15_000_000,
        || {
            let ranked = merge_and_rank(
                black_box(&candidates),
                black_box("chec"),
                &CursorPositionKind::SubcommandOrArg,
            );
            black_box(ranked.len());
        },
    )
}

fn boot_bench_deck() -> Result<Deck, String> {
    let nonce = "0123456789abcdef0123456789abcdef";
    let config = DeckConfig {
        session_nonce: nonce.to_owned(),
        ..DeckConfig::default()
    };
    let mut deck = Deck::new(
        config,
        Size {
            cols: 100,
            rows: 30,
        },
    );
    let mut effects = Vec::new();
    deck.handle(
        Event::Shell(ShellFrame::State(ShellMeta {
            cwd: "/home/user/projects/zdeck".to_owned(),
            ..ShellMeta::default()
        })),
        &mut effects,
    );
    deck.handle(
        Event::Shell(ShellFrame::Names(ShellNames {
            aliases: vec!["gs".to_owned(), "gco".to_owned()],
            functions: vec!["gclean".to_owned()],
            builtins: vec!["cd".to_owned(), "export".to_owned()],
            named_dirs: Vec::new(),
            alias_values: std::collections::BTreeMap::from([
                ("gs".to_owned(), "git status -s".to_owned()),
                ("gco".to_owned(), "git checkout".to_owned()),
            ]),
            commands: Vec::new(),
            path: None,
            visual: None,
            editor: None,
            manpath: None,
        })),
        &mut effects,
    );
    let boot =
        format!("\x1b]7734;{nonce};end;1;0;1700000000.000000\x07\x1b]7734;{nonce};ready;1\x07");
    deck.handle(Event::Pty(boot.into_bytes()), &mut effects);
    deck.handle(
        Event::Shell(ShellFrame::Sync {
            typeahead: Vec::new(),
        }),
        &mut effects,
    );
    deck.handle(Event::Stdin(b"\x1b[1;1R".to_vec()), &mut effects);
    if deck.mode() != Mode::Prompt {
        return Err(format!(
            "bench_deck_keystroke_frame failed to reach Mode::Prompt (got {:?})",
            deck.mode()
        ));
    }
    deck.handle(Event::Stdin(b"git chec".to_vec()), &mut effects);
    deck.handle(Event::Timer(TimerId::COMPLETION_DEBOUNCE), &mut effects);
    deck.handle(
        Event::Query(QueryReply {
            generation: Generation(deck.generation().0),
            source: SourceId::Carapace,
            outcome: Ok(QueryData::Candidates(make_candidates(60))),
        }),
        &mut effects,
    );
    if !deck.is_menu_open() {
        return Err(String::from(
            "bench_deck_keystroke_frame failed to open completion menu",
        ));
    }
    Ok(deck)
}

/// Keep 500 matching rows on screen while the user types and erases the
/// final 'k' of "git check", before a debounced provider refresh can arrive.
fn bench_completion_edit(scale: usize) -> Result<BenchRecord, String> {
    let mut deck = boot_bench_deck()?;
    let mut effects = Vec::new();
    deck.handle(
        Event::Query(QueryReply {
            generation: deck.generation(),
            source: SourceId::Carapace,
            outcome: Ok(QueryData::Candidates(make_candidates(1_000))),
        }),
        &mut effects,
    );
    let mut add = true;
    let record = measure(
        "completion_edit_500",
        60usize.saturating_mul(scale),
        2_000_000,
        || {
            effects.clear();
            deck.handle(
                Event::Stdin(vec![if add { b'k' } else { 0x7f }]),
                &mut effects,
            );
            add = !add;
            black_box(deck.view());
        },
    );
    if !deck.is_menu_open() || deck.menu().items().len() < 500 {
        return Err(String::from("completion_edit_500 lost matching rows"));
    }
    Ok(record)
}

fn bench_deck_keystroke_frame(scale: usize) -> Result<BenchRecord, String> {
    let mut deck = boot_bench_deck()?;
    let mut effects = Vec::new();

    let theme = Theme::preset("tokyo-night").unwrap_or_else(Theme::default_ansi);
    let mut presenter = Presenter::new(
        theme,
        Size {
            cols: 100,
            rows: 30,
        },
    );
    let mut sink = Vec::with_capacity(16_384);
    let open = PresentOp::Open {
        height: deck.view().desired_height,
        anchor: None,
    };
    let _ = presenter.apply(&open, deck.view(), &mut sink);
    let _ = presenter.apply(&PresentOp::Draw, deck.view(), &mut sink);

    let mut toggle = false;
    let mut rendered_bytes = 0_usize;
    let record = measure(
        "deck_keystroke_frame",
        100usize.saturating_mul(scale),
        BUDGET_DECK_KEYSTROKE_NS,
        || {
            let key: &[u8] = if toggle { b"\x1b[A" } else { b"\x1b[B" };
            toggle = !toggle;
            effects.clear();
            deck.handle(Event::Stdin(key.to_vec()), &mut effects);
            sink.clear();
            for effect in &effects {
                if let Effect::Present(op) = effect {
                    let _ = presenter.apply(op, deck.view(), &mut sink);
                }
            }
            rendered_bytes = rendered_bytes.saturating_add(sink.len());
            black_box(sink.len());
        },
    );
    if rendered_bytes == 0 {
        return Err(String::from(
            "bench_deck_keystroke_frame rendered zero bytes",
        ));
    }
    Ok(record)
}

/// Picks `items[index % len]`, or `fallback` for an empty list.
fn cycle<'a>(items: &[&'a str], index: usize, fallback: &'a str) -> &'a str {
    index
        .checked_rem(items.len())
        .and_then(|slot| items.get(slot))
        .copied()
        .unwrap_or(fallback)
}

/// Builds `count` realistic, unique repository paths (Rust workspace, web
/// front end, docs, vendored dependencies), directories included.
fn make_repo_paths(count: usize) -> Vec<FileEntry> {
    const ROOTS: &[&str] = &[
        "crates/zdeck-core/src",
        "crates/zdeck-cli/src",
        "crates/zdeck-tui/src/widgets",
        "web/src/components",
        "node_modules/@scope/pkg/dist",
        "docs/guide",
        "target/debug/deps",
        "vendor/github.com/acme/lib",
    ];
    const MODULES: &[&str] = &[
        "deck", "overlay", "recall", "syntax", "session", "render", "input", "theme",
    ];
    const FILES: &[&str] = &[
        "mod.rs",
        "lib.rs",
        "view.rs",
        "matcher.rs",
        "index.tsx",
        "README.md",
        "config.toml",
        "helpers.test.ts",
    ];
    (0..count)
        .map(|idx| {
            let root = cycle(ROOTS, idx, "src");
            let module = cycle(MODULES, idx / 3, "mod");
            let file = cycle(FILES, idx / 7, "file.rs");
            let is_dir = idx.is_multiple_of(29);
            let path = if is_dir {
                format!("{root}/{module}_{idx}/")
            } else {
                format!("{root}/{module}_{}/{idx}_{file}", idx / 64)
            };
            FileEntry { path, is_dir }
        })
        .collect()
}

/// Include the cost of building the file index and scoring a fresh query.
/// A new picker per iteration prevents any query cache from carrying over.
fn bench_files_search(scale: usize) -> Result<BenchRecord, String> {
    let files = make_repo_paths(20_000);
    let mut matched = 0;
    let record = measure(
        "files_first_search_20k",
        12usize.saturating_mul(scale),
        80_000_000,
        || {
            let mut overlay = OverlayState::files(Generation(1), None);
            overlay.append_files(files.clone(), true, false);
            for ch in black_box("src mod rs").chars() {
                overlay.insert_char(ch);
                black_box(overlay.to_view(8));
            }
            matched = overlay.visible_count();
        },
    );
    if matched == 0 {
        return Err(String::from("files_first_search_20k matched zero rows"));
    }
    Ok(record)
}

/// Alternate between typing and erasing the last character of a broad
/// multi-token query. The upper percentiles include the slower direction.
fn bench_files_refilter(scale: usize) -> Result<BenchRecord, String> {
    let mut overlay = OverlayState::files(Generation(1), None);
    overlay.append_files(make_repo_paths(20_000), true, false);
    overlay.insert_str("src mod r");
    let mut typed = false;
    let mut rows = 0_usize;
    let record = measure(
        "files_refilter_20k",
        100usize.saturating_mul(scale),
        BUDGET_FILES_REFILTER_NS,
        || {
            if typed {
                overlay.backspace();
            } else {
                overlay.insert_char(black_box('s'));
            }
            typed = !typed;
            let view = overlay.to_view(8);
            rows = rows.saturating_add(view.rows.len());
            black_box(view);
        },
    );
    if rows == 0 {
        return Err(String::from("files_refilter_20k matched zero rows"));
    }
    Ok(record)
}

/// Known names shared by the command validity and typo fix benchmarks.
fn bench_shell_names() -> ShellNames {
    const STEMS: &[&str] = &[
        "git", "cargo", "kubectl", "docker", "python", "node", "rg", "fd", "jq", "zstd",
    ];
    let commands: Vec<String> = (0..5_000)
        .map(|idx| format!("{}-{idx}", cycle(STEMS, idx, "cmd")))
        .chain(STEMS.iter().map(|stem| (*stem).to_owned()))
        .collect();
    ShellNames {
        aliases: vec!["gs".to_owned(), "ll".to_owned()],
        functions: vec!["gclean".to_owned()],
        builtins: vec!["cd".to_owned(), "echo".to_owned(), "export".to_owned()],
        commands,
        ..ShellNames::default()
    }
}

fn bench_command_fix(scale: usize) -> BenchRecord {
    let names = bench_shell_names();
    let line = "kubetcl get pods -n web";
    measure(
        "command_fix_5000",
        200usize.saturating_mul(scale),
        BUDGET_COMMAND_FIX_NS,
        || {
            let fix = syntax::command_fix(black_box(line), None, &names, |_| 0);
            black_box(fix);
        },
    )
}

fn bench_syntax_validity(scale: usize) -> BenchRecord {
    let names = bench_shell_names();
    let line = "git log --oneline | rg fix && kubectl-4321 get pods; docker-99 ps -a || nosuchcmd";
    let cursor = line.len();
    measure(
        "syntax_validity_5000",
        400usize.saturating_mul(scale),
        BUDGET_SYNTAX_VALIDITY_NS,
        || {
            let spans = syntax::highlight_with_names_at(black_box(line), cursor, &names);
            black_box(spans.len());
        },
    )
}

fn bench_recall_rank(scale: usize) -> Result<BenchRecord, String> {
    const COMMANDS: &[&str] = &[
        "git checkout",
        "git commit -m",
        "cargo test -p",
        "kubectl get pods -n",
        "docker compose up",
        "ssh deploy@host",
    ];
    let records: Vec<HistoryEntry> = (0..500)
        .map(|idx| HistoryEntry {
            command: format!("{} item-{idx}", cycle(COMMANDS, idx, "echo")),
            cwd: Some(String::from("/home/user/projects/zdeck")),
            exit_code: Some(0),
            duration_ms: Some(12),
            age_secs: None,
        })
        .collect();
    let mut rows = 0_usize;
    let record = measure(
        "recall_rank_500",
        200usize.saturating_mul(scale),
        BUDGET_RECALL_RANK_NS,
        || {
            let mut state = RecallState::new(black_box("git co it"), 9, Generation(1), &records);
            black_box(state.select_older());
            let view = state.to_view(8);
            rows = rows.saturating_add(view.rows.len());
            black_box(view);
        },
    );
    if rows == 0 {
        return Err(String::from("recall_rank_500 matched zero rows"));
    }
    Ok(record)
}

/// Number of packages in [`make_package_catalog`].
const CATALOG_PACKAGES: usize = 150_000;

/// Builds a catalog shaped like the Arch repositories plus the AUR: about
/// 16,600 repository packages and 133,400 AUR packages, many of them with a
/// common prefix or suffix.
fn make_package_catalog() -> PackageCatalog {
    const REPO_NAMES: &[&str] = &[
        "ripgrep",
        "ripgrep-all",
        "firefox",
        "neovim",
        "rsync",
        "eog",
    ];
    const AUR_NAMES: &[&str] = &["visual-studio-code-bin", "ripgrep-git", "google-chrome"];
    const PREFIXES: &[&str] = &[
        "", "python-", "", "lib32-", "", "haskell-", "", "ttf-", "perl-", "", "r-", "", "ruby-",
        "nodejs-", "",
    ];
    const WORDS: &[&str] = &[
        "audio", "video", "editor", "theme", "server", "client", "crypto", "image", "player",
        "kernel", "driver", "plugin", "parser", "geometry", "desktop", "remote", "stream",
        "widget", "network", "monitor", "archive", "browser", "compiler", "database", "terminal",
        "font", "icon", "game", "backup", "cluster", "proxy", "shell", "session", "vector",
        "matrix",
    ];
    const SUFFIXES: &[&str] = &["-git", "", "-bin", "", "-git", "", "", "-data", ""];
    let word = |index: usize| cycle(WORDS, index, "word");
    let generated = (0..).map(|index: usize| {
        let prefix = cycle(PREFIXES, index, "");
        let suffix = cycle(SUFFIXES, index / 5, "");
        let (first, second) = (word(index), word(index / 35));
        format!("{prefix}{first}-{second}{}{suffix}", index / 1_225)
    });
    let known = |names: &'static [&'static str]| names.iter().map(|name| (*name).to_owned());
    let names: Vec<String> = known(REPO_NAMES)
        .chain(known(AUR_NAMES))
        .chain(generated)
        .take(CATALOG_PACKAGES)
        .collect();
    let first_aur = REPO_NAMES.len();
    let first_generated = first_aur.saturating_add(AUR_NAMES.len());
    let records = names.iter().enumerate().map(|(index, name)| {
        // Every ninth generated name belongs to a repository, so both kinds
        // cover the same vocabulary.
        let in_repo = index < first_aur || (index >= first_generated && index.is_multiple_of(9));
        if in_repo {
            PackageRecord {
                name,
                repo: "extra",
                version: "1.2.3-1",
                ..PackageRecord::default()
            }
        } else {
            PackageRecord {
                name,
                repo: "aur",
                kind: PackageKind::Aur,
                ..PackageRecord::default()
            }
        }
    });
    records.collect()
}

/// Searches the catalog for `texts` in turn, one search per iteration.
fn bench_package_search(
    name: &'static str,
    catalog: &PackageCatalog,
    texts: &[&str],
    budget_ns: u64,
    scale: usize,
) -> Result<BenchRecord, String> {
    let queries: Vec<PackageQuery> = texts
        .iter()
        .map(|text| PackageQuery {
            manager: PackageManager::Yay,
            scope: PackageScope::RepoAndAur,
            query: (*text).to_owned(),
            already_selected: Vec::new(),
        })
        .collect();
    let cancel = CancelToken::new();
    let mut remaining = queries.iter().cycle();
    let mut empty = 0_usize;
    let record = measure(name, 100usize.saturating_mul(scale), budget_ns, || {
        let found = remaining.next().and_then(|query| {
            catalog
                .search(black_box(query), MAX_PACKAGE_RESULTS, &cancel)
                .ok()
        });
        if found.as_ref().is_none_or(|(items, _)| items.is_empty()) {
            empty = empty.saturating_add(1);
        }
        black_box(found);
    });
    if empty > 0 {
        return Err(format!("{name} had {empty} searches without a match"));
    }
    Ok(record)
}

fn bench_sim_world(scale: usize) -> BenchRecord {
    let mut seed = 10_000_u64;
    measure(
        "sim_world_scenario",
        20usize.saturating_mul(scale),
        80_000_000,
        || {
            let out = run_seed(seed);
            seed = seed.saturating_add(1);
            black_box(out.checker.checks());
        },
    )
}

fn render_markdown(report: &BenchReport) -> String {
    let mut md = String::from("## zdeck Performance Benchmarks\n\n");
    md.push_str("| Benchmark | Iters | p50 | p95 | p99 | Budget (p95) | Status |\n");
    md.push_str("| --- | ---: | ---: | ---: | ---: | ---: | --- |\n");
    for rec in &report.benchmarks {
        let status = if rec.passed { "pass" } else { "FAIL" };
        let _ = writeln!(
            md,
            "| `{}` | {} | {} | {} | {} | {} | {} |",
            rec.name,
            rec.iters,
            format_duration(rec.p50_ns),
            format_duration(rec.p95_ns),
            format_duration(rec.p99_ns),
            format_duration(rec.budget_ns),
            status,
        );
    }
    md
}

fn write_file(path: &PathBuf, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    }
    fs::write(path, content).map_err(|err| format!("failed to write {}: {err}", path.display()))
}

fn run() -> Result<bool, String> {
    let args = parse_args()?;
    let packages = make_package_catalog();
    if packages.len() != CATALOG_PACKAGES {
        return Err(format!("package catalog has {} entries", packages.len()));
    }
    let benchmarks = vec![
        bench_input_decode(args.scale),
        bench_pty_scan(args.scale),
        bench_output_capture(args.scale),
        bench_syntax_highlight(args.scale),
        bench_complete_rank(args.scale),
        bench_completion_edit(args.scale)?,
        bench_deck_keystroke_frame(args.scale)?,
        bench_files_refilter(args.scale)?,
        bench_files_search(args.scale)?,
        bench_syntax_validity(args.scale),
        bench_command_fix(args.scale),
        bench_recall_rank(args.scale)?,
        bench_package_search(
            "package_search_150k_narrow",
            &packages,
            &["ripgr", "ripgrep"],
            BUDGET_PACKAGE_SEARCH_150K_NS,
            args.scale,
        )?,
        bench_package_search(
            "package_search_150k_broad",
            &packages,
            &["eo", "rs"],
            BUDGET_PACKAGE_SEARCH_150K_NS,
            args.scale,
        )?,
        bench_package_search(
            "package_search_150k_qualified",
            &packages,
            &["extra/rip"],
            BUDGET_PACKAGE_SEARCH_150K_NS,
            args.scale,
        )?,
        // A repository with no name yet lists every package in it: the
        // slowest search a user can type.
        bench_package_search(
            "package_repo_listing_150k",
            &packages,
            &["aur/"],
            BUDGET_PACKAGE_REPO_LISTING_150K_NS,
            args.scale,
        )?,
        bench_sim_world(args.scale),
    ];
    let all_passed = benchmarks.iter().all(|rec| rec.passed);
    let report = BenchReport {
        benchmarks,
        all_passed,
    };

    let markdown = render_markdown(&report);
    print!("{markdown}");

    if let Some(path) = &args.markdown_path {
        write_file(path, &markdown)?;
    }
    if let Some(path) = &args.json_path {
        let json = serde_json::to_string_pretty(&report)
            .map_err(|err| format!("failed to serialize report: {err}"))?;
        write_file(path, &json)?;
    }

    Ok(!args.check_budgets || all_passed)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            eprintln!("error: one or more benchmarks exceeded their p95 budget");
            ExitCode::FAILURE
        }
        Err(msg) if msg.is_empty() => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}
