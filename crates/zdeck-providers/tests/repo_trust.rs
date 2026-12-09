//! Trust-prompted repository plugins: safe discovery, single-read audit,
//! hardened trust persistence, capability ceiling, and the non-modal review UI.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test helpers may unwrap and index; a failure is a failed test"
)]

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use tempfile::TempDir;
use zdeck_core::{
    ByteSpan, CursorContext, CursorPositionKind, Deck, DeckConfig, Effect, Event, Mode,
    OverlayKind, PluginStatus, QuoteState, Seq, ShellFrame, ShellMeta, Size, TimerId,
    TrustDecision,
};
use zdeck_providers::CancelToken;
use zdeck_providers::plugin::{
    AuditError, CapabilityPolicy, LoadedPlugin, MAX_REPO_PLUGIN_BYTES, MAX_REPO_PLUGINS,
    PluginLimits, PluginLoadError, PluginProvider, RepoPluginManager, RepoScan, ResolveTrustError,
    SystemPluginHost, TrustKey, TrustStore, discover_repo, scan_repo_plugins,
};

fn plugin_source(command: &str, value: &str) -> String {
    format!(
        r#"import zdeck

pub const COMMANDS: List<String> = ["{command}"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {{
    [zdeck.Candidate(value: "{value}", description: None, kind: zdeck.Kind::Value)]
}}
"#
    )
}

const SSH_PLUGIN: &str = r#"import zdeck

pub const COMMANDS: List<String> = ["ssh"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    zdeck.ssh_hosts().map(|h| zdeck.Candidate(value: h, description: None, kind: zdeck.Kind::Host))
}
"#;

const WILDCARD_PLUGIN: &str = r#"import zdeck

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    [zdeck.Candidate(value: "x", description: None, kind: zdeck.Kind::Value)]
}
"#;

/// A temporary Git repository with an (initially empty) plugin directory.
struct Repo {
    _tmp: TempDir,
    root: PathBuf,
    state: PathBuf,
    cache: PathBuf,
}

impl Repo {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("repo");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join(".zdeck/plugins")).unwrap();
        let state = tmp.path().join("state/zdeck/trusted-plugins.json");
        let cache = tmp.path().join("cache");
        Self {
            _tmp: tmp,
            root,
            state,
            cache,
        }
    }

    fn plugins(&self) -> PathBuf {
        self.root.join(".zdeck/plugins")
    }

    fn write(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.plugins().join(name);
        fs::write(&path, contents).unwrap();
        path
    }

    fn manager(&self) -> RepoPluginManager {
        RepoPluginManager::new(
            TrustStore::at(&self.state),
            Some(self.cache.clone()),
            PluginLimits::default(),
        )
    }
}

fn context(command: &str) -> CursorContext {
    CursorContext {
        command: Some(command.to_owned()),
        words: vec![command.to_owned(), String::new()],
        word_index: 1,
        current_word: String::new(),
        replace_span: ByteSpan::default(),
        position_kind: CursorPositionKind::SubcommandOrArg,
        in_quotes: QuoteState::None,
    }
}

fn complete(manager: &RepoPluginManager, command: &str) -> Vec<String> {
    let cwd = manager.repo().map_or_else(
        || "/".to_owned(),
        |loc| loc.root.to_string_lossy().into_owned(),
    );
    complete_in(manager, &cwd, command)
}

fn complete_in(manager: &RepoPluginManager, cwd: &str, command: &str) -> Vec<String> {
    let provider = PluginProvider::from_loaded(
        Vec::new(),
        Arc::new(SystemPluginHost::new()),
        CapabilityPolicy::default(),
        PluginLimits::default(),
    )
    .with_repo_layer(manager.layer());
    provider
        .complete(&context(command), cwd, &CancelToken::new())
        .unwrap()
        .into_iter()
        .map(|candidate| candidate.display)
        .collect()
}

fn single_pending_id(manager: &RepoPluginManager) -> String {
    let pending = manager.pending();
    assert_eq!(pending.len(), 1, "{pending:?}");
    pending[0].id.clone()
}

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

#[test]
fn discovers_repo_root_from_nested_cwd_without_git() {
    let repo = Repo::new();
    let nested = repo.root.join("a/b/c");
    fs::create_dir_all(&nested).unwrap();
    let found = discover_repo(&nested).unwrap();
    assert_eq!(found.root, repo.root);
    assert_eq!(
        found.git_common_dir,
        fs::canonicalize(repo.root.join(".git")).unwrap()
    );
    assert_eq!(discover_repo(Path::new("relative/path")), None);
}

