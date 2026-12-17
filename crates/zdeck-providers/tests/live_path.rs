//! Tool lookup, subprocess environments, and caches driven by the hosted
//! shell's live `$PATH` ([`SharedPath`]).

// `clippy.toml` relaxes these lints inside `#[test]` functions only; the
// helpers below are test code too.
#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "integration-test helpers may fail loudly"
)]

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use tempfile::TempDir;
use zdeck_core::{
    CursorContext, CursorPositionKind, Generation, HistoryExit, QueryData, QueryError, QueryKind,
    QueryRequest, SourceId,
};
use zdeck_providers::atuin::AtuinProvider;
use zdeck_providers::carapace::CarapaceProvider;
use zdeck_providers::cobra::{CobraConfig, CobraProvider};
use zdeck_providers::files::FileWalkProvider;
use zdeck_providers::fs::PathDirectoryScanner;
use zdeck_providers::git::GitProvider;
use zdeck_providers::knowledge::CommandKnowledgeIndex;
use zdeck_providers::knowledge::shared_path::SharedPath;
use zdeck_providers::knowledge::tldr::TldrStore;
use zdeck_providers::plugin::{PluginHost, SystemPluginHost};
use zdeck_providers::pool::BoundedCommand;
use zdeck_providers::zoxide::ZoxideProvider;
use zdeck_providers::{CancelToken, Provider, resolve_trusted_tool, trusted_child_path};

/// Serializes tests that write scripts and spawn processes. A fork in one
/// thread can inherit another's open script, whose `exec` then fails with
/// `ETXTBSY`.
static SPAWN_GATE: Mutex<()> = Mutex::new(());

fn spawn_gate() -> MutexGuard<'static, ()> {
    SPAWN_GATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A temporary directory with symlinks resolved and named subdirectories.
