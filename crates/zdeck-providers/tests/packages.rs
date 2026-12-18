//! Package catalogs: backends read from fixtures, search, caching, and limits.
//!
//! Every test runs on a machine invented below a temporary directory. Package
//! managers are shell scripts that log how they were called, so the tests also
//! show that no command may use the network or sees what the user typed.

// `clippy.toml` relaxes these lints inside `#[test]` functions only; the
// helpers below are test code too.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::panic_in_result_fn,
    clippy::unwrap_used,
    reason = "integration-test helpers may fail loudly"
)]
#![allow(
    clippy::significant_drop_tightening,
    reason = "a machine must outlive the provider that reads it"
)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zdeck_core::{
    Candidate, CandidateKind, Generation, PackageManager as M, PackageQuery, PackageScope as S,
    QueryData, QueryError, QueryKind, QueryRequest, SourceId, Suffix,
};
use zdeck_providers::knowledge::CommandKnowledgeIndex;
use zdeck_providers::knowledge::shared_path::SharedPath;
use zdeck_providers::packages::{
    CatalogBuilder, MAX_PACKAGE_RESULTS, PackageCatalog, PackageKind, PackageRecord, PackagesEnv,
    PackagesProvider,
};
use zdeck_providers::{CancelToken, Provider};

/// Long enough that no test ever reaches the next periodic check.
const NEVER: Duration = Duration::from_secs(3_600);

/// Serializes fixtures. A fork in one thread can inherit another's open
/// script, whose `exec` then fails with `ETXTBSY`.
static GATE: Mutex<()> = Mutex::new(());

/// An invented machine: files below a root and package managers in `bin`.
struct Machine {
    _gate: MutexGuard<'static, ()>,
    _tmp: TempDir,
    root: PathBuf,
    env: PackagesEnv,
}

