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

Embed Morrow (`morrow-lang/morrow`, pinned to tag `v0.2.0` / commit `adc17ab`) inside `zdeck-providers` for sandboxed, statically typed user completer plugins, keeping `zdeck-core` pure and sans-I/O.

## Why

Morrow compiles to a tiny deterministic bytecode VM with zero external dependencies, bundled pure `std.*` modules, explicit fuel and memory caps, cooperative stepped preemption (`start`/`resume`/`provide`/`cancel`), static capability auditing (`export_reaches`), rich multi-span diagnostics/traps (`render_diagnostics`/`render_trap`), and built-in mocked tests. Running plugins off the UI thread behind `ProviderPool` lets new keystrokes preempt running scripts within microseconds while keeping `zdeck-core` free of VM dependencies.

## Consequences

- Users and agents can write typed `.mr` completer plugins (including `std.path`, `std.text`, `std.semver`, `std.math`, and `std.encoding`) and validate them with `zdeck plugins check/test/list/iface`.
- Static `export_reaches` auditing and an explicit `allow_env` list enforce capability boundaries before any VM instruction runs.
- Stripped release binary grows by `+1.24 MiB` under `zdeck`'s `opt-level = 3` / `thin`-LTO profile (`2.86 MiB` to `4.10 MiB`) while warm stepped completion runs at `10.9 µs` p50 (`12.6 µs` p95) and zero-plugin sessions pay zero keystroke overhead.
