//! Synchronous multi-threaded runtime reactor bridging OS I/O and [`zdeck_core::Deck`].
//!
//! There is no async runtime. Dedicated OS threads read stdin, the PTY master, the
//! response FIFO, OS signals, and provider replies, and feed one bounded
//! [`std::sync::mpsc::sync_channel`] of [`ReactorMsg`]. A flood of PTY output therefore
//! blocks the PTY reader (and, through the kernel, the child) instead of growing memory.
//!
//! Two writer threads own the PTY master and the request FIFO, so the main thread never
//! blocks on a peer that is itself waiting for the main thread to drain the queue. The
//! main thread writes the outer terminal, drives [`Deck::handle`], executes the
//! resulting [`Effect`]s in order, and checks logical timers and child exit after every
//! message, so a continuous stream of input never starves a timer.

#[path = "inspector.rs"]
mod inspector;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use zdeck_core::term::PtyScanner;
use zdeck_core::{
    Deck, Effect, Event, Mode, PluginStatus, PresentOp, QueryReply, ShellFrame, ShellNames,
    ShellRequest, SignalKind, Size, SourceId, TimerId, TrustDecision,
};
use zdeck_providers::CancelToken;
use zdeck_providers::atuin::AtuinProvider;
use zdeck_providers::carapace::CarapaceProvider;
use zdeck_providers::cobra::{CobraConfig, CobraProvider};
use zdeck_providers::discovery::{DiscoveryConfig, DiscoveryProvider, ProbeLauncher};
use zdeck_providers::files::FileWalkProvider;
use zdeck_providers::fs::{FilesystemProvider, PathCommandsProvider, PathDirectoryScanner};
use zdeck_providers::git::GitProvider;
use zdeck_providers::knowledge::shared_path::SharedPath;
use zdeck_providers::knowledge::{CommandKnowledgeIndex, CommandKnowledgeProvider};
use zdeck_providers::packages::PackagesProvider;
use zdeck_providers::plugin::{
    BuiltinPlugins, PluginConfig, PluginHost, PluginProvider, RepoPluginManager, SystemPluginHost,
    TrustStore, UserPluginWatcher,
};
use zdeck_providers::pool::ProviderPool;
use zdeck_providers::xray::XRayProvider;
use zdeck_providers::zoxide::ZoxideProvider;
use zdeck_pty::fifo::{create_fifo, open_fifo_rdwr};
use zdeck_pty::guard::TerminalGuard;
use zdeck_pty::host::{PtyHost, SpawnConfig};
use zdeck_pty::signals::{SignalBridge, ignore_sigtstp};
use zdeck_shell::codec::{CodecError, decode_frame, encode_bash_request, encode_request};
use zdeck_shell::runtime::RuntimeDir;
use zdeck_shell::script::BOOTSTRAP_GUARD_ENV;
use zdeck_shell::{ResolvedShell, ShellKind};
use zdeck_tui::{Presenter, Theme};

use crate::config::{self, FileConfig};
use crate::config_write::{ConfigPatch, StatusBarPatch, save_config_updates};
use crate::shell::{ShellFlag, resolve_session_shell};
use crate::statusbar;
use crate::theme_watch::{self, LiveTheme, ReloadSource, ThemeReloader};

/// Number of provider worker threads.
///
/// Discovery queries wait for a cold `--help` probe, up to
/// [`zdeck_providers::discovery::PROBE_TIMEOUT`] plus
/// [`zdeck_providers::discovery::QUERY_WAIT_MARGIN`]. The deck sends
/// Discovery one `Complete` and one `CommandInfo` per typing generation, both
/// waiting for the same probe, so two workers may be busy. The other four keep
/// Git, the filesystem, and the other fast providers as responsive as before
/// discovery existed. Probes run on their own threads, and a query cancelled
/// by the next keystroke stops waiting, so stale waits do not pile up.
const PROVIDER_WORKERS: usize = 6;

/// Read buffer size for the stdin, PTY, and FIFO reader threads.
const READ_CHUNK: usize = 8192;

/// Upper bound on buffered, undecoded response FIFO bytes before resynchronizing.
const MAX_FIFO_BUFFER: usize = 8 * 1024 * 1024;

/// Number of random bytes in a session nonce (128 bits).
const NONCE_BYTES: usize = 16;

/// Capacity of the reactor channel, in messages (at most `READ_CHUNK` bytes each for PTY
/// output, so about 2 MiB of buffered output).
const REACTOR_QUEUE: usize = 256;

/// Capacity of the request FIFO writer queue, in encoded frames.
const REQUEST_QUEUE: usize = 64;

/// How often the reactor checks whether the shell exited without closing the PTY.
const CHILD_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// After the shell exits, keep draining PTY output until it has been quiet this long.
const EXIT_QUIET: Duration = Duration::from_millis(80);

/// Upper bound on the drain after the shell exits, even if a disowned job keeps writing.
const EXIT_DRAIN_MAX: Duration = Duration::from_millis(500);

/// Written on every exit path: bracketed paste off, cursor visible, default SGR.
const RESTORE_FALLBACK: &[u8] = b"\x1b[?2004l\x1b[?25h\x1b[0m";

/// Options for an interactive session, parsed from the command line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// Launch the shell as a login shell.
    pub login: bool,
    /// Bypass the local zdeck run log.
    pub private: bool,
    /// Transparent passthrough to the plain shell without any `zdeck` hooks.
    pub native: bool,
    /// Shell chosen with `--shell`, `--zsh`, or `--bash`.
    pub shell: Option<ShellFlag>,
    /// Custom config file path.
    pub config_path: Option<PathBuf>,
    /// Theme preset name or theme file path that overrides the config file's `theme`.
    pub theme: Option<String>,
}

/// Message delivered to the main reactor thread.
#[derive(Debug)]
enum ReactorMsg {
    /// Event for the deck (or the native passthrough loop).
    Event(Event),
    /// Event produced by the background environment worker, stamped with the
    /// `SharedPath` generation it was computed from so stale updates are dropped.
    Environment {
        generation: u64,
        event: Event,
    },
    /// The PTY master reached EOF; the main thread reaps the child.
    PtyEof,
    /// The theme watcher loaded a new valid theme.
    ThemeReload(ReloadSource, Theme),
    /// The plugin watcher reloaded user plugins (keeping built-ins and repo layer intact).
    PluginReload(Arc<PluginProvider>, PluginStatus),
    Widgets(statusbar::Update),
    Inspection(Box<inspector::Reply>),
}

/// Generates a fresh 128-bit session nonce as 32 lowercase hex characters.
///
/// The nonce is read from `/dev/urandom`. It is templated into the private shim
/// `.zshrc` and never exported into the child environment.
///
/// # Errors
/// Returns an `io::Error` if `/dev/urandom` cannot be read.
pub fn generate_nonce() -> io::Result<String> {
    let mut bytes = [0_u8; NONCE_BYTES];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(hex_encode(&bytes))
}

/// Encodes `bytes` as lowercase hex.
fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().fold(
        String::with_capacity(bytes.len().saturating_mul(2)),
        |mut out, byte| {
            // Writing into a `String` cannot fail.
            let _ = write!(out, "{byte:02x}");
            out
        },
    )
}

/// Returns `true` when `SSH_CONNECTION` or `SSH_TTY` is set to a non-empty value.
fn is_ssh_session() -> bool {
    ["SSH_CONNECTION", "SSH_TTY"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

/// Converts a shell exit code into a process [`ExitCode`], wrapping like a POSIX status.
fn exit_code_from(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code.rem_euclid(256)).unwrap_or(1))
}

/// Returns `now + after`, saturating at `now` if the clock cannot represent the sum.
fn later(now: Instant, after: Duration) -> Instant {
    now.checked_add(after).unwrap_or(now)
}

/// Runs an interactive `zdeck` session, or a native passthrough with `options.native`.
pub fn run_interactive(options: &Options) -> ExitCode {
    run_with_draft(options, None)
}