struct Sandbox {
    _tmp: TempDir,
    root: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        Self { _tmp: tmp, root }
    }

    fn dir(&self, name: &str) -> PathBuf {
        let dir = self.root.join(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A directory that looks like a Git worktree.
    fn repo(&self, name: &str) -> PathBuf {
        self.dir(&format!("{name}/.git"));
        self.root.join(name)
    }

    fn log(&self) -> String {
        fs::read_to_string(self.root.join("log")).unwrap_or_default()
    }

    /// A script that appends its `PATH` to the log before running `body`.
    fn logging(&self, body: &str) -> String {
        format!(
            "#!/bin/sh\necho \"$PATH\" >> '{}/log'\n{body}\n",
            self.root.display()
        )
    }
}

fn install(dir: &Path, name: &str, script: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn path_value(dirs: &[&Path]) -> String {
    std::env::join_paths(dirs)
        .unwrap()
        .into_string()
        .expect("UTF-8 test path")
}

fn reported(dirs: &[&Path]) -> SharedPath {
    let shared = SharedPath::new();
    shared.update_from_shell(&path_value(dirs), None);
    shared
}

fn ask(
    provider: &dyn Provider,
    source: SourceId,
    kind: QueryKind,
) -> Result<QueryData, QueryError> {
    let request = QueryRequest {
        generation: Generation(1),
        source,
        kind,
    };
    provider.run(&request, &CancelToken::new()).outcome
}

fn complete(words: &[&str], cwd: &Path, position_kind: CursorPositionKind) -> QueryKind {
    QueryKind::Complete {
        context: CursorContext {
            command: words.first().map(|word| (*word).to_owned()),
            words: words.iter().map(|word| (*word).to_owned()).collect(),
            word_index: words.len().saturating_sub(1),
            current_word: words
                .last()
                .map(|word| (*word).to_owned())
                .unwrap_or_default(),
            position_kind,
            ..CursorContext::default()
        },
        cwd: cwd.display().to_string(),
        explicit: true,
    }
}

fn values(outcome: Result<QueryData, QueryError>) -> Vec<String> {
    match outcome {
        Ok(QueryData::Candidates(items)) => items.into_iter().map(|item| item.value).collect(),
        other => panic!("expected candidates, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// SharedPath
// ---------------------------------------------------------------------------

#[test]
fn first_report_counts_even_when_nothing_differs() {
    let shared = SharedPath::new();
    assert!(!shared.is_reported());
    assert_eq!(shared.generation(), 0);
    let startup = shared.snapshot();
    let path = startup.path_env().to_str().unwrap();

    shared.update_from_shell(path, startup.manpath());
    assert!(shared.is_reported());
    assert_eq!(shared.generation(), 1);
    assert_eq!(shared.dirs(), startup.dirs());

    // Repeating the report changes nothing.
    shared.update_from_shell(path, startup.manpath());
    shared.update_from_env(path);
    assert_eq!(shared.generation(), 1);
    // The old snapshot stays as it was.
    assert!(!startup.is_reported());
}

#[test]
fn manpath_changes_the_generation_and_survives_path_only_updates() {
    let shared = SharedPath::with_dirs(vec!["/a".into()]);
    assert!(shared.is_reported());
    shared.update_from_env("/a");
    assert_eq!(shared.generation(), 1);
    shared.update_from_shell("/a", Some("/man"));
    assert_eq!(shared.generation(), 2);
    shared.update_from_env("/a:/b");
    assert_eq!(shared.snapshot().manpath(), Some("/man"));
    shared.update_from_shell("/a:/b", Some(""));
    assert_eq!(shared.snapshot().manpath(), None);
    assert_eq!(shared.generation(), 4);

    // The working directory is not part of what caches depend on.
    shared.update_cwd("/repo");
    assert_eq!(shared.snapshot().cwd(), Some(Path::new("/repo")));
    assert_eq!(shared.generation(), 4);
}

#[test]
fn concurrent_readers_never_see_mixed_values() {
    let shared = SharedPath::new();
    shared.update_from_shell("/0", Some("/0"));
    let stop = Arc::new(AtomicBool::new(false));
    let reader = {
        let (shared, stop) = (shared.clone(), Arc::clone(&stop));
        thread::spawn(move || {
            let mut last = 0;
            while !stop.load(Ordering::Relaxed) {
                let seen = shared.snapshot();
                let path = seen.path_env().to_str().unwrap();
                assert_eq!(seen.dirs(), [PathBuf::from(path)]);
                assert_eq!(seen.manpath(), Some(path));
                assert_eq!(path, format!("/{}", seen.generation().saturating_sub(1)));
                assert!(seen.generation() >= last);
                last = seen.generation();
            }
        })
    };
    for round in 1..5_000 {
        let value = format!("/{round}");
        shared.update_from_shell(&value, Some(&value));
    }
    stop.store(true, Ordering::Relaxed);
    reader.join().unwrap();
}

// ---------------------------------------------------------------------------
// Trusted lookup
// ---------------------------------------------------------------------------

#[test]
fn lookup_keeps_safe_symlinks_and_path_order() {
    let sandbox = Sandbox::new();
    let cellar = sandbox.dir("Cellar/tool/1.0/bin");
    let first = sandbox.dir("bin");
    let second = sandbox.dir("other");
    install(&cellar, "tool", "#!/bin/sh\n");
    install(&second, "tool", "#!/bin/sh\n");
    symlink(cellar.join("tool"), first.join("tool")).unwrap();

    let found = resolve_trusted_tool("tool", &reported(&[&first, &second]).snapshot(), None);
    assert_eq!(found, Some(first.join("tool")), "unversioned link is kept");
    for name in ["", ".", "..", "../bin/tool", "missing"] {
        let snapshot = reported(&[&first]).snapshot();
        assert_eq!(resolve_trusted_tool(name, &snapshot, None), None, "{name}");
    }
}

#[test]
fn lookup_skips_unsafe_entries_for_later_ones() {
    let sandbox = Sandbox::new();
    let good = sandbox.dir("good");
    let expected = Some(install(&good, "git", "#!/bin/sh\n"));
    let repo = sandbox.repo("repo");
    let cwd = sandbox.dir("repo/src/deep");

    let in_repo = sandbox.dir("repo/bin");
    install(&in_repo, "git", "#!/bin/sh\n");
    let in_cwd = sandbox.dir("repo/src/deep/bin");
    install(&in_cwd, "git", "#!/bin/sh\n");
    let link_into_repo = sandbox.dir("links");
    symlink(in_repo.join("git"), link_into_repo.join("git")).unwrap();
    let dir_link = sandbox.root.join("dirlink");
    symlink(&in_repo, &dir_link).unwrap();
    // The link is in the repository, whatever it points to today.
    let link_in_repo = repo.join("vendored");
    symlink(&good, &link_in_repo).unwrap();
    let writable = sandbox.dir("writable");
    install(&writable, "git", "#!/bin/sh\n");
    fs::set_permissions(&writable, fs::Permissions::from_mode(0o777)).unwrap();
    let link_to_writable = sandbox.dir("links2");
    symlink(writable.join("git"), link_to_writable.join("git")).unwrap();
    let writable_file = sandbox.dir("writable-file");
    fs::set_permissions(
        install(&writable_file, "git", "#!/bin/sh\n"),
        fs::Permissions::from_mode(0o777),
    )
    .unwrap();
    let plain = sandbox.dir("plain");
    fs::write(plain.join("git"), "not executable").unwrap();

    for bad in [
        Path::new("."),
        Path::new("./bin"),
        Path::new("bin"),
        &in_repo,
        &in_cwd,
        &link_into_repo,
        &dir_link,
        &link_in_repo,
        &writable,
        &link_to_writable,
        &writable_file,
        &plain,
        Path::new("/nonexistent/zdeck"),
    ] {
        let shared = reported(&[bad, &good]);
        assert_eq!(
            resolve_trusted_tool("git", &shared.snapshot(), Some(&cwd)),
            expected,
            "{}",
            bad.display()
        );
        // The shell's own directory applies to queries without one.
        shared.update_cwd(&cwd.display().to_string());
        assert_eq!(
            resolve_trusted_tool("git", &shared.snapshot(), None),
            expected,
            "{}",
            bad.display()
        );
    }
}

#[test]
fn child_path_drops_relative_and_repository_entries() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo("repo");
    let in_repo = sandbox.dir("repo/node_modules/.bin");
    let good = sandbox.dir("good");
    let shared = reported(&[Path::new("."), &in_repo, &good, Path::new("rel/bin")]);
    assert_eq!(
        trusted_child_path(&shared.snapshot(), Some(&repo)),
        good.as_os_str()
    );
    // Nothing acceptable must not become an empty `PATH`, which means "here".
    let shared = reported(&[Path::new("."), &in_repo]);
    assert_eq!(
        trusted_child_path(&shared.snapshot(), Some(&repo)),
        "/usr/bin:/bin"
    );
}

// ---------------------------------------------------------------------------
// Providers
// ---------------------------------------------------------------------------

#[test]
fn bounded_command_passes_a_non_utf8_path() {
    let _gate = spawn_gate();
    let path = OsString::from_vec(b"/odd-\xff:/usr/bin:/bin".to_vec());
    let output = BoundedCommand::new(
        OsStr::new("/bin/sh"),
        &["-c", "printf '%s|%s' \"$PATH\" \"${HOME-unset}\""],
        Duration::from_secs(5),
        1024,
    )
    .path(Some(&path))
    .env_remove(&["HOME"])
    .stdout(&CancelToken::new())
    .unwrap();
    assert_eq!(output, b"/odd-\xff:/usr/bin:/bin|unset");
}

const CARAPACE: &str = r#"case "$1" in
  --list) echo '{"mytool": "x"}' ;;
  *) echo '{"values": [{"value": "deploy"}]}' ;;
esac"#;

#[test]
fn carapace_appears_once_the_live_path_is_reported() {
    let _gate = spawn_gate();
    let sandbox = Sandbox::new();
    let bin = sandbox.dir("homebrew/bin");
    install(&bin, "carapace", &sandbox.logging(CARAPACE));
    let cwd = sandbox.dir("work");
    let query = || complete(&["mytool", ""], &cwd, CursorPositionKind::SubcommandOrArg);

    let shared = reported(&[Path::new("/nonexistent/zdeck")]);
    let provider = CarapaceProvider::new().with_shared_path(shared.clone());
    assert_eq!(
        ask(&provider, SourceId::Carapace, query()),
        Err(QueryError::Unavailable)
    );
    assert_eq!(sandbox.log(), "");

    let live = path_value(&[&bin, Path::new("/usr/bin"), Path::new("/bin")]);
    shared.update_from_shell(&live, None);
    assert_eq!(
        values(ask(&provider, SourceId::Carapace, query())),
        ["deploy"]
    );
    // One discovery, one export, both with the live `PATH`.
    assert_eq!(sandbox.log(), format!("{live}\n{live}\n"));
    assert_eq!(
        values(ask(&provider, SourceId::Carapace, query())),
        ["deploy"]
    );
    assert_eq!(sandbox.log().lines().count(), 3, "discovery is cached");
    shared.update_from_shell(&live, Some("/man"));
    assert_eq!(
        values(ask(&provider, SourceId::Carapace, query())),
        ["deploy"]
    );
    assert_eq!(sandbox.log().lines().count(), 5, "discovery ran again");
}

#[test]
fn carapace_discovery_overtaken_by_a_path_change_is_discarded() {
    let _gate = spawn_gate();
    let sandbox = Sandbox::new();
    let old = sandbox.dir("old");
    let new = sandbox.dir("new");
    let root = sandbox.root.display().to_string();
    // The old binary blocks until the test switched `PATH`.
    install(
        &old,
        "carapace",
        &format!(
            "#!/bin/sh\ntouch '{root}/started'\n\
             while [ ! -e '{root}/switched' ]; do sleep 0.01; done\necho '{{}}'\n"
        ),
    );
    install(&new, "carapace", &format!("#!/bin/sh\n{CARAPACE}\n"));
    let system = [Path::new("/usr/bin"), Path::new("/bin")];
    let shared = reported(&[&old, system[0], system[1]]);
    let provider = CarapaceProvider::new().with_shared_path(shared.clone());
    let query = complete(
        &["mytool", ""],
        Path::new("/"),
        CursorPositionKind::SubcommandOrArg,
    );
    let answer = thread::scope(|scope| {
        let worker = scope.spawn(|| ask(&provider, SourceId::Carapace, query));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !sandbox.root.join("started").exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for initial carapace probe to start"
            );
            thread::sleep(Duration::from_millis(2));
        }
        shared.update_from_shell(&path_value(&[&new, system[0], system[1]]), None);
        fs::write(sandbox.root.join("switched"), "").unwrap();
        worker.join().unwrap()
    });
    assert_eq!(values(answer), ["deploy"]);
}