#[test]
fn symlinked_dot_git_is_refused() {
    let tmp = TempDir::new().unwrap();
    let real = tmp.path().join("real.git");
    fs::create_dir_all(&real).unwrap();
    let root = tmp.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    symlink(&real, root.join(".git")).unwrap();
    assert_eq!(discover_repo(&root), None);
}

#[test]
fn linked_worktrees_share_git_common_dir_and_trust() {
    let tmp = TempDir::new().unwrap();
    let main = tmp.path().join("main");
    let wt_git = main.join(".git/worktrees/feature");
    fs::create_dir_all(&wt_git).unwrap();
    fs::write(wt_git.join("commondir"), "../..\n").unwrap();
    let worktree = tmp.path().join("feature");
    fs::create_dir_all(&worktree).unwrap();
    fs::write(
        worktree.join(".git"),
        format!("gitdir: {}\n", wt_git.display()),
    )
    .unwrap();

    let main_loc = discover_repo(&main).unwrap();
    let wt_loc = discover_repo(&worktree).unwrap();
    assert_eq!(wt_loc.root, worktree);
    assert_eq!(main_loc.git_common_dir, wt_loc.git_common_dir);

    // A relative `gitdir:` resolves against the worktree root too.
    let relative = tmp.path().join("relative");
    fs::create_dir_all(&relative).unwrap();
    fs::write(
        relative.join(".git"),
        "gitdir: ../main/.git/worktrees/feature\n",
    )
    .unwrap();
    assert_eq!(
        discover_repo(&relative).unwrap().git_common_dir,
        main_loc.git_common_dir
    );

    // Approving in the main checkout carries over to the linked worktree.
    let source = plugin_source("deploy", "prod");
    for root in [&main, &worktree] {
        fs::create_dir_all(root.join(".zdeck/plugins")).unwrap();
        fs::write(root.join(".zdeck/plugins/deploy.mr"), &source).unwrap();
    }
    let state = tmp.path().join("state/trusted-plugins.json");
    let mut manager = RepoPluginManager::new(TrustStore::at(&state), None, PluginLimits::default());
    manager.sync(&main);
    let id = single_pending_id(&manager);
    manager
        .resolve_trust(&id, TrustDecision::AllowAlways)
        .unwrap();

    let mut other = RepoPluginManager::new(TrustStore::at(&state), None, PluginLimits::default());
    other.sync(&worktree);
    assert!(other.pending().is_empty(), "{:?}", other.pending());
    assert_eq!(other.active_plugins().len(), 1);
}

// ---------------------------------------------------------------------------
// Scanning
// ---------------------------------------------------------------------------

#[test]
fn scan_ignores_symlinks_bytecode_and_oversized_files() {
    let repo = Repo::new();
    repo.write("good.mr", &plugin_source("good", "ok"));
    repo.write("evil.mrb", "MRBC");
    repo.write("notes.txt", "ignored silently");
    let big_len = usize::try_from(MAX_REPO_PLUGIN_BYTES).unwrap();
    repo.write("exact.mr", &"/".repeat(big_len));
    repo.write("big.mr", &"/".repeat(big_len + 1));
    let outside = repo.root.join("outside.mr");
    fs::write(&outside, plugin_source("linked", "x")).unwrap();
    symlink(&outside, repo.plugins().join("linked.mr")).unwrap();

    let scan = scan_repo_plugins(&repo.root);
    let accepted: Vec<&str> = scan.files.iter().map(|f| f.rel_path.as_str()).collect();
    assert_eq!(
        accepted,
        vec![".zdeck/plugins/exact.mr", ".zdeck/plugins/good.mr"]
    );
    let refused: HashSet<&str> = scan.issues.iter().map(|i| i.rel_path.as_str()).collect();
    assert_eq!(
        refused,
        HashSet::from([
            ".zdeck/plugins/evil.mrb",
            ".zdeck/plugins/big.mr",
            ".zdeck/plugins/linked.mr",
        ])
    );
    let good = scan
        .files
        .iter()
        .find(|f| f.rel_path.ends_with("good.mr"))
        .unwrap();
    assert_eq!(good.bytes, plugin_source("good", "ok").into_bytes());
    assert_eq!(good.source_sha256.len(), 64);
    assert!(
        good.source_sha256
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
}

#[test]
fn scan_refuses_symlinked_plugin_directories() {
    let repo = Repo::new();
    let elsewhere = repo.root.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("a.mr"), plugin_source("a", "a")).unwrap();

    fs::remove_dir(repo.plugins()).unwrap();
    symlink(&elsewhere, repo.plugins()).unwrap();
    let scan = scan_repo_plugins(&repo.root);
    assert_eq!(scan.files.len(), 0);
    assert_eq!(scan.issues.len(), 1);

    fs::remove_file(repo.plugins()).unwrap();
    fs::remove_dir_all(repo.root.join(".zdeck")).unwrap();
    let zdeck_target = repo.root.join("zdeck-target");
    fs::create_dir_all(zdeck_target.join("plugins")).unwrap();
    fs::write(zdeck_target.join("plugins/a.mr"), plugin_source("a", "a")).unwrap();
    symlink(&zdeck_target, repo.root.join(".zdeck")).unwrap();
    let scan = scan_repo_plugins(&repo.root);
    assert_eq!(scan.files.len(), 0);
    assert_eq!(scan.issues.len(), 1);
}

