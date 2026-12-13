//! Opt-in benchmark for `Alt-T` project task discovery on large projects.
//!
//! Generates a large monorepo (plus a small sibling repository) in a
//! temporary directory and runs the real [`PluginProvider::project_tasks`]
//! path with the embedded built-ins, the same code the task picker uses.
//!
//! Scenarios:
//!
//! - `cold_*`: a fresh provider per run, so every built-in it needs is
//!   compiled on first use. The OS page cache is *not* dropped.
//! - `warm_*`: one provider reused, built-ins already compiled.
//! - `switch_*`: alternating working directories on one provider, as after `cd`.
//! - `cancel_*`: time from cancelling a running scan to the scan returning.
//! - `pool_switch`: through [`ProviderPool`], a scan superseded by a scan for
//!   another directory, measured to the newer reply.
//! - `probe_*`: responsiveness of other provider queries and of a pure
//!   UI-thread workload while scans run back to back on the pool.
//!
//! Run with `mise run bench-tasks`, or directly:
//!
//! ```sh
//! cargo run --release -p zdeck-providers --example task_discovery_bench -- --help
//! ```
//!
//! Nothing here enforces a budget; the numbers are for tracking over time.

#![forbid(unsafe_code)]

use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zdeck_core::{
    Generation, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId,
};
use zdeck_providers::plugin::{PluginConfig, PluginProvider, SystemPluginHost};
use zdeck_providers::pool::ProviderPool;
use zdeck_providers::{CancelToken, Provider};

/// Matches `PROVIDER_WORKERS` in `zdeck-cli`'s reactor.
const POOL_WORKERS: usize = 4;
/// Upper bound on waiting for any single pool reply.
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);

type BoxResult<T> = Result<T, Box<dyn Error>>;

#[derive(Debug, Clone)]
struct Args {
    packages: usize,
    crates: usize,
    files_per_package: usize,
    iterations: usize,
    cold_runs: usize,
    probe_ms: u64,
    projects: Vec<PathBuf>,
    json_path: Option<PathBuf>,
    keep: bool,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            packages: 2_000,
            crates: 300,
            files_per_package: 12,
            iterations: 40,
            cold_runs: 10,
            probe_ms: 1_500,
            projects: Vec::new(),
            json_path: None,
            keep: false,
        }
    }
}

const USAGE: &str = "\
task_discovery_bench: measure Alt-T project task discovery

Options:
  --packages N           JS workspace packages in the generated monorepo (default 2000)
  --crates N             Cargo workspace members (default 300)
  --files-per-package N  filler source files per package (default 12)
  --iterations N         warm iterations per scenario (default 40)
  --cold-runs N          fresh-provider runs for cold scenarios (default 10)
  --probe-ms N           duration of each responsiveness phase (default 1500)
  --project DIR          also measure an existing project (repeatable)
  --json PATH            write machine-readable results
  --keep                 keep the generated tree and print its path
  -h, --help             show this help
";

fn parse_args() -> BoxResult<Option<Args>> {
    let mut args = Args::default();
    let mut iter = std::env::args().skip(1);
    while let Some(flag) = iter.next() {
        let mut value = || iter.next().ok_or_else(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "-h" | "--help" => return Ok(None),
            "--packages" => args.packages = value()?.parse()?,
            "--crates" => args.crates = value()?.parse()?,
            "--files-per-package" => args.files_per_package = value()?.parse()?,
            "--iterations" => args.iterations = value()?.parse::<usize>()?.max(1),
            "--cold-runs" => args.cold_runs = value()?.parse::<usize>()?.max(1),
            "--probe-ms" => args.probe_ms = value()?.parse::<u64>()?.max(100),
            "--project" => args.projects.push(PathBuf::from(value()?)),
            "--json" => args.json_path = Some(PathBuf::from(value()?)),
            "--keep" => args.keep = true,
            other => return Err(format!("unknown option {other}\n\n{USAGE}").into()),
        }
    }
    Ok(Some(args))
}