/// Daily startup must distinguish an ordinary nonzero shell exit from a launcher failure.
pub fn run_daily(options: &Options) -> ExitCode {
    match run(options, None) {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("zdeck: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Runs an interactive session with `draft` placed in the editor for review.
/// The draft is never submitted on its own.
pub fn run_with_draft(options: &Options, draft: Option<&str>) -> ExitCode {
    match run(options, draft) {
        Ok(code) => exit_code_from(code),
        Err(error) => {
            eprintln!("zdeck: {error}");
            ExitCode::FAILURE
        }
    }
}

fn session_config(file_cfg: &FileConfig, kind: ShellKind, nonce: &str) -> zdeck_core::DeckConfig {
    let mut deck_config = file_cfg.to_deck_config(config::omarchy_available());
    deck_config.status_bar.shell = match kind {
        ShellKind::Zsh => "zsh",
        ShellKind::Bash => "bash",
    }
    .into();
    if kind == ShellKind::Bash {
        deck_config.set_bash_traits();
    }
    nonce.clone_into(&mut deck_config.session_nonce);
    deck_config.is_ssh = is_ssh_session();
    deck_config.home = std::env::var("HOME").ok().filter(|home| !home.is_empty());
    // PTY startup can resolve a symlinked HOME (e.g. /var on macOS).
    // Only the status label uses the alternate spelling.
    deck_config.physical_home = deck_config.home.as_deref().and_then(|home| {
        let path = Path::new(home);
        if !path.is_absolute() {
            return None;
        }
        let resolved = path.canonicalize().ok()?;
        if resolved == path {
            return None;
        }
        resolved.to_str().map(str::to_owned)
    });
    deck_config
}

/// Prints config warnings, including skipped `[keys]` aliases, before the UI starts.
fn report_config_warnings(file_cfg: &FileConfig, warnings: [Option<String>; 2]) {
    for warning in warnings.into_iter().flatten() {
        eprintln!("zdeck: config: {warning}");
    }
    for issue in file_cfg.key_aliases().1 {
        eprintln!("zdeck: config: {issue}");
    }
}

/// Picker settle frames need truecolor accents and are off in low-distraction mode.
const fn picker_transitions(env: crate::config::ThemeEnv, low_distraction: bool) -> bool {
    env.truecolor && !env.no_color && !low_distraction
}

fn select_shell(
    options: &Options,
    file_cfg: &FileConfig,
) -> io::Result<(ResolvedShell, Option<String>)> {
    let env_shell = std::env::var("SHELL").ok();
    let (shell, shell_warning) = resolve_session_shell(
        options.shell.as_ref(),
        file_cfg.shell.as_deref(),
        env_shell.as_deref(),
    )
    .map_err(io::Error::other)?;
    // A bare fallback would search the current directory on a relative PATH.
    if shell.source == zdeck_shell::ShellSource::Default {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "No Bash or Zsh found. Set --shell to an absolute executable path.",
        ));
    }
    Ok((shell, shell_warning))
}

fn run(options: &Options, draft: Option<&str>) -> io::Result<i32> {
    if !io::stdin().is_terminal() {
        return Err(io::Error::other(
            "stdin is not a terminal; run zdeck from an interactive terminal (or try `zdeck doctor`)",
        ));
    }
    let (mut file_cfg, warning) = options
        .config_path
        .as_deref()
        .map_or_else(FileConfig::load_default, FileConfig::load_from);
    let (shell, shell_warning) = select_shell(options, &file_cfg)?;
    if options.native {
        return run_native(options, &shell);
    }

    let nonce = generate_nonce()?;
    if let Some(theme) = &options.theme {
        file_cfg.theme = Some(theme.clone());
    }
    report_config_warnings(&file_cfg, [warning, shell_warning]);
    let (journal, runs) = crate::history::Journal::start(&file_cfg, options.private);
    let mut deck_config = session_config(&file_cfg, shell.kind, &nonce);
    let env = crate::terminal::session_theme_env(&file_cfg);
    let spec = file_cfg.theme_spec().to_owned();
    // Take the reload baseline before loading, so a switch in between is not missed.
    let reloaders =
        theme_watch::session_reloaders(&spec, zdeck_tui::theme::default_omarchy_current_dir(), env);
    let theme = file_cfg.session_theme(env);
    let config_path = options
        .config_path
        .clone()
        .or_else(FileConfig::default_path);

    // Create both FIFOs and open our ends read-write before Zsh starts, so neither side
    // ever blocks on open order.
    let runtime = RuntimeDir::create_for_shell(shell.kind, &nonce, options.login, create_fifo)?;
    let req_fifo = open_fifo_rdwr(runtime.req_fifo())?;
    let rsp_fifo = open_fifo_rdwr(runtime.rsp_fifo())?;

    let (tx, rx) = mpsc::sync_channel::<ReactorMsg>(REACTOR_QUEUE);
    let session = Session::start(options, &shell, Some(&runtime), &tx)?;
    spawn_fifo_reader(rsp_fifo, tx.clone())?;
    let (req_tx, req_rx) = mpsc::sync_channel::<Vec<u8>>(REQUEST_QUEUE);
    spawn_writer("zdeck-req-fifo", req_fifo, req_rx)?;

    let services = Services::start(
        &file_cfg,
        config_path.as_deref(),
        &mut deck_config,
        tx.clone(),
    )?;
    spawn_theme_watcher(reloaders.clone(), tx);
    let position = deck_config.status_bar.position;
    let transitions = picker_transitions(env, deck_config.low_distraction);

    let size = session.size;
    let mut deck = Deck::new(deck_config, size);
    deck.restore_history(runs);
    deck.set_picker_transitions(transitions);
    deck.configure_workspace(options.private, file_cfg.history_exclude);
    if let Some(draft) = draft {
        deck.restore_draft(draft);
    }
    let reactor = Reactor {
        services,
        journal,
        deck,
        presenter: Presenter::new(theme.clone(), size),
        session,
        shell_kind: shell.kind,
        req_tx,
        timers: Timers::default(),
        exit: ExitWatch::new(Instant::now()),
        theme: ThemeState {
            position,
            live: LiveTheme::new(spec, theme, env),
            reloaders,
            config_path,
            last_mode: Mode::Booting,
            redraw: false,
        },
        pending_cwd: None,
    };
    let result = drive(reactor, &rx);
    // Report cleanup failures only when the session itself succeeded.
    let cleanup = runtime.cleanup();
    let code = result?;
    cleanup?;
    Ok(code)
}

/// Background workers of a deck session. All of them look tools up through one
/// [`SharedPath`], so they follow the `PATH` the hosted shell reports.
struct Services {
    /// Live directory, `$PATH`, and `$MANPATH` reported by the hosted shell.
    shared_path: SharedPath,
    pool: ProviderPool,
    /// Command descriptions, refreshed when `$PATH` or `$MANPATH` changes.
    knowledge: Arc<CommandKnowledgeIndex>,
    /// Checks for new commands and the output editor.
    environment: Environment,
    inspector: inspector::Inspector,
    status: statusbar::Controller,
    /// Commands for the repository plugin thread (`None` when plugins are disabled).
    repo_plugins: Option<Sender<PluginCmd>>,
}

impl Services {
    /// Starts every worker and records in `deck_config` what they offer.
    fn start(
        file_cfg: &FileConfig,
        config_path: Option<&Path>,
        deck_config: &mut zdeck_core::DeckConfig,
        tx: SyncSender<ReactorMsg>,
    ) -> io::Result<Self> {
        let shared_path = SharedPath::new();
        let (plugin_provider, repo_plugins) = build_plugins(file_cfg, &shared_path, &tx)?;
        deck_config.plugins_enabled = plugin_provider.is_active();
        deck_config.task_picker_enabled = plugin_provider.tasks_enabled();
        deck_config.task_prefixes = plugin_provider.task_prefixes();
        crate::editor::resolve_editor()
            .command_name()
            .unwrap_or_default()
            .clone_into(&mut deck_config.output_editor);

        let (provider_tx, provider_rx) = mpsc::channel::<QueryReply>();
        let (pool, knowledge) = build_provider_pool(
            file_cfg,
            deck_config,
            &shared_path,
            plugin_provider,
            provider_tx,
        );
        spawn_forwarder("zdeck-providers-fwd", provider_rx, tx.clone(), |reply| {
            ReactorMsg::Event(Event::Query(reply))
        })?;
        let environment = Environment::spawn(
            shared_path.clone(),
            Arc::clone(&knowledge),
            deck_config.output_editor.clone(),
            tx.clone(),
        )?;
        let parsers = config_path
            .and_then(Path::parent)
            .filter(|p| p.is_absolute() && file_cfg.plugins.enabled.unwrap_or(true))
            .map(|p| p.join("diagnostics"));
        let inspector = inspector::Inspector::spawn(
            tx.clone(),
            parsers,
            file_cfg.plugin_config(),
            shared_path.clone(),
        )?;
        let status =
            statusbar::Controller::new(file_cfg, config_path, shared_path.clone(), move |update| {
                tx.send(ReactorMsg::Widgets(update)).is_ok()
            });
        Ok(Self {
            shared_path,
            pool,
            knowledge,
            environment,
            inspector,
            status,
            repo_plugins,
        })
    }
}

fn drive(mut reactor: Reactor, rx: &Receiver<ReactorMsg>) -> io::Result<i32> {
    // Arm `BOOT_TIMEOUT` at launch rather than on the first event.
    let result = match reactor.start() {
        Ok(Some(code)) => Ok(code),
        Ok(None) => pump(rx, &mut reactor),
        Err(error) => Err(error),
    };
    reactor.restore_terminal();
    reactor.shutdown();
    drop(reactor);
    result
}

/// Loads user plugins and, unless plugins are disabled, starts the repository
/// plugin thread whose approved plugins join the provider's repo layer.
fn build_plugins(
    file_cfg: &FileConfig,
    shared_path: &SharedPath,
    tx: &SyncSender<ReactorMsg>,
) -> io::Result<(PluginProvider, Option<Sender<PluginCmd>>)> {
    let plugin_config = file_cfg.plugin_config();
    let host: Arc<dyn PluginHost> =
        Arc::new(SystemPluginHost::new().with_shared_path(shared_path.clone()));
    let shared_builtins = Arc::new(BuiltinPlugins::new());
    let mut watcher = UserPluginWatcher::new().with_shared_builtins(Arc::clone(&shared_builtins));
    let initial = watcher.reload_if_changed(&plugin_config, &host);
    let plugin_provider = initial.map_or_else(
        || PluginProvider::from_config_with_host(&plugin_config, Arc::clone(&host)),
        |outcome| outcome.provider,
    );
    if !plugin_config.enabled {
        return Ok((plugin_provider, None));
    }
    let base_active = plugin_provider.is_active();
    let base_loaded = plugin_provider.len();
    let mut manager = RepoPluginManager::new(
        TrustStore::open_default(),
        plugin_config.cache_dir.clone(),
        plugin_config.limits,
    );
    if file_cfg.plugins.allow_capabilities.is_some() {
        manager = manager.with_user_policy(&plugin_config.policy);
    }
    let plugin_provider = plugin_provider.with_repo_layer(manager.layer());
    let repo_plugins = spawn_repo_plugins(
        manager,
        watcher,
        plugin_config,
        host,
        base_active,
        base_loaded,
        tx.clone(),
    )?;
    Ok((plugin_provider, Some(repo_plugins)))
}

/// Creates the async provider worker pool and registers every built-in and plugin provider.
///
/// Also returns the command knowledge index, which the reactor keeps in step with
/// the shell's `PATH`.
fn build_provider_pool(
    file_cfg: &FileConfig,
    deck_config: &zdeck_core::DeckConfig,
    shared_path: &SharedPath,
    plugin_provider: PluginProvider,
    provider_tx: mpsc::Sender<QueryReply>,
) -> (ProviderPool, Arc<CommandKnowledgeIndex>) {
    let home_dir = deck_config.home.as_deref().map(PathBuf::from);
    let knowledge = CommandKnowledgeIndex::new(shared_path.clone(), home_dir.clone());
    if deck_config.command_knowledge {
        knowledge.warm_or_refresh_background();
    }

    let mut pool = ProviderPool::new(PROVIDER_WORKERS, provider_tx);
    pool.register(Arc::new(
        CarapaceProvider::new().with_shared_path(shared_path.clone()),
    ));
    pool.register(Arc::new(FilesystemProvider::new()));
    pool.register(Arc::new(PathCommandsProvider::with_live_knowledge(
        shared_path.clone(),
        home_dir,
        Arc::clone(&knowledge),
    )));
    if deck_config.command_knowledge {
        pool.register(Arc::new(CommandKnowledgeProvider::new(Arc::clone(
            &knowledge,
        ))));
    }
    pool.register(Arc::new(
        ZoxideProvider::new().with_shared_path(shared_path.clone()),
    ));
    pool.register(Arc::new(
        AtuinProvider::new().with_shared_path(shared_path.clone()),
    ));
    pool.register(Arc::new(
        GitProvider::new().with_shared_path(shared_path.clone()),
    ));
    pool.register(Arc::new(
        FileWalkProvider::new().with_shared_path(shared_path.clone()),
    ));
    pool.register(Arc::new(
        PackagesProvider::new().with_shared_path(shared_path.clone()),
    ));
    let cobra = CobraProvider::with_config(CobraConfig {
        mode: file_cfg.cobra_mode(),
        ..CobraConfig::default()
    });
    pool.register(Arc::new(cobra.with_shared_path(shared_path.clone())));
    pool.register(Arc::new(
        DiscoveryProvider::new(discovery_config(deck_config.command_discovery))
            .with_shared_path(shared_path.clone()),
    ));
    pool.register(Arc::new(XRayProvider::new()));
    pool.register(Arc::new(plugin_provider));
    (pool, knowledge)
}

/// Settings for `--help` discovery: probes run through this binary's sandbox
/// helper and are cached under the zdeck cache directory.
///
/// Discovery stays off when no trustworthy helper executable is found,
/// because probes are never started without the sandbox.
fn discovery_config(enabled: bool) -> DiscoveryConfig {
    let cache_dir = zdeck_providers::cobra::cache::default_cache_dir();
    match probe_helper() {
        Some(helper) => DiscoveryConfig {
            enabled,
            cache_dir,
            launcher: ProbeLauncher::Sandboxed { helper },
            ..DiscoveryConfig::default()
        },
        None => DiscoveryConfig {
            enabled: false,
            cache_dir,
            ..DiscoveryConfig::default()
        },
    }
}

/// The executable that sandboxes every help probe: the running `zdeck` image.
///
/// Every probe executes this path, so it must keep naming this binary. On
/// Linux, `/proc/self/exe` does: nobody can retarget it, and it still runs
/// after a package upgrade replaced or removed the file. Elsewhere the stable
/// `$PATH` link (Homebrew deletes `Cellar/zdeck/<version>` on upgrade) or the
/// executable itself is used, but only if it passes the trust checks probed
/// commands pass and still resolves to the running executable.
fn probe_helper() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let image = Path::new("/proc/self/exe");
        if image.exists() {
            return Some(image.to_path_buf());
        }
    }
    let exe = std::env::current_exe().ok()?;
    let stable = crate::daily::resolve_stable_bin(&exe, std::env::var_os("PATH").as_deref());
    [stable, exe.clone()]
        .into_iter()
        .find(|candidate| is_trusted_helper(candidate, &exe))
}

