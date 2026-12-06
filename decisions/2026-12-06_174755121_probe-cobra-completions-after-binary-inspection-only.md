+++
schema_version = 1
id = "01M967GCBHSK0F0VDE51HH84XF"
title = "Probe Cobra completions after binary inspection only"
date = "2026-12-06"
status = "accepted"
tags = ["completion", "security", "providers"]
+++

## Decision

Probe __complete for Cobra CLIs only on explicit Tab after non-executing binary inspection and strict PATH trust checks.

## Why

Blindly passing __complete to arbitrary binaries can trigger destructive behavior or execute untrusted workspace code, and live cluster completions like kubectl can incur network latency on passive typing.

## Consequences

- Cobra binaries outside Carapace get rich subcommand, flag, and description completions safely.
- Refuses slash-containing command words, shell functions, worktree binaries, and writable or untrusted PATH directories.
- Caches binary inspection verdicts by realpath, size, and mtime to avoid repeat scans.
- Subprocess probes see zdeck's environment rather than variables exported later in the Zsh session.