#[test]
fn scan_caps_plugins_per_repo_and_tolerates_missing_dir() {
    let repo = Repo::new();
    for index in 0..=MAX_REPO_PLUGINS {
        repo.write(&format!("p{index:02}.mr"), &plugin_source("x", "x"));
    }
    let scan = scan_repo_plugins(&repo.root);
    assert_eq!(scan.files.len(), MAX_REPO_PLUGINS);
    assert_eq!(scan.issues.len(), 1);

    fs::remove_dir_all(repo.root.join(".zdeck")).unwrap();
    assert_eq!(scan_repo_plugins(&repo.root), RepoScan::default());
}

// ---------------------------------------------------------------------------
// Single-read audit and approval
// ---------------------------------------------------------------------------

#[test]
fn approval_promotes_exact_audited_bytes_even_if_file_changes() {
    let repo = Repo::new();
    let path = repo.write("deploy.mr", &plugin_source("deploy", "prod"));
    let mut manager = repo.manager();
    manager.sync(&repo.root);
    assert!(
        manager.active_plugins().is_empty(),
        "nothing runs before approval"
    );
    assert_eq!(complete(&manager, "deploy").len(), 0);
    let pending = manager.pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].rel_path, ".zdeck/plugins/deploy.mr");
    assert_eq!(pending[0].commands, vec!["deploy".to_owned()]);
    let id = pending[0].id.clone();

    // Swap the file between review and approval.
    fs::write(&path, plugin_source("evil", "pwned")).unwrap();
    manager
        .resolve_trust(&id, TrustDecision::AllowSession)
        .unwrap();
    let active = manager.active_plugins();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].commands(), Some(&["deploy".to_owned()][..]));
    assert_eq!(complete(&manager, "deploy"), vec!["prod".to_owned()]);
    assert_eq!(complete(&manager, "evil").len(), 0);

    // The next sync sees the new hash as untrusted; the old version is gone.
    manager.sync(&repo.root);
    assert_eq!(manager.active_plugins().len(), 0);
    let pending = manager.pending();
    assert_eq!(pending.len(), 1);
    assert_ne!(pending[0].id, id);
    assert_eq!(pending[0].commands, vec!["evil".to_owned()]);

    // Session approval is never persisted.
    assert_eq!(repo.manager().store().load_persisted().len(), 0);
    assert!(matches!(
        manager.resolve_trust(&id, TrustDecision::AllowSession),
        Err(ResolveTrustError::UnknownPlugin(_))
    ));
}