/// Whether `candidate` is the running executable `exe`, in a directory and
/// file owned by root or the user and writable by nobody else.
///
/// The workspace check sees the temporary directory, where other users may
/// plant files, so a helper inside it is refused too.
fn is_trusted_helper(candidate: &Path, exe: &Path) -> bool {
    let (Some(dir), Some(name), Ok(running)) = (
        candidate.parent(),
        candidate.file_name().and_then(|name| name.to_str()),
        exe.canonicalize(),
    ) else {
        return false;
    };
    zdeck_providers::cobra::trust::resolve_trusted_in(
        name,
        &[dir.to_path_buf()],
        &std::env::temp_dir(),
        zdeck_providers::cobra::trust::current_uid(),
    )
    .is_ok_and(|trusted| trusted.path == running)
}

/// Starts the background theme watcher, if this platform has one.
///
/// Failure is not fatal: prompt-boundary polling still reloads themes.
fn spawn_theme_watcher(reloaders: Vec<ThemeReloader>, tx: SyncSender<ReactorMsg>) {
    let _ = theme_watch::spawn_watcher(reloaders, move |source, theme| {
        tx.send(ReactorMsg::ThemeReload(source, theme)).is_ok()
    });
}

/// Persists a committed theme to `config.toml` on a short-lived thread.
///
/// Best effort: a read-only or broken config never disturbs the session, and the
/// reactor never waits on the file system.
fn persist_theme(path: Option<PathBuf>, changes: ConfigPatch) {
    let Some(path) = path else {
        return;
    };
    let _ = thread::Builder::new()
        .name("zdeck-config-save".to_owned())
        .spawn(move || {
            // Never shadow a user's Morrow config with a new TOML file.
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mr"))
                || (!path.exists() && path.with_extension("mr").exists())
            {
                return;
            }
            let _ = save_config_updates(&path, &changes);
        });
}

/// Theme bookkeeping owned by the reactor.
struct ThemeState {
    position: zdeck_core::StatusPosition,
    /// Committed theme, previews, and stashed reloads.
    live: LiveTheme,
    /// Prompt-boundary pollers (the fallback to the background watcher).
    reloaders: Vec<ThemeReloader>,
    /// Config file that `F2` commits are saved to.
    config_path: Option<PathBuf>,
    /// Deck mode after the previous batch of effects.
    last_mode: Mode,
    /// The presenter theme changed and no draw has shown it yet.
    redraw: bool,
}

/// OS-level session resources shared by deck and native mode.
struct Session {
    pty: PtyHost,
    pty_tx: Sender<Vec<u8>>,
    size: Size,
    // Field order matters: the signal bridge stops before the terminal is restored.
    _signals: SignalBridge,
    guard: TerminalGuard,
}

impl Session {
    /// Enters raw mode, installs signal forwarding, spawns the shell, and starts the stdin
    /// and PTY reader threads and the PTY writer thread.
    fn start(
        options: &Options,
        shell: &ResolvedShell,
        runtime: Option<&RuntimeDir>,
        tx: &SyncSender<ReactorMsg>,
    ) -> io::Result<Self> {
        let guard = TerminalGuard::enter_raw_mode()?;
        ignore_sigtstp()?;
        let (signal_tx, signal_rx) = mpsc::channel::<SignalKind>();
        let signals = SignalBridge::start(signal_tx)?;
        spawn_forwarder("zdeck-signals-fwd", signal_rx, tx.clone(), |kind| {
            ReactorMsg::Event(Event::Signal(kind))
        })?;
        let size = TerminalGuard::query_size().unwrap_or_default();

        let pty = PtyHost::spawn(&spawn_config(options, shell, runtime, size))?;
        let (pty_tx, pty_rx) = mpsc::channel::<Vec<u8>>();
        spawn_writer("zdeck-pty-writer", pty.take_writer()?, pty_rx)?;
        spawn_stdin_reader(tx.clone())?;
        spawn_pty_reader(pty.take_reader()?, tx.clone())?;
        Ok(Self {
            pty,
            pty_tx,
            size,
            _signals: signals,
            guard,
        })
    }

    /// Queues `bytes` for the PTY master.
    ///
    /// The PTY writer thread does the blocking write, so the main thread keeps draining
    /// output even when the child stops reading input. A send only fails once the writer
    /// stopped because the shell is gone, and the PTY reader then reports EOF.
    fn write_pty(&self, bytes: Vec<u8>) {
        let _ = self.pty_tx.send(bytes);
    }

    /// Reaps the child after PTY EOF.
    fn reap(&mut self) -> Option<i32> {
        self.pty.wait().ok()
    }

    /// Hangs up the child if it is still running.
    fn hang_up(&mut self) {
        if matches!(self.pty.try_wait(), Ok(None)) {
            // Best effort: the child may exit between the poll and the signal.
            let _ = self.pty.kill();
        }
    }
}

/// Builds the PTY spawn configuration for `shell`; `runtime` is `None` in `--native` mode.
fn spawn_config(
    options: &Options,
    shell: &ResolvedShell,
    runtime: Option<&RuntimeDir>,
    size: Size,
) -> SpawnConfig {
    let cwd = std::env::current_dir().ok();
    let mut spawn = match shell.kind {
        ShellKind::Zsh => SpawnConfig {
            zsh_path: shell.path.clone(),
            size,
            zdot_dir: runtime.map(|dir| dir.zdot_dir().to_path_buf()),
            user_zdot_dir: std::env::var("ZDOTDIR").ok().filter(|dir| !dir.is_empty()),
            login: options.login,
            cwd,
            ..SpawnConfig::default()
        },
        ShellKind::Bash => SpawnConfig::for_bash(
            shell.path.clone(),
            runtime.map(RuntimeDir::bash_rcfile),
            options.login,
            size,
            cwd,
        ),
    };
    // Explicit launches, including --native, source the same startup files.
    spawn
        .extra_env
        .push((crate::daily::ACTIVE_ENV.into(), "1".into()));
    // Only the shims unset the guard again, so a native shell must not get it: it
    // would keep every later `zdeck` in that shell from starting.
    if runtime.is_some() {
        spawn
            .extra_env
            .push((BOOTSTRAP_GUARD_ENV.into(), "1".into()));
    }
    spawn
}

/// Writes `bytes` to the outer terminal and flushes. The main thread is the only writer.
fn write_terminal(bytes: &[u8]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(bytes)?;
    out.flush()
}

/// Queues `request` for the request FIFO writer thread, then wakes the shell's RPC handler.
///
/// Zsh gets length-prefixed frames and [`zdeck_shell::RPC_TRIGGER`]. Bash gets
/// NUL-terminated frames and [`zdeck_shell::BASH_SUBMIT_TRIGGER`] for `Submit`
/// or [`zdeck_shell::BASH_RPC_TRIGGER`] for everything else. Bash never receives
/// `Abort`: the deck interrupts a Bash continuation with a raw `Ctrl-C` instead.
///
/// The frame is never written on the calling thread. A frame larger than the pipe buffer
/// (64 KiB on Linux) only drains once Zsh reacts to the trigger, so writing it before
/// sending the trigger would block the reactor forever. Instead the writer thread
/// writes the frame while Zsh, woken by the trigger, reads it concurrently.
///
/// # Errors
/// Returns an error when the request FIFO writer thread has stopped.
fn send_shell(
    request: &ShellRequest,
    kind: ShellKind,
    req_tx: &SyncSender<Vec<u8>>,
    pty_tx: &Sender<Vec<u8>>,
) -> io::Result<()> {
    let (frame, trigger) = match (kind, request) {
        (ShellKind::Zsh, _) => (encode_request(request), zdeck_shell::RPC_TRIGGER),
        (ShellKind::Bash, ShellRequest::Abort) => return Ok(()),
        (ShellKind::Bash, ShellRequest::Submit { .. }) => (
            encode_bash_request(0, request),
            zdeck_shell::BASH_SUBMIT_TRIGGER,
        ),
        (ShellKind::Bash, _) => (
            encode_bash_request(0, request),
            zdeck_shell::BASH_RPC_TRIGGER,
        ),
    };
    req_tx
        .send(frame)
        .map_err(|_| io::Error::other("request FIFO writer stopped"))?;
    // A failed send means the shell is gone; the PTY reader then reports EOF.
    let _ = pty_tx.send(trigger.to_vec());
    Ok(())
}

/// Main-thread side of the reactor loop driven by [`pump`].
trait LoopHandler {
    /// Earliest instant at which [`LoopHandler::on_tick`] has work to do, if any.
    fn deadline(&self) -> Option<Instant>;

    /// Handles one message from the reactor channel. `Some(code)` ends the loop.
    fn on_msg(&mut self, msg: ReactorMsg) -> io::Result<Option<i32>>;

    /// Runs all time-driven work due at `now`. `Some(code)` ends the loop.
    fn on_tick(&mut self, now: Instant) -> io::Result<Option<i32>>;
}

