+++
schema_version = 1
id = "01M9D2PYGKV1JP9EXN4TTHV5EC"
title = "Keep command X-Ray strictly advisory"
date = "2026-12-09"
status = "proposed"
tags = ["security", "ux", "architecture"]
+++

## Decision

Command X-Ray warns about footguns from a pure zdeck-core analyzer and never blocks or delays Enter; glob previews match one directory level in Rust without a shell, and variable previews report only set, empty or unset.

## Why

Guardrails that can block submission break the invariant that Enter never drops, and previews that run a shell or return values could execute user input or leak secrets into the TUI.

## Consequences

- Warnings stay deterministic and testable under seeded simulation, and show in the status bar even when F1 hides the info panel.
- Glob previews are approximate: capped at 500 entries and 25 ms per query, last path component only, no ** and no symlink following.
- The Zsh and Bash vars handlers validate identifiers and use ${+parameters} or ${!name+x}, so they work on Bash 3.2 without eval.
- Users can still run a flagged command; X-Ray informs, it does not protect.
