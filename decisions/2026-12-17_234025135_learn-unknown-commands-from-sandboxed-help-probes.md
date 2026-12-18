+++
schema_version = 1
id = "01MA361QNFYBDG061BRP45WANP"
title = "Learn unknown commands from sandboxed help probes"
date = "2026-12-17"
status = "accepted"
tags = ["completion", "providers", "security", "ux"]
related_to = ["01M9DA9NJNEBBGR9ZPZD7TVVB1", "01M967GCBHSK0F0VDE51HH84XF"]
+++

## Decision

For installed commands without a built-in spec, run `<binary> [listed subcommand...] --help` once per binary version inside a sandbox, parse it, and cache the result to offer subcommands, flags and a summary while the user types.

## Why

Users expect zdeck to know what a freshly installed tool can do, and non-executing sources (whatis, tldr, Carapace) miss most new CLIs such as `agent`. Help output is the one source every CLI ships. The earlier stance against scraping `--help` came from the risk of running untrusted code, which the sandbox and trust rules now contain.

## Consequences

- Probes run only for trusted PATH binaries outside the workspace, never set-ID or denylisted ones, in their own session with a cleared environment, no stdin and a 2 s limit.
- Linux confines probes with Landlock (writes only to a private temp dir) plus seccomp (no sockets, no `TIOCSTI`, no io_uring); macOS uses a sandbox-exec profile. Without a sandbox, probes are refused.
- Only subcommand names the parent's help listed are ever passed, and never a bare `help`.
- Successful results are cached in ~/.cache/zdeck/help-v1 for 7 days; failures only for the session. `command_discovery = false` turns it off. A tool that ignores `--help` still runs once, contained by the sandbox.
