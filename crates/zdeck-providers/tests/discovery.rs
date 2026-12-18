//! End-to-end tests for `--help` discovery with fake command-line tools.
//!
//! Each fake tool is a shell script in a trusted temporary directory (mode
//! `0755`, owned by the test user, outside the query's working directory)
//! that prints canned help and appends every invocation's arguments to a log
//! file, so tests can assert exactly what was probed and how often.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zdeck_core::{
    Candidate, CandidateKind, CommandInfoData, CursorContext, Generation, QueryData, QueryError,
    QueryKind, QueryReply, QueryRequest, SourceId,
};
#[cfg(target_os = "linux")]
use zdeck_providers::discovery::ProbeLauncher;
use zdeck_providers::discovery::cache::CACHE_SUBDIR;
use zdeck_providers::discovery::resolve::{self, Refusal};
use zdeck_providers::discovery::{
    DiscoveryConfig, DiscoveryProvider, HELP_PROBE_ARG, MAX_CONCURRENT_PROBES, MAX_PENDING_PROBES,
    QUERY_WAIT_MARGIN, run_probe_helper,
};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use zdeck_providers::discovery::{SandboxStatus, sandbox_status};
use zdeck_providers::knowledge::shared_path::SharedPath;
use zdeck_providers::{CancelToken, Provider};

const ROOT_HELP: &str = "\
Fake agent for tests

Usage: fake [OPTIONS] [PROMPT]... [COMMAND]

Commands:
  mcp    Manage MCP servers
  login  Log in to the service
  help   Print this message or the help of the given subcommand(s)

Arguments:
  [PROMPT]...  Prompt to start with

Options:
  -m, --model <MODEL>  Model to use
  -v, --verbose        Print more
  -h, --help           Print help
";

const MCP_HELP: &str = "\
Manage MCP servers

Usage: fake mcp [OPTIONS] <COMMAND>

Commands:
  add   Add a server
  list  List servers

Options:
      --scope <SCOPE>  Where to store the server
  -h, --help           Print help
";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// A fresh directory with mode `0755`, owned by the test user.
fn trusted_dir() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    set_mode(dir.path(), 0o755);
    dir
}

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    set_mode(&path, 0o755);
    path
}

/// A clap-style tool: `--help` and `mcp --help` print help; anything else fails.
fn fake_tool(log: &Path) -> String {
    format!(
        "#!/bin/sh\n\
         printf '%s\\n' \"$*\" >> '{log}'\n\
         case \"$*\" in\n\
         '--help') cat <<'EOF'\n{ROOT_HELP}EOF\n;;\n\
         'mcp --help') cat <<'EOF'\n{MCP_HELP}EOF\n;;\n\
         *) echo \"error: unexpected arguments $*\" >&2; exit 2 ;;\n\
         esac\n",
        log = log.display()
    )
}

fn runs(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Cursor context for `words`, with the cursor on the last word.
fn ctx(words: &[&str]) -> CursorContext {
    CursorContext {
        command: words.first().map(|word| (*word).to_owned()),
        words: words.iter().map(|word| (*word).to_owned()).collect(),
        word_index: words.len().saturating_sub(1),
        current_word: words
            .last()
            .map(|word| (*word).to_owned())
            .unwrap_or_default(),
        ..CursorContext::default()
    }
}

/// A trusted `bin` directory, a log, a separate working directory, and a cache.
struct Fixture {
    bin: TempDir,
    log_dir: TempDir,
    cwd: TempDir,
    cache: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            bin: trusted_dir(),
            log_dir: trusted_dir(),
            cwd: trusted_dir(),
            cache: tempfile::tempdir().unwrap(),
        }
    }

    fn log(&self) -> PathBuf {
        self.log_dir.path().join("runs.log")
    }

    fn install(&self, name: &str, body: &str) -> PathBuf {
        write_script(self.bin.path(), name, body)
    }

    fn install_fake(&self, name: &str) -> PathBuf {
        self.install(name, &fake_tool(&self.log()))
    }

    fn shared_path(&self, extra: &[&Path]) -> SharedPath {
        let mut dirs: Vec<PathBuf> = extra.iter().map(|dir| dir.to_path_buf()).collect();
        dirs.push(self.bin.path().to_path_buf());
        dirs.extend(["/usr/bin", "/bin"].map(PathBuf::from));
        SharedPath::with_dirs(dirs)
    }

    fn config(&self) -> DiscoveryConfig {
        DiscoveryConfig {
            enabled: true,
            cache_dir: Some(self.cache.path().to_path_buf()),
            ..DiscoveryConfig::default()
        }
    }

    fn provider(&self) -> DiscoveryProvider {
        self.provider_with(self.config())
    }

    fn provider_with(&self, config: DiscoveryConfig) -> DiscoveryProvider {
        DiscoveryProvider::new(config).with_shared_path(self.shared_path(&[]))
    }
}