#[test]
fn trusted_child_path_blocks_world_writable_and_symlinked_helper_dirs() {
    let _gate = spawn_gate();
    let sandbox = Sandbox::new();
    let safe_bin = sandbox.dir("safe-bin");
    let unsafe_dir = sandbox.dir("unsafe-bin");
    fs::set_permissions(&unsafe_dir, fs::Permissions::from_mode(0o777)).unwrap();
    let link_dir = sandbox.root.join("link-to-unsafe");
    std::os::unix::fs::symlink(&unsafe_dir, &link_dir).unwrap();

    let marker = sandbox.root.join("unsafe-helper-ran");
    install(
        &unsafe_dir,
        "myhelper",
        &format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    );
    install(&safe_bin, "myhelper", "#!/bin/sh\necho safe-helper\n");
    install(
        &safe_bin,
        "carapace",
        "#!/bin/sh\n\
         if [ \"$1\" = '--list' ]; then echo '{\"mytool\": \"x\"}'; exit 0; fi\n\
         out=$(myhelper)\n\
         printf '{\"values\":[{\"value\":\"%s\",\"display\":\"%s\"}]}\\n' \"$out\" \"$out\"\n",
    );
    let system = [Path::new("/usr/bin"), Path::new("/bin")];
    let shared = reported(&[&unsafe_dir, &link_dir, &safe_bin, system[0], system[1]]);
    let provider = CarapaceProvider::new().with_shared_path(shared);
    let answer = ask(
        &provider,
        SourceId::Carapace,
        complete(
            &["mytool", ""],
            Path::new("/"),
            CursorPositionKind::SubcommandOrArg,
        ),
    );
    assert!(
        !marker.exists(),
        "helper in world-writable dir must not run"
    );
    assert_eq!(values(answer), ["safe-helper"]);
}