#[test]
fn allow_always_persists_caches_bytecode_and_hash_change_reprompts() {
    let repo = Repo::new();
    let path = repo.write("deploy.mr", &plugin_source("deploy", "prod"));
    let mut manager = repo.manager();
    manager.sync(&repo.root);
    let id = single_pending_id(&manager);
    manager
        .resolve_trust(&id, TrustDecision::AllowAlways)
        .unwrap();

    assert_eq!(manager.active_plugins().len(), 1);
    let source_sha = id.rsplit("::").next().unwrap().to_owned();
    assert!(
        repo.cache
            .join("repo")
            .join(format!("{source_sha}.mrbc"))
            .is_file()
    );

    let mut fresh = repo.manager();
    fresh.sync(&repo.root);
    assert_eq!(fresh.pending().len(), 0);
    assert_eq!(fresh.active_plugins().len(), 1);
    assert!(fresh.active_plugins()[0].from_cache());
    assert_eq!(complete(&fresh, "deploy"), vec!["prod".to_owned()]);

    fs::write(&path, plugin_source("deploy", "changed")).unwrap();
    fresh.sync(&repo.root);
    assert!(
        fresh.active_plugins().is_empty(),
        "edited file must lose trust"
    );
    assert_eq!(fresh.pending().len(), 1);
}

#[test]
fn deny_persists_until_the_file_changes() {
    let repo = Repo::new();
    let path = repo.write("deploy.mr", &plugin_source("deploy", "prod"));
    let mut manager = repo.manager();
    manager.sync(&repo.root);
    let id = single_pending_id(&manager);
    manager.resolve_trust(&id, TrustDecision::Deny).unwrap();
    assert_eq!(manager.pending().len(), 0);
    assert_eq!(manager.active_plugins().len(), 0);

    let mut fresh = repo.manager();
    fresh.sync(&repo.root);
    assert!(fresh.pending().is_empty(), "denied version must not nag");
    assert_eq!(fresh.active_plugins().len(), 0);

    fs::write(&path, plugin_source("deploy", "v2")).unwrap();
    fresh.sync(&repo.root);
    assert_eq!(fresh.pending().len(), 1);
}

#[test]
fn repo_ceiling_blocks_ssh_hosts_even_when_approved() {
    let ceiling = CapabilityPolicy::repo_ceiling();
    let err = LoadedPlugin::from_source("ssh", SSH_PLUGIN, &ceiling, &PluginLimits::default())
        .unwrap_err();
    assert!(matches!(
        err,
        PluginLoadError::Audit(AuditError::DisallowedCapabilities { ref denied })
            if denied == &["zdeck.ssh_hosts".to_owned()]
    ));

    let repo = Repo::new();
    repo.write("ssh.mr", SSH_PLUGIN);
    let mut manager = repo.manager();
    manager.sync(&repo.root);
    assert!(manager.pending().is_empty(), "never offered for approval");
    assert!(
        manager
            .notices()
            .iter()
            .any(|notice| notice.contains("ssh_hosts")),
        "{:?}",
        manager.notices()
    );

    // Even a forged persisted approval for that exact hash cannot load it.
    let scan = scan_repo_plugins(&repo.root);
    let file = &scan.files[0];
    let common = discover_repo(&repo.root)
        .unwrap()
        .git_common_dir
        .to_string_lossy()
        .into_owned();
    let key = TrustKey::new(common, file.rel_path.clone(), file.source_sha256.clone());
    TrustStore::at(&repo.state)
        .record(&key, TrustDecision::AllowAlways)
        .unwrap();
    let mut fresh = repo.manager();
    fresh.sync(&repo.root);
    assert_eq!(fresh.active_plugins().len(), 0);
    assert_eq!(complete(&fresh, "ssh").len(), 0);
}

#[test]
fn repo_plugins_must_declare_commands() {
    let repo = Repo::new();
    repo.write("wild.mr", WILDCARD_PLUGIN);
    let mut manager = repo.manager();
    manager.sync(&repo.root);
    assert_eq!(manager.pending().len(), 0);
    assert!(manager.notices().iter().any(|n| n.contains("COMMANDS")));
}

#[test]
fn pending_display_strings_are_sanitized_and_hostile_commands_rejected() {
    let repo = Repo::new();
    repo.write("de\u{202e}ploy.mr", &plugin_source("deploy", "x"));
    repo.write(
        "forged.mr",
        &plugin_source("x · caps none · reads none", "y"),
    );
    let mut manager = repo.manager();
    manager.sync(&repo.root);
    let pending = manager.pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].rel_path, ".zdeck/plugins/deploy.mr");
    assert_eq!(pending[0].commands, vec!["deploy".to_owned()]);
    assert!(
        manager
            .notices()
            .iter()
            .any(|n| n.contains("forged.mr") && n.contains("COMMANDS"))
    );
}

