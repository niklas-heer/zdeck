+++
schema_version = 1
id = "01M9RKQMKDGDVH829BJ4PESX52"
title = "Keep prompt practice inside the editor"
date = "2026-12-13"
status = "accepted"
tags = ["ux", "shell"]
related_to = ["01M9RK2CF1GZ52DGV3GG6QPZW1"]
+++

## Decision

Use the real editor with sample data in guided setup. Handle effects inside the practice session and give the terminal only a view and coaching text.

## Why

People can try the keys they will use in a shell without running commands, reading a project or saving history.

## Consequences

- Only sample tasks, files and history appear during practice.
- Only `mise run test` simulates a failure. No shell, external provider or editor starts.
- Leaving practice discards the temporary prompt and keeps the wizard choices.
