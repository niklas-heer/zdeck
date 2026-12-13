+++
schema_version = 1
id = "01M9R3973T31NCK77RQ1EMP3BT"
title = "Review picker commands before running"
date = "2026-12-13"
status = "proposed"
tags = ["shell", "plugins", "security"]
related_to = ["01M9D2MBAS8X88MG2YGGSEK95T"]
+++

## Decision

Put project tasks and commands built from output into the prompt for review. Only a separate Enter at the prompt runs them.

## Why

Project files and command output can contain untrusted text. Keeping the command in the editor lets people check the arguments and see X-Ray warnings before the shell receives anything.

## Consequences

- Task discovery reuses confined built-in completers on a worker. It never invokes a task runner.
- A failed command can trigger a shortcut hint without parsing its output. The picker extracts locations only when opened, so a hint can lead to an empty list.
- Preparing a command replaces the current draft. Escape cancels the picker before replacement.
