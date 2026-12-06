//! Continuous Deterministic Simulation Testing (DST) soak campaign runner.
//!
//! Runs rotating batches of seeded simulation worlds across multiple threads,
//! verifies invariants I1-I14, tracks cumulative simulated usage time, and
//! minimizes any failure into a reproducer report ready for GitHub Issues.

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use serde::Serialize;
use zdeck_sim::invariants::check_determinism;
use zdeck_sim::scenarios::{generate, minimize_failure, run_actions, run_seed};

#[derive(Debug)]
struct Args {
    start_seed: u64,
    seeds: u64,
    deep_every: u64,
    threads: usize,
    output_dir: Option<PathBuf>,
}

impl Default for Args {
    fn default() -> Self {
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().clamp(1, 8));
        Self {
            start_seed: 0,
            seeds: 2_000,
            deep_every: 25,
            threads,
            output_dir: None,
        }
    }
}

#[derive(Debug, Serialize)]
struct FailureRecord {
    seed: u64,
    invariant: String,
    original_actions: usize,
    minimized_actions: usize,
    reproducer: Vec<String>,
}

#[derive(Debug, Serialize)]
struct SoakSummary {
    start_seed: u64,
    seeds: u64,
    deep_every: u64,
    passed: u64,
    failed: u64,
    total_checks: u64,
    simulated_seconds: u64,
    wall_ms: u64,
    failures: Vec<FailureRecord>,
}

enum SeedOutcome {
    Pass { checks: u64, sim_micros: u64 },
    Fail { seed: u64, message: String },
}

fn parse_u64_flag(flag: &str, value: Option<String>) -> Result<u64, String> {
    let raw = value.ok_or_else(|| format!("{flag} requires an integer value"))?;
    raw.parse::<u64>()
        .map_err(|_| format!("invalid {flag} value: {raw}"))
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--start-seed" => args.start_seed = parse_u64_flag("--start-seed", it.next())?,
            "--seeds" => args.seeds = parse_u64_flag("--seeds", it.next())?,
            "--deep-every" => args.deep_every = parse_u64_flag("--deep-every", it.next())?,
            "--threads" => {
                let raw = it
                    .next()
                    .ok_or_else(|| String::from("--threads requires a positive integer"))?;
                let parsed: usize = raw
                    .parse()
                    .map_err(|_| format!("invalid --threads value: {raw}"))?;
                args.threads = parsed.clamp(1, 32);
            }
            "--output" => {
                let path = it
                    .next()
                    .ok_or_else(|| String::from("--output requires a directory path"))?;
                args.output_dir = Some(PathBuf::from(path));
            }
            "-h" | "--help" => {
                println!(
                    "Usage: zdeck-soak [--start-seed <u64>] [--seeds <u64>] [--deep-every <u64>] [--threads <n>] [--output <dir>]"
                );
                return Err(String::new());
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if args.seeds == 0 {
        return Err(String::from("--seeds must be at least 1"));
    }
    Ok(args)
}

fn run_one(seed: u64, deep: bool) -> SeedOutcome {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if deep {
            let mut scenario = generate(seed);
            scenario.config.check_scrollback = true;
            let a = run_actions(seed, &scenario.config, &scenario.actions);
            if let Err(err) = a.result {
                return Err(err.to_string());
            }
            let b = run_actions(seed, &scenario.config, &scenario.actions);
            if let Err(err) = check_determinism(&a.world, &b.world) {
                return Err(err.to_string());
            }
            Ok((a.checker.checks(), a.world.now().0))
        } else {
            let out = run_seed(seed);
            let checks = out.checker.checks();
            let sim_micros = out.world.now().0;
            out.result
                .map(|()| (checks, sim_micros))
                .map_err(|err| err.to_string())
        }
    }));

    match outcome {
        Ok(Ok((checks, sim_micros))) => SeedOutcome::Pass { checks, sim_micros },
        Ok(Err(message)) => SeedOutcome::Fail { seed, message },
        Err(_) => SeedOutcome::Fail {
            seed,
            message: String::from("I12: panic"),
        },
    }
}

fn minimize_seed(seed: u64, message: String) -> FailureRecord {
    let scenario = generate(seed);
    let original_actions = scenario.actions.len();
    let minimized = minimize_failure(&scenario)
        .map_or_else(|| scenario.actions.clone(), |(_, actions)| actions);
    let minimized_actions = minimized.len();
    let reproducer = minimized
        .iter()
        .take(40)
        .map(|action| format!("{action:?}"))
        .collect();
    FailureRecord {
        seed,
        invariant: message,
        original_actions,
        minimized_actions,
        reproducer,
    }
}