/// Runs `handler` until it returns an exit code.
///
/// Each iteration waits for at most one message (or the next deadline), handles it, and
/// then always runs [`LoopHandler::on_tick`]. Timers are therefore checked even when the
/// channel never runs dry, so a PTY output flood cannot starve them.
fn pump(rx: &Receiver<ReactorMsg>, handler: &mut impl LoopHandler) -> io::Result<i32> {
    let closed = || io::Error::other("all reactor inputs closed unexpectedly");
    loop {
        let msg = match handler.deadline() {
            Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return Err(closed()),
            },
            None => Some(rx.recv().map_err(|_| closed())?),
        };
        if let Some(msg) = msg
            && let Some(code) = handler.on_msg(msg)?
        {
            return Ok(code);
        }
        if let Some(code) = handler.on_tick(Instant::now())? {
            return Ok(code);
        }
    }
}

/// Logical timer deadlines requested by the deck.
#[derive(Debug, Default)]
struct Timers {
    at: BTreeMap<TimerId, Instant>,
}

impl Timers {
    /// Arms (or re-arms) `id` to fire `after` from `now`. A deadline the clock cannot
    /// represent never fires.
    fn set(&mut self, id: TimerId, now: Instant, after: Duration) {
        match now.checked_add(after) {
            Some(at) => {
                self.at.insert(id, at);
            }
            None => {
                self.at.remove(&id);
            }
        }
    }

    fn cancel(&mut self, id: TimerId) {
        self.at.remove(&id);
    }

    /// Returns the earliest armed deadline.
    fn next_deadline(&self) -> Option<Instant> {
        self.at.values().min().copied()
    }

    /// Removes and returns the earliest timer due at `now`.
    ///
    /// Popping one at a time means a timer cancelled while an earlier one fires is
    /// never delivered.
    fn pop_due(&mut self, now: Instant) -> Option<TimerId> {
        let (id, _) = self
            .at
            .iter()
            .filter(|(_, at)| **at <= now)
            .min_by_key(|(_, at)| **at)?;
        let id = *id;
        self.at.remove(&id);
        Some(id)
    }
}

/// Detects shell exit independently of PTY EOF.
///
/// A disowned background job (`sleep 2 &!`) keeps the PTY slave open after Zsh exits,
/// so EOF may never arrive. The reactor polls the child; once it has exited, remaining
/// PTY output drains until it has been quiet for [`EXIT_QUIET`] (at most
/// [`EXIT_DRAIN_MAX`]), and then the session ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExitWatch {
    /// The child was running at the last poll.
    Running {
        /// When to poll the child next.
        next_poll: Instant,
    },
    /// The child exited; draining trailing PTY output.
    Draining {
        /// Child exit code.
        code: i32,
        /// Report once output has been quiet until here.
        quiet_until: Instant,
        /// Report at the latest here.
        hard_until: Instant,
    },
    /// Exit was reported; nothing more to do.
    Reported,
}

impl ExitWatch {
    fn new(now: Instant) -> Self {
        Self::Running {
            next_poll: later(now, CHILD_POLL_INTERVAL),
        }
    }

    /// Returns when [`ExitWatch::on_tick`] next has work to do.
    fn deadline(&self) -> Option<Instant> {
        match *self {
            Self::Running { next_poll } => Some(next_poll),
            Self::Draining {
                quiet_until,
                hard_until,
                ..
            } => Some(quiet_until.min(hard_until)),
            Self::Reported => None,
        }
    }

    /// Records PTY output at `now`, extending the drain window after exit.
    fn on_output(&mut self, now: Instant) {
        if let Self::Draining { quiet_until, .. } = self {
            *quiet_until = later(now, EXIT_QUIET);
        }
    }

    /// Polls the child with `try_wait` when due. Returns the exit code exactly once,
    /// when the drain window after exit has elapsed.
    fn on_tick(
        &mut self,
        now: Instant,
        try_wait: impl FnOnce() -> io::Result<Option<i32>>,
    ) -> Option<i32> {
        match *self {
            Self::Running { next_poll } if now >= next_poll => {
                *self = match try_wait() {
                    Ok(Some(code)) => Self::Draining {
                        code,
                        quiet_until: later(now, EXIT_QUIET),
                        hard_until: later(now, EXIT_DRAIN_MAX),
                    },
                    // Still running, or a transient polling error: try again later.
                    Ok(None) | Err(_) => Self::new(now),
                };
                None
            }
            Self::Draining {
                code,
                quiet_until,
                hard_until,
            } if now >= quiet_until.min(hard_until) => {
                *self = Self::Reported;
                Some(code)
            }
            _ => None,
        }
    }

    /// Marks the exit as reported (PTY EOF arrived) and returns the code if the child
    /// was already seen exiting.
    const fn take_code(&mut self) -> Option<i32> {
        let code = match *self {
            Self::Draining { code, .. } => Some(code),
            Self::Running { .. } | Self::Reported => None,
        };
        *self = Self::Reported;
        code
    }
}

/// Deck-mode reactor state owned by the main thread.
struct Reactor {
    services: Services,
    journal: Option<crate::history::Journal>,
    deck: Deck,
    presenter: Presenter,
    session: Session,
    shell_kind: ShellKind,
    req_tx: SyncSender<Vec<u8>>,
    timers: Timers,
    exit: ExitWatch,
    theme: ThemeState,
    /// Working directory held until the matching `Names` frame arrives so
    /// `SharedPath` never pairs the new `cwd` with the previous repo's `$PATH`.
    pending_cwd: Option<String>,
}

impl Reactor {
    /// Starts the deck (arming its boot timer) and executes the initial effects.
    fn start(&mut self) -> io::Result<Option<i32>> {
        let mut effects = Vec::new();
        self.deck.start(&mut effects);
        self.execute_all(effects)
    }

    /// Feeds `event` into the deck and executes every resulting effect in order.
    fn dispatch(&mut self, event: Event) -> io::Result<Option<i32>> {
        if let Event::Shell(frame) = &event {
            self.follow_shell(frame);
        }
        let mut effects = Vec::new();
        self.deck.handle(event, &mut effects);
        if let (Some(journal), Some(entry)) =
            (&mut self.journal, self.deck.take_completed_history())
        {
            journal.record(entry);
        }
        self.execute_all(effects)
    }

    /// Passes the directory and environment the shell reported on to every tool lookup.
    ///
    /// Runs before the deck handles the frame, so the queries it starts already see
    /// them. When `State` carries a new `names_stamp`, the working directory waits
    /// until the matching `Names` frame arrives so both publish together in one
    /// snapshot. Anything slow happens on background threads.
    fn follow_shell(&mut self, frame: &ShellFrame) {
        match frame {
            ShellFrame::State(meta) => {
                if self.deck.names_stamp_received() == Some(meta.names_stamp) {
                    self.pending_cwd = None;
                    self.services.shared_path.update_cwd(&meta.cwd);
                } else {
                    self.pending_cwd = Some(meta.cwd.clone());
                }
            }
            ShellFrame::Names(names) => {
                let pending_cwd = self.pending_cwd.take();
                report_path(&self.services.shared_path, names, pending_cwd.as_deref());
                if self.deck.config().command_knowledge {
                    self.services.knowledge.warm_or_refresh_background();
                }
                self.services.environment.names_reported(names);
            }
            _ => {}
        }
    }

    /// Executes `effects` in order and returns the first requested exit code.
    ///
    /// Effects after an `Exit` still run so the deck can emit trailing terminal restore
    /// bytes.
    fn execute_all(&mut self, effects: Vec<Effect>) -> io::Result<Option<i32>> {
        let mut exit = None;
        for effect in effects {
            if let Some(code) = self.execute(effect)? {
                exit.get_or_insert(code);
            }
        }
        self.after_effects()?;
        Ok(exit)
    }

    /// Applies theme work that waits for the prompt, then redraws once if a theme
    /// change has not been drawn yet. Nothing is drawn outside `Mode::Prompt`, so
    /// running command output is never touched (I4).
    fn after_effects(&mut self) -> io::Result<()> {
        let mode = self.deck.mode();
        let entered_prompt = mode == Mode::Prompt && self.theme.last_mode != Mode::Prompt;
        self.theme.last_mode = mode;
        if !self.deck.names_pending() {
            self.services.status.sync(&self.deck);
            let mut feedback = Vec::new();
            self.services.inspector.sync(&mut self.deck, &mut feedback);
            for effect in feedback {
                self.execute(effect)?;
            }
        }
        if entered_prompt {
            // The command that just finished may have installed or removed tools.
            self.services.environment.check_path();
            self.services.inspector.poll_jobs(&self.deck);
            for index in 0..self.theme.reloaders.len() {
                let Some(reloader) = self.theme.reloaders.get_mut(index) else {
                    continue;
                };
                let source = reloader.target().source();
                if let Some(theme) = reloader.poll_if_changed() {
                    self.reload_theme(&source, theme);
                }
            }
            if let Some(theme) = self.theme.live.take_pending() {
                self.set_theme(theme);
            }
            self.send_plugin_cmd(PluginCmd::PollUser);
        }
        if self.theme.redraw && mode == Mode::Prompt {
            self.present(&PresentOp::Draw)?;
        }
        Ok(())
    }

    /// Hands the presenter a new theme and marks it for a redraw.
    fn set_theme(&mut self, theme: Theme) {
        if *self.presenter.theme() != theme {
            self.presenter.set_theme(theme);
            self.theme.redraw = true;
        }
    }

    /// Applies a reloaded theme now (at the prompt) or stashes it for later.
    fn reload_theme(&mut self, source: &ReloadSource, theme: Theme) {
        let prompt = self.deck.mode() == Mode::Prompt;
        if let Some(theme) = self.theme.live.on_reload(source, theme, prompt) {
            self.set_theme(theme);
        }
    }

    /// Executes the `F2` theme picker effects.
    fn theme_effect(&mut self, effect: Effect) {
        match effect {
            Effect::PreviewTheme(name) => {
                if let Some(theme) = self.theme.live.preview(&name) {
                    self.set_theme(theme);
                }
            }
            Effect::CommitTheme(name) => {
                let (theme, persist) = self.theme.live.commit(&name);
                self.set_theme(theme);
                let position = self.deck.config().status_bar.position;
                let changed = position != self.theme.position;
                if persist || changed {
                    self.theme.position = position;
                    let mut patch = if persist {
                        ConfigPatch::theme(name)
                    } else {
                        ConfigPatch::default()
                    };
                    if changed {
                        patch.statusbar = Some(StatusBarPatch {
                            position: Some(position.name().to_owned()),
                            ..StatusBarPatch::default()
                        });
                    }
                    persist_theme(self.theme.config_path.clone(), patch);
                }
            }
            Effect::RevertTheme => {
                let theme = self.theme.live.revert();
                self.set_theme(theme);
            }
            _ => {}
        }
    }