// ---------------------------------------------------------------------------
// Generated workspace
// ---------------------------------------------------------------------------

struct Fixture {
    /// Large monorepo root.
    mono: PathBuf,
    /// A workspace member several levels below the root.
    member_deep: PathBuf,
    /// Small unrelated repository, the target of a directory switch.
    small: PathBuf,
    /// Directory with no manifests anywhere above it (inside the temp root).
    empty: PathBuf,
    files: usize,
}

fn write(path: &Path, text: &str, files: &mut usize) -> BoxResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, text)?;
    *files = files.saturating_add(1);
    Ok(())
}

fn task_block(prefix: &str, count: usize, render: impl Fn(&str, usize) -> String) -> String {
    (0..count).fold(String::new(), |mut out, n| {
        out.push_str(&render(prefix, n));
        out
    })
}

fn generate(root: &Path, args: &Args) -> BoxResult<Fixture> {
    let mut files = 0usize;
    let mono = root.join("mono");
    fs::create_dir_all(mono.join(".git"))?;

    let scripts = (0..25)
        .map(|n| format!("\"root:{n}\":\"echo root {n}\""))
        .collect::<Vec<_>>()
        .join(",");
    write(
        &mono.join("package.json"),
        &format!(
            r#"{{"name":"mono","private":true,"packageManager":"pnpm@9.0.0","workspaces":["packages/*","apps/*"],"scripts":{{{scripts}}}}}"#
        ),
        &mut files,
    )?;
    write(
        &mono.join("pnpm-workspace.yaml"),
        "packages:\n  - 'packages/*'\n  - 'apps/*'\n",
        &mut files,
    )?;
    write(
        &mono.join("mise.toml"),
        &task_block("mise", 40, |_, n| {
            format!("[tasks.task{n}]\ndescription = \"Mise task {n}\"\nrun = \"echo {n}\"\n\n")
        }),
        &mut files,
    )?;
    write(
        &mono.join("justfile"),
        &task_block("just", 40, |_, n| {
            format!("# Recipe {n}\nrecipe{n}:\n    echo {n}\n\n")
        }),
        &mut files,
    )?;
    write(
        &mono.join("Makefile"),
        &task_block("make", 40, |_, n| {
            format!("target{n}: ## Target {n}\n\techo {n}\n\n")
        }),
        &mut files,
    )?;
    write(
        &mono.join("Cargo.toml"),
        "[workspace]\nmembers = ['crates/*']\nresolver = '2'\n",
        &mut files,
    )?;
    let mut readme = String::from("# Mono\n\n## Tasks\n\n");
    for n in 0..20 {
        let _ = write!(
            readme,
            "### task{n}\n\nRun step {n}.\n\n```sh\necho {n}\n```\n\n"
        );
    }
    write(&mono.join("maskfile.md"), &readme, &mut files)?;
    write(&mono.join("README.md"), &readme, &mut files)?;

    for n in 0..args.packages {
        let group = if n % 4 == 0 { "apps" } else { "packages" };
        let pkg = mono.join(group).join(format!("pkg{n:05}"));
        write(
            &pkg.join("package.json"),
            &format!(
                r#"{{"name":"@mono/pkg{n:05}","scripts":{{"build":"tsc -b","test":"vitest run","lint":"eslint .","dev":"vite","clean":"rm -rf dist"}}}}"#
            ),
            &mut files,
        )?;
        for f in 0..args.files_per_package {
            write(
                &pkg.join("src").join(format!("mod{f:03}.ts")),
                "export const value = 1;\n",
                &mut files,
            )?;
        }
        // Dependency noise that the workspace walk must not descend into.
        if n % 10 == 0 {
            for d in 0..20 {
                write(
                    &pkg.join("node_modules")
                        .join(format!("dep{d}"))
                        .join("package.json"),
                    r#"{"name":"dep","scripts":{"postinstall":"echo hi"}}"#,
                    &mut files,
                )?;
            }
        }
    }
    for n in 0..args.crates {
        write(
            &mono
                .join("crates")
                .join(format!("crate{n:04}"))
                .join("Cargo.toml"),
            &format!("[package]\nname = \"crate{n:04}\"\nversion = \"0.1.0\"\n"),
            &mut files,
        )?;
    }

    let member_deep = mono.join("packages/pkg00001/src/deep/nested/dir");
    fs::create_dir_all(&member_deep)?;

    let small = root.join("small");
    fs::create_dir_all(small.join(".git"))?;
    write(
        &small.join("justfile"),
        "build:\n    cargo build\n\ntest:\n    cargo test\n",
        &mut files,
    )?;
    write(
        &small.join("package.json"),
        r#"{"scripts":{"start":"node index.js"}}"#,
        &mut files,
    )?;

    let empty = root.join("empty/a/b");
    fs::create_dir_all(empty.join(".git"))?;

    Ok(Fixture {
        mono,
        member_deep,
        small,
        empty,
        files,
    })
}