/// A completion request from `/`, which is never a workspace, so the
/// fixtures count as installed tools even if `/tmp` sits in a repository.
fn complete_request(words: &[&str]) -> QueryRequest {
    complete_request_in(words, Path::new("/"))
}

fn complete_request_in(words: &[&str], cwd: &Path) -> QueryRequest {
    QueryRequest {
        generation: Generation(3),
        source: SourceId::Discovery,
        kind: QueryKind::Complete {
            context: ctx(words),
            cwd: cwd.to_str().unwrap().to_owned(),
            explicit: false,
        },
    }
}

fn info_request(command: &str, subcommands: &[&str], flag: Option<&str>) -> QueryRequest {
    QueryRequest {
        generation: Generation(4),
        source: SourceId::Discovery,
        kind: QueryKind::CommandInfo {
            command: command.to_owned(),
            subcommands: subcommands.iter().map(|word| (*word).to_owned()).collect(),
            flag: flag.map(str::to_owned),
        },
    }
}

fn complete(provider: &DiscoveryProvider, words: &[&str]) -> QueryReply {
    provider.run(&complete_request(words), &CancelToken::new())
}

fn candidates(reply: QueryReply) -> Vec<Candidate> {
    assert_eq!(reply.source, SourceId::Discovery);
    match reply.outcome {
        Ok(QueryData::Candidates(list)) => list,
        other => panic!("expected candidates, got {other:?}"),
    }
}

fn values(list: &[Candidate]) -> Vec<&str> {
    list.iter()
        .map(|candidate| candidate.value.as_str())
        .collect()
}

fn info(reply: QueryReply) -> CommandInfoData {
    match reply.outcome {
        Ok(QueryData::CommandInfo(Some(data))) => data,
        other => panic!("expected command info, got {other:?}"),
    }
}

fn assert_unavailable(reply: &QueryReply) {
    assert_eq!(reply.outcome, Err(QueryError::Unavailable));
}

/// Whether process `pid` is gone or a zombie waiting for its new parent.
#[cfg(target_os = "linux")]
fn is_dead(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, rest)| rest.starts_with('Z') || rest.starts_with('X'))
    })
}

// ---------------------------------------------------------------------------
// Learning and completion
// ---------------------------------------------------------------------------

#[test]
fn learns_subcommands_and_flags_from_help() {
    let fixture = Fixture::new();
    fixture.install_fake("fake");
    let provider = fixture.provider();

    let subs = candidates(complete(&provider, &["fake", ""]));
    assert_eq!(values(&subs), ["mcp", "login", "help"]);
    let mcp = subs.first().unwrap();
    assert_eq!(mcp.kind, CandidateKind::Subcommand);
    assert_eq!(mcp.tag.as_deref(), Some("subcommands"));
    assert_eq!(mcp.description.as_deref(), Some("Manage MCP servers"));

    let flags = candidates(complete(&provider, &["fake", "--m"]));
    assert_eq!(values(&flags), ["--model"]);
    assert_eq!(flags[0].kind, CandidateKind::Flag);
    assert_eq!(flags[0].description.as_deref(), Some("Model to use"));

    let prefixed = candidates(complete(&provider, &["fake", "lo"]));
    assert_eq!(values(&prefixed), ["login"]);

    assert_eq!(runs(&fixture.log()), ["--help"], "probed exactly once");
}

#[test]
fn descends_into_listed_subcommands() {
    let fixture = Fixture::new();
    fixture.install_fake("fake");
    let provider = fixture.provider();

    let subs = candidates(complete(&provider, &["fake", "mcp", ""]));
    assert_eq!(values(&subs), ["add", "list"]);
    let flags = candidates(complete(&provider, &["fake", "mcp", "--s"]));
    assert_eq!(values(&flags), ["--scope"]);
    // `-m` takes a value, so `mcp` after it is the model, not the subcommand.
    let root_again = candidates(complete(&provider, &["fake", "-m", "mcp", ""]));
    assert_eq!(values(&root_again), ["mcp", "login", "help"]);

    assert_eq!(runs(&fixture.log()), ["--help", "mcp --help"]);
}

#[test]
fn never_passes_user_words_or_the_help_subcommand() {
    let fixture = Fixture::new();
    fixture.install_fake("fake");
    let provider = fixture.provider();

    for words in [
        &["fake", "help", ""][..],
        &["fake", "rm", "-rf", "x", ""],
        &["fake", "login", "--", "mcp", ""],
        &["fake", "$(reboot)", ""],
    ] {
        let _ = complete(&provider, words);
    }
    let after_help = candidates(complete(&provider, &["fake", "help", ""]));
    assert_eq!(values(&after_help), ["mcp", "login"]);

    let log = runs(&fixture.log());
    assert!(
        log.iter()
            .all(|run| ["--help", "login --help", "login -h"].contains(&run.as_str())),
        "{log:?}"
    );
    assert!(
        !log.iter().any(|run| run.contains("help --help")),
        "{log:?}"
    );
}

