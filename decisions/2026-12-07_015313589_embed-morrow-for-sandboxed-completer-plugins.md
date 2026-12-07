+++
schema_version = 1
id = "01M97390BNQW05HCMK5A20AP2X"
title = "Embed Morrow for sandboxed completer plugins"
date = "2026-12-07"
status = "accepted"
tags = ["extensibility", "plugins", "security", "performance"]
related_to = ["01M967GCBKWMK103N2JBPP3XDZ"]
+++

## Decision

Embed Morrow (`morrow-lang/morrow`, pinned to tag `v0.3.1` / commit `2b78c05`, with granular features `compiler`, `stdlib`, `regex`) inside `zdeck-providers` for sandboxed, statically typed user completer plugins, keeping `zdeck-core` pure and sans-I/O.

## Why

Morrow compiles to a tiny deterministic bytecode VM with zero external dependencies, bundled pure `std.*` modules (`std.math`, `std.text`, `std.path`, `std.encoding`, `std.semver`, `std.regex`, `std.ini`, `std.toml`), explicit fuel and memory caps, cooperative stepped preemption (`start`/`resume`/`provide`/`cancel`), generated typed Rust host bindings (`morrow bindgen`), static capability auditing (`export_reaches`), static `pub const COMMANDS` routing metadata, self-contained `CompileError`/`Trap::render` diagnostics, and built-in mocked tests. Running plugins off the UI thread behind `ProviderPool` lets new keystrokes preempt running scripts within microseconds while keeping `zdeck-core` free of VM dependencies.

## Consequences

- Users and agents can write typed `.mr` completer plugins (using `std.*` including linear-time `std.regex`, `std.toml`, and `std.ini`) and validate them with `zdeck plugins check/test/list/iface`.
- Generated `morrow bindgen` bindings (`bindings::verify`), static `export_reaches` auditing, and an explicit `allow_env` list enforce contract and capability boundaries before any VM instruction runs; plugins declaring `pub const COMMANDS` route in `O(1)` without launching the VM for unrelated commands.
- Stripped release binary grows by `+1.38 MiB` under `zdeck`'s `opt-level = 3` / `thin`-LTO profile (`2.86 MiB` to `4.25 MiB`) while warm stepped completion runs at `6.7 µs` p50 (`7.2 µs` p95) and zero-plugin sessions pay zero keystroke overhead.
