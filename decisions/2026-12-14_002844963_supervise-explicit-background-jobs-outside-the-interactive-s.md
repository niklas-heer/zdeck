+++
schema_version = 1
id = "01M9RZ7BH3ZWZ8MVSJYK70H52N"
title = "Supervise explicit background jobs outside the interactive shell"
date = "2026-12-14"
status = "accepted"
tags = ["jobs", "shell", "privacy"]
+++

## Decision

Start background jobs only through zdeck jobs run. A separate supervisor owns the child process group. Store bounded logs and state in the user’s private state directory. Poll completion notices through the inspector at prompt boundaries.

## Why

People need to follow a build and close the shell without losing its logs or accidentally stopping another process when an operating system reuses a process ID.

## Consequences

- The supervisor accepts stop requests only for its own live child.
- The user can review log, stop and rerun commands in F4 before pressing Enter at the prompt.
- Job output can contain private text. Keep it separate from shell history and provide explicit removal.
