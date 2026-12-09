+++
schema_version = 1
id = "01M9D2MBAS8X88MG2YGGSEK95T"
title = "Ship built-in project completers as embedded Morrow plugins"
date = "2026-12-09"
status = "accepted"
tags = ["extensibility", "plugins", "security", "completion"]
related_to = ["01M97390BNQW05HCMK5A20AP2X"]
+++
## Decision

Ship zero-config project task completers for `mise`, `just`, `make`, `npm`/`pnpm`/`bun`/`yarn`, `cargo`, `docker`/`podman compose`, and `ssh`/`scp`/`sftp` as embedded Morrow plugins (`crates/zdeck-providers/plugins/*.mr`), backed by two hardened host capabilities: `read_project_file` and `ssh_hosts`.

- Built-ins are ordinary `.mr` source embedded with `include_str!`. They pass the same `bindings::verify` contract check and `export_reaches` audit as user plugins, under the explicit `CapabilityPolicy::builtin_default()` policy. The default user-plugin policy cannot load them.
- A static `BUILTIN_SPECS` table routes commands. Each built-in compiles lazily into a `OnceLock` on the first query for one of its commands, so startup compiles nothing.
- User plugins run first and win on identical candidate values. `[plugins] builtins = false` (`PluginConfig::builtins_enabled`) turns built-ins off.
- `read_project_file` searches upward from the query `cwd` to the nearest ancestor containing `.git` (found by `stat`, never by spawning `git`), or only `cwd` outside a repository. It opens every component with `openat(O_NOFOLLOW)`, checks with `statat` and then `fstat` that the target is a regular file, caps reads at 128 KiB, rejects NUL bytes and invalid UTF-8, and always denies secret names (`.git`, `.env*`, `.npmrc`, `.netrc`, `*.pem`, `*.key`, `id_*`, `credentials*`, `secrets*`, and similar). Decoded files are cached in a 64-entry LRU keyed by `(dev, ino, mtime, size)`.
- `ssh_hosts` parses `~/.ssh/config` in Rust and returns only literal `Host` aliases. It skips patterns, never evaluates `Match`, never spawns `ssh`, and follows `Include` only inside `~/.ssh` (depth 4, 16 files, 64 KiB each, 256 hosts).

## Why

Task runners and manifests are the most common completion gap after Git, and every project already describes its tasks in a file. Writing the completers in Morrow keeps one execution path and one security model for built-in and user plugins, keeps them testable with built-in `test`/`mock` blocks, and gives users readable reference plugins. Path-based reads (`canonicalize` then `read_to_string`) are open to symlink swaps and FIFO hangs, so the reader works on directory descriptors instead.

Alternatives considered: native Rust completers per tool (faster to run, but a second code path and no plugin examples); shelling out to `mise tasks`, `just --list`, or `npm run` (slow, runs project code, and executes untrusted config).

## Consequences

- Release measurements on this repository: the first query per tool compiles its built-in in about 30 ms; warm queries answer in under 1 ms (`mise run` 0.4 ms, `cargo -p` 0.7 ms).
- Built-ins get larger budgets than user plugins (6M fuel, 32 MiB, 2,000-fuel slices) because `std.json`, `std.toml`, and `std.yaml` parse whole files.
- `std.toml` lacks multi-line strings, so the `mise` and `cargo` completers flatten `"""`/`'''` strings to their first line before parsing; `mise` falls back to `[tasks.NAME]` headers and `compose` falls back to a line scan when YAML anchors or aliases are present.
- `cargo -p` in a member crate sees only the nearest `Cargo.toml`. Workspace-wide package lists need the workspace root as `cwd`.
- Candidate values ending in `:` (such as `scp` hosts) no longer get a trailing space.