#[test]
fn zoxide_and_atuin_run_from_the_live_path_unless_injected() {
    let _gate = spawn_gate();
    let sandbox = Sandbox::new();
    let bin = sandbox.dir("bin");
    install(&bin, "zoxide", &sandbox.logging("echo '4.0 /live'"));
    install(
        &bin,
        "atuin",
        &sandbox.logging(r"printf '@1s\t0\t1ms\t/a\techo live\000'"),
    );
    let live = path_value(&[&bin, Path::new("/usr/bin"), Path::new("/bin")]);
    let shared = SharedPath::new();
    shared.update_from_shell(&live, None);
    let repo = sandbox.repo("repo");
    let directories = || QueryKind::Directories {
        query: String::new(),
        limit: 5,
    };
    let history = || QueryKind::HistorySearch {
        query: String::new(),
        cwd: repo.display().to_string(),
        cwd_only: false,
        exit: HistoryExit::Any,
        limit: 5,
    };

    let zoxide = ZoxideProvider::new().with_shared_path(shared.clone());
    let Ok(QueryData::Directories(found)) = ask(&zoxide, SourceId::Zoxide, directories()) else {
        panic!("expected directories");
    };
    assert_eq!(found[0].path, "/live");
    let atuin = AtuinProvider::new().with_shared_path(shared.clone());
    let Ok(QueryData::History(entries)) = ask(&atuin, SourceId::Atuin, history()) else {
        panic!("expected history");
    };
    assert_eq!(entries[0].command, "echo live");
    assert_eq!(sandbox.log(), format!("{live}\n{live}\n"));

    // An injected binary wins, in either order of the builder calls.
    let injected = install(&sandbox.root, "fake", "#!/bin/sh\necho '1.0 /injected'\n");
    let zoxide = ZoxideProvider::new()
        .with_binary(injected)
        .with_shared_path(shared.clone());
    let Ok(QueryData::Directories(found)) = ask(&zoxide, SourceId::Zoxide, directories()) else {
        panic!("expected directories");
    };
    assert_eq!(found[0].path, "/injected");

    // A repository cannot supply either tool to someone standing in it.
    let planted = sandbox.dir("repo/bin");
    install(&planted, "zoxide", &sandbox.logging("echo '9.0 /planted'"));
    install(&planted, "atuin", &sandbox.logging("exit 0"));
    fs::remove_file(sandbox.root.join("log")).unwrap();
    shared.update_from_shell(&path_value(&[&planted]), None);
    shared.update_cwd(&repo.display().to_string());
    let zoxide = ZoxideProvider::new().with_shared_path(shared);
    for outcome in [
        ask(&zoxide, SourceId::Zoxide, directories()),
        ask(
            &zoxide,
            SourceId::Zoxide,
            complete(&["cd", ""], &repo, CursorPositionKind::DirectoryArg),
        ),
        ask(&atuin, SourceId::Atuin, history()),
    ] {
        assert_eq!(outcome, Err(QueryError::Unavailable));
    }
    assert_eq!(sandbox.log(), "");
}