    fn execute(&mut self, effect: Effect) -> io::Result<Option<i32>> {
        match effect {
            Effect::WriteTerminal(bytes) => write_terminal(&bytes)?,
            Effect::WritePty(bytes) => self.session.write_pty(bytes),
            Effect::SendShell(request) => {
                send_shell(
                    &request,
                    self.shell_kind,
                    &self.req_tx,
                    &self.session.pty_tx,
                )?;
            }
            Effect::ResizePty(size) => {
                self.presenter.set_size(size);
                self.session.pty.resize(size)?;
            }
            Effect::Present(op) => self.present(&op)?,
            Effect::StartQuery(request) => self.services.pool.submit(request),
            Effect::CancelQueries { before } => self.services.pool.cancel_before(before),
            Effect::CancelSource(source) => self.services.pool.cancel_source(source),
            Effect::PreviewTheme(_) | Effect::CommitTheme(_) | Effect::RevertTheme => {
                self.theme_effect(effect);
            }
            Effect::SetTimer { id, after } => {
                self.timers
                    .set(id, Instant::now(), Duration::from_micros(after.0));
            }
            Effect::CancelTimer(id) => self.timers.cancel(id),
            Effect::SyncPlugins { cwd } => self.send_plugin_cmd(PluginCmd::Sync(cwd)),
            Effect::ResolvePluginTrust { id, decision } => {
                self.send_plugin_cmd(PluginCmd::Resolve { id, decision });
            }
            Effect::Exit { code } => return Ok(Some(code)),
        }
        Ok(None)
    }

    /// Hands a plugin command to the repository plugin thread, if it runs.
    fn send_plugin_cmd(&self, cmd: PluginCmd) {
        if let Some(tx) = &self.services.repo_plugins {
            // A stopped thread only means repo plugins stay as they are.
            let _ = tx.send(cmd);
        }
    }

    fn present(&mut self, op: &PresentOp) -> io::Result<()> {
        if matches!(
            op,
            PresentOp::Open { .. } | PresentOp::Draw | PresentOp::Grow { .. }
        ) && self.deck.mode() == Mode::Prompt
        {
            self.theme.redraw = false;
        }
        self.presenter.set_size(self.deck.size());
        let mut buf = Vec::new();
        self.presenter.apply(op, self.deck.view(), &mut buf)?;
        if buf.is_empty() {
            return Ok(());
        }
        write_terminal(&buf)
    }

    /// Resets any terminal mode a foreground program left active (for example the
    /// alternate screen after `SIGTERM` during `vim`), shows the cursor, and resets
    /// SGR. Runs on every exit path, including errors, before the guard restores the
    /// saved termios.
    fn restore_terminal(&self) {
        let mut modes = self.deck.terminal_modes();
        let mut bytes = modes.reset_leaked_modes();
        bytes.extend_from_slice(RESTORE_FALLBACK);
        // Best effort: the terminal itself may be the thing that failed.
        let _ = write_terminal(&bytes);
    }

    /// Cancels in-flight queries and hangs up a still-running shell.
    fn shutdown(&mut self) {
        self.services
            .pool
            .cancel_before(zdeck_core::Generation(u64::MAX));
        self.session.hang_up();
        if let Some(journal) = self.journal.take() {
            journal.finish();
        }
    }
}