impl Machine {
    fn new() -> Self {
        let gate = GATE.lock().unwrap_or_else(PoisonError::into_inner);
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        for dir in ["bin", "home"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        let mut env = PackagesEnv::isolated(&root);
        env.recheck_interval = Duration::ZERO;
        Self {
            _gate: gate,
            _tmp: tmp,
            root,
            env,
        }
    }

    fn file(&self, path: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    fn dirs(&self, paths: &[&str]) {
        for path in paths {
            fs::create_dir_all(self.root.join(path)).unwrap();
        }
    }

    /// Installs a package manager that logs its arguments, then runs `body`.
    fn tool(&self, name: &str, body: &str) {
        self.tool_in("bin", name, body);
    }

    fn tool_in(&self, dir: &str, name: &str, body: &str) {
        let log = self.root.join("log");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"{name} $(printf '%s' \"$*\" | tr '\\t\\n' '  ')\" >> '{}'\n{body}\n",
            log.display()
        );
        let path = self.file(&format!("{dir}/{name}"), script);
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Installs a package manager that prints `output`.
    fn prints(&self, name: &str, output: &str) {
        let file = self.file(&format!("out/{name}"), output);
        self.tool(name, &format!("/bin/cat '{}'", file.display()));
    }

    /// Commands run so far, in order.
    fn log(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("log"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.trim_end().to_owned())
            .collect()
    }

    fn provider(&self) -> PackagesProvider {
        // Scripts need `sleep` and `tr` from the system directories.
        let path = SharedPath::with_dirs(vec![
            self.root.join("bin"),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
        ]);
        self.provider_on(path)
    }

    /// A provider that finds only the package managers of this machine.
    fn provider_on(&self, path: SharedPath) -> PackagesProvider {
        PackagesProvider::with_env(self.env.clone()).with_shared_path(path)
    }

    fn rows(&self, manager: M, scope: S, text: &str) -> Vec<(String, String)> {
        rows(&self.provider(), &query(manager, scope, text))
    }
}

fn query(manager: M, scope: S, text: &str) -> PackageQuery {
    PackageQuery {
        manager,
        scope,
        query: text.to_owned(),
        already_selected: Vec::new(),
    }
}

fn ask(
    provider: &PackagesProvider,
    query: &PackageQuery,
    cancel: &CancelToken,
) -> Result<(Vec<Candidate>, bool), QueryError> {
    let request = QueryRequest {
        generation: Generation::default(),
        source: SourceId::Packages,
        kind: QueryKind::Packages(query.clone()),
    };
    let reply = provider.run(&request, cancel);
    assert_eq!(reply.source, SourceId::Packages);
    match reply.outcome? {
        QueryData::PackageCandidates { items, truncated } => Ok((items, truncated)),
        other => panic!("unexpected data {other:?}"),
    }
}

/// Values and descriptions of a complete, successful answer.
fn rows(provider: &PackagesProvider, query: &PackageQuery) -> Vec<(String, String)> {
    let (items, truncated) = ask(provider, query, &CancelToken::new()).unwrap();
    assert!(!truncated);
    described(items)
}

fn described(items: Vec<Candidate>) -> Vec<(String, String)> {
    items
        .into_iter()
        .map(|item| (item.value, item.description.unwrap_or_default()))
        .collect()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(value, description)| ((*value).to_owned(), (*description).to_owned()))
        .collect()
}

fn names(items: &[Candidate]) -> Vec<&str> {
    items.iter().map(|item| item.value.as_str()).collect()
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(5), "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

// --- Homebrew ---

/// A Homebrew prefix with name lists in the Linux cache directory.
fn homebrew() -> Machine {
    let machine = Machine::new();
    machine.file(
        "home/.cache/Homebrew/api/formula_names.txt",
        "docker\nfd\nripgrep\nripgrep-all\n",
    );
    machine.file(
        "home/.cache/Homebrew/api/cask_names.txt",
        "docker\nfirefox\nfont-ripe\n",
    );
    machine.dirs(&[
        "opt/homebrew/Cellar/ripgrep/14.1.1",
        "opt/homebrew/Caskroom/firefox/130.0",
        "opt/homebrew/Library/Taps/homebrew/homebrew-services",
        "opt/homebrew/Library/Taps/niklas-heer/homebrew-tap",
        "opt/homebrew/Library/Taps/niklas-heer/not-a-tap",
    ]);
    machine.tool("brew", "exit 1");
    machine
}

#[test]
fn homebrew_reads_name_lists_and_prefix_without_running_brew() {
    let machine = homebrew();
    assert_eq!(
        machine.rows(M::Brew, S::Available, ""),
        pairs(&[
            ("docker", "formula"),
            ("fd", "formula"),
            ("firefox", "cask · installed"),
            ("font-ripe", "cask"),
            ("ripgrep", "formula · installed"),
            ("ripgrep-all", "formula"),
        ])
    );
    assert_eq!(
        machine.rows(M::Brew, S::Formulae, "rip"),
        pairs(&[
            ("ripgrep", "formula · installed"),
            ("ripgrep-all", "formula")
        ])
    );
    // `docker` is both. Asking for casks must still find the cask.
    assert_eq!(
        machine.rows(M::Brew, S::Casks, ""),
        pairs(&[
            ("docker", "cask"),
            ("firefox", "cask · installed"),
            ("font-ripe", "cask"),
        ])
    );
    assert_eq!(
        machine.rows(M::Brew, S::Installed, ""),
        pairs(&[
            ("firefox", "cask · installed"),
            ("ripgrep", "formula · installed"),
        ])
    );
    assert_eq!(
        machine.rows(M::Brew, S::InstalledFormulae, ""),
        pairs(&[("ripgrep", "formula · installed")])
    );
    assert_eq!(
        machine.rows(M::Brew, S::InstalledCasks, ""),
        pairs(&[("firefox", "cask · installed")])
    );
    assert_eq!(
        machine.rows(M::Brew, S::Taps, ""),
        pairs(&[("homebrew/services", "tap"), ("niklas-heer/tap", "tap")])
    );
    // A slash belongs to the tap's name here, not to a repository prefix.
    assert_eq!(
        machine.rows(M::Brew, S::Taps, "niklas-heer/t"),
        pairs(&[("niklas-heer/tap", "tap")])
    );
    assert_eq!(machine.log(), Vec::<String>::new());
}

/// A Homebrew prefix with name lists and one third-party tap.
fn tapped_homebrew() -> Machine {
    let machine = homebrew();
    let tap = "opt/homebrew/Library/Taps/niklas-heer/homebrew-tap";
    for file in [
        "Formula/zdeck.rb",
        "Formula/v/vrdx.rb",
        // Neither an ignored file nor a script in the root is a formula.
        "Formula/.hidden.rb",
        "Formula/README.md",
        "Formula/v/deeper/nested.rb",
        "update-all.rb",
        "cmd/tool.rb",
        "Casks/demo-app.rb",
        "Casks/d/demo-font.rb",
    ] {
        machine.file(&format!("{tap}/{file}"), "");
    }
    machine.dirs(&["opt/homebrew/Cellar/zdeck/1.1.1"]);
    machine
}

#[test]
fn homebrew_taps_add_to_the_name_lists() {
    let machine = tapped_homebrew();
    // The name lists already cover the core tap.
    machine.file(
        "opt/homebrew/Library/Taps/homebrew/homebrew-core/Formula/r/ripgrep.rb",
        "",
    );
    assert_eq!(
        machine.rows(M::Brew, S::Available, ""),
        pairs(&[
            ("docker", "formula"),
            ("fd", "formula"),
            ("firefox", "cask · installed"),
            ("font-ripe", "cask"),
            ("niklas-heer/tap/demo-app", "cask"),
            ("niklas-heer/tap/demo-font", "cask"),
            ("niklas-heer/tap/vrdx", "formula"),
            ("niklas-heer/tap/zdeck", "formula · installed"),
            ("ripgrep", "formula · installed"),
            ("ripgrep-all", "formula"),
        ])
    );
    // The package's own name and the full name both find it.
    for text in ["zdec", "niklas-heer/tap/zdec"] {
        assert_eq!(
            machine.rows(M::Brew, S::Available, text),
            pairs(&[("niklas-heer/tap/zdeck", "formula · installed")])
        );
    }
    assert_eq!(
        machine.rows(M::Brew, S::Casks, "demo"),
        pairs(&[
            ("niklas-heer/tap/demo-app", "cask"),
            ("niklas-heer/tap/demo-font", "cask"),
        ])
    );
    assert_eq!(machine.rows(M::Brew, S::Formulae, "demo"), []);
    assert_eq!(machine.log(), Vec::<String>::new());
}

#[test]
fn homebrew_taps_keep_formulae_where_homebrew_looks() {
    let machine = homebrew();
    let taps = "usr/local/Homebrew/Library/Taps";
    machine.dirs(&["usr/local/Cellar"]);
    fs::remove_dir_all(machine.root.join("opt/homebrew")).unwrap();
    machine.file(&format!("{taps}/one/homebrew-a/HomebrewFormula/alt.rb"), "");
    machine.file(&format!("{taps}/one/homebrew-b/flat.rb"), "");
    machine.file(&format!("{taps}/one/homebrew-b/cmd/script.rb"), "");
    // A tap must not make zdeck read directories outside itself.
    machine.file("outside/secret.rb", "");
    machine.dirs(&[&format!("{taps}/one/homebrew-c")]);
    symlink(
        machine.root.join("outside"),
        machine.root.join(format!("{taps}/one/homebrew-c/Formula")),
    )
    .unwrap();
    symlink(
        machine.root.join("outside/secret.rb"),
        machine
            .root
            .join(format!("{taps}/one/homebrew-b/linked.rb")),
    )
    .unwrap();
    assert_eq!(
        machine.rows(M::Brew, S::Formulae, "one/"),
        pairs(&[("one/a/alt", "formula"), ("one/b/flat", "formula")])
    );
}

#[test]
fn homebrew_core_taps_replace_missing_name_lists() {
    let machine = Machine::new();
    let taps = "opt/homebrew/Library/Taps";
    machine.file(
        &format!("{taps}/homebrew/homebrew-core/Formula/r/ripgrep.rb"),
        "",
    );
    machine.file(
        &format!("{taps}/homebrew/homebrew-cask/Casks/f/firefox.rb"),
        "",
    );
    machine.tool("brew", "exit 1");
    assert_eq!(
        machine.rows(M::Brew, S::Available, ""),
        pairs(&[("firefox", "cask"), ("ripgrep", "formula")])
    );
}

#[test]
fn homebrew_tap_changes_are_noticed() {
    let machine = tapped_homebrew();
    let provider = machine.provider();
    let formulae = query(M::Brew, S::Formulae, "/");
    let found = |provider: &PackagesProvider| {
        let (items, _) = ask(provider, &formulae, &CancelToken::new()).unwrap();
        names(&items).join(" ")
    };
    let taps = machine.root.join("opt/homebrew/Library/Taps");
    assert_eq!(
        found(&provider),
        "niklas-heer/tap/vrdx niklas-heer/tap/zdeck"
    );

    // A pull adds a formula, `brew tap` adds a tap, and `brew untap` removes one.
    machine.file(
        "opt/homebrew/Library/Taps/niklas-heer/homebrew-tap/Formula/v/vrdx2.rb",
        "",
    );
    assert!(found(&provider).contains("niklas-heer/tap/vrdx2"));
    machine.file(
        "opt/homebrew/Library/Taps/other/homebrew-tools/Formula/new.rb",
        "",
    );
    assert!(found(&provider).contains("other/tools/new"));
    fs::remove_dir_all(taps.join("niklas-heer/homebrew-tap")).unwrap();
    assert_eq!(found(&provider), "other/tools/new");
}

#[test]
fn homebrew_tap_scans_are_bounded() {
    let machine = homebrew();
    let tap = machine
        .root
        .join("opt/homebrew/Library/Taps/big/homebrew-tap/Formula");
    fs::create_dir_all(&tap).unwrap();
    for index in 0..2_100 {
        fs::write(tap.join(format!("p{index:04}.rb")), "").unwrap();
    }
    let provider = machine.provider();
    let (items, truncated) = ask(
        &provider,
        &query(M::Brew, S::Formulae, "big/tap/p2047"),
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(described(items), pairs(&[("big/tap/p2047", "formula")]));
    assert!(truncated, "bounded tap scan must mark catalog truncated");
    let (missing, truncated) = ask(
        &provider,
        &query(M::Brew, S::Formulae, "big/tap/p2048"),
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(described(missing), pairs(&[]));
    assert!(!truncated);
}

#[test]
fn homebrew_cache_and_prefix_variables_come_first() {
    let mut machine = homebrew();
    machine.file("cache/api/formula_names.txt", "custom\n");
    machine.dirs(&["custom/Cellar/custom/1.0"]);
    machine.env.homebrew_cache = Some(machine.root.join("cache"));
    machine.env.homebrew_prefix = Some(machine.root.join("custom"));
    assert_eq!(
        machine.rows(M::Brew, S::Formulae, ""),
        pairs(&[("custom", "formula · installed")])
    );
}

#[test]
fn homebrew_never_spawns_brew_even_on_missing_or_symlinked_lists() {
    {
        let machine = Machine::new();
        machine.tool(
            "brew",
            "case \"$*\" in\n\
             formulae) echo leaked-formula;;\n\
             casks) echo leaked-cask;;\n\
             'list --formula -1') echo leaked-installed;;\n\
             'list --cask -1') echo leaked-cask-installed;;\n\
             *) exit 1;;\nesac",
        );
        // Nothing on disk yet: returns empty and never invokes `brew`.
        assert_eq!(machine.rows(M::Brew, S::Available, ""), pairs(&[]));
        assert_eq!(machine.rows(M::Brew, S::Installed, ""), pairs(&[]));
        assert_eq!(machine.log(), Vec::<String>::new());
    }

    // A symlinked name list or symlinked Cellar/Formula directory is rejected
    // without falling back to `brew` (which could reopen the symlink or run Ruby).
    let machine = homebrew();
    machine.tool("brew", "echo should-not-run");
    machine.file("outside/formula_names.txt", "escaped\n");
    machine.file("outside/Cellar/escaped-pkg/1.0/.keep", "");
    machine.file("outside/Formula/escaped-tap.rb", "");
    let cache_file = machine
        .root
        .join("home/.cache/Homebrew/api/formula_names.txt");
    fs::remove_file(&cache_file).unwrap();
    symlink(machine.root.join("outside/formula_names.txt"), &cache_file).unwrap();
    let cellar = machine.root.join("opt/homebrew/Cellar");
    fs::remove_dir_all(&cellar).unwrap();
    symlink(machine.root.join("outside/Cellar"), &cellar).unwrap();
    let tap_root = machine
        .root
        .join("opt/homebrew/Library/Taps/evil/homebrew-tap");
    fs::create_dir_all(&tap_root).unwrap();
    symlink(
        machine.root.join("outside/Formula"),
        tap_root.join("Formula"),
    )
    .unwrap();

    assert_eq!(machine.rows(M::Brew, S::Formulae, "escaped"), pairs(&[]));
    assert_eq!(machine.rows(M::Brew, S::Installed, "escaped"), pairs(&[]));
    assert_eq!(machine.log(), Vec::<String>::new());
}

#[test]
fn homebrew_tap_discovery_is_bounded_across_owners() {
    let machine = homebrew();
    let taps_root = machine.root.join("opt/homebrew/Library/Taps");
    for index in 0..70 {
        let dir = taps_root.join(format!("owner{index:02}/homebrew-tap/Formula"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("pkg{index:02}.rb")), "").unwrap();
    }
    let provider = machine.provider();
    let (taps, taps_truncated) =
        ask(&provider, &query(M::Brew, S::Taps, ""), &CancelToken::new()).unwrap();
    assert_eq!(taps.len(), 64);
    assert!(taps_truncated, "omitted taps must mark catalog truncated");
    // `homebrew()` already seeds 2 taps (`homebrew/services`, `niklas-heer/tap`)
    // alphabetically before `owner00`, so `owner61` is tap #64 and `owner62` is #65.
    let (present, truncated) = ask(
        &provider,
        &query(M::Brew, S::Formulae, "owner61/tap/pkg61"),
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(
        described(present),
        pairs(&[("owner61/tap/pkg61", "formula")])
    );
    assert!(
        truncated,
        "omitted taps must guard Tab auto-insertion on formulae too"
    );
    let (omitted, _) = ask(
        &provider,
        &query(M::Brew, S::Formulae, "owner62/tap/pkg62"),
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(described(omitted), pairs(&[]));
}

#[test]
fn homebrew_cached_core_tap_does_not_starve_third_party_shard_fingerprints() {
    let mut machine = homebrew();
    machine.env.recheck_interval = Duration::ZERO;
    // Populate a large local `homebrew/core` tap alongside the cached API
    // `formula_names.txt`. Because the API list covers `homebrew/core`,
    // fingerprinting must skip it so later third-party tap shards stay watched.
    let core_formula = machine
        .root
        .join("opt/homebrew/Library/Taps/homebrew/homebrew-core/Formula");
    fs::create_dir_all(&core_formula).unwrap();
    for index in 0..70_000 {
        // Empty files in `homebrew-core/Formula` would exhaust the 65,536
        // fingerprint budget if the cached core tap were scanned.
        fs::write(core_formula.join(format!("c{index:05}.rb")), "").unwrap();
    }
    let third_party_shard = machine
        .root
        .join("opt/homebrew/Library/Taps/zzz/homebrew-tap/Formula/z");
    fs::create_dir_all(&third_party_shard).unwrap();
    fs::write(third_party_shard.join("zalpha.rb"), "").unwrap();

    let provider = machine.provider();
    assert_eq!(
        rows(&provider, &query(M::Brew, S::Formulae, "zzz/tap/z")),
        pairs(&[("zzz/tap/zalpha", "formula")])
    );

    // Adding a formula inside the third-party shard must invalidate the cache.
    fs::write(third_party_shard.join("zbeta.rb"), "").unwrap();
    assert_eq!(
        rows(&provider, &query(M::Brew, S::Formulae, "zzz/tap/z")),
        pairs(&[("zzz/tap/zbeta", "formula"), ("zzz/tap/zalpha", "formula")])
    );
}

#[test]
fn another_path_switches_the_homebrew_prefix_at_once() {
    let mut machine = Machine::new();
    machine.env.recheck_interval = NEVER;
    for (prefix, formula) in [("one", "first"), ("two", "second")] {
        machine.dirs(&[&format!("{prefix}/Cellar/{formula}/1.0")]);
        machine.tool_in(&format!("{prefix}/bin"), "brew", "exit 1");
    }
    let path = SharedPath::with_dirs(vec![machine.root.join("one/bin")]);
    let provider = machine.provider_on(path.clone());
    let installed = query(M::Brew, S::Installed, "");
    assert_eq!(
        rows(&provider, &installed),
        pairs(&[("first", "formula · installed")])
    );
    path.update_from_env(machine.root.join("two/bin").to_str().unwrap());
    assert_eq!(
        rows(&provider, &installed),
        pairs(&[("second", "formula · installed")])
    );
}

// --- Arch ---

fn arch() -> Machine {
    let machine = Machine::new();
    machine.prints(
        "pacman",
        "core linux 6.10-1 [installed: 6.9-1]\n\
         extra ripgrep 14.1.1-1 [installed]\n\
         extra ripgrep-all 1.0-2\n\
         extra shared 2.0-1\n\
         multilib ripgrep 0.1-1\n",
    );
    machine.dirs(&[
        "var/lib/pacman/local/ripgrep-14.1.1-1",
        "var/lib/pacman/local/linux-6.9-1",
        "var/lib/pacman/local/gcc-libs-1:14.2-1",
        "var/lib/pacman/local/ripgrep-bin-helper-3.0-1",
    ]);
    machine.file("var/lib/pacman/local/ALPM_DB_VERSION", "9\n");
    machine.file(
        "home/.cache/yay/completion.cache",
        "ripgrep-bin-helper\tAUR\nripgrep-git\tAUR\nshared\tAUR\nripgrep\textra\n",
    );
    machine.file(
        "home/.cache/paru/packages.aur",
        "ripgrep-git\nripdrag-git\n",
    );
    machine
}

#[test]
fn arch_repositories_and_installed_packages() {
    let machine = arch();
    assert_eq!(
        machine.rows(M::Pacman, S::Available, ""),
        pairs(&[
            ("linux", "core · 6.10-1 · installed"),
            ("ripgrep", "extra · 14.1.1-1 · installed"),
            ("ripgrep-all", "extra · 1.0-2"),
            ("shared", "extra · 2.0-1"),
        ])
    );
    assert_eq!(machine.log(), ["pacman -Sl"]);
    assert_eq!(
        machine.rows(M::Yay, S::Installed, ""),
        pairs(&[
            ("gcc-libs", "1:14.2-1 · installed"),
            ("linux", "6.9-1 · installed"),
            ("ripgrep", "14.1.1-1 · installed"),
            ("ripgrep-bin-helper", "3.0-1 · installed"),
        ])
    );
    assert_eq!(machine.log(), ["pacman -Sl"], "installed needs no process");
}

#[test]
fn aur_names_merge_with_repositories() {
    let machine = arch();
    let provider = machine.provider();
    let both = |text: &str| rows(&provider, &query(M::Yay, S::RepoAndAur, text));
    // Equal matches: repositories and installed packages, then the AUR.
    assert_eq!(
        both("rip"),
        pairs(&[
            ("ripgrep", "extra · 14.1.1-1 · installed"),
            ("ripgrep-all", "extra · 1.0-2"),
            ("ripgrep-bin-helper", "AUR · 3.0-1 · installed"),
            ("ripdrag-git", "AUR"),
            ("ripgrep-git", "AUR"),
        ])
    );
    let everything = both("");
    let order: Vec<&str> = everything.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        order,
        [
            "linux",
            "ripgrep",
            "ripgrep-all",
            "ripgrep-bin-helper",
            "shared",
            "ripdrag-git",
            "ripgrep-git",
        ]
    );
    assert_eq!(both("shared"), pairs(&[("shared", "extra · 2.0-1")]));

    // A repository prefix reaches the entry a plain search hides.
    assert_eq!(both("aur/shar"), pairs(&[("aur/shared", "AUR")]));
    assert_eq!(
        both("extra/shar"),
        pairs(&[("extra/shared", "extra · 2.0-1")])
    );
    assert_eq!(
        both("multilib/"),
        pairs(&[("multilib/ripgrep", "multilib · 0.1-1")])
    );

    assert_eq!(
        rows(&provider, &query(M::OmarchyPkg, S::AurOnly, "")),
        pairs(&[
            ("ripgrep-bin-helper", "AUR · 3.0-1 · installed"),
            ("ripdrag-git", "AUR"),
            ("ripgrep-git", "AUR"),
            ("shared", "AUR"),
        ])
    );
    // `pacman` itself never offers the AUR.
    assert_eq!(rows(&provider, &query(M::Pacman, S::Available, "git")), []);
    assert_eq!(rows(&provider, &query(M::Pacman, S::AurOnly, "")), []);
    // Every helper and scope above shared one listing.
    assert_eq!(machine.log(), ["pacman -Sl"]);
}

#[test]
fn repositories_appear_once_pacman_is_found() {
    let machine = arch();
    let path = SharedPath::with_dirs(Vec::new());
    let provider = machine.provider_on(path.clone());
    let both = query(M::Yay, S::RepoAndAur, "ripgrep-all");
    assert_eq!(rows(&provider, &both), []);
    // Before `pacman` is on PATH, only AUR names load, so the catalog is partial.
    let (items, truncated) = ask(
        &provider,
        &query(M::Yay, S::RepoAndAur, "ripgrep-g"),
        &CancelToken::new(),
    )
    .unwrap();
    assert!(truncated);
    assert_eq!(described(items), pairs(&[("ripgrep-git", "AUR")]));
    path.update_from_env(&format!("{}:/usr/bin", machine.root.join("bin").display()));
    assert_eq!(
        rows(&provider, &both),
        pairs(&[("ripgrep-all", "extra · 1.0-2")])
    );
}

#[test]
fn arch_without_a_local_database_asks_pacman() {
    let machine = Machine::new();
    machine.prints("pacman", "fd 10.2.0-1\nripgrep 14.1.1-1\n");
    assert_eq!(
        machine.rows(M::Pacman, S::Installed, "fd"),
        pairs(&[("fd", "10.2.0-1 · installed")])
    );
    assert_eq!(machine.log(), ["pacman -Q"]);
}

// --- APT ---

const DPKG_STATUS: &str = "\
Package: ripgrep
Status: install ok installed
Architecture: amd64
Version: 14.1.0-1
Description: Recursively searches directories
 Package: not-a-field
 .

Package: removed
Status: deinstall ok config-files
Version: 1.0
Description: Only configuration is left

Package: held
Status: hold ok installed
Version: 2.0
";

#[test]
fn apt_names_gain_details_from_the_dpkg_status() {
    let machine = Machine::new();
    machine.file("var/lib/dpkg/status", DPKG_STATUS);
    machine.prints("apt-cache", "ripgrep\nheld\nremoved\nfd-find\n");
    assert_eq!(
        machine.rows(M::Apt, S::Installed, ""),
        pairs(&[
            ("held", "apt · 2.0 · installed"),
            (
                "ripgrep",
                "apt · 14.1.0-1 · installed · Recursively searches directories"
            ),
        ])
    );
    assert_eq!(
        machine.rows(M::Apt, S::Available, ""),
        pairs(&[
            ("fd-find", "apt"),
            ("held", "apt · 2.0 · installed"),
            ("removed", "apt"),
            (
                "ripgrep",
                "apt · 14.1.0-1 · installed · Recursively searches directories"
            ),
        ])
    );
    assert_eq!(machine.log(), ["apt-cache pkgnames"]);
}

// --- RPM ---

fn rpm(machine: &Machine) {
    machine.prints("rpm", "bash\t5.2\tThe GNU shell\nzlib\t1.3\tCompression\n");
}

#[test]
fn dnf_uses_cached_metadata_and_shares_the_rpm_database() {
    let machine = Machine::new();
    rpm(&machine);
    // `dnf` 4 separates rows with an extra empty line.
    machine.prints(
        "dnf",
        "bash\tfedora\tThe GNU shell\n\nripgrep\tupdates\tFast search\n\n",
    );
    let provider = machine.provider();
    assert_eq!(
        rows(&provider, &query(M::Dnf, S::Available, "")),
        pairs(&[
            ("bash", "fedora · 5.2 · installed · The GNU shell"),
            ("ripgrep", "updates · Fast search"),
        ])
    );
    let installed = pairs(&[
        ("bash", "rpm · 5.2 · installed · The GNU shell"),
        ("zlib", "rpm · 1.3 · installed · Compression"),
    ]);
    assert_eq!(rows(&provider, &query(M::Dnf, S::Installed, "")), installed);
    assert_eq!(
        rows(&provider, &query(M::Zypper, S::Installed, "")),
        installed
    );
    assert_eq!(
        machine.log(),
        [
            "dnf repoquery --cacheonly --qf %{name} %{reponame} %{summary}",
            "rpm -qa --qf %{NAME} %{VERSION} %{SUMMARY}",
        ]
    );
}

#[test]
fn dnf5_replaces_a_missing_or_failing_dnf() {
    let machine = Machine::new();
    rpm(&machine);
    machine.prints("dnf5", "ripgrep\tupdates\tFast search\n");
    let expected = pairs(&[("ripgrep", "updates · Fast search")]);
    assert_eq!(machine.rows(M::Dnf, S::Available, "rip"), expected);
    machine.tool("dnf", "exit 1");
    assert_eq!(machine.rows(M::Dnf, S::Available, "rip"), expected);
    assert!(
        machine
            .log()
            .iter()
            .filter(|run| run.starts_with("dnf"))
            .all(|run| run.contains("--cacheonly"))
    );
}

#[test]
fn zypper_table_rows() {
    let machine = Machine::new();
    machine.prints(
        "zypper",
        "Loading repository data...\n\
         S  | Repository | Name    | Version  | Arch\n\
         ---+------------+---------+----------+-------\n\
         i+ | Main (OSS) | bash    | 5.2-1.1  | x86_64\n\
         v  | Main (OSS) | vim     | 9.1-2.1  | x86_64\n\
         \x20  | Main (OSS) | ripgrep | 14.1-1.1 | x86_64\n\
         broken row\n",
    );
    assert_eq!(
        machine.rows(M::Zypper, S::Available, ""),
        pairs(&[
            ("bash", "Main (OSS) · 5.2-1.1 · installed"),
            ("ripgrep", "Main (OSS) · 14.1-1.1"),
            ("vim", "Main (OSS) · 9.1-2.1 · installed"),
        ])
    );
    assert_eq!(
        machine.log(),
        ["zypper --no-refresh --non-interactive packages"]
    );
}

// --- APK ---

#[test]
fn apk_database_and_cached_index() {
    let machine = Machine::new();
    machine.file(
        "lib/apk/db/installed",
        "C:Q1abc=\nP:musl\nV:1.2.5-r0\nT:the musl c library\nF:lib\n\nP:py3-pip\nV:24.0-r2\n",
    );
    machine.prints(
        "apk",
        "WARNING: opening index: No such file\n\
         musl-1.2.5-r0 x86_64 {musl} (MIT) [installed]\n\
         py3-pip-24.1-r0 x86_64 {py3-pip} (MIT) [upgradable from: py3-pip-24.0-r2]\n\
         ripgrep-14.1.0-r0 x86_64 {ripgrep} (MIT)\n",
    );
    assert_eq!(
        machine.rows(M::Apk, S::Installed, ""),
        pairs(&[
            ("musl", "apk · 1.2.5-r0 · installed · the musl c library"),
            ("py3-pip", "apk · 24.0-r2 · installed"),
        ])
    );
    assert_eq!(
        machine.rows(M::Apk, S::Available, ""),
        pairs(&[
            ("musl", "apk · 1.2.5-r0 · installed"),
            ("py3-pip", "apk · 24.1-r0 · installed"),
            ("ripgrep", "apk · 14.1.0-r0"),
        ])
    );
    assert_eq!(machine.log(), ["apk list --available --no-network"]);
}

// --- Flatpak ---

#[test]
fn flatpak_applications() {
    let machine = Machine::new();
    machine.tool(
        "flatpak",
        "case \"$1\" in\n\
         list) printf 'org.gimp.GIMP\\tGNU Image Manipulation Program\\t2.10\\n';;\n\
         remote-ls) printf 'org.gimp.GIMP\\tGIMP\\norg.mozilla.firefox\\tFirefox\\n';;\nesac",
    );
    assert_eq!(
        machine.rows(M::Flatpak, S::Installed, "gimp"),
        pairs(&[(
            "org.gimp.GIMP",
            "flatpak · 2.10 · installed · GNU Image Manipulation Program"
        )])
    );
    assert_eq!(
        machine.rows(M::Flatpak, S::Available, ""),
        pairs(&[
            ("org.gimp.GIMP", "flatpak · 2.10 · installed · GIMP"),
            ("org.mozilla.firefox", "flatpak · Firefox"),
        ])
    );
    let log = machine.log();
    assert!(log.contains(&"flatpak list --columns=application,name,version".to_owned()));
    assert!(log.contains(&"flatpak remote-ls --cached --columns=application,name".to_owned()));
}

// --- Nix ---

const NIX_MANIFEST: &str = r#"{"version":3,"elements":{"ripgrep":{"active":true},"fd":{}}}"#;

/// Profile links as Nix creates them, ending in `target`.
fn nix_profile(machine: &Machine, target: &Path) {
    let profiles = machine.root.join("home/.local/state/nix/profiles");
    fs::create_dir_all(&profiles).unwrap();
    symlink(target, profiles.join("profile-1-link")).unwrap();
    symlink("profile-1-link", profiles.join("profile")).unwrap();
}

#[test]
fn nix_profile_links_into_the_store() {
    let machine = Machine::new();
    machine.file("nix/store/abc-profile/manifest.json", NIX_MANIFEST);
    nix_profile(&machine, &machine.root.join("nix/store/abc-profile"));
    assert_eq!(
        machine.rows(M::NixProfile, S::Installed, ""),
        pairs(&[("fd", "nix · installed"), ("ripgrep", "nix · installed")])
    );
}

#[test]
fn nix_profile_outside_the_store_is_ignored() {
    let machine = Machine::new();
    machine.file("elsewhere/manifest.json", NIX_MANIFEST);
    nix_profile(&machine, &machine.root.join("elsewhere"));
    assert_eq!(machine.rows(M::NixProfile, S::Installed, ""), []);
}

#[test]
fn nix_profile_directory_in_the_state_dir() {
    let mut machine = Machine::new();
    machine.file("state/nix/profiles/profile/manifest.json", NIX_MANIFEST);
    machine.env.xdg_state_home = Some(machine.root.join("state"));
    assert_eq!(
        machine.rows(M::NixProfile, S::Installed, "rip"),
        pairs(&[("ripgrep", "nix · installed")])
    );
}

// --- Safety ---

#[test]
fn symlinked_caches_are_not_read() {
    let machine = Machine::new();
    let names = machine.file("elsewhere/names", "leaked\n");
    let status = machine.file("elsewhere/status", DPKG_STATUS);
    machine.dirs(&["home/.cache/yay", "home/.cache/Homebrew", "var/lib/dpkg"]);
    machine.file("elsewhere/api/formula_names.txt", "leaked\n");
    symlink(
        &names,
        machine.root.join("home/.cache/yay/completion.cache"),
    )
    .unwrap();
    symlink(
        machine.root.join("elsewhere/api"),
        machine.root.join("home/.cache/Homebrew/api"),
    )
    .unwrap();
    symlink(&status, machine.root.join("var/lib/dpkg/status")).unwrap();
    for (manager, scope) in [
        (M::Yay, S::RepoAndAur),
        (M::Brew, S::Available),
        (M::Apt, S::Installed),
    ] {
        // Without system tools no fallback can hide a followed link.
        let provider = machine.provider_on(SharedPath::with_dirs(vec![machine.root.join("bin")]));
        assert_eq!(
            rows(&provider, &query(manager, scope, "")),
            [],
            "{manager:?}"
        );
    }
}

#[test]
fn oversized_caches_are_not_read() {
    let machine = Machine::new();
    // An empty repository list, so the host's own `pacman` never answers.
    machine.prints("pacman", "");
    let path = "home/.cache/paru/packages.aur";
    // Padding is not a package name, so only its size counts.
    let names = "name-a\n";
    let mut cache = names.to_owned();
    cache.push_str(&"#".repeat(16 * 1024 * 1024 - names.len()));
    machine.file(path, &cache);
    assert_eq!(
        machine.rows(M::Paru, S::AurOnly, ""),
        pairs(&[("name-a", "AUR")]),
        "exactly 16 MiB is fine"
    );
    cache.push('#');
    machine.file(path, &cache);
    assert_eq!(machine.rows(M::Paru, S::AurOnly, ""), []);
}

#[test]
fn unsafe_names_and_descriptions_are_neutralized() {
    let machine = Machine::new();
    machine.prints(
        "rpm",
        "good\t1.0\t\x1b[31mRed\x1b[0m \x07alert \u{202e}text\n\
         bad;reboot\t1.0\tx\n\
         --overwrite\t1.0\tx\n\
         $(id)\t1.0\tx\n\
         ../escape\t1.0\tx\n\
         two words\t1.0\tx\n",
    );
    assert_eq!(
        machine.rows(M::Dnf, S::Installed, ""),
        pairs(&[("good", "rpm · 1.0 · installed · Red alert text")])
    );
}

#[test]
fn typed_text_never_reaches_a_subprocess() {
    let machine = arch();
    let provider = machine.provider();
    let mut asked = query(M::Yay, S::RepoAndAur, "typed-secret");
    asked.already_selected = vec!["selected-secret".to_owned()];
    assert_eq!(rows(&provider, &asked), []);
    assert_eq!(machine.log(), ["pacman -Sl"]);
}

// --- Loading and caching ---

#[test]
fn missing_package_managers_offer_nothing() {
    let machine = Machine::new();
    let provider = machine.provider_on(SharedPath::with_dirs(vec![machine.root.join("bin")]));
    for manager in [
        M::Brew,
        M::Pacman,
        M::Yay,
        M::Paru,
        M::OmarchyPkg,
        M::Apt,
        M::Dnf,
        M::Apk,
        M::Zypper,
        M::Flatpak,
        M::NixProfile,
    ] {
        for scope in [
            S::Available,
            S::Installed,
            S::Formulae,
            S::Casks,
            S::InstalledFormulae,
            S::InstalledCasks,
            S::Taps,
            S::RepoAndAur,
            S::AurOnly,
        ] {
            for text in ["", "rip"] {
                let answer = ask(&provider, &query(manager, scope, text), &CancelToken::new());
                assert_eq!(answer, Ok((Vec::new(), false)), "{manager:?} {scope:?}");
            }
        }
    }
}

#[test]
fn empty_and_failing_package_managers_offer_nothing() {
    let machine = Machine::new();
    machine.prints("apt-cache", "");
    machine.tool("dnf", "echo 'Cache-only enabled but no cache' >&2; exit 1");
    machine.file("home/.cache/yay/completion.cache", "");
    for (manager, scope) in [
        (M::Apt, S::Available),
        (M::Dnf, S::Available),
        (M::Yay, S::AurOnly),
    ] {
        assert_eq!(machine.rows(manager, scope, ""), [], "{manager:?}");
    }
}

#[test]
fn other_queries_are_not_answered() {
    let provider = PackagesProvider::new();
    assert_eq!(provider.source_id(), SourceId::Packages);
    let request = QueryRequest {
        generation: Generation::default(),
        source: SourceId::Packages,
        kind: QueryKind::CommandInfo {
            command: "pacman".to_owned(),
            subcommands: Vec::new(),
            flag: None,
        },
    };
    assert_eq!(
        provider.run(&request, &CancelToken::new()).outcome,
        Err(QueryError::Unavailable)
    );
}

#[test]
fn a_hanging_package_manager_times_out() {
    let mut machine = Machine::new();
    // Long enough for the fake tool to log its start on a busy machine.
    machine.env.tool_timeout = Duration::from_secs(1);
    machine.tool("pacman", "sleep 30");
    let provider = machine.provider();
    let available = query(M::Pacman, S::Available, "rip");
    let started = Instant::now();
    for _ in 0..2 {
        assert_eq!(
            ask(&provider, &available, &CancelToken::new()),
            Err(QueryError::Timeout)
        );
    }
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(machine.log().len(), 1, "a failure is not retried at once");
}

#[test]
fn cancelled_queries_share_one_cold_load() {
    let machine = Machine::new();
    // The listing finishes once the test says so.
    let gate = machine.root.join("gate");
    machine.tool(
        "pacman",
        &format!(
            "while [ ! -e '{}' ]; do sleep 0.01; done\necho 'extra ripgrep 14.1.1-1'",
            gate.display()
        ),
    );
    let provider = Arc::new(machine.provider());
    let ask_in_background = |cancel: &CancelToken| {
        let (provider, cancel) = (Arc::clone(&provider), cancel.clone());
        // Different helpers read the same repositories.
        thread::spawn(move || ask(&provider, &query(M::Yay, S::Available, "rip"), &cancel))
    };

    let keystrokes: Vec<CancelToken> = (0..3).map(|_| CancelToken::new()).collect();
    let waiting: Vec<_> = keystrokes.iter().map(ask_in_background).collect();
    wait_for("the load starts", || machine.log().len() == 1);
    let cancelled_at = Instant::now();
    for cancel in &keystrokes {
        cancel.cancel();
    }
    for query in waiting {
        assert_eq!(query.join().unwrap(), Err(QueryError::Cancelled));
    }
    assert!(cancelled_at.elapsed() < Duration::from_millis(500));

    let patient = ask_in_background(&CancelToken::new());
    fs::write(&gate, "").unwrap();
    let (items, _) = patient.join().unwrap().unwrap();
    assert_eq!(names(&items), ["ripgrep"]);
    assert_eq!(machine.log(), ["pacman -Sl"], "one load served everyone");
}

#[test]
fn a_cancelled_query_fails_even_with_a_warm_catalog() {
    let machine = homebrew();
    let provider = machine.provider();
    let formulae = query(M::Brew, S::Formulae, "rip");
    assert_eq!(rows(&provider, &formulae).len(), 2);
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        ask(&provider, &formulae, &cancel),
        Err(QueryError::Cancelled)
    );
}

#[test]
fn changed_databases_are_noticed_at_the_next_check() {
    let mut machine = Machine::new();
    machine.dirs(&["var/lib/pacman/local/fd-10.2.0-1"]);
    let installed = query(M::Pacman, S::Installed, "");
    let checking = machine.provider();
    machine.env.recheck_interval = NEVER;
    let resting = machine.provider();
    for provider in [&checking, &resting] {
        assert_eq!(rows(provider, &installed).len(), 1);
    }

    machine.dirs(&["var/lib/pacman/local/ripgrep-14.1.1-1"]);
    assert_eq!(rows(&checking, &installed).len(), 2);
    assert_eq!(
        rows(&resting, &installed).len(),
        1,
        "nothing is checked between two intervals"
    );
}

#[test]
fn a_slow_refresh_serves_the_previous_catalog() {
    let machine = Machine::new();
    let gate = machine.file("gate", "");
    machine.file("etc/pacman.conf", "# one");
    machine.tool(
        "pacman",
        &format!(
            "while [ ! -e '{}' ]; do sleep 0.01; done\nprintf 'extra run%s 1-1\\n' $(wc -l < '{}')",
            gate.display(),
            machine.root.join("log").display()
        ),
    );
    let provider = machine.provider();
    let available = query(M::Pacman, S::Available, "");
    let first = rows(&provider, &available);
    assert_eq!(first.len(), 1);

    fs::remove_file(&gate).unwrap();
    machine.file("etc/pacman.conf", "# changed");
    // While the refresh is still running, the previous catalog is served marked
    // truncated so Tab does not auto-insert stale data.
    let (stale_items, stale_truncated) = ask(&provider, &available, &CancelToken::new()).unwrap();
    assert_eq!(described(stale_items), first);
    assert!(stale_truncated);
    fs::write(&gate, "").unwrap();
    wait_for("the refresh arrives", || {
        ask(&provider, &available, &CancelToken::new())
            .is_ok_and(|(items, truncated)| !truncated && described(items) != first)
    });
    assert_eq!(machine.log().len(), 2);
}

// --- Search ---

/// A catalog the size of the Arch repositories plus the AUR.
static LARGE_CATALOG: LazyLock<PackageCatalog> = LazyLock::new(|| {
    const WORDS: &[&str] = &[
        "lib", "python", "git", "bin", "rust", "font", "theme", "qt", "perl", "haskell", "ruby",
        "server", "client", "tools", "utils", "plugin", "desktop", "audio", "video", "kernel",
        "driver", "editor", "web", "data", "crypto", "image", "player", "gtk", "shell", "test",
    ];
    let word = |index: usize| WORDS[index % WORDS.len()];
    let names: Vec<String> = (0..150_000)
        .map(|i| {
            format!(
                "{}-{}-{i:x}-{}",
                word(i * 7),
                word(i / 30 + i),
                word(i / 900 + 3 * i)
            )
        })
        .chain(["ripgrep", "ripgrep-all", "rip", "carapace-bin"].map(str::to_owned))
        .collect();
    names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let aur = index % 10 != 0 && index < 150_000;
            PackageRecord {
                name,
                repo: if aur { "aur" } else { "extra" },
                version: if aur { "" } else { "1.2.3-1" },
                kind: if aur {
                    PackageKind::Aur
                } else {
                    PackageKind::Repo
                },
                ..PackageRecord::default()
            }
        })
        .collect()
});

#[test]
fn large_catalog_search_is_fast_and_compact() {
    let _gate = GATE.lock().unwrap_or_else(PoisonError::into_inner);
    let catalog = &*LARGE_CATALOG;
    assert_eq!(catalog.len(), 150_004);
    assert!(catalog.heap_bytes() < 12 * 1024 * 1024);

    let typical = Duration::from_millis(50);
    // Nothing starts with these letters, yet they occur in most names. That is
    // the worst case: a few ms in release, but slow without optimization.
    let worst_case = Duration::from_millis(500);
    for (text, limit) in [
        ("ripgrep", typical),
        ("", typical),
        ("l", typical),
        ("pyth", typical),
        ("gtkplay", typical),
        ("zzzz", typical),
        ("aur/", worst_case),
        ("extra/rip", worst_case),
        ("rip", worst_case),
        ("re", worst_case),
    ] {
        let asked = query(M::Yay, S::RepoAndAur, text);
        let (best, (items, truncated)) = (0..5)
            .map(|_| {
                let started = Instant::now();
                let found = catalog
                    .search(&asked, MAX_PACKAGE_RESULTS, &CancelToken::new())
                    .unwrap();
                (started.elapsed(), found)
            })
            .min_by_key(|(elapsed, _)| *elapsed)
            .unwrap();
        assert!(best < limit, "{text:?} took {best:?}");
        assert!(items.len() <= MAX_PACKAGE_RESULTS);
        assert!(!truncated || items.len() == MAX_PACKAGE_RESULTS, "{text:?}");
    }
}

#[test]
fn the_best_matches_win_and_the_rest_is_reported() {
    let catalog = &*LARGE_CATALOG;
    let search = |text: &str, limit: usize| {
        let asked = query(M::Yay, S::RepoAndAur, text);
        catalog.search(&asked, limit, &CancelToken::new()).unwrap()
    };
    let (items, truncated) = search("rip", MAX_PACKAGE_RESULTS);
    assert_eq!(names(&items)[..3], ["rip", "ripgrep", "ripgrep-all"]);
    assert_eq!(items.len(), MAX_PACKAGE_RESULTS);
    assert!(truncated);

    let (items, truncated) = search("ripgrep-all", MAX_PACKAGE_RESULTS);
    assert_eq!((names(&items), truncated), (vec!["ripgrep-all"], false));

    // The flag is exact at the limit.
    let all = search("carapace", 10).0.len();
    assert!(!search("carapace", all).1);
    let (items, truncated) = search("extra/ripgrep", 2);
    assert_eq!(names(&items), ["extra/ripgrep", "extra/ripgrep-all"]);
    assert!(!truncated);
    let (items, truncated) = search("extra/ripgrep", 1);
    assert_eq!((names(&items), truncated), (vec!["extra/ripgrep"], true));
}

/// Short queries stop early. They must still find what a full search finds.
#[test]
fn early_stop_equals_exhaustive_search() {
    let catalog = &*LARGE_CATALOG;
    for text in ["l", "re", "lib-", "PY", "gt", "kp", "extra/l"] {
        let asked = query(M::Yay, S::RepoAndAur, text);
        let cancel = CancelToken::new();
        let (everything, _) = catalog.search(&asked, usize::MAX, &cancel).unwrap();
        for limit in [0, 1, 64, 1_000] {
            let (items, truncated) = catalog.search(&asked, limit, &cancel).unwrap();
            assert!(everything.starts_with(&items), "{text:?} {limit}");
            assert_eq!(items.len(), limit.min(everything.len()), "{text:?}");
            assert_eq!(truncated, everything.len() > limit, "{text:?} {limit}");
        }
    }
}

#[test]
fn packages_on_the_command_line_are_left_out() {
    let catalog = &*LARGE_CATALOG;
    let search = |text: &str, selected: &[&str]| {
        let mut asked = query(M::Yay, S::RepoAndAur, text);
        asked.already_selected = selected.iter().map(|&name| name.to_owned()).collect();
        let (items, _) = catalog.search(&asked, 64, &CancelToken::new()).unwrap();
        items.into_iter().map(|item| item.value).collect::<Vec<_>>()
    };
    assert_eq!(search("ripgrep", &[]), ["ripgrep", "ripgrep-all"]);
    assert_eq!(search("ripgrep", &["ripgrep"]), ["ripgrep-all"]);
    assert_eq!(search("ripgrep", &["extra/ripgrep"]), ["ripgrep-all"]);
    assert_eq!(search("extra/ripgrep", &["ripgrep"]), ["extra/ripgrep-all"]);
    assert_eq!(
        search("extra/ripgrep", &["extra/ripgrep-all", "unknown"]),
        ["extra/ripgrep"]
    );
    let listed = search("", &[]);
    assert!(!search("", &[&listed[0]]).contains(&listed[0]));
}

#[test]
fn searches_stop_when_cancelled() {
    let catalog = &*LARGE_CATALOG;
    let cancel = CancelToken::new();
    cancel.cancel();
    for text in ["", "rip", "extra/rip"] {
        assert_eq!(
            catalog.search(&query(M::Yay, S::RepoAndAur, text), 64, &cancel),
            Err(QueryError::Cancelled)
        );
    }
}

#[test]
fn candidates_are_ready_to_insert() {
    let machine = arch();
    let (items, _) = ask(
        &machine.provider(),
        &query(M::Pacman, S::Available, "ripgrep-all"),
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(
        items,
        [Candidate {
            value: "ripgrep-all".to_owned(),
            display: "ripgrep-all".to_owned(),
            description: Some("extra · 1.0-2".to_owned()),
            tag: Some("package".to_owned()),
            kind: CandidateKind::Package,
            source: SourceId::Packages,
            weight: Some(1),
            suffix: Suffix::Space,
        }]
    );
}

#[test]
fn partial_and_stale_catalogs_mark_results_truncated() {
    // Partial load: `pacman -Sl` fails while AUR cache has a unique entry.
    {
        let machine = Machine::new();
        machine.tool("pacman", "exit 1");
        machine.file("home/.cache/yay/completion.cache", "unique-aur-pkg\tAUR\n");
        let (items, truncated) = ask(
            &machine.provider(),
            &query(M::Yay, S::RepoAndAur, "unique-aur"),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].value, "unique-aur-pkg");
        assert!(truncated, "partial catalog must guard Tab auto-insertion");
    }

    // Stale refresh: a slow reload serves the previous catalog after REFRESH_GRACE
    // and marks it truncated so Tab never auto-accepts stale data.
    let mut machine = Machine::new();
    machine.env.recheck_interval = Duration::ZERO;
    machine.file("etc/pacman.conf", "# v1");
    machine.file("flag", "fast");
    let flag = machine.root.join("flag");
    machine.tool(
        "pacman",
        &format!(
            "if [ \"$(cat '{}')\" = slow ]; then sleep 0.6; fi\necho 'extra only-pkg 1.0-1'",
            flag.display()
        ),
    );
    let provider = machine.provider();
    let (_, truncated) = ask(
        &provider,
        &query(M::Pacman, S::Available, "only"),
        &CancelToken::new(),
    )
    .unwrap();
    assert!(!truncated);

    // Trigger a slow refresh; REFRESH_GRACE (300 ms) returns the stale catalog.
    fs::write(&flag, "slow").unwrap();
    machine.file("etc/pacman.conf", "# v2-changed");
    let (items, truncated) = ask(
        &provider,
        &query(M::Pacman, S::Available, "only"),
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(items.len(), 1);
    assert!(truncated, "stale refresh must guard Tab auto-insertion");
}

#[test]
fn qualified_search_validates_combined_length_and_tiebreaks_full_name() {
    let long_name = "a".repeat(125); // valid bare (<=128), invalid as `extra/<name>` (131)
    let mut builder = CatalogBuilder::new();
    builder.push(PackageRecord {
        name: &long_name,
        repo: "extra",
        ..PackageRecord::default()
    });
    builder.push(PackageRecord {
        name: "alpha",
        repo: "extra",
        ..PackageRecord::default()
    });
    builder.push(PackageRecord {
        name: "beta",
        repo: "extra",
        ..PackageRecord::default()
    });
    let catalog = builder.build();
    let (items, truncated) = catalog
        .search(
            &query(M::Pacman, S::Available, "extra/"),
            2,
            &CancelToken::new(),
        )
        .unwrap();
    let names: Vec<_> = items.iter().map(|item| item.value.as_str()).collect();
    assert_eq!(names, ["extra/beta", "extra/alpha"]);
    assert!(!truncated);

    // Equal-length qualified matches tie-break by `<repo>/<name>`, not bare `<name>`.
    let mut builder = CatalogBuilder::new();
    builder.push(PackageRecord {
        name: "zzz",
        repo: "alpha",
        ..PackageRecord::default()
    });
    builder.push(PackageRecord {
        name: "aaa",
        repo: "delta",
        ..PackageRecord::default()
    });
    let catalog = builder.build();
    let (items, _) = catalog
        .search(&query(M::Pacman, S::Available, "/"), 2, &CancelToken::new())
        .unwrap();
    let names: Vec<_> = items.iter().map(|item| item.value.as_str()).collect();
    assert_eq!(names, ["alpha/zzz", "delta/aaa"]);
}

#[test]
fn aur_preference_survives_core_merge_and_rank() {
    let machine = arch();
    let (items, _) = ask(
        &machine.provider(),
        &query(M::Yay, S::RepoAndAur, ""),
        &CancelToken::new(),
    )
    .unwrap();
    let ranked = zdeck_core::complete::merge_and_rank(
        &items,
        "",
        &zdeck_core::CursorPositionKind::SubcommandOrArg,
    );
    let names: Vec<_> = ranked.iter().map(|r| r.candidate.value.as_str()).collect();
    // Official repo + installed AUR packages must precede unvetted AUR (`ripdrag-git`, `ripgrep-git`).
    let first_unvetted = names
        .iter()
        .position(|name| *name == "ripdrag-git" || *name == "ripgrep-git")
        .unwrap();
    let last_vetted = names
        .iter()
        .rposition(|name| *name == "shared" || *name == "ripgrep-bin-helper")
        .unwrap();
    assert!(last_vetted < first_unvetted, "order was: {names:?}");
}

#[test]
fn dpkg_query_fallback_skips_removed_config_files() {
    let machine = Machine::new();
    machine.prints(
        "dpkg-query",
        "install ok installed\tripgrep\t14.1.0-1\tFast search\n\
         deinstall ok config-files\tremoved-pkg\t1.0-1\tResidual config\n\
         hold ok installed\theld-pkg\t2.0-1\tHeld package\n",
    );
    assert_eq!(
        machine.rows(M::Apt, S::Installed, ""),
        pairs(&[
            ("held-pkg", "apt · 2.0-1 · installed · Held package"),
            ("ripgrep", "apt · 14.1.0-1 · installed · Fast search"),
        ])
    );
}

// --- Command knowledge ---

#[test]
fn package_managers_have_curated_knowledge() {
    let shared = SharedPath::with_dirs(Vec::new());
    let index = CommandKnowledgeIndex::for_tests(shared, None, BTreeMap::new(), Vec::new());
    for (command, subcommand) in [
        ("brew", "install"),
        ("apt", "install"),
        ("dnf", "install"),
        ("apk", "add"),
        ("zypper", "in"),
        ("flatpak", "install"),
    ] {
        let info = index
            .lookup_info(command, &[subcommand.to_owned()])
            .unwrap();
        assert!(!info.summary.is_empty(), "{command}");
        assert!(info.examples[0].contains(command), "{command}");
    }
    for command in ["pacman", "yay", "paru"] {
        let info = index.lookup_info(command, &[]).unwrap();
        assert!(!info.summary.is_empty(), "{command}");
        assert!(!info.examples.is_empty(), "{command}");
    }
}