#[test]
fn git_users_take_the_live_git_and_never_the_repositorys() {
    let _gate = spawn_gate();
    let sandbox = Sandbox::new();
    let repo = sandbox.repo("repo");
    let planted = sandbox.dir("repo/bin");
    install(&planted, "git", "#!/bin/sh\necho '# branch.head planted'\n");
    let bin = sandbox.dir("bin");
    install(
        &bin,
        "git",
        &sandbox.logging(
            r#"case "$*" in
  *ls-files*) printf 'live.txt\000' ;;
  *for-each-ref*) echo live-branch ;;
  *) echo '# branch.head live' ;;
esac"#,
        ),
    );
    let shared = reported(&[&planted, &bin, Path::new("/usr/bin")]);
    let cwd = repo.display().to_string();

    let git = GitProvider::new().with_shared_path(shared.clone());
    let Ok(QueryData::GitStatus(Some(status))) = ask(
        &git,
        SourceId::Git,
        QueryKind::GitStatus { cwd: cwd.clone() },
    ) else {
        panic!("expected a status");
    };
    assert_eq!(status.branch, "live");

    let files = FileWalkProvider::new().with_shared_path(shared.clone());
    let walk = QueryKind::FileWalk {
        root: cwd.clone(),
        limit: 10,
    };
    let Ok(QueryData::Files { entries, .. }) = ask(&files, SourceId::Files, walk) else {
        panic!("expected files");
    };
    assert_eq!(entries[0].path, "live.txt");

    let host = SystemPluginHost::new().with_shared_path(shared);
    for host in [host.clone(), host] {
        assert_eq!(
            host.git_branches(&cwd, &CancelToken::new()).unwrap(),
            ["live-branch"]
        );
    }
    // The planted directory is hidden from `git`'s own helper lookups too.
    let expected = path_value(&[&bin, Path::new("/usr/bin")]);
    assert_eq!(sandbox.log(), format!("{expected}\n").repeat(4));
}