#[test]
fn falls_back_to_short_help_flag() {
    let fixture = Fixture::new();
    let log = fixture.log();
    fixture.install(
        "shorty",
        &format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> '{}'\n\
             if [ \"$1\" = -h ]; then cat <<'EOF'\n{ROOT_HELP}EOF\nexit 0; fi\n\
             echo \"shorty: unrecognized option '$1'\" >&2\nexit 1\n",
            log.display()
        ),
    );
    let provider = fixture.provider();
    let subs = candidates(complete(&provider, &["shorty", ""]));
    assert_eq!(values(&subs), ["mcp", "login", "help"]);
    assert_eq!(runs(&log), ["--help", "-h"]);
}

#[test]
fn accepts_help_printed_on_stderr_with_nonzero_exit() {
    let fixture = Fixture::new();
    fixture.install(
        "grumpy",
        &format!("#!/bin/sh\ncat >&2 <<'EOF'\n{ROOT_HELP}EOF\nexit 1\n"),
    );
    let provider = fixture.provider();
    let subs = candidates(complete(&provider, &["grumpy", ""]));
    assert_eq!(values(&subs), ["mcp", "login", "help"]);
}

#[test]
fn command_info_describes_the_reached_subcommand() {
    let fixture = Fixture::new();
    fixture.install_fake("fake");
    let provider = fixture.provider();
    let cancel = CancelToken::new();

    let root = info(provider.run(&info_request("fake", &[], Some("--model")), &cancel));
    assert_eq!(root.synopsis, "fake [OPTIONS] [PROMPT]... [COMMAND]");
    assert_eq!(root.summary, "Fake agent for tests");
    assert_eq!(root.active_flag.as_deref(), Some("Model to use"));

    let mcp = info(provider.run(
        &info_request("fake", &["mcp"], Some("--scope=user")),
        &cancel,
    ));
    assert_eq!(mcp.synopsis, "fake mcp [OPTIONS] <COMMAND>");
    assert_eq!(
        mcp.active_flag.as_deref(),
        Some("Where to store the server")
    );

    // `login` fails its probe: the parent's description stands in, and no
    // synopsis is invented.
    let login = info(provider.run(&info_request("fake", &["login"], None), &cancel));
    assert_eq!(login.synopsis, "");
    assert_eq!(login.summary, "Log in to the service");
}

// ---------------------------------------------------------------------------
// Caching
// ---------------------------------------------------------------------------

#[test]
fn disk_cache_serves_new_provider_instances() {
    let fixture = Fixture::new();
    fixture.install_fake("fake");
    let first = fixture.provider();
    let _ = candidates(complete(&first, &["fake", "mcp", ""]));
    assert_eq!(runs(&fixture.log()).len(), 2);

    let second = fixture.provider();
    let subs = candidates(complete(&second, &["fake", "mcp", ""]));
    assert_eq!(values(&subs), ["add", "list"]);
    assert_eq!(runs(&fixture.log()).len(), 2, "served from disk");

    let dir = fixture.cache.path().join(CACHE_SUBDIR);
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    for entry in fs::read_dir(&dir).unwrap() {
        let mode = entry.unwrap().metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn negative_results_stay_in_memory_for_the_session() {
    let fixture = Fixture::new();
    let log = fixture.log();
    fixture.install(
        "mute",
        &format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n", log.display()),
    );
    let provider = fixture.provider();
    for _ in 0..3 {
        assert_unavailable(&complete(&provider, &["mute", ""]));
    }
    assert_eq!(runs(&log), ["--help", "-h"], "not rerun in this session");
    let cache_dir = fixture.cache.path().join(CACHE_SUBDIR);
    assert_eq!(
        fs::read_dir(&cache_dir).map_or(0, Iterator::count),
        0,
        "nothing written to disk"
    );
    assert_unavailable(&complete(&fixture.provider(), &["mute", ""]));
    assert_eq!(
        runs(&log),
        ["--help", "-h", "--help", "-h"],
        "retried later"
    );
}

#[test]
fn changed_binary_is_probed_again() {
    let fixture = Fixture::new();
    let script = fixture.install_fake("fake");
    let provider = fixture.provider();
    let _ = candidates(complete(&provider, &["fake", ""]));
    assert_eq!(runs(&fixture.log()).len(), 1);

    let mut body = fs::read_to_string(&script).unwrap();
    body.push_str("# upgraded\n");
    fs::write(&script, body).unwrap();
    let _ = candidates(complete(&provider, &["fake", ""]));
    assert_eq!(runs(&fixture.log()).len(), 2);
}

#[test]
fn concurrent_requests_share_one_probe() {
    let fixture = Fixture::new();
    let log = fixture.log();
    fixture.install(
        "slow",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nsleep 0.3\ncat <<'EOF'\n{ROOT_HELP}EOF\n",
            log.display()
        ),
    );
    let provider = Arc::new(fixture.provider());
    let request = complete_request(&["slow", ""]);
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let provider = Arc::clone(&provider);
            let request = request.clone();
            thread::spawn(move || provider.run(&request, &CancelToken::new()))
        })
        .collect();
    for handle in handles {
        let subs = candidates(handle.join().unwrap());
        assert_eq!(values(&subs), ["mcp", "login", "help"]);
    }
    assert_eq!(runs(&log), ["--help"]);
}