// ---------------------------------------------------------------------------
// Statistics
// ---------------------------------------------------------------------------

fn nanos(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

fn percentile(sorted: &[u64], pct: usize) -> u64 {
    let last = sorted.len().saturating_sub(1);
    sorted
        .get(last.saturating_mul(pct) / 100)
        .copied()
        .unwrap_or(0)
}

fn fmt_ns(ns: u64) -> String {
    if ns < 1_000_000 {
        format!("{}.{} µs", ns / 1_000, (ns % 1_000) / 100)
    } else if ns < 1_000_000_000 {
        format!("{}.{:02} ms", ns / 1_000_000, (ns % 1_000_000) / 10_000)
    } else {
        format!(
            "{}.{:02} s",
            ns / 1_000_000_000,
            (ns % 1_000_000_000) / 10_000_000
        )
    }
}

struct Record {
    name: String,
    samples: Vec<u64>,
    note: String,
}

impl Record {
    fn new(name: impl Into<String>, mut samples: Vec<u64>, note: impl Into<String>) -> Self {
        samples.sort_unstable();
        Self {
            name: name.into(),
            samples,
            note: note.into(),
        }
    }

    fn json(&self) -> Value {
        json!({
            "name": self.name,
            "n": self.samples.len(),
            "min_ns": self.samples.first().copied().unwrap_or(0),
            "p50_ns": percentile(&self.samples, 50),
            "p95_ns": percentile(&self.samples, 95),
            "max_ns": self.samples.last().copied().unwrap_or(0),
            "note": self.note,
        })
    }

    fn row(&self) -> String {
        format!(
            "| {} | {} | {} | {} | {} | {} | {} |",
            self.name,
            self.samples.len(),
            fmt_ns(self.samples.first().copied().unwrap_or(0)),
            fmt_ns(percentile(&self.samples, 50)),
            fmt_ns(percentile(&self.samples, 95)),
            fmt_ns(self.samples.last().copied().unwrap_or(0)),
            self.note,
        )
    }
}

// ---------------------------------------------------------------------------
// Direct provider scenarios
// ---------------------------------------------------------------------------

fn provider() -> PluginProvider {
    PluginProvider::from_config_with_host(
        &PluginConfig {
            dir: None,
            cache_dir: None,
            ..PluginConfig::default()
        },
        Arc::new(SystemPluginHost::new()),
    )
}

fn path_str(path: &Path) -> BoxResult<&str> {
    path.to_str().ok_or_else(|| "non-UTF-8 path".into())
}

/// Runs one scan and returns its duration plus `(tasks, truncated)` or the error.
fn scan(provider: &PluginProvider, cwd: &str) -> (Duration, Result<(usize, bool), QueryError>) {
    let start = Instant::now();
    let found = provider.project_tasks(cwd, &CancelToken::new());
    let elapsed = start.elapsed();
    (elapsed, found.map(|f| (f.entries.len(), f.truncated)))
}

fn describe(found: &Result<(usize, bool), QueryError>) -> String {
    match found {
        Ok((n, true)) => format!("{n} tasks (truncated)"),
        Ok((n, false)) => format!("{n} tasks"),
        Err(e) => format!("error: {e:?}"),
    }
}

fn cold(label: &str, cwd: &str, runs: usize) -> Record {
    let mut samples = Vec::with_capacity(runs);
    let mut note = String::new();
    for _ in 0..runs {
        let fresh = provider();
        let (elapsed, found) = scan(&fresh, cwd);
        samples.push(nanos(elapsed));
        note = describe(&found);
    }
    Record::new(format!("cold_{label}"), samples, note)
}

fn warm(provider: &PluginProvider, label: &str, cwd: &str, iterations: usize) -> Record {
    let _ = scan(provider, cwd);
    let mut samples = Vec::with_capacity(iterations);
    let mut note = String::new();
    for _ in 0..iterations {
        let (elapsed, found) = scan(provider, cwd);
        samples.push(nanos(elapsed));
        note = describe(&found);
    }
    Record::new(format!("warm_{label}"), samples, note)
}

/// Alternates working directories on one provider, timing each scan after a switch.
fn switching(provider: &PluginProvider, cwds: &[(&str, &str)], rounds: usize) -> Vec<Record> {
    let mut per_target: Vec<Vec<u64>> = cwds.iter().map(|_| Vec::new()).collect();
    for _ in 0..rounds {
        for ((_, cwd), bucket) in cwds.iter().zip(per_target.iter_mut()) {
            let (elapsed, _) = scan(provider, cwd);
            bucket.push(nanos(elapsed));
        }
    }
    cwds.iter()
        .zip(per_target)
        .map(|((label, _), samples)| {
            Record::new(
                format!("switch_to_{label}"),
                samples,
                "scan right after a different cwd",
            )
        })
        .collect()
}

/// Cancels a running scan after `delay` and times cancel → return.
fn cancellation(cwd: &str, delay: Duration, runs: usize, fresh_each: bool) -> Record {
    let shared = Arc::new(provider());
    let _ = shared.project_tasks(cwd, &CancelToken::new());
    let mut samples = Vec::with_capacity(runs);
    let (mut cancelled, mut completed) = (0usize, 0usize);
    for _ in 0..runs {
        let target = if fresh_each {
            Arc::new(provider())
        } else {
            Arc::clone(&shared)
        };
        let token = CancelToken::new();
        let worker_token = token.clone();
        let owned = cwd.to_owned();
        let handle = thread::spawn(move || target.project_tasks(&owned, &worker_token).is_err());
        thread::sleep(delay);
        let at = Instant::now();
        token.cancel();
        let was_cancelled = handle.join().unwrap_or(false);
        samples.push(nanos(at.elapsed()));
        if was_cancelled {
            cancelled = cancelled.saturating_add(1);
        } else {
            completed = completed.saturating_add(1);
        }
    }
    let kind = if fresh_each { "cold" } else { "warm" };
    Record::new(
        format!("cancel_{kind}_after_{}us", delay.as_micros()),
        samples,
        format!("{cancelled} cancelled, {completed} finished first"),
    )
}

// ---------------------------------------------------------------------------
// Pool scenarios
// ---------------------------------------------------------------------------

/// Stand-in for a cheap provider (history, PATH lookup) answering instantly.
struct EchoProvider;

impl Provider for EchoProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Builtin
    }

    fn run(&self, request: &QueryRequest, _cancel: &CancelToken) -> QueryReply {
        QueryReply {
            generation: request.generation,
            source: SourceId::Builtin,
            outcome: Ok(QueryData::Ghost(None)),
        }
    }
}