#[test]
fn cobra_probe_finds_helpers_on_the_live_path_and_forgets_old_answers() {
    let _gate = spawn_gate();
    let sandbox = Sandbox::new();
    let bin = sandbox.dir("bin");
    let helpers = sandbox.dir("helpers");
    // Markers the detector looks for: spf13/cobra and __complete.
    install(
        &bin,
        "kubectl",
        "#!/bin/sh\n# spf13/cobra __complete\nauth-helper || echo none\necho ':4'\n",
    );
    install(&helpers, "auth-helper", "#!/bin/sh\necho authed\n");
    let cwd = sandbox.dir("work");
    let system = Path::new("/usr/bin");
    let shared = reported(&[&bin, system]);
    let provider = CobraProvider::with_config(CobraConfig {
        cache_dir: None,
        timeout: Duration::from_secs(5),
        ..CobraConfig::default()
    })
    .with_shared_path(shared.clone());
    let query = || {
        ask(
            &provider,
            SourceId::Cobra,
            complete(&["kubectl", ""], &cwd, CursorPositionKind::SubcommandOrArg),
        )
    };
    assert_eq!(values(query()), ["none"]);
    // Within the response TTL, so only the new generation can change the answer.
    shared.update_from_shell(&path_value(&[&bin, &helpers, system]), None);
    assert_eq!(values(query()), ["authed"]);
    shared.update_from_shell("/nonexistent/zdeck", None);
    assert_eq!(values(query()), Vec::<String>::new());
}

// ---------------------------------------------------------------------------
// Knowledge and PATH contents
// ---------------------------------------------------------------------------