fn render_summary_markdown(summary: &SoakSummary) -> String {
    let sim_mins = summary.simulated_seconds / 60;
    let sim_hours_tenths = summary.simulated_seconds.saturating_mul(10) / 3_600;
    let hours_whole = sim_hours_tenths / 10;
    let hours_frac = sim_hours_tenths % 10;
    let mut md = String::from("## zdeck DST Soak Campaign\n\n");
    md.push_str("| Metric | Value |\n| --- | ---: |\n");
    let end_seed = summary
        .start_seed
        .saturating_add(summary.seeds.saturating_sub(1));
    let _ = writeln!(
        md,
        "| Seed range | `{}..={}` |",
        summary.start_seed, end_seed
    );
    let _ = writeln!(
        md,
        "| Seeds passed | {} / {} |",
        summary.passed, summary.seeds
    );
    let _ = writeln!(md, "| Invariant checks | {} |", summary.total_checks);
    let _ = writeln!(
        md,
        "| Simulated usage time | {hours_whole}.{hours_frac} h ({sim_mins} min) |"
    );
    let _ = writeln!(md, "| Wall time | {} ms |", summary.wall_ms);
    let _ = writeln!(md, "| Failures | {} |", summary.failed);
    md
}

fn render_failure_report(summary: &SoakSummary) -> String {
    let mut md = render_summary_markdown(summary);
    md.push_str("\n### Failing seeds and minimized reproducers\n\n");
    for failure in summary.failures.iter().take(5) {
        let _ = writeln!(md, "#### Seed `{}`\n", failure.seed);
        let _ = writeln!(md, "- **Invariant:** `{}`", failure.invariant);
        let _ = writeln!(
            md,
            "- **Minimized trace:** {} -> {} actions",
            failure.original_actions, failure.minimized_actions
        );
        let _ = writeln!(
            md,
            "- **Reproduce locally:** `cargo run --release -p zdeck-sim --bin zdeck-soak -- --start-seed {} --seeds 1 --deep-every 1`\n",
            failure.seed
        );
        md.push_str("```text\n");
        for step in &failure.reproducer {
            let _ = writeln!(md, "{step}");
        }
        md.push_str("```\n\n");
    }
    md
}

fn write_outputs(dir: &PathBuf, summary: &SoakSummary, summary_md: &str) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|err| format!("failed to create {}: {err}", dir.display()))?;
    let json = serde_json::to_string_pretty(summary)
        .map_err(|err| format!("failed to serialize summary: {err}"))?;
    fs::write(dir.join("summary.json"), json)
        .map_err(|err| format!("failed to write summary.json: {err}"))?;
    fs::write(dir.join("summary.md"), summary_md)
        .map_err(|err| format!("failed to write summary.md: {err}"))?;
    if !summary.failures.is_empty() {
        let report = render_failure_report(summary);
        fs::write(dir.join("failure-report.md"), report)
            .map_err(|err| format!("failed to write failure-report.md: {err}"))?;
    }
    Ok(())
}

fn run() -> Result<bool, String> {
    let args = parse_args()?;
    let start = Instant::now();
    let threads_u64 = u64::try_from(args.threads).unwrap_or(1);
    let deep_every = args.deep_every;
    let start_seed = args.start_seed;
    let seeds = args.seeds;

    let outcomes: Vec<SeedOutcome> = std::thread::scope(|scope| {
        #[allow(clippy::needless_collect)]
        let handles: Vec<_> = (0..threads_u64)
            .map(|lane| {
                scope.spawn(move || {
                    let mut batch = Vec::new();
                    let mut offset = lane;
                    while offset < seeds {
                        let seed = start_seed.saturating_add(offset);
                        let deep = deep_every > 0 && offset.is_multiple_of(deep_every);
                        batch.push(run_one(seed, deep));
                        offset = offset.saturating_add(threads_u64);
                    }
                    batch
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap_or_default())
            .collect()
    });

    let mut passed = 0_u64;
    let mut total_checks = 0_u64;
    let mut total_micros = 0_u128;
    let mut raw_failures: Vec<(u64, String)> = Vec::new();

    for outcome in outcomes {
        match outcome {
            SeedOutcome::Pass { checks, sim_micros } => {
                passed = passed.saturating_add(1);
                total_checks = total_checks.saturating_add(checks);
                total_micros = total_micros.saturating_add(u128::from(sim_micros));
            }
            SeedOutcome::Fail { seed, message } => raw_failures.push((seed, message)),
        }
    }
    raw_failures.sort_by_key(|(seed, _)| *seed);

    let failures: Vec<FailureRecord> = raw_failures
        .into_iter()
        .take(5)
        .map(|(seed, message)| minimize_seed(seed, message))
        .collect();
    let elapsed = Instant::now()
        .checked_duration_since(start)
        .unwrap_or(Duration::ZERO);
    let wall_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    let simulated_seconds = u64::try_from(total_micros / 1_000_000).unwrap_or(u64::MAX);
    let failed = seeds.saturating_sub(passed);

    let summary = SoakSummary {
        start_seed,
        seeds,
        deep_every,
        passed,
        failed,
        total_checks,
        simulated_seconds,
        wall_ms,
        failures,
    };

    let summary_md = render_summary_markdown(&summary);
    print!("{summary_md}");
    if let Some(dir) = &args.output_dir {
        write_outputs(dir, &summary, &summary_md)?;
    }
    Ok(summary.failed == 0)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            eprintln!("error: DST soak campaign found invariant violation(s)");
            ExitCode::FAILURE
        }
        Err(msg) if msg.is_empty() => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}