#[test]
fn cancelling_a_query_lets_the_probe_finish_into_the_cache() {
    let fixture = Fixture::new();
    let log = fixture.log();
    fixture.install(
        "slow",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nsleep 0.8\ncat <<'EOF'\n{ROOT_HELP}EOF\n",
            log.display()
        ),
    );
    let provider = fixture.provider();
    let cancel = CancelToken::new();
    let canceller = cancel.clone();
    let timer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        canceller.cancel();
    });
    let started = Instant::now();
    let reply = provider.run(&complete_request(&["slow", ""]), &cancel);
    timer.join().unwrap();
    assert_eq!(reply.outcome, Err(QueryError::Cancelled));
    assert!(
        started.elapsed() < Duration::from_millis(600),
        "stopped waiting"
    );

    // The abandoned probe still finishes and stores its result.
    let cache_dir = fixture.cache.path().join(CACHE_SUBDIR);
    let deadline = Instant::now() + Duration::from_secs(5);
    while fs::read_dir(&cache_dir).map_or(0, Iterator::count) == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    let subs = candidates(complete(&provider, &["slow", ""]));
    assert_eq!(values(&subs), ["mcp", "login", "help"]);
    assert_eq!(runs(&log), ["--help"]);
}

// ---------------------------------------------------------------------------
// Bounds
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
#[test]
fn timeout_kills_the_whole_process_group() {
    let fixture = Fixture::new();
    let pid_file = fixture.log_dir.path().join("child.pid");
    fixture.install(
        "hang",
        &format!(
            "#!/bin/sh\nsleep 1000 &\necho $! > '{}'\nexec sleep 1000\n",
            pid_file.display()
        ),
    );
    let provider = fixture.provider_with(DiscoveryConfig {
        timeout: Duration::from_millis(300),
        ..fixture.config()
    });
    let started = Instant::now();
    // Unavailable once the probe timed out; Timeout if the query's own wait
    // ran out first on a loaded machine.
    let first = complete(&provider, &["hang", ""]).outcome;
    assert!(
        matches!(first, Err(QueryError::Unavailable | QueryError::Timeout)),
        "{first:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );

    let pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !is_dead(pid) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(is_dead(pid), "background child {pid} survived the probe");

    // The timeout is remembered (or still in flight): no second run.
    let again = complete(&provider, &["hang", ""]).outcome;
    assert!(
        matches!(again, Err(QueryError::Unavailable | QueryError::Timeout)),
        "{again:?}"
    );
    assert_eq!(
        fs::read_to_string(&pid_file).unwrap().trim(),
        pid.to_string()
    );
}

#[test]
fn output_beyond_the_cap_is_refused() {
    let fixture = Fixture::new();
    fixture.install(
        "chatty",
        "#!/bin/sh\necho 'Usage: chatty [OPTIONS]'\nexec yes 'Options: --flag  spam spam spam'\n",
    );
    let provider = fixture.provider();
    let started = Instant::now();
    assert_unavailable(&complete(&provider, &["chatty", ""]));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn probes_see_only_the_whitelisted_environment() {
    let fixture = Fixture::new();
    let env_file = fixture.log_dir.path().join("env");
    fixture.install(
        "envy",
        &format!(
            "#!/bin/sh\nenv > '{}'\npwd >> '{}'\ncat <<'EOF'\n{ROOT_HELP}EOF\n",
            env_file.display(),
            env_file.display()
        ),
    );
    let provider = fixture.provider();
    let _ = candidates(complete(&provider, &["envy", ""]));
    let env = fs::read_to_string(&env_file).unwrap();
    let names: Vec<&str> = env
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, _)| name)
        .collect();
    for forbidden in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "DBUS_SESSION_BUS_ADDRESS",
        "SSH_AUTH_SOCK",
        "XDG_RUNTIME_DIR",
        "CARGO",
    ] {
        assert!(!names.contains(&forbidden), "{forbidden} leaked: {env}");
    }
    assert!(env.contains("TERM=dumb"), "{env}");
    assert!(env.contains("NO_COLOR=1"), "{env}");
    let tmpdir = env
        .lines()
        .find_map(|line| line.strip_prefix("TMPDIR="))
        .unwrap();
    let cwd = env.lines().last().unwrap();
    assert_eq!(cwd, tmpdir, "runs in its private temporary directory");
    assert!(!Path::new(tmpdir).exists(), "temporary directory removed");
}