impl LoopHandler for Reactor {
    fn deadline(&self) -> Option<Instant> {
        match (self.timers.next_deadline(), self.exit.deadline()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn on_msg(&mut self, msg: ReactorMsg) -> io::Result<Option<i32>> {
        match msg {
            ReactorMsg::PtyEof => {
                let exit_code = self.exit.take_code().or_else(|| self.session.reap());
                self.dispatch(Event::PtyClosed { exit_code })
            }
            ReactorMsg::Event(Event::Signal(SignalKind::SigWinch)) => {
                let size = TerminalGuard::query_size()?;
                self.presenter.set_size(size);
                self.dispatch(Event::Resize(size))
            }
            ReactorMsg::Event(Event::Signal(SignalKind::SigCont)) => {
                self.session.guard.reenter_raw_mode()?;
                self.dispatch(Event::Signal(SignalKind::SigCont))
            }
            ReactorMsg::Event(Event::Pty(bytes)) => {
                self.exit.on_output(Instant::now());
                self.dispatch(Event::Pty(bytes))
            }
            ReactorMsg::Event(event) => self.dispatch(event),
            ReactorMsg::Environment { generation, event } => {
                if generation != self.services.shared_path.generation()
                    || self.services.environment.names_pending()
                {
                    return Ok(None);
                }
                self.dispatch(event)
            }
            ReactorMsg::Inspection(reply) => {
                let mut effects = Vec::new();
                match *reply {
                    inspector::Reply::Inspection(request, data) => {
                        self.deck.inspected(request, data, &mut effects);
                    }
                    inspector::Reply::JobNotice(text) => self.deck.job_notice(&text, &mut effects),
                    inspector::Reply::Saved(generation, ok) => {
                        self.deck.output_saved(generation, ok, &mut effects);
                    }
                }
                self.execute_all(effects)
            }
            ReactorMsg::Widgets(update) => {
                let mut effects = Vec::new();
                self.services
                    .status
                    .apply(update, &mut self.deck, &mut effects);
                self.execute_all(effects)
            }
            ReactorMsg::ThemeReload(source, theme) => {
                self.reload_theme(&source, theme);
                self.after_effects()?;
                Ok(None)
            }
            ReactorMsg::PluginReload(provider, status) => {
                self.deck
                    .set_task_providers(provider.tasks_enabled(), provider.task_prefixes());
                self.services.pool.register(provider);
                // Preserve an open picker’s snapshot. Cancelling its
                // single reply during a user plugin reload would strand the picker.
                if !self
                    .deck
                    .overlay()
                    .is_some_and(|overlay| overlay.kind() == zdeck_core::OverlayKind::Tasks)
                {
                    self.services.pool.cancel_source(SourceId::Plugin);
                }
                self.dispatch(Event::Plugins(status))
            }
        }
    }

    fn on_tick(&mut self, now: Instant) -> io::Result<Option<i32>> {
        while let Some(id) = self.timers.pop_due(now) {
            if let Some(code) = self.dispatch(Event::Timer(id))? {
                return Ok(Some(code));
            }
        }
        let pty = &mut self.session.pty;
        if let Some(code) = self.exit.on_tick(now, || pty.try_wait()) {
            return self.dispatch(Event::PtyClosed {
                exit_code: Some(code),
            });
        }
        Ok(None)
    }
}

/// Native passthrough state: no shim, no hooks, no deck.
struct Native {
    session: Session,
    /// Tracks modes the child sets on the outer terminal. The empty nonce never
    /// authenticates a marker, so every byte is plain output.
    scanner: PtyScanner,
    exit: ExitWatch,
}

impl Native {
    /// Resets modes the child left active, shows the cursor, and resets SGR.
    fn restore_terminal(&mut self) {
        let mut bytes = self.scanner.reset_leaked_modes();
        bytes.extend_from_slice(RESTORE_FALLBACK);
        // Best effort: the terminal itself may be the thing that failed.
        let _ = write_terminal(&bytes);
    }
}

impl LoopHandler for Native {
    fn deadline(&self) -> Option<Instant> {
        self.exit.deadline()
    }

    fn on_msg(&mut self, msg: ReactorMsg) -> io::Result<Option<i32>> {
        match msg {
            ReactorMsg::Event(Event::Stdin(bytes)) => self.session.write_pty(bytes),
            ReactorMsg::Event(Event::Pty(bytes)) => {
                self.exit.on_output(Instant::now());
                // Only the mode tracking matters; the raw bytes pass through unchanged.
                let _ = self.scanner.feed(&bytes);
                write_terminal(&bytes)?;
            }
            ReactorMsg::Event(Event::Signal(SignalKind::SigWinch)) => {
                let size = TerminalGuard::query_size()?;
                self.session.pty.resize(size)?;
            }
            ReactorMsg::Event(Event::Signal(SignalKind::SigCont)) => {
                self.session.guard.reenter_raw_mode()?;
            }
            ReactorMsg::Event(Event::Signal(SignalKind::SigTerm | SignalKind::SigHup)) => {
                self.session.hang_up();
            }
            ReactorMsg::PtyEof => {
                let code = self.exit.take_code().or_else(|| self.session.reap());
                return Ok(Some(code.unwrap_or(1)));
            }
            ReactorMsg::Event(_)
            | ReactorMsg::Environment { .. }
            | ReactorMsg::ThemeReload(..)
            | ReactorMsg::PluginReload(..)
            | ReactorMsg::Inspection(_)
            | ReactorMsg::Widgets(_) => {}
        }
        Ok(None)
    }

    fn on_tick(&mut self, now: Instant) -> io::Result<Option<i32>> {
        let pty = &mut self.session.pty;
        Ok(self.exit.on_tick(now, || pty.try_wait()))
    }
}

/// Runs a transparent raw passthrough to the plain shell: no shim, no hooks, no deck.
fn run_native(options: &Options, shell: &ResolvedShell) -> io::Result<i32> {
    let (tx, rx) = mpsc::sync_channel::<ReactorMsg>(REACTOR_QUEUE);
    let session = Session::start(options, shell, None, &tx)?;
    drop(tx);
    let mut native = Native {
        session,
        scanner: PtyScanner::new(String::new()),
        exit: ExitWatch::new(Instant::now()),
    };
    let result = pump(&rx, &mut native);
    native.restore_terminal();
    result
}

/// Spawns a named thread.
fn spawn_named<F>(name: &str, body: F) -> io::Result<()>
where
    F: FnOnce() + Send + 'static,
{
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(body)
        .map(drop)
}

/// Records the `$PATH`, `$MANPATH`, and optional pending `cwd` of a `names` frame.
///
/// Both shells report `$PATH`; Bash carries it in the `commands` field, which the
/// codec decodes into the same value. A frame without one keeps the known `$PATH`.
fn report_path(shared_path: &SharedPath, names: &ShellNames, pending_cwd: Option<&str>) {
    let manpath = names.manpath.as_deref();
    if let Some(path) = names.path.as_deref() {
        shared_path.update_from_shell_with_cwd(path, manpath, pending_cwd);
    } else if manpath.is_some() || pending_cwd.is_some() {
        if let Some(path) = shared_path.snapshot().path_env().to_str() {
            shared_path.update_from_shell_with_cwd(path, manpath, pending_cwd);
        } else if let Some(cwd) = pending_cwd {
            shared_path.update_cwd(cwd);
        }
    }
}

/// `$VISUAL` and `$EDITOR` as the shell last reported them.
#[derive(Debug, Default)]
struct ShellEditors {
    visual: Option<String>,
    editor: Option<String>,
}

/// Background thread that keeps the known commands and the output editor in step
/// with the shell's live environment.
///
/// Requests never queue up: all that arrive while a check runs collapse into one
/// more check. Asking for one never blocks the caller.
struct Environment {
    /// Editors of a `names` frame the thread has not handled yet.
    reported: Arc<Mutex<Option<ShellEditors>>>,
    wake: SyncSender<()>,
    cancel: CancelToken,
}

impl Environment {
    /// Starts the thread. `output_editor` is the editor the deck started with.
    fn spawn(
        shared_path: SharedPath,
        knowledge: Arc<CommandKnowledgeIndex>,
        output_editor: String,
        tx: SyncSender<ReactorMsg>,
    ) -> io::Result<Self> {
        let (wake, wake_rx) = mpsc::sync_channel(1);
        let reported = Arc::default();
        let cancel = CancelToken::new();
        let mut worker = EnvironmentWorker {
            scanner: PathDirectoryScanner::new(shared_path.clone(), knowledge),
            shared_path,
            reported: Arc::clone(&reported),
            cancel: cancel.clone(),
            commands: Vec::new(),
            editors: ShellEditors::default(),
            output_editor,
            tx,
        };
        spawn_named("zdeck-environment", move || {
            for () in wake_rx {
                if !worker.check() {
                    break;
                }
            }
        })?;
        Ok(Self {
            reported,
            wake,
            cancel,
        })
    }

    /// Looks for commands that were installed or removed since the last check.
    fn check_path(&self) {
        // A full channel already holds a wake-up that will cover this request.
        let _ = self.wake.try_send(());
    }

    /// Follows a `names` frame whose `$PATH` is already recorded.
    fn names_reported(&self, names: &ShellNames) {
        let editors = ShellEditors {
            visual: names.visual.clone(),
            editor: names.editor.clone(),
        };
        *self.reported.lock().unwrap_or_else(PoisonError::into_inner) = Some(editors);
        self.check_path();
    }

    /// Whether a newer `names` frame has not been consumed by the worker yet.
    fn names_pending(&self) -> bool {
        self.reported
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }
}

impl Drop for Environment {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// State owned by the [`Environment`] thread.
struct EnvironmentWorker {
    shared_path: SharedPath,
    scanner: PathDirectoryScanner,
    reported: Arc<Mutex<Option<ShellEditors>>>,
    cancel: CancelToken,
    /// Commands found by the last scan.
    commands: Vec<String>,
    /// Editors of the last handled `names` frame.
    editors: ShellEditors,
    /// Editor the deck uses.
    output_editor: String,
    tx: SyncSender<ReactorMsg>,
}

impl EnvironmentWorker {
    /// Runs one check and reports what changed. Returns `false` once the reactor stopped.
    fn check(&mut self) -> bool {
        // Until the shell reports its `$PATH`, commands found on the one `zdeck` was
        // started with could wrongly mark the user's own commands as unknown.
        if !self.shared_path.is_reported() {
            return true;
        }
        let editors = self
            .reported
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let names_changed = editors.is_some();
        if let Some(editors) = editors {
            self.editors = editors;
        }
        let scanned = self.scanner.refresh_if_changed(&self.cancel);
        let path_changed = scanned.is_some();
        if let Some(commands) = scanned {
            self.commands = commands;
        }
        if !names_changed && !path_changed {
            return true;
        }
        let generation = self.shared_path.generation();
        // Zsh lists commands from its hash table, which misses new ones until a
        // `rehash`. The scan therefore also has to follow a frame that replaced the
        // names while `$PATH` stayed the same. The deck ignores an equal list.
        self.report_editor() && self.report_commands(generation)
    }

    /// Reports the output editor if the live environment selects another one.
    fn report_editor(&mut self) -> bool {
        let snapshot = self.shared_path.snapshot();
        let resolution = crate::editor::resolve_editor_from_shell(
            self.editors.visual.as_deref(),
            self.editors.editor.as_deref(),
            &snapshot,
        );
        let editor = resolution.command_name().unwrap_or_default();
        if editor == self.output_editor || self.superseded(snapshot.generation()) {
            return true;
        }
        editor.clone_into(&mut self.output_editor);
        self.send(
            snapshot.generation(),
            Event::OutputEditor(editor.to_owned()),
        )
    }

    fn report_commands(&self, generation: u64) -> bool {
        self.commands.is_empty()
            || self.superseded(generation)
            || self.send(generation, Event::ExternalCommands(self.commands.clone()))
    }

    /// Whether the shell reported something newer, which the next check covers.
    fn superseded(&self, generation: u64) -> bool {
        self.shared_path.generation() != generation || self.names_pending()
    }

    /// Whether a newer `names` frame waits. Never holds the lock past the call: the
    /// reactor thread takes it too, and [`Self::send`] may wait for that thread.
    fn names_pending(&self) -> bool {
        self.reported
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    fn send(&self, generation: u64, event: Event) -> bool {
        self.tx
            .send(ReactorMsg::Environment { generation, event })
            .is_ok()
    }
}

/// Command for the background plugin thread (user hot-reload + repository trust).
#[derive(Debug)]
enum PluginCmd {
    /// Stat the user plugin directory at a prompt boundary and hot-reload changed files.
    PollUser,
    /// Rediscover repository plugins for this working directory.
    Sync(String),
    /// Apply the user's trust decision to a pending plugin.
    Resolve {
        /// Pending plugin identifier.
        id: String,
        /// Chosen decision.
        decision: TrustDecision,
    },
}

/// Runs prompt-boundary user plugin hot-reload and repository plugin discovery,
/// compilation, and trust decisions off the main thread.
fn spawn_repo_plugins(
    mut manager: RepoPluginManager,
    mut watcher: UserPluginWatcher,
    plugin_config: PluginConfig,
    host: Arc<dyn PluginHost>,
    mut base_active: bool,
    mut base_loaded: usize,
    tx: SyncSender<ReactorMsg>,
) -> io::Result<Sender<PluginCmd>> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<PluginCmd>();
    spawn_named("zdeck-repo-plugins", move || {
        let mut task_manifest_cwd = None;
        for cmd in cmd_rx {
            match cmd {
                PluginCmd::PollUser => {
                    let Some(outcome) = watcher.reload_if_changed(&plugin_config, &host) else {
                        continue;
                    };
                    let provider = outcome.provider.with_repo_layer(manager.layer());
                    base_active = provider.is_active();
                    base_loaded = provider.len();
                    let mut status = manager.status(base_active, base_loaded);
                    status.task_manifest_cwd.clone_from(&task_manifest_cwd);
                    // Only surface failure/error notices on the status line so a normal
                    // hot reload does not stick a persistent notice badge until exit.
                    status
                        .notices
                        .extend(outcome.notices.into_iter().filter(|n| {
                            !n.ends_with(": reloaded")
                                && !n.ends_with(": added")
                                && !n.ends_with(": removed")
                        }));
                    if tx
                        .send(ReactorMsg::PluginReload(Arc::new(provider), status))
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }
                PluginCmd::Sync(cwd) => {
                    manager.sync(Path::new(&cwd));
                    task_manifest_cwd = (plugin_config.builtins_enabled
                        && zdeck_providers::plugin::tasks::has_task_manifest(&cwd, host.as_ref()))
                    .then_some(cwd);
                }
                PluginCmd::Resolve { id, decision } => {
                    // Failures surface as sanitized notices in the status.
                    let _ = manager.resolve_trust(&id, decision);
                }
            }
            let mut status = manager.status(base_active, base_loaded);
            status.task_manifest_cwd.clone_from(&task_manifest_cwd);
            if tx.send(ReactorMsg::Event(Event::Plugins(status))).is_err() {
                break;
            }
        }
    })?;
    Ok(cmd_tx)
}

/// Forwards every message from `rx` into the reactor channel, wrapped by `wrap`.
fn spawn_forwarder<T: Send + 'static>(
    name: &str,
    rx: Receiver<T>,
    tx: SyncSender<ReactorMsg>,
    wrap: fn(T) -> ReactorMsg,
) -> io::Result<()> {
    spawn_named(name, move || {
        for item in rx {
            if tx.send(wrap(item)).is_err() {
                break;
            }
        }
    })
}

/// Writes every chunk from `rx` to `writer` and flushes, until the channel closes or a
/// write fails.
fn spawn_writer<W: Write + Send + 'static>(
    name: &str,
    mut writer: W,
    rx: Receiver<Vec<u8>>,
) -> io::Result<()> {
    spawn_named(name, move || {
        for chunk in rx {
            if writer
                .write_all(&chunk)
                .and_then(|()| writer.flush())
                .is_err()
            {
                break;
            }
        }
    })
}

/// Reads raw stdin chunks into [`Event::Stdin`].
fn spawn_stdin_reader(tx: SyncSender<ReactorMsg>) -> io::Result<()> {
    spawn_named("zdeck-stdin", move || {
        let mut stdin = io::stdin();
        read_chunks(&mut stdin, |chunk| {
            tx.send(ReactorMsg::Event(Event::Stdin(chunk))).is_ok()
        });
    })
}

/// Reads raw PTY master chunks into [`Event::Pty`], then reports EOF.
///
/// The bounded reactor channel blocks this thread when the main thread falls behind,
/// which in turn stops reading the PTY and lets the kernel throttle the child.
fn spawn_pty_reader(
    mut reader: Box<dyn Read + Send>,
    tx: SyncSender<ReactorMsg>,
) -> io::Result<()> {
    spawn_named("zdeck-pty", move || {
        let open = read_chunks(&mut reader, |chunk| {
            tx.send(ReactorMsg::Event(Event::Pty(chunk))).is_ok()
        });
        if open {
            let _ = tx.send(ReactorMsg::PtyEof);
        }
    })
}

/// Reads the response FIFO, decodes control frames, and forwards [`Event::Shell`].
fn spawn_fifo_reader(mut fifo: File, tx: SyncSender<ReactorMsg>) -> io::Result<()> {
    spawn_named("zdeck-rsp-fifo", move || {
        let mut decoder = FrameStream::default();
        read_chunks(&mut fifo, |chunk| {
            decoder
                .push(&chunk)
                .into_iter()
                .all(|frame| tx.send(ReactorMsg::Event(Event::Shell(frame))).is_ok())
        });
    })
}

/// Reads `reader` in chunks, passing each to `sink` until EOF, an error, or `sink`
/// returns `false`. Returns `true` when reading stopped because of EOF or an error, and
/// `false` when the sink asked to stop.
fn read_chunks(reader: &mut dyn Read, mut sink: impl FnMut(Vec<u8>) -> bool) -> bool {
    let mut buf = vec![0_u8; READ_CHUNK];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return true,
            Ok(n) => {
                let chunk = buf.get(..n).map(<[u8]>::to_vec).unwrap_or_default();
                if !sink(chunk) {
                    return false;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return true,
        }
    }
}

/// Streaming decoder for response FIFO frames.
#[derive(Debug, Default)]
struct FrameStream {
    buf: Vec<u8>,
}

impl FrameStream {
    /// Appends `bytes` and returns every complete frame now available.
    ///
    /// Unknown frame kinds are skipped. A malformed or oversized frame discards the
    /// buffered bytes so the stream resynchronizes on the next write.
    fn push(&mut self, bytes: &[u8]) -> Vec<zdeck_core::ShellFrame> {
        self.buf.extend_from_slice(bytes);
        let mut frames = Vec::new();
        while !self.buf.is_empty() {
            match decode_frame(&self.buf) {
                Ok((frame, consumed)) => {
                    frames.push(frame);
                    self.consume(consumed);
                }
                Err(CodecError::UnknownKind { consumed, .. }) => self.consume(consumed),
                Err(CodecError::UnexpectedEof) => break,
                Err(CodecError::InvalidHeader(_) | CodecError::FrameTooLarge) => {
                    self.buf.clear();
                }
            }
        }
        if self.buf.len() > MAX_FIFO_BUFFER {
            self.buf.clear();
        }
        frames
    }

