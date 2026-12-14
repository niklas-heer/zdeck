+++
schema_version = 1
id = "01M9S01AZNKX2RX1AAAB5AVTXF"
title = "Start login Bash as a login shell and signal Zsh readiness without terminfo"
date = "2026-12-14"
status = "accepted"
tags = ["shell", "compatibility"]
+++

## Decision

Use Bash --login --noprofile with a one-time PROMPT_COMMAND to load the private shim. Clear the bootstrap environment before sourcing profiles. In Zsh without cursor-up support, send the ready frame directly from the prompt hook.

## Why

Bash ignores --rcfile in login mode. Reading profiles in a non-login shell skipped logout hooks. A zero-width Zsh prompt could disappear in single-line mode, leaving the frontend waiting for its ready frame.

## Consequences

- Bash owns login_shell and logout handling. The shim sources the usual profiles once.
- Exercise login, interrupted input and missing terminfo through real PTYs.