struct Pool {
    inner: ProviderPool,
    replies: Receiver<QueryReply>,
    generation: Generation,
}

impl Pool {
    fn new() -> Self {
        let (tx, replies) = mpsc::channel();
        let mut pool = ProviderPool::new(POOL_WORKERS, tx);
        pool.register(Arc::new(provider()));
        pool.register(Arc::new(EchoProvider));
        Self {
            inner: pool,
            replies,
            generation: Generation::default(),
        }
    }

    fn submit(&mut self, source: SourceId, kind: QueryKind) -> Generation {
        self.generation = self.generation.next();
        self.inner.submit(QueryRequest {
            generation: self.generation,
            source,
            kind,
        });
        self.generation
    }

    fn scan(&mut self, cwd: &str) -> Generation {
        self.submit(
            SourceId::Plugin,
            QueryKind::ProjectTasks {
                cwd: cwd.to_owned(),
            },
        )
    }

    fn probe(&mut self) -> Generation {
        self.submit(
            SourceId::Builtin,
            QueryKind::TaskPreview {
                cwd: String::new(),
                command: String::new(),
            },
        )
    }

    fn recv(&self) -> BoxResult<QueryReply> {
        match self.replies.recv_timeout(REPLY_TIMEOUT) {
            Ok(reply) => Ok(reply),
            Err(RecvTimeoutError::Timeout) => Err("pool reply timed out".into()),
            Err(RecvTimeoutError::Disconnected) => Err("pool disconnected".into()),
        }
    }
}