    fn consume(&mut self, consumed: usize) {
        let end = consumed.clamp(1, self.buf.len());
        self.buf.drain(..end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use zdeck_core::{Seq, ShellFrame, ShellMeta};
    use zdeck_shell::codec::{decode_request, encode_frame};

    const TEST_TIMEOUT: Duration = Duration::from_secs(10);

    #[test]
    fn probe_helper_is_the_running_image() {
        let helper = probe_helper().expect("a helper on a normal host");
        assert_eq!(
            helper.canonicalize().ok(),
            std::env::current_exe()
                .and_then(|exe| exe.canonicalize())
                .ok()
        );
        #[cfg(target_os = "linux")]
        assert_eq!(helper, Path::new("/proc/self/exe"));
    }

    #[test]
    fn helper_link_is_trusted_only_outside_world_writable_directories() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let exe = std::env::current_exe().expect("test executable");
        // Next to the test binary, outside the temporary directory, so only
        // the directory mode decides.
        let base = tempfile::tempdir_in(exe.parent().expect("exe dir")).expect("tempdir");
        let link_in = |name: &str, mode: u32| {
            let dir = base.path().join(name);
            std::fs::create_dir(&dir).expect("dir");
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).expect("chmod");
            let link = dir.join("zdeck");
            symlink(&exe, &link).expect("symlink");
            link
        };
        assert!(is_trusted_helper(&link_in("private", 0o755), &exe));
        assert!(!is_trusted_helper(&link_in("open", 0o777), &exe));
    }

    #[test]
    fn helper_that_is_another_binary_is_refused() {
        let exe = std::env::current_exe().expect("test executable");
        assert!(!is_trusted_helper(Path::new("/bin/sh"), &exe));
    }

    #[test]
    fn hex_encode_is_lowercase_and_padded() {
        assert_eq!(hex_encode(&[0x00, 0x0a, 0xff]), "000aff");
    }

    #[test]
    fn exit_codes_wrap_like_posix() {
        assert_eq!(exit_code_from(0), ExitCode::SUCCESS);
        assert_eq!(exit_code_from(3), ExitCode::from(3));
        assert_eq!(exit_code_from(256), ExitCode::from(0));
        assert_eq!(exit_code_from(-1), ExitCode::from(255));
    }

    #[test]
    fn frame_stream_decodes_split_and_back_to_back_frames() {
        let frame = ShellFrame::State(ShellMeta {
            seq: Seq(3),
            cwd: "/tmp".to_owned(),
            exit_code: 0,
            pipestatus: vec![0],
            jobs: 0,
            venv: None,
            names_stamp: 1,
        });
        let encoded = encode_frame(&frame);
        let mut both = encoded.clone();
        both.extend_from_slice(&encoded);
        let (head, tail) = both.split_at(5);
        let mut stream = FrameStream::default();
        assert_eq!(stream.push(head), Vec::new());
        assert_eq!(stream.push(tail), vec![frame.clone(), frame]);
        assert_eq!(stream.buf, Vec::<u8>::new());
    }

    #[test]
    fn frame_stream_resyncs_after_garbage() {
        let mut stream = FrameStream::default();
        assert_eq!(stream.push(b"!!! not a frame\n"), Vec::new());
        assert_eq!(stream.buf, Vec::<u8>::new());
    }

    /// A >128 KiB request must not block the sender before the trigger goes out, even
    /// though nobody reads the FIFO yet, and must arrive intact once a reader drains it.
    #[test]
    fn large_request_frame_crosses_a_real_fifo_without_deadlock() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("req");
        create_fifo(&path).expect("create fifo");
        let write_end = open_fifo_rdwr(&path).expect("open write end");
        let mut read_end = open_fifo_rdwr(&path).expect("open read end");

        let (req_tx, req_rx) = mpsc::sync_channel::<Vec<u8>>(REQUEST_QUEUE);
        spawn_writer("test-req-fifo", write_end, req_rx).expect("spawn writer");
        let (pty_tx, pty_rx) = mpsc::channel::<Vec<u8>>();

        let request = ShellRequest::Submit {
            text: "x".repeat(256 * 1024),
        };
        let expected = encode_request(&request);
        assert!(expected.len() > 128 * 1024);

        // Send from a helper thread so a regression fails the test instead of hanging it.
        let (done_tx, done_rx) = mpsc::channel();
        let sent = request.clone();
        thread::spawn(move || {
            let result = send_shell(&sent, ShellKind::Zsh, &req_tx, &pty_tx);
            let _ = done_tx.send(result.is_ok());
        });
        assert_eq!(done_rx.recv_timeout(TEST_TIMEOUT), Ok(true));
        assert_eq!(
            pty_rx.recv_timeout(TEST_TIMEOUT),
            Ok(zdeck_shell::RPC_TRIGGER.to_vec())
        );

        // Drain like Zsh does after the trigger.
        let mut received = vec![0_u8; expected.len()];
        read_end.read_exact(&mut received).expect("read frame");
        assert_eq!(received, expected);
        let (decoded, used) = decode_request(&received).expect("decode frame");
        assert_eq!(decoded, request);
        assert_eq!(used, expected.len());
    }

    #[test]
    fn several_large_frames_queue_in_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("req");
        create_fifo(&path).expect("create fifo");
        let write_end = open_fifo_rdwr(&path).expect("open write end");
        let mut read_end = open_fifo_rdwr(&path).expect("open read end");
        let (req_tx, req_rx) = mpsc::sync_channel::<Vec<u8>>(REQUEST_QUEUE);
        spawn_writer("test-req-fifo", write_end, req_rx).expect("spawn writer");
        let (pty_tx, pty_rx) = mpsc::channel::<Vec<u8>>();

        let requests: Vec<ShellRequest> = (0..4_u8)
            .map(|n| ShellRequest::Submit {
                text: char::from(b'a'.saturating_add(n))
                    .to_string()
                    .repeat(150 * 1024),
            })
            .collect();
        for request in &requests {
            send_shell(request, ShellKind::Zsh, &req_tx, &pty_tx).expect("queue request");
        }
        assert_eq!(pty_rx.try_iter().count(), requests.len());

