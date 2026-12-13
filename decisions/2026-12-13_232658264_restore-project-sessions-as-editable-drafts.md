+++
schema_version = 1
id = "01M9RVP7PRNKYGDXZR88ZBC5RP"
title = "Restore project sessions as editable drafts"
date = "2026-12-13"
status = "accepted"
tags = ["shell", "privacy"]
related_to = ["01M9R3973T31NCK77RQ1EMP3BT", "01M9RGXX6W9J7W28051H8B093V"]
+++

## Decision

Save named workflows and project sessions only on explicit request. Keep them in a private local store separate from command history. Restrict parameters to simple unquoted positions and quote each value. Restore the directory and draft without executing commands.

## Why

A developer can resume a task without replaying yesterday’s side effects. A command template also needs a boundary between the template author’s shell syntax and supplied values.

## Consequences

- Recent commands require an explicit count and local history. Saved sessions do not recreate jobs or environment variables.
- The editor shows the result before execution. Users remain responsible for the template and its arguments.