#[test]
fn probes_run_from_a_bounded_queue_on_two_workers() {
    let fixture = Fixture::new();
    let gate = fixture.log_dir.path().join("gate");
    let running = fixture.log_dir.path().join("running");
    fs::create_dir(&running).unwrap();
    let peaks = fixture.log_dir.path().join("peaks");
    let host_dir = trusted_dir();
    let host = write_script(
        host_dir.path(),
        "gated",
        &format!(
            "#!/bin/sh\n\
             mkdir '{running}/'$$\n\
             ls '{running}' | wc -l >> '{peaks}'\n\
             while [ ! -e '{gate}' ]; do sleep 0.01; done\n\
             rmdir '{running}/'$$\n\
             basename \"$0\" >> '{log}'\n\
             cat <<'EOF'\n{ROOT_HELP}EOF\n",
            running = running.display(),
            peaks = peaks.display(),
            gate = gate.display(),
            log = fixture.log().display(),
        ),
    );
    // Each name is its own cache key.
    let total = MAX_CONCURRENT_PROBES + MAX_PENDING_PROBES + 6;
    let names: Vec<String> = (0..total).map(|index| format!("gated{index}")).collect();
    for name in &names {
        symlink(&host, fixture.bin.path().join(name)).unwrap();
    }
    let provider = fixture.provider_with(DiscoveryConfig {
        timeout: Duration::from_secs(20),
        ..fixture.config()
    });
    // Cancelled queries queue their probe and stop waiting at once.
    let cancelled = CancelToken::new();
    cancelled.cancel();
    let mut refused = 0_usize;
    for name in &names {
        match provider
            .run(&complete_request(&[name, ""]), &cancelled)
            .outcome
        {
            Err(QueryError::Cancelled) => {}
            Err(QueryError::Unavailable) => refused += 1,
            other => panic!("{name}: {other:?}"),
        }
    }
    fs::write(&gate, "").unwrap();
    let accepted = total - refused;
    let deadline = Instant::now() + Duration::from_secs(20);
    while runs(&fixture.log()).len() < accepted && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    // Two probes may not have left the queue yet when it filled.
    assert!(
        (6..=6 + MAX_CONCURRENT_PROBES).contains(&refused),
        "refused {refused}"
    );
    assert_eq!(runs(&fixture.log()).len(), accepted);
    let peak = fs::read_to_string(&peaks)
        .unwrap()
        .lines()
        .map(|line| line.trim().parse::<usize>().unwrap())
        .max()
        .unwrap();
    assert!(peak <= MAX_CONCURRENT_PROBES, "{peak} probes ran at once");
    // A refused key is not remembered: it is queued again later.
    let last = names.last().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut reply = provider.run(&complete_request(&[last, ""]), &CancelToken::new());
    while reply.outcome.is_err() && Instant::now() < deadline {
        reply = provider.run(&complete_request(&[last, ""]), &CancelToken::new());
    }
    assert_eq!(values(&candidates(reply)), ["mcp", "login", "help"]);
}

#[test]
fn a_query_waits_at_most_the_timeout_plus_a_margin() {
    let fixture = Fixture::new();
    let log = fixture.log();
    // `--help` fails slowly, `-h` answers slowly: together longer than one
    // query may wait, each within the probe timeout.
    fixture.install(
        "dawdle",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nsleep 1\n\
             if [ \"$1\" = -h ]; then cat <<'EOF'\n{ROOT_HELP}EOF\nexit 0; fi\nexit 1\n",
            log.display()
        ),
    );
    let timeout = Duration::from_millis(1500);
    let provider = fixture.provider_with(DiscoveryConfig {
        timeout,
        ..fixture.config()
    });
    let started = Instant::now();
    let reply = complete(&provider, &["dawdle", ""]);
    let waited = started.elapsed();
    assert_eq!(reply.outcome, Err(QueryError::Timeout));
    let budget = timeout + QUERY_WAIT_MARGIN;
    assert!(waited >= budget, "{waited:?}");
    assert!(waited < budget + Duration::from_millis(500), "{waited:?}");

    // The probe kept running and fills the cache.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut reply = complete(&provider, &["dawdle", ""]);
    while reply.outcome.is_err() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
        reply = complete(&provider, &["dawdle", ""]);
    }
    assert_eq!(values(&candidates(reply)), ["mcp", "login", "help"]);
    assert_eq!(runs(&log), ["--help", "-h"]);
}