        for request in &requests {
            let expected = encode_request(request);
            let mut received = vec![0_u8; expected.len()];
            read_end.read_exact(&mut received).expect("read frame");
            assert_eq!(received, expected);
        }
    }

    #[test]
    fn send_shell_reports_a_stopped_writer() {
        let (req_tx, req_rx) = mpsc::sync_channel::<Vec<u8>>(1);
        drop(req_rx);
        let (pty_tx, pty_rx) = mpsc::channel::<Vec<u8>>();
        assert!(send_shell(&ShellRequest::Sync, ShellKind::Zsh, &req_tx, &pty_tx).is_err());
        assert!(pty_rx.try_recv().is_err(), "no trigger without a frame");
    }

    #[test]
    fn bash_requests_use_bash_frames_and_triggers() {
        let (req_tx, req_rx) = mpsc::sync_channel::<Vec<u8>>(REQUEST_QUEUE);
        let (pty_tx, pty_rx) = mpsc::channel::<Vec<u8>>();
        let submit = ShellRequest::Submit {
            text: "ls".to_owned(),
        };
        for request in [&submit, &ShellRequest::Sync, &ShellRequest::Abort] {
            send_shell(request, ShellKind::Bash, &req_tx, &pty_tx).expect("queue request");
        }
        assert_eq!(
            req_rx.try_iter().collect::<Vec<_>>(),
            vec![
                encode_bash_request(0, &submit),
                encode_bash_request(0, &ShellRequest::Sync),
            ]
        );
        assert_eq!(
            pty_rx.try_iter().collect::<Vec<_>>(),
            vec![
                zdeck_shell::BASH_SUBMIT_TRIGGER.to_vec(),
                zdeck_shell::BASH_RPC_TRIGGER.to_vec(),
            ]
        );
    }

    #[test]
    fn spawn_config_follows_the_shell_kind() {
        let options = Options {
            login: true,
            ..Options::default()
        };
        let zsh = spawn_config(
            &options,
            &ResolvedShell::default_zsh(),
            None,
            Size::default(),
        );
        assert_eq!(zsh.zsh_path, PathBuf::from("zsh"));
        assert_eq!(zsh.program_args, None);
        assert!(zsh.login);

        let bash = ResolvedShell {
            kind: ShellKind::Bash,
            path: PathBuf::from("/bin/bash"),
            source: zdeck_shell::ShellSource::Flag,
        };
        let native = spawn_config(&options, &bash, None, Size::default());
        assert_eq!(native.zsh_path, PathBuf::from("/bin/bash"));
        assert_eq!(native.args(), ["-i", "-l"]);
    }

    #[test]
    fn only_shells_with_a_shim_get_the_bootstrap_guard() {
        let has_guard = |spawn: &SpawnConfig| {
            spawn
                .extra_env
                .iter()
                .any(|(name, value)| name == "ZDECK_BOOTSTRAP_GUARD" && value == "1")
        };
        for kind in [ShellKind::Zsh, ShellKind::Bash] {
            let shell = ResolvedShell {
                kind,
                path: PathBuf::from("/bin/shell"),
                source: zdeck_shell::ShellSource::Flag,
            };
            let runtime =
                RuntimeDir::create_for_shell(kind, "00ff", false, create_fifo).expect("runtime");
            let config =
                |runtime| spawn_config(&Options::default(), &shell, runtime, Size::default());
            assert!(has_guard(&config(Some(&runtime))), "{kind:?}");
            // Nothing would unset it again in a native shell.
            assert!(!has_guard(&config(None)), "{kind:?}");
            runtime.cleanup().expect("cleanup");
        }
    }

    #[test]
    fn names_frames_update_path_and_manpath_together() {
        let shared = SharedPath::with_dirs(vec![PathBuf::from("/old")]);
        let report = |path: Option<&str>, manpath: Option<&str>| {
            report_path(
                &shared,
                &ShellNames {
                    path: path.map(str::to_owned),
                    manpath: manpath.map(str::to_owned),
                    ..ShellNames::default()
                },
                None,
            );
            let now = shared.snapshot();
            (now.dirs().to_vec(), now.manpath().map(str::to_owned))
        };
        let dir = |path: &str| vec![PathBuf::from(path)];
        assert_eq!(
            report(Some("/new"), Some("/man")),
            (dir("/new"), Some("/man".to_owned()))
        );
        assert_eq!(
            report(None, Some("/man2")),
            (dir("/new"), Some("/man2".to_owned()))
        );
        assert_eq!(report(None, None).0, dir("/new"));
        assert_eq!(report(Some("/new"), None), (dir("/new"), None));
    }

    fn install(dir: &Path, name: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").expect("write tool");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    /// Next event of the environment thread.
    fn next_event(rx: &Receiver<ReactorMsg>) -> Event {
        match rx.recv_timeout(TEST_TIMEOUT) {
            Ok(ReactorMsg::Environment { event, .. } | ReactorMsg::Event(event)) => event,
            other => panic!("expected an event, got {other:?}"),
        }
    }

    #[test]
    fn environment_reports_new_commands_and_editors_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        install(dir.path(), "tool");
        let commands = |names: &[&str]| {
            Event::ExternalCommands(names.iter().map(|name| (*name).to_owned()).collect())
        };
        let shared = SharedPath::new();
        let knowledge =
            CommandKnowledgeIndex::for_tests(shared.clone(), None, BTreeMap::new(), Vec::new());
        let (tx, rx) = mpsc::sync_channel(REACTOR_QUEUE);
        let environment = Environment::spawn(shared.clone(), knowledge, "nano".to_owned(), tx)
            .expect("spawn environment");
        // Nothing is known about the shell's `PATH` yet.
        environment.check_path();

        let names = ShellNames {
            path: dir.path().to_str().map(str::to_owned),
            editor: Some("hx".to_owned()),
            ..ShellNames::default()
        };
        report_path(&shared, &names, None);
        environment.names_reported(&names);
        assert_eq!(next_event(&rx), Event::OutputEditor(String::new()));
        assert_eq!(next_event(&rx), commands(&["tool"]));

        // A frame may carry the shell's outdated list, so the scan follows it.
        environment.names_reported(&names);
        assert_eq!(next_event(&rx), commands(&["tool"]));

        // An unchanged `PATH` stays silent. The install shows up at the next prompt.
        environment.check_path();
        thread::sleep(Duration::from_millis(50));
        install(dir.path(), "hx");
        environment.check_path();
        assert_eq!(next_event(&rx), Event::OutputEditor("hx".to_owned()));
        assert_eq!(next_event(&rx), commands(&["hx", "tool"]));

        drop(environment);
        assert!(rx.recv_timeout(TEST_TIMEOUT).is_err(), "thread stopped");
    }

    #[test]
    fn environment_checks_collapse_while_one_is_pending() {
        let (wake, wake_rx) = mpsc::sync_channel(1);
        let environment = Environment {
            reported: Arc::default(),
            wake,
            cancel: CancelToken::new(),
        };
        for editor in ["vim", "hx"] {
            environment.names_reported(&ShellNames {
                editor: Some(editor.to_owned()),
                ..ShellNames::default()
            });
            environment.check_path();
        }
        assert_eq!(wake_rx.try_iter().count(), 1);
        let pending = environment.reported.lock().expect("lock").take();
        assert_eq!(pending.and_then(|e| e.editor).as_deref(), Some("hx"));
    }

    #[test]
    fn timers_pop_in_deadline_order_and_respect_cancel() {
        let now = Instant::now();
        let mut timers = Timers::default();
        timers.set(TimerId(1), now, Duration::from_millis(30));
        timers.set(TimerId(2), now, Duration::from_millis(10));
        timers.set(TimerId(3), now, Duration::from_millis(20));
        timers.set(TimerId(4), now, Duration::from_secs(60));
        timers.cancel(TimerId(3));
        assert_eq!(
            timers.next_deadline(),
            Some(later(now, Duration::from_millis(10)))
        );
        let at = later(now, Duration::from_millis(30));
        assert_eq!(timers.pop_due(at), Some(TimerId(2)));
        assert_eq!(timers.pop_due(at), Some(TimerId(1)));
        assert_eq!(timers.pop_due(at), None);
        assert_eq!(
            timers.next_deadline(),
            Some(later(now, Duration::from_secs(60)))
        );
    }

    #[test]
    fn rearming_a_timer_replaces_its_deadline() {
        let now = Instant::now();
        let mut timers = Timers::default();
        timers.set(TimerId(1), now, Duration::ZERO);
        timers.set(TimerId(1), now, Duration::from_secs(5));
        assert_eq!(timers.pop_due(now), None);
    }

    /// Handler whose single timer is due shortly after start, fed by an endless flood.
    struct FloodHandler {
        due: Instant,
        messages: usize,
    }

    impl LoopHandler for FloodHandler {
        fn deadline(&self) -> Option<Instant> {
            Some(self.due)
        }

        fn on_msg(&mut self, _msg: ReactorMsg) -> io::Result<Option<i32>> {
            self.messages = self.messages.saturating_add(1);
            // Handle messages slower than the producer floods them, like a reactor
            // rendering heavy output, so the bounded queue never runs dry.
            thread::sleep(Duration::from_micros(200));
            // Fail instead of spinning forever if timers were starved (about 2 s).
            Ok((self.messages > 10_000).then_some(-1))
        }

        fn on_tick(&mut self, now: Instant) -> io::Result<Option<i32>> {
            Ok((now >= self.due).then_some(42))
        }
    }

    #[test]
    fn continuous_pty_flood_never_starves_timers() {
        let (tx, rx) = mpsc::sync_channel::<ReactorMsg>(REACTOR_QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let flood_stop = Arc::clone(&stop);
        let producer = thread::spawn(move || {
            while !flood_stop.load(Ordering::Relaxed) {
                let msg = ReactorMsg::Event(Event::Pty(vec![b'y'; 64]));
                if tx.send(msg).is_err() {
                    break;
                }
            }
        });
        // Let the producer fill the bounded queue so a message is always ready.
        thread::sleep(Duration::from_millis(20));
        let started = Instant::now();
        let mut handler = FloodHandler {
            due: later(started, Duration::from_millis(20)),
            messages: 0,
        };
        let code = pump(&rx, &mut handler).expect("pump");
        stop.store(true, Ordering::Relaxed);
        drop(rx);
        producer.join().expect("producer");
        assert_eq!(
            code, 42,
            "timer starved after {} messages",
            handler.messages
        );
        assert!(handler.messages > 0);
        assert!(started.elapsed() < TEST_TIMEOUT);
    }

    #[test]
    fn pump_reports_closed_inputs() {
        struct Idle;
        impl LoopHandler for Idle {
            fn deadline(&self) -> Option<Instant> {
                None
            }
            fn on_msg(&mut self, _msg: ReactorMsg) -> io::Result<Option<i32>> {
                Ok(None)
            }
            fn on_tick(&mut self, _now: Instant) -> io::Result<Option<i32>> {
                Ok(None)
            }
        }
        let (tx, rx) = mpsc::sync_channel::<ReactorMsg>(1);
        tx.send(ReactorMsg::PtyEof).expect("send");
        drop(tx);
        assert!(pump(&rx, &mut Idle).is_err());
    }

    #[test]
    fn exit_watch_polls_only_when_due() {
        let start = Instant::now();
        let mut watch = ExitWatch::new(start);
        let mut polls = 0;
        assert_eq!(
            watch.on_tick(start, || {
                polls += 1;
                Ok(Some(0))
            }),
            None
        );
        assert_eq!(polls, 0, "polled before the interval elapsed");
        let due = later(start, CHILD_POLL_INTERVAL);
        assert_eq!(watch.deadline(), Some(due));
        assert_eq!(watch.on_tick(due, || Ok(None)), None);
        assert_eq!(watch.deadline(), Some(later(due, CHILD_POLL_INTERVAL)));
    }

    #[test]
    fn exit_watch_reports_after_quiet_drain_even_without_eof() {
        let start = Instant::now();
        let mut watch = ExitWatch::new(start);
        let exited = later(start, CHILD_POLL_INTERVAL);
        assert_eq!(watch.on_tick(exited, || Ok(Some(7))), None);
        assert_eq!(watch.deadline(), Some(later(exited, EXIT_QUIET)));

        // Trailing output extends the drain window.
        let output = later(exited, Duration::from_millis(50));
        watch.on_output(output);
        assert_eq!(watch.on_tick(later(exited, EXIT_QUIET), || Ok(None)), None);
        let quiet = later(output, EXIT_QUIET);
        assert_eq!(watch.on_tick(quiet, || Ok(None)), Some(7));
        // Reported exactly once.
        assert_eq!(
            watch.on_tick(later(quiet, EXIT_DRAIN_MAX), || Ok(None)),
            None
        );
        assert_eq!(watch.deadline(), None);
    }

    #[test]
    fn exit_watch_caps_the_drain_when_output_never_stops() {
        let start = Instant::now();
        let mut watch = ExitWatch::new(start);
        let exited = later(start, CHILD_POLL_INTERVAL);
        assert_eq!(watch.on_tick(exited, || Ok(Some(3))), None);
        let hard = later(exited, EXIT_DRAIN_MAX);
        let mut now = exited;
        while now < hard {
            watch.on_output(now);
            assert_eq!(watch.on_tick(now, || Ok(None)), None);
            now = later(now, Duration::from_millis(10));
        }
        watch.on_output(hard);
        assert_eq!(watch.on_tick(hard, || Ok(None)), Some(3));
    }

    #[test]
    fn exit_watch_hands_its_code_to_eof() {
        let start = Instant::now();
        let mut watch = ExitWatch::new(start);
        assert_eq!(watch.take_code(), None);
        assert_eq!(watch, ExitWatch::Reported);

        let mut watch = ExitWatch::new(start);
        let exited = later(start, CHILD_POLL_INTERVAL);
        assert_eq!(watch.on_tick(exited, || Ok(Some(2))), None);
        assert_eq!(watch.take_code(), Some(2));
        assert_eq!(
            watch.on_tick(later(exited, EXIT_DRAIN_MAX), || Ok(None)),
            None
        );
    }

    #[test]
    fn exit_watch_retries_after_poll_errors() {
        let start = Instant::now();
        let mut watch = ExitWatch::new(start);
        let due = later(start, CHILD_POLL_INTERVAL);
        assert_eq!(
            watch.on_tick(due, || Err(io::Error::other("transient"))),
            None
        );
        assert!(matches!(watch, ExitWatch::Running { .. }));
    }

    #[test]
    fn native_scanner_tracks_leaked_modes_with_an_empty_nonce() {
        let mut scanner = PtyScanner::new(String::new());
        let _ = scanner.feed(b"\x1b[?1049h\x1b[?25l\x1b]7734;;ready;1\x07");
        let reset = scanner.reset_leaked_modes();
        let text = String::from_utf8_lossy(&reset);
        assert!(text.contains("\x1b[?1049l"), "{text:?}");
        assert!(text.contains("\x1b[?25h"), "{text:?}");
    }
}
