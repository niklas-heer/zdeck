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

Embed Morrow (`morrow-lang/morrow`, pinned to tag `v0.7.0` / commit `0f569c4`, with granular features `compiler`, `std-core`, `std-semver`, `std-ini`, `std-json`, `std-toml`, `std-yaml`, `std-glob`, `std-args`, `regex`) inside `zdeck-providers` for sandboxed, statically typed user completer plugins and optional pure `config.mr` files, keeping `zdeck-core` pure and sans-I/O.

## Why

Morrow compiles to a tiny deterministic bytecode VM with `FastPlan` superinstructions and zero external dependencies, feature-gated pure `std.*` modules (`std.math`, `std.text`, `std.path`, `std.encoding`, `std.semver`, `std.regex`, `std.ini`, `std.json`, `std.toml`, `std.yaml`, `std.glob`, `std.args`), explicit fuel and memory caps, cooperative stepped preemption (`start`/`resume`/`provide`/`cancel`), generated stepped Rust host bindings (`morrow bindgen --mode stepped` emitting `INTERFACE_SOURCE`, `Capability`, `reachable_capabilities`, and `instantiate_deferred`), `CacheEnvelope` bytecode disk caching, static `pub const COMMANDS` routing metadata, pure config evaluation (`eval_pure_value`), self-contained `CompileError`/`Trap::render` diagnostics, and built-in mocked tests. Running plugins off the UI thread behind `ProviderPool` lets new keystrokes preempt running scripts within microseconds while keeping `zdeck-core` free of VM dependencies.

## Consequences

- Users and agents can write typed `.mr` completer plugins and optional pure `config.mr` config files, and validate plugins with `zdeck plugins check/test/list/iface`.
- Generated `morrow bindgen --mode stepped` bindings (`bindings::verify`, `reachable_capabilities`), `CacheEnvelope` fingerprinting, and an explicit `allow_env` list enforce contract and capability boundaries before any VM instruction runs; plugins declaring `pub const COMMANDS` route in `O(1)` without launching the VM for unrelated commands.
- Stripped release binary grows by `+1.61 MiB` under `zdeck`'s `opt-level = 3` / `thin`-LTO profile (`2.86 MiB` to `4.47 MiB`, including `std.yaml`, `std.json`, `std.toml`, `std.ini`, Thompson NFA `std.regex`, and pure `config.mr` evaluation) while warm stepped completion runs at `6.7 µs` p50 (`7.1 µs` p95), cached `.mrbc` loads run at `82.5 µs` p50, and zero-plugin sessions pay zero keystroke overhead.