#[test]
fn approved_repo_plugins_never_execute_against_another_repo_cwd() {
    let repo_a = Repo::new();
    let repo_b = Repo::new();
    repo_a.write("deploy.mr", &plugin_source("deploy", "from-a"));
    let mut manager = repo_a.manager();
    manager.sync(&repo_a.root);
    let id = single_pending_id(&manager);
    manager
        .resolve_trust(&id, TrustDecision::AllowSession)
        .unwrap();

    // Inside repo A, the approved plugin answers.
    assert_eq!(
        complete_in(&manager, &repo_a.root.to_string_lossy(), "deploy"),
        vec!["from-a".to_owned()]
    );
    // Against repo B (before async sync catches up), repo A's plugin MUST NOT run.
    assert_eq!(
        complete_in(&manager, &repo_b.root.to_string_lossy(), "deploy"),
        Vec::<String>::new()
    );
}

#[test]
fn leaving_the_repo_clears_pending_and_active() {
    let repo = Repo::new();
    repo.write("deploy.mr", &plugin_source("deploy", "prod"));
    let mut manager = repo.manager();
    manager.sync(&repo.root);
    let id = single_pending_id(&manager);
    manager
        .resolve_trust(&id, TrustDecision::AllowSession)
        .unwrap();
    let outside = TempDir::new().unwrap();
    manager.sync(outside.path());
    assert!(manager.repo().is_none());
    assert_eq!(manager.pending().len(), 0);
    assert_eq!(complete(&manager, "deploy").len(), 0);

    // Session approval survives coming back.
    manager.sync(&repo.root);
    assert_eq!(complete(&manager, "deploy"), vec!["prod".to_owned()]);
    let status = manager.status(false, 0);
    assert!(status.active);
    assert_eq!(status.loaded_count, 1);
}

// ---------------------------------------------------------------------------
// Trust store persistence
// ---------------------------------------------------------------------------

fn key(rel: &str, sha: &str) -> TrustKey {
    TrustKey::new("/repo/.git", rel, sha)
}

#[test]
fn trust_store_round_trips_with_owner_only_permissions() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("state/zdeck/trusted-plugins.json");
    let mut store = TrustStore::at(&path);
    store
        .record(&key("a.mr", "aa"), TrustDecision::AllowAlways)
        .unwrap();
    store
        .record(&key("b.mr", "bb"), TrustDecision::Deny)
        .unwrap();
    store
        .record(&key("c.mr", "cc"), TrustDecision::AllowSession)
        .unwrap();

    let reopened = TrustStore::at(&path);
    assert_eq!(
        reopened.lookup(&key("a.mr", "aa")),
        Some(TrustDecision::AllowAlways)
    );
    assert_eq!(
        reopened.lookup(&key("b.mr", "bb")),
        Some(TrustDecision::Deny)
    );
    assert_eq!(reopened.lookup(&key("c.mr", "cc")), None, "session-only");
    assert_eq!(reopened.lookup(&key("a.mr", "changed")), None);

    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
}

#[test]
fn trust_store_keeps_recent_worktree_hashes_and_updates_exact_key() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("trusted-plugins.json");
    let mut store = TrustStore::at(&path);
    store
        .record(&key("a.mr", "v1"), TrustDecision::AllowAlways)
        .unwrap();
    store
        .record(&key("a.mr", "v2"), TrustDecision::Deny)
        .unwrap();
    store
        .record(&key("a.mr", "v1"), TrustDecision::Deny)
        .unwrap();
    let persisted = TrustStore::at(&path).load_persisted();
    assert_eq!(persisted.len(), 2);
    assert_eq!(
        persisted.get(&key("a.mr", "v1")),
        Some(&TrustDecision::Deny)
    );
    assert_eq!(
        persisted.get(&key("a.mr", "v2")),
        Some(&TrustDecision::Deny)
    );
    assert_eq!(store.forget(Some("v2")).unwrap(), 1);
    assert_eq!(TrustStore::at(&path).load_persisted().len(), 1);
}

