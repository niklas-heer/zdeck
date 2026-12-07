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

Embed Morrow (morrow-lang/morrow, pinned git rev 1bf56be) inside zdeck-providers for sandboxed, statically typed user completer plugins, keeping zdeck-core pure and sans-I/O.

## Why

Morrow compiles to a tiny deterministic bytecode VM with zero external dependencies, explicit fuel and memory caps, cooperative stepped preemption (start/resume/provide/cancel), static capability auditing (export_reaches), and built-in mocked tests. Running plugins off the UI thread behind ProviderPool lets new keystrokes preempt running scripts within microseconds while keeping zdeck-core free of VM dependencies.

## Consequences

- Users and agents can write typed .mr completer plugins and validate them with zdeck plugins check/test/list/iface.
- Static export_reaches auditing and an explicit allow_env list enforce capability boundaries before any VM instruction runs.
- Stripped release binary grows by +1.02 MiB under zdeck's opt-level=3/thin-LTO profile (2.86 MiB to 3.88 MiB) while warm stepped completion runs at 10.5 us p50 (11.7 us p95) and zero-plugin sessions pay zero keystroke overhead.