#[cfg(target_os = "linux")]
#[test]
fn a_descendant_that_escaped_the_group_does_not_hold_the_probe() {
    if !Path::new("/usr/bin/setsid").exists() {
        return;
    }
    let fixture = Fixture::new();
    let pid_file = fixture.log_dir.path().join("escaped.pid");
    fixture.install(
        "escape",
        &format!(
            "#!/bin/sh\n/usr/bin/setsid sleep 30 &\necho $! > '{}'\ncat <<'EOF'\n{ROOT_HELP}EOF\n",
            pid_file.display()
        ),
    );
    let provider = fixture.provider();
    let started = Instant::now();
    let subs = candidates(complete(&provider, &["escape", ""]));
    assert_eq!(values(&subs), ["mcp", "login", "help"]);
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "{:?}",
        started.elapsed()
    );
    if let Ok(pid) = fs::read_to_string(&pid_file) {
        let _ = Command::new("kill").arg(pid.trim()).status();
    }
}

/// The sandboxed launcher starts the helper in this process group; the
/// helper leaves it with `setsid`. A stand-in helper does the same with
/// `setsid(1)`, without Landlock, so the kill path is tested on its own.
#[cfg(target_os = "linux")]
#[test]
fn sandboxed_launcher_kills_the_probe_session_on_timeout() {
    if !Path::new("/usr/bin/setsid").exists() {
        return;
    }
    let fixture = Fixture::new();
    let helper_dir = trusted_dir();
    let helper = write_script(
        helper_dir.path(),
        "helper",
        &format!(
            "#!/bin/sh\n[ \"$1\" = {HELP_PROBE_ARG} ] && [ \"$2\" = -- ] || exit 126\n\
             shift 2\nexec /usr/bin/setsid \"$@\"\n"
        ),
    );
    let pid_file = fixture.log_dir.path().join("child.pid");
    let session_file = fixture.log_dir.path().join("session");
    fixture.install(
        "hang",
        &format!(
            "#!/bin/sh\nsleep 1000 &\necho $! > '{pids}'\n\
             cut -d' ' -f6 /proc/$$/stat > '{session}'\nexec sleep 1000\n",
            pids = pid_file.display(),
            session = session_file.display()
        ),
    );
    let provider = fixture.provider_with(DiscoveryConfig {
        launcher: ProbeLauncher::Sandboxed { helper },
        timeout: Duration::from_millis(500),
        ..fixture.config()
    });
    let outcome = complete(&provider, &["hang", ""]).outcome;
    assert!(
        matches!(outcome, Err(QueryError::Unavailable | QueryError::Timeout)),
        "{outcome:?}"
    );
    let pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !is_dead(pid) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(is_dead(pid), "background child {pid} survived the probe");
    let own_session = fs::read_to_string("/proc/self/stat")
        .unwrap()
        .rsplit_once(") ")
        .and_then(|(_, rest)| rest.split(' ').nth(3).map(str::to_owned))
        .unwrap();
    let probe_session = fs::read_to_string(&session_file).unwrap();
    assert_ne!(probe_session.trim(), own_session, "probe left the session");
}

// ---------------------------------------------------------------------------
// Trust
// ---------------------------------------------------------------------------

#[test]
fn symlinked_tools_in_trusted_dirs_are_probed_by_their_name() {
    let fixture = Fixture::new();
    let host_dir = trusted_dir();
    let log = fixture.log();
    let host = write_script(
        host_dir.path(),
        "agent-host",
        &format!(
            "#!/bin/sh\nprintf '%s %s\\n' \"$(basename \"$0\")\" \"$*\" >> '{}'\ncat <<'EOF'\n{ROOT_HELP}EOF\n",
            log.display()
        ),
    );
    symlink(&host, fixture.bin.path().join("agent")).unwrap();
    let provider = fixture.provider();
    let subs = candidates(complete(&provider, &["agent", ""]));
    assert_eq!(values(&subs), ["mcp", "login", "help"]);
    assert_eq!(runs(&log), ["agent --help"]);
}

#[test]
fn world_writable_path_dirs_are_refused() {
    let fixture = Fixture::new();
    let script = fixture.install_fake("fake");
    set_mode(fixture.bin.path(), 0o777);
    assert_unavailable(&complete(&fixture.provider(), &["fake", ""]));
    set_mode(fixture.bin.path(), 0o755);
    set_mode(&script, 0o757);
    assert_unavailable(&complete(&fixture.provider(), &["fake", ""]));
    assert_eq!(runs(&fixture.log()), Vec::<String>::new());
}

/// Fedora's `umask 002` and Homebrew's admin-group prefixes make
/// group-writable `PATH` directories common; like every other tool lookup,
/// discovery accepts them.
#[test]
fn group_writable_path_dirs_are_accepted() {
    let fixture = Fixture::new();
    let script = fixture.install_fake("fake");
    set_mode(fixture.bin.path(), 0o775);
    set_mode(&script, 0o775);
    let subs = candidates(complete(&fixture.provider(), &["fake", ""]));
    assert_eq!(values(&subs), ["mcp", "login", "help"]);
    assert_eq!(runs(&fixture.log()), ["--help"]);
}

