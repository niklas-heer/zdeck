+++
schema_version = 1
id = "01M967GCBKWMK103N2JBPP3XDZ"
title = "Ship declarative abbreviations now and defer Lua"
date = "2026-12-06"
status = "accepted"
tags = ["extensibility", "config", "performance"]
+++

## Decision

Ship Fish-style space-triggered [abbr] in config.toml for v0.2 and defer an embedded Lua crate (crates/zdeck-lua) until custom ZLE-style widgets justify it.

## Why

Abbreviations cover the main day-to-day scripting request at zero startup cost and zero binary growth. Embedding vendored Lua 5.4 adds ~0.4 MiB and requires a C toolchain in Nix and cross-compilation builds.

## Consequences

- v0.2 keeps ~2.3 MiB stripped binary size, ~30 ms boot, and pure-Rust builds.
- Expanding [abbr] on Space only preserves invariant I1 on Enter.
- Future Lua scripting stays cleanly scoped outside zdeck-core as an opt-in off-keystroke-path provider crate.
