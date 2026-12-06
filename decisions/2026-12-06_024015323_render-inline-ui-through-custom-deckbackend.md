+++
schema_version = 1
id = "01M94KJCYVMCZCBZF46QYCJ6W0"
title = "Render inline UI through custom DeckBackend"
date = "2026-12-06"
status = "accepted"
tags = ["ui", "ratatui", "testing"]
+++

## Decision

Implement a custom ratatui Backend (DeckBackend) over Write instead of using crossterm, driven by core-owned terminal dimensions and cursor anchors.

## Why

zdeck owns raw stdin exclusively across prompt and passthrough modes; removing crossterm prevents competing stdin readers and makes the production Ratatui renderer byte-deterministic for simulation against vt100.

## Consequences

- Deterministic simulation tests run the real production UI renderer directly into a virtual terminal oracle.
- Trailing blank trimming with CSI K reduces terminal reflow corruption on resize.
- zdeck maintains its own small ANSI emitter and raw-mode Termios guard in zdeck-tui and zdeck-pty.