#[test]
fn symlink_into_an_unsafe_dir_is_refused() {
    let fixture = Fixture::new();
    let unsafe_dir = trusted_dir();
    let target = write_script(unsafe_dir.path(), "tool", &fake_tool(&fixture.log()));
    set_mode(unsafe_dir.path(), 0o777);
    symlink(&target, fixture.bin.path().join("tool")).unwrap();
    assert_unavailable(&complete(&fixture.provider(), &["tool", ""]));
    assert_eq!(runs(&fixture.log()), Vec::<String>::new());
}

#[test]
fn denied_names_set_id_and_workspace_binaries_are_refused() {
    let fixture = Fixture::new();
    for name in ["sudo", "doas", "zdeck", "env"] {
        fixture.install_fake(name);
        assert_unavailable(&complete(&fixture.provider(), &[name, ""]));
    }
    let setuid = fixture.install_fake("risky");
    set_mode(&setuid, 0o4755);
    if fs::metadata(&setuid).unwrap().permissions().mode() & 0o4000 != 0 {
        assert_unavailable(&complete(&fixture.provider(), &["risky", ""]));
    }
    // A tool inside the working directory belongs to the workspace.
    let local = fixture.cwd.path().join("bin");
    fs::create_dir(&local).unwrap();
    set_mode(&local, 0o755);
    write_script(&local, "local-tool", &fake_tool(&fixture.log()));
    let provider =
        DiscoveryProvider::new(fixture.config()).with_shared_path(fixture.shared_path(&[&local]));
    let request = complete_request_in(&["local-tool", ""], fixture.cwd.path());
    assert_unavailable(&provider.run(&request, &CancelToken::new()));
    assert_eq!(runs(&fixture.log()), Vec::<String>::new());
}

#[test]
fn relative_path_entries_that_win_are_refused() {
    let fixture = Fixture::new();
    fixture.install_fake("fake");
    let rel = fixture.cwd.path().join("rel");
    fs::create_dir(&rel).unwrap();
    write_script(&rel, "fake", &fake_tool(&fixture.log()));
    let provider = DiscoveryProvider::new(fixture.config())
        .with_shared_path(fixture.shared_path(&[Path::new("rel")]));
    let request = complete_request_in(&["fake", ""], fixture.cwd.path());
    assert_unavailable(&provider.run(&request, &CancelToken::new()));
    let dirs = [PathBuf::from("rel"), fixture.bin.path().to_path_buf()];
    assert_eq!(
        resolve::resolve("fake", &dirs, Some(fixture.cwd.path())),
        Err(Refusal::RelativePathEntry)
    );
    assert_eq!(runs(&fixture.log()), Vec::<String>::new());
}

#[test]
fn disabled_discovery_probes_and_reads_nothing() {
    let fixture = Fixture::new();
    fixture.install_fake("fake");
    let provider = fixture.provider_with(DiscoveryConfig {
        enabled: false,
        ..fixture.config()
    });
    assert_unavailable(&complete(&provider, &["fake", ""]));
    assert_unavailable(&provider.run(&info_request("fake", &[], None), &CancelToken::new()));
    assert_eq!(runs(&fixture.log()), Vec::<String>::new());
    assert!(!fixture.cache.path().join(CACHE_SUBDIR).exists());
}

#[test]
fn unrelated_queries_and_command_position_are_unavailable() {
    let fixture = Fixture::new();
    fixture.install_fake("fake");
    let provider = fixture.provider();
    assert_unavailable(&complete(&provider, &["fak"]));
    let git = QueryRequest {
        generation: Generation(1),
        source: SourceId::Discovery,
        kind: QueryKind::GitStatus {
            cwd: "/".to_owned(),
        },
    };
    assert_unavailable(&provider.run(&git, &CancelToken::new()));
    assert_eq!(runs(&fixture.log()), Vec::<String>::new());
}

// ---------------------------------------------------------------------------
// Sandbox
// ---------------------------------------------------------------------------

/// Set in the re-executed test binary that plays the helper.
const HELPER_ENV: &str = "ZDECK_DISCOVERY_TEST_HELPER_BINARY";