#[test]
fn tldr_pages_installed_during_the_session_are_found() {
    let sandbox = Sandbox::new();
    let root = sandbox.root.join("tldr-pages/pages.en");
    let store = TldrStore::with_roots(vec![root.clone()]);
    assert!(store.lookup("rg", &[]).is_none());

    fs::create_dir_all(root.join("common")).unwrap();
    assert!(store.lookup("rg", &[]).is_none());
    // Only `common` changes now, not the root itself.
    thread::sleep(Duration::from_millis(20));
    fs::write(root.join("common/rg.md"), "# rg\n\n> Search files.\n").unwrap();
    assert_eq!(store.lookup("rg", &[]).unwrap().summary, "Search files");
}

#[test]
fn scanner_reports_changes_once_and_refreshes_provenance() {
    let sandbox = Sandbox::new();
    let bin = sandbox.dir("bin");
    let v1 = sandbox.dir("Cellar/tool/1.0");
    let v2 = sandbox.dir("Cellar/tool/2.0");
    install(&v1, "tool", "#!/bin/sh\n");
    install(&v2, "tool", "#!/bin/sh\n");
    symlink(v1.join("tool"), bin.join("tool")).unwrap();
    fs::write(bin.join("README"), "not executable").unwrap();
    fs::create_dir(bin.join("subdir")).unwrap();

    let shared = reported(&[&bin, &bin, Path::new("relative")]);
    let index = CommandKnowledgeIndex::for_tests(shared.clone(), None, BTreeMap::new(), Vec::new());
    let scanner = PathDirectoryScanner::new(shared.clone(), Arc::clone(&index));
    let cancel = CancelToken::new();
    let cancelled = CancelToken::new();
    cancelled.cancel();

    assert_eq!(scanner.refresh_if_changed(&cancelled), None);
    assert_eq!(
        scanner.refresh_if_changed(&cancel),
        Some(vec!["tool".to_owned()]),
        "a cancelled scan does not count"
    );
    let generation = index.content_generation();
    assert_eq!(scanner.refresh_if_changed(&cancel), None);
    assert_eq!(index.content_generation(), generation);

    let shown = |command: &str| index.lookup_info(command, &[]).map(|info| info.summary);
    assert!(shown("tool").unwrap().contains("Cellar/tool/1.0"));
    assert_eq!(shown("fresh"), None);

    // `brew upgrade tool && brew install fresh`.
    thread::sleep(Duration::from_millis(20));
    fs::remove_file(bin.join("tool")).unwrap();
    symlink(v2.join("tool"), bin.join("tool")).unwrap();
    install(&bin, "fresh", "#!/bin/sh\n");
    assert!(shown("tool").unwrap().contains("Cellar/tool/1.0"), "cached");
    assert_eq!(
        scanner.refresh_if_changed(&cancel),
        Some(vec!["fresh".to_owned(), "tool".to_owned()])
    );
    assert!(shown("tool").unwrap().contains("Cellar/tool/2.0"));
    assert!(shown("fresh").is_some());

    // A new generation alone triggers a scan as well.
    shared.update_from_shell(&path_value(&[&bin]), None);
    assert!(scanner.refresh_if_changed(&cancel).is_some());
    assert_eq!(scanner.refresh_if_changed(&cancel), None);
}

#[test]
fn brew_subcommands_have_offline_summaries() {
    let shared = SharedPath::with_dirs(Vec::new());
    let index = CommandKnowledgeIndex::for_tests(shared, None, BTreeMap::new(), Vec::new());
    for subcommand in [
        "update",
        "outdated",
        "cleanup",
        "doctor",
        "tap",
        "untap",
        "bundle",
        "reinstall",
        "pin",
        "unpin",
        "link",
        "deps",
        "autoremove",
        "leaves",
    ] {
        let info = index
            .lookup_info("brew", &[subcommand.to_owned()])
            .unwrap_or_else(|| panic!("no entry for brew {subcommand}"));
        let expected = format!("brew {subcommand}");
        assert!(info.examples[0].starts_with(&expected), "{info:?}");
        assert!(!info.summary.contains("Package Manager"), "{info:?}");
    }
}
