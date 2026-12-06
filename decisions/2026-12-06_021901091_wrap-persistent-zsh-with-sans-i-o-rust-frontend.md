+++
schema_version = 1
id = "01M94JBGK3PGBATF0SNP188Z2J"
title = "Wrap persistent Zsh with sans-I/O Rust frontend"
date = "2026-12-06"
status = "accepted"
tags = ["architecture", "zsh", "testing"]
+++

## Decision

Build zdeck as a single Rust binary whose Ratatui inline frontend drives a persistent real Zsh PTY, backed by a pure sans-I/O core tested with deterministic simulation.

## Why

Thin PTY overlays fight ZLE over cursor rows and keystrokes, while replacing Zsh sacrifices shell ecosystem compatibility. Owning the prompt viewport in Rust keeps real Zsh execution while enabling IDE-style command context, predictable Enter/Tab editing, and reproducible terminal-state simulation.

## Consequences

- All Zsh scripts, aliases, functions, job control, and full-screen TUIs keep working through the persistent Zsh PTY.
- Keyboard bytes, PTY chunks, resizes, and async completion races can be fuzzed deterministically in zdeck-core against a virtual terminal.
- ZLE-only prompt widgets such as Atuin and tv must be integrated directly by zdeck instead of running inside ZLE.