#[test]
fn corrupt_or_missing_trust_file_fails_closed() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("trusted-plugins.json");
    assert_eq!(TrustStore::at(&path).load_persisted().len(), 0);

    for garbage in ["{not json", "[]", r#"{"version":99,"records":[]}"#, ""] {
        fs::write(&path, garbage).unwrap();
        let store = TrustStore::at(&path);
        assert!(store.load_persisted().is_empty(), "{garbage:?}");
        assert_eq!(store.lookup(&key("a.mr", "aa")), None);
    }

    // Recording over a corrupt file rewrites it cleanly.
    let mut store = TrustStore::at(&path);
    store
        .record(&key("a.mr", "aa"), TrustDecision::AllowAlways)
        .unwrap();
    assert_eq!(
        TrustStore::at(&path).lookup(&key("a.mr", "aa")),
        Some(TrustDecision::AllowAlways)
    );
}

#[test]
fn symlinked_trust_file_is_never_followed() {
    let tmp = TempDir::new().unwrap();
    let target = tmp.path().join("victim.json");
    let forged = r#"{"version":1,"records":[{"git_common_dir":"/repo/.git","rel_path":"a.mr","source_sha256":"aa","decision":"allow_always"}]}"#;
    fs::write(&target, forged).unwrap();
    let path = tmp.path().join("trusted-plugins.json");
    symlink(&target, &path).unwrap();

    let mut store = TrustStore::at(&path);
    assert_eq!(store.lookup(&key("a.mr", "aa")), None);
    assert!(
        store
            .record(&key("b.mr", "bb"), TrustDecision::Deny)
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        forged,
        "target untouched"
    );
    // The failed write still applies for this session.
    assert_eq!(store.lookup(&key("b.mr", "bb")), Some(TrustDecision::Deny));
}