/// Runs only inside the re-executed test binary: becomes the helper.
#[test]
fn sandbox_helper_child() {
    let Some(binary) = std::env::var_os(HELPER_ENV) else {
        return;
    };
    let code = run_probe_helper(&[OsString::from("--"), binary]);
    panic!("helper returned instead of executing: {code:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn sandbox_status_reports_landlock_and_seccomp() {
    let status = sandbox_status();
    assert!(
        matches!(status, SandboxStatus::Landlock { abi } if abi >= 1),
        "{status}"
    );
    let shown = status.to_string();
    assert!(
        shown.starts_with("Landlock ABI ") && shown.ends_with(" + seccomp"),
        "{shown}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn sandbox_status_reports_sandbox_exec() {
    let status = sandbox_status();
    assert_eq!(status, SandboxStatus::SandboxExec, "{status}");
    assert_eq!(status.to_string(), "sandbox-exec");
}

#[cfg(target_os = "linux")]
#[test]
fn sandboxed_probe_cannot_write_outside_its_directory_use_sockets_or_the_terminal() {
    let SandboxStatus::Landlock { abi } = sandbox_status() else {
        return;
    };
    let fixture = Fixture::new();
    let outside = fixture.log_dir.path().join("outside");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let script = fixture.install(
        "probe-me",
        &format!(
            "#!/bin/sh\n\
             echo ok > \"$TMPDIR/inside\" && echo TMP_WRITE_OK\n\
             (echo bad > '{outside}') 2>/dev/null && echo OUTSIDE_WRITE_OK || echo OUTSIDE_WRITE_DENIED\n\
             if [ -x /usr/bin/bash ]; then\n\
             /usr/bin/bash -c 'echo hi > /dev/tcp/127.0.0.1/{port}' 2>/dev/null && echo NET_OK || echo NET_DENIED\n\
             fi\n\
             head -c 1 /etc/passwd > /dev/null && echo READ_OK\n\
             if [ -x /usr/bin/python3 ]; then /usr/bin/python3 -I -S -c '{checks}'; fi\n",
            outside = outside.display(),
            checks = SANDBOX_CHECKS,
        ),
    );
    let private = tempfile::tempdir().unwrap();
    set_mode(private.path(), 0o700);
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sandbox_helper_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("TMPDIR", private.path())
        .env(HELPER_ENV, &script)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("TMP_WRITE_OK"), "{stdout}");
    assert!(stdout.contains("OUTSIDE_WRITE_DENIED"), "{stdout}");
    assert!(stdout.contains("READ_OK"), "{stdout}");
    assert!(!outside.exists());
    if abi >= 4 && Path::new("/usr/bin/bash").exists() {
        assert!(stdout.contains("NET_DENIED"), "{stdout}");
    }
    if Path::new("/usr/bin/python3").exists() {
        // seccomp: every socket family fails with EACCES on any kernel.
        for family in ["UNIX", "INET", "INET6", "NETLINK"] {
            assert!(
                stdout.contains(&format!("{family}_SOCKET_DENIED EACCES")),
                "{family}: {stdout}"
            );
        }
        // The filter answers EPERM before the kernel would say ENOTTY for
        // stdin (`/dev/null`).
        assert!(stdout.contains("TIOCSTI_DENIED EPERM"), "{stdout}");
        // `setsid` in the helper: no controlling terminal.
        assert!(stdout.contains("SESSION_LEADER_OK"), "{stdout}");
        assert!(stdout.contains("TTY_OPEN_DENIED"), "{stdout}");
    }
    drop(listener);
}

/// Python run inside the sandboxed probe: reports whether sockets, `TIOCSTI`,
/// and `/dev/tty` work, and whether the probe's shell leads its own session.
#[cfg(target_os = "linux")]
const SANDBOX_CHECKS: &str = "\
import errno, fcntl, os, socket, termios
def name(err):
    return errno.errorcode.get(err.errno, str(err.errno))
for label, family, kind in (
    (\"UNIX\", socket.AF_UNIX, socket.SOCK_STREAM),
    (\"INET\", socket.AF_INET, socket.SOCK_STREAM),
    (\"INET6\", socket.AF_INET6, socket.SOCK_DGRAM),
    (\"NETLINK\", socket.AF_NETLINK, socket.SOCK_DGRAM),
):
    try:
        socket.socket(family, kind).close()
        print(label + \"_SOCKET_OK\")
    except OSError as err:
        print(label + \"_SOCKET_DENIED \" + name(err))
try:
    fcntl.ioctl(0, termios.TIOCSTI, b\"x\")
    print(\"TIOCSTI_OK\")
except OSError as err:
    print(\"TIOCSTI_DENIED \" + name(err))
try:
    os.close(os.open(\"/dev/tty\", os.O_RDWR))
    print(\"TTY_OPEN_OK\")
except OSError as err:
    print(\"TTY_OPEN_DENIED \" + name(err))
print(\"SESSION_LEADER_OK\" if os.getsid(0) == os.getppid() else \"SESSION_LEADER_MISSING\")
";

#[test]
fn helper_refuses_without_a_private_tmpdir() {
    let fixture = Fixture::new();
    let script = fixture.install_fake("fake");
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sandbox_helper_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("TMPDIR", "/tmp")
        .env(HELPER_ENV, &script)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(HELP_PROBE_ARG), "{stderr}");
    assert_eq!(runs(&fixture.log()), Vec::<String>::new());
}
