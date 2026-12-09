+++
schema_version = 1
id = "01M9DA9NJNEBBGR9ZPZD7TVVB1"
title = "Enrich command completions and info from non-executing local sources"
date = "2026-12-09"
status = "accepted"
tags = ["completion", "providers", "security", "ux"]
+++

## Decision

Sync the hosted shell's live $PATH over Names frames and enrich both command-position completions and the contextual info panel from non-executing local sources: a disk-cached system apropos/whatis index, local tldr/tealdeer markdown pages, live binary path/symlink/script-header provenance, and built-in shell builtin summaries.

## Why

Previously PathCommandsProvider scanned zdeck's startup PATH with blank descriptions, Carapace returned empty top-level summaries, and the offline info table covered only 20 commands. Scraping arbitrary binaries with --help would risk executing untrusted code or adding latency, whereas OS man-page databases, local tldr caches, and read-only path/header inspection cover thousands of installed commands safely with zero startup cost.

## Consequences

- Zsh and Bash report live $PATH inside ShellFrame::Names so direnv, mise, nix develop, and export PATH changes update PathCommandsProvider and provenance lookups immediately.
- A single background thread loads or refreshes $XDG_CACHE_HOME/zdeck/whatis-v1.tsv (mode 0600, TTL 24h, man-db mtime check) via system apropos without adding cold-start latency.
- Deck merges Carapace subcommand/flag metadata with CommandKnowledge top-level summaries, local tldr examples, and resolved path/script-comment provenance.
- Users can disable local command knowledge with command_knowledge = false, and zdeck doctor reports apropos cache and local tldr availability.