/// A big-repo scan superseded by a small-repo scan, timed to the newer reply.
fn pool_switch(from: &str, to: &str, runs: usize) -> BoxResult<Record> {
    let mut pool = Pool::new();
    let warmup = pool.scan(from);
    while pool.recv()?.generation != warmup {}
    let mut samples = Vec::with_capacity(runs);
    let mut stale = 0usize;
    for _ in 0..runs {
        let old = pool.scan(from);
        let start = Instant::now();
        let new = pool.generation.next();
        pool.inner.cancel_before(new);
        let submitted = pool.scan(to);
        loop {
            let reply = pool.recv()?;
            if reply.generation == old {
                stale = stale.saturating_add(1);
            }
            if reply.generation == submitted {
                break;
            }
        }
        samples.push(nanos(start.elapsed()));
    }
    Ok(Record::new(
        "pool_switch_mono_to_small",
        samples,
        format!("{stale} stale replies delivered (want 0)"),
    ))
}

/// A pure CPU workload standing in for one keystroke on the UI thread.
fn ui_work() {
    for _ in 0..50 {
        black_box(zdeck_core::syntax::cursor_context(
            black_box("pnpm --filter @mono/pkg00001 run build && git status"),
            black_box(28),
        ));
    }
}

/// Probe latency and UI-thread workload time, idle or with scans looping.
fn responsiveness(cwd: Option<&str>, window: Duration) -> BoxResult<(Record, Record, usize)> {
    let mut pool = Pool::new();
    let mut scans_done = 0usize;
    let mut in_flight = cwd.map(|cwd| pool.scan(cwd));
    let (mut probes, mut ui) = (Vec::new(), Vec::new());
    let start = Instant::now();
    while start.elapsed() < window {
        let ui_start = Instant::now();
        ui_work();
        ui.push(nanos(ui_start.elapsed()));

        let sent = Instant::now();
        let gen_probe = pool.probe();
        loop {
            let reply = pool.recv()?;
            if Some(reply.generation) == in_flight {
                scans_done = scans_done.saturating_add(1);
                in_flight = cwd.map(|cwd| pool.scan(cwd));
            }
            if reply.generation == gen_probe {
                break;
            }
        }
        probes.push(nanos(sent.elapsed()));
        thread::sleep(Duration::from_millis(2));
    }
    let label = if cwd.is_some() { "during_scan" } else { "idle" };
    Ok((
        Record::new(
            format!("probe_pool_{label}"),
            probes,
            "cheap provider round trip",
        ),
        Record::new(format!("probe_ui_{label}"), ui, "50 cursor_context calls"),
        scans_done,
    ))
}