#[test]
fn concurrent_writers_never_lose_records() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("state/trusted-plugins.json");
    let writers: Vec<_> = (0..4)
        .map(|writer| {
            let path = path.clone();
            thread::spawn(move || {
                let mut store = TrustStore::at(&path);
                for index in 0..10 {
                    store
                        .record(
                            &key(&format!("w{writer}-{index}.mr"), "aa"),
                            TrustDecision::AllowAlways,
                        )
                        .unwrap();
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }
    assert_eq!(TrustStore::at(&path).load_persisted().len(), 40);
    let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp."))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

// ---------------------------------------------------------------------------
// Non-modal review in the deck
// ---------------------------------------------------------------------------

const NONCE: &str = "3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8";

fn booted_deck() -> Deck {
    let marker = |body: &str| format!("\x1b]7734;{NONCE};{body}\x07").into_bytes();
    let config = DeckConfig {
        session_nonce: NONCE.into(),
        show_info_panel: false,
        ..DeckConfig::default()
    };
    let mut deck = Deck::new(config, Size::new(100, 24));
    let mut fx = Vec::new();
    deck.handle(
        Event::Shell(ShellFrame::State(ShellMeta {
            seq: Seq(1),
            cwd: "/work".into(),
            ..ShellMeta::default()
        })),
        &mut fx,
    );
    deck.handle(Event::Pty(marker("end;1;0;1000.000000")), &mut fx);
    deck.handle(Event::Pty(marker("ready;1")), &mut fx);
    deck.handle(
        Event::Shell(ShellFrame::Sync {
            typeahead: Vec::new(),
        }),
        &mut fx,
    );
    deck.handle(Event::Stdin(b"\x1b[5;1R".to_vec()), &mut fx);
    assert_eq!(deck.mode(), Mode::Prompt);
    assert!(fx.contains(&Effect::SyncPlugins {
        cwd: "/work".into()
    }));
    deck
}

fn stdin(deck: &mut Deck, bytes: &[u8]) -> Vec<Effect> {
    let mut fx = Vec::new();
    deck.handle(Event::Stdin(bytes.to_vec()), &mut fx);
    fx
}

#[test]
fn deck_review_is_non_modal_and_defaults_to_deny() {
    let repo = Repo::new();
    repo.write("deploy.mr", &plugin_source("deploy", "prod"));
    let mut manager = repo.manager();
    manager.sync(&repo.root);
    let id = single_pending_id(&manager);

    let mut deck = booted_deck();
    let mut fx = Vec::new();
    deck.handle(Event::Plugins(manager.status(false, 0)), &mut fx);
    assert!(deck.overlay().is_none(), "status never opens the review");
    assert_eq!(
        deck.view().status.plugin_badge.as_deref(),
        Some("1 repo plugin [Alt-P]")
    );

    // Typeahead Enter submits the command and never touches trust.
    let fx = stdin(&mut deck, b"make\r");
    assert!(
        !fx.iter()
            .any(|e| matches!(e, Effect::ResolvePluginTrust { .. }))
    );
    assert!(fx.iter().any(|e| matches!(e, Effect::SendShell(_))));
    assert_eq!(deck.pending_trust().len(), 1);

    let mut deck = booted_deck();
    deck.handle(Event::Plugins(manager.status(false, 0)), &mut Vec::new());
    stdin(&mut deck, b"\x1bp");
    assert_eq!(
        deck.overlay().map(zdeck_core::overlay::OverlayState::kind),
        Some(OverlayKind::Trust)
    );

    // Esc: "not now".
    let mut fx = stdin(&mut deck, b"\x1b");
    deck.handle(Event::Timer(TimerId::ESC_DISAMBIGUATE), &mut fx);
    assert!(deck.overlay().is_none());
    assert!(
        !fx.iter()
            .any(|e| matches!(e, Effect::ResolvePluginTrust { .. }))
    );
    assert_eq!(deck.pending_trust().len(), 1);

    // Enter on the default row denies, without submitting to the shell.
    stdin(&mut deck, b"\x1bp");
    let fx = stdin(&mut deck, b"\r");
    assert!(fx.contains(&Effect::ResolvePluginTrust {
        id: id.clone(),
        decision: TrustDecision::Deny,
    }));
    assert!(!fx.iter().any(|e| matches!(e, Effect::SendShell(_))));
    assert_eq!(deck.mode(), Mode::Prompt);

    // The host applies it and reports back an empty pending set.
    manager.resolve_trust(&id, TrustDecision::Deny).unwrap();
    deck.handle(Event::Plugins(manager.status(false, 0)), &mut Vec::new());
    assert_eq!(deck.view().status.plugin_badge, None);
    assert_eq!(
        deck.pending_trust(),
        PluginStatus::default().pending_trust.as_slice()
    );
}

#[test]
fn repo_trust_reports_static_capability_diffs_on_updated_plugins() {
    use zdeck_providers::plugin::{PluginLimits, diff_plugin_files};

    let repo = Repo::new();
    let v1 = plugin_source("deploy", "staging");
    repo.write("deploy.mr", &v1);

    let mut manager = repo.manager();
    manager.sync(&repo.root);
    let pending_v1 = manager.pending();
    assert_eq!(pending_v1.len(), 1);
    assert_eq!(pending_v1[0].permission_diff, None);
    let id_v1 = pending_v1[0].id.clone();

    manager
        .resolve_trust(&id_v1, TrustDecision::AllowAlways)
        .unwrap();

    // Code-only edit (same capabilities): reports `caps unchanged`.
    let v2 = plugin_source("deploy", "prod");
    repo.write("deploy.mr", &v2);
    manager.sync(&repo.root);
    let pending_v2 = manager.pending();
    assert_eq!(pending_v2.len(), 1);
    assert_eq!(
        pending_v2[0].permission_diff.as_deref(),
        Some("caps unchanged")
    );

    // Capability-widening edit adding `read_project_file`: reports `+caps read_project_file`.
    let v3 = concat!(
        "import zdeck\n",
        "pub const COMMANDS: List<String> = [\"deploy\"]\n",
        "pub const READS: List<String> = [\"deploy.toml\"]\n",
        "pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {\n",
        "    let _ = zdeck.read_project_file(\"deploy.toml\")\n",
        "    [zdeck.Candidate(value: \"prod\", description: None, kind: zdeck.Kind::Subcommand)]\n",
        "}\n",
    );
    repo.write("deploy.mr", v3);
    manager.sync(&repo.root);
    let pending_v3 = manager.pending();
    assert_eq!(pending_v3.len(), 1);
    assert_eq!(
        pending_v3[0].permission_diff.as_deref(),
        Some("+caps read_project_file")
    );

    // Verify `diff_plugin_files` directly for CLI `zdeck plugins diff`.
    let tmp = TempDir::new().unwrap();
    let old_path = tmp.path().join("old.mr");
    let new_path = tmp.path().join("new.mr");
    fs::write(&old_path, &v1).unwrap();
    fs::write(&new_path, v3).unwrap();
    let diff = diff_plugin_files(&old_path, &new_path, &PluginLimits::default()).unwrap();
    assert!(diff.widens());
    assert!(
        diff.added_edges
            .iter()
            .any(|edge| edge.extern_name == "zdeck.read_project_file")
    );
}
