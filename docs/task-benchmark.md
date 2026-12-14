# Task discovery benchmark

This benchmark measures how long the `Alt-T` task picker takes to find tasks in a large project. It runs the real discovery code with the embedded built-ins. It never runs a task.

It is opt-in. `mise run check` does not run it, and it enforces no budget. Use it to compare numbers before and after a change to task discovery.

## Run it

```sh
mise run bench-tasks
mise run bench-tasks --packages 10000 --crates 1000 --files-per-package 4
mise run bench-tasks --project ~/code/some-monorepo --json results.json
cargo run --release -p zdeck-providers --example task_discovery_bench -- --help
```

Each run generates a fresh tree in the system temp directory and deletes it at the end. Pass `--keep` to keep it.

## Typing during discovery

Run `mise run bench-input` with both Bash and Zsh installed. It builds the release binary and creates a separate project with 2,000 packages. In each shell it opens five fresh sessions, types `verify` while the first scan runs and repeats the search after discovery. It never submits the selected task.

The benchmark measures time from sending each key to observing the filter text in a terminal emulator. It groups samples by whether the scanning indicator was visible before sending the key. It checks the screen at 100 microsecond intervals, so the times include polling and scheduling delays. The measurement ends before a physical display refresh.

## What it generates

The `bench-tasks` monorepo has a `.git` directory and several task sources at the root.

- `package.json` with 25 scripts and `pnpm-workspace.yaml` listing `packages/*` and `apps/*`
- `mise.toml`, `justfile` and `Makefile` with 40 tasks each
- `maskfile.md` and `README.md` with 20 tasks each
- a Cargo workspace listing `crates/*`

The default fixture includes 2,000 packages with five scripts and 12 source files each. It adds `node_modules` in every tenth package and 300 Cargo members. A small second repository and a directory with no task files serve as targets for directory changes.

## Scenarios

| Scenario | What it measures |
|---|---|
| `cold_*` | First scan on a fresh provider. The provider loads and checks the built-ins it needs. |
| `warm_*` | Repeat scans on one provider, with built-ins already loaded. |
| `switch_to_*` | A scan right after a scan of a different directory, as after `cd`. |
| `cancel_*` | Time from cancelling a running scan until the scan returns. |
| `pool_switch_mono_to_small` | The provider pool cancels a monorepo scan and starts a small-repo scan. Time until the new reply arrives. Stale replies must stay at 0. |
| `probe_pool_*` | Round trip of a cheap query through the pool, idle and while scans run back to back. |
| `probe_ui_*` | A small pure workload on the calling thread, idle and during scans. It stands in for keystroke handling. |
| `project_*` | Cold and warm scans of each `--project` directory. |

## First search after precompiling the bundled plugins

On 2026-12-14, the first scan at the root of the 2,000-package fixture took 10.68 ms, down from 70.46 ms in 1.1.0. Both builds returned the same task counts and truncation flags. Repeat searches at the root still took about 8 ms.

| Scenario | 1.1.0 median | New median | 1.1.0 p95 | New p95 |
|---|---:|---:|---:|---:|
| First scan at the root | 70.46 ms | 10.68 ms | 79.03 ms | 11.22 ms |
| First scan in a nested package | 78.71 ms | 11.76 ms | 82.09 ms | 12.19 ms |
| First scan in a small repository | 28.46 ms | 1.16 ms | 29.87 ms | 1.24 ms |
| Repeat scan at the root | 7.94 ms | 8.05 ms | 9.11 ms | 8.73 ms |
| Repeat scan in a nested package | 9.90 ms | 9.02 ms | 11.65 ms | 9.79 ms |
| Cancel the first scan after 0.5 ms | 41.41 ms | 0.99 ms | 66.42 ms | 1.21 ms |

Each column reports the median of five runs. We alternated which build ran first on the same Linux laptop, using the same four logical CPUs. Each run used `--cold-runs 15 --iterations 30 --probe-ms 250`. Other builds were active during the test, so small differences can come from machine load.

Cargo now compiles the bundled plugins when it builds zdeck. The first search still loads and audits each plugin it uses. Subsequent scans reuse the loaded programs and check the workspace for changes.

## Results on 2026-12-13

Release build, 16-core Linux laptop. Other builds were running at the same time (load average about 7), so treat the tails (p95, max) as noisy.

The default fixture has 2,000 packages, 300 crates and 30,310 files.

| Scenario | p50 | p95 | Tasks |
|---|---:|---:|---|
| cold, monorepo root | 62 ms | 64 ms | 505 (truncated) |
| cold, deep workspace member | 68 ms | 76 ms | 485 (truncated) |
| cold, small repo | 26 ms | 32 ms | 3 |
| warm, monorepo root | 14 ms | 17 ms | 505 (truncated) |
| warm, deep workspace member | 12 ms | 14 ms | 485 (truncated) |
| warm, small repo | 0.25 ms | 0.30 ms | 3 |
| warm, no task files | 0.17 ms | 0.20 ms | 0 |
| cancel a warm scan | 0.02 to 0.05 ms | 0.08 ms | |
| cancel a cold scan after 0.5 ms | 39 ms | 58 ms | |
| pool switch, monorepo to small repo | 0.62 ms | 0.81 ms | 0 stale replies |
| pool probe, idle / during scans | 0.027 / 0.029 ms | 1.3 / 1.1 ms | |
| UI workload, idle / during scans | 0.098 / 0.097 ms | 0.33 / 0.32 ms | |
| zdeck repository, cold / warm | 66 / 3.8 ms | | 15 |

Warm root scans took about 8 ms with 100 packages, 14 ms with 2,000 and 20 ms with 10,000. Cold root scans grew to about 140 ms at 10,000 packages.

### What the 2026-12-13 run showed

- Most of the cold time is compiling built-ins. A small repo with two task files still takes about 26 ms cold and 0.25 ms warm.
- Warm scans stay bounded by the workspace member cap (64) and the result cap (512 tasks). They still grow slowly with the size of the workspace directories, because the walk lists directories with thousands of entries.
- Cancelling a warm scan returns in well under 0.1 ms. Cancelling a cold scan waits for the built-in compile in progress, which took 30 to 70 ms.
- When the directory changed during a scan, the pool delivered the new reply in under 1 ms. It discarded the stale reply.
- Scans running back to back on the pool did not measurably slow the cheap probe or the UI-thread workload.

## Limitations

- A cold scan starts with a fresh provider. The generated files are already in the OS page cache.
- The generated layout is synthetic. Use `--project` to measure a real monorepo.
- User task plugins and approved repository plugins are not loaded. Only the embedded built-ins run.
- The UI probe in `bench-tasks` uses simulated work to expose CPU or lock contention. Use `bench-input` to measure the actual terminal path.
- Numbers depend on the machine and its load. Compare runs on the same machine.