// ---------------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------------

fn report(
    args: &Args,
    fixture: &Fixture,
    gen_time: Duration,
    scans: usize,
    records: &[Record],
) -> BoxResult<()> {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Generated monorepo: {} packages, {} crates, {} files in {} ({}).",
        args.packages,
        args.crates,
        fixture.files,
        fmt_ns(nanos(gen_time)),
        fixture.mono.display(),
    );
    let _ = writeln!(
        out,
        "Responsiveness window {} ms, {scans} back-to-back scans completed on {POOL_WORKERS} workers.\n",
        args.probe_ms
    );
    out.push_str("| scenario | n | min | p50 | p95 | max | note |\n");
    out.push_str("|---|---:|---:|---:|---:|---:|---|\n");
    for record in records {
        out.push_str(&record.row());
        out.push('\n');
    }
    print!("{out}");

    if let Some(path) = &args.json_path {
        let doc = json!({
            "packages": args.packages,
            "crates": args.crates,
            "files": fixture.files,
            "pool_workers": POOL_WORKERS,
            "responsiveness_scans": scans,
            "records": records.iter().map(Record::json).collect::<Vec<_>>(),
        });
        fs::write(path, serde_json::to_string_pretty(&doc)?)?;
        println!("\nWrote {}", path.display());
    }

    Ok(())
}

fn run(args: &Args) -> BoxResult<()> {
    let temp = tempfile::Builder::new()
        .prefix("zdeck-task-bench-")
        .tempdir()?;
    let gen_start = Instant::now();
    let fixture = generate(temp.path(), args)?;
    let gen_time = gen_start.elapsed();

    let mono = path_str(&fixture.mono)?;
    let deep = path_str(&fixture.member_deep)?;
    let small = path_str(&fixture.small)?;
    let empty = path_str(&fixture.empty)?;

    let mut records = Vec::new();
    records.push(cold("mono_root", mono, args.cold_runs));
    records.push(cold("mono_member", deep, args.cold_runs));
    records.push(cold("small", small, args.cold_runs));

    let shared = provider();
    records.push(warm(&shared, "mono_root", mono, args.iterations));
    records.push(warm(&shared, "mono_member", deep, args.iterations));
    records.push(warm(&shared, "small", small, args.iterations));
    records.push(warm(&shared, "no_manifest", empty, args.iterations));

    records.extend(switching(
        &shared,
        &[
            ("mono_root", mono),
            ("small", small),
            ("mono_member", deep),
            ("no_manifest", empty),
        ],
        args.iterations,
    ));

    let cancel_runs = args.iterations.min(20);
    for micros in [0u64, 500, 2_000] {
        records.push(cancellation(
            mono,
            Duration::from_micros(micros),
            cancel_runs,
            false,
        ));
    }
    records.push(cancellation(
        mono,
        Duration::from_micros(500),
        cancel_runs,
        true,
    ));
    records.push(pool_switch(mono, small, args.iterations)?);

    let window = Duration::from_millis(args.probe_ms);
    let (idle_pool, idle_ui, _) = responsiveness(None, window)?;
    let (busy_pool, busy_ui, scans) = responsiveness(Some(mono), window)?;
    records.extend([idle_pool, busy_pool, idle_ui, busy_ui]);

    for project in &args.projects {
        let cwd = path_str(project)?;
        let label = project
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("project");
        records.push(cold(&format!("project_{label}"), cwd, args.cold_runs));
        records.push(warm(
            &provider(),
            &format!("project_{label}"),
            cwd,
            args.iterations,
        ));
    }

    report(args, &fixture, gen_time, scans, &records)?;

    if args.keep {
        let kept = temp.keep();
        println!("\nKept generated tree at {}", kept.display());
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    let result = parse_args().and_then(|args| {
        args.map_or_else(
            || {
                print!("{USAGE}");
                Ok(())
            },
            |args| run(&args),
        )
    });
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("task_discovery_bench: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
