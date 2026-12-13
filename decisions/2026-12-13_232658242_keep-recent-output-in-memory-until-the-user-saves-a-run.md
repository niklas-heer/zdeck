+++
schema_version = 1
id = "01M9RVP7P20SPZVZ3H5W2FJNZ3"
title = "Keep recent output in memory until the user saves a run"
date = "2026-12-13"
status = "accepted"
tags = ["output", "privacy"]
related_to = ["01M9R3973T31NCK77RQ1EMP3BT", "01M9RGXX6W9J7W28051H8B093V"]
+++

## Decision

Keep up to 16 eligible runs and 1 MiB of captured bytes per session. Scope search, comparison and retry to the working directory. Pinning protects a baseline in memory. Only Alt-S in Past output saves a filtered text snapshot.

## Why

Opening the editor used to displace the errors that led there. Keeping the failing run available makes it possible to open the next location and compare the fix without copying logs into shell history.

## Consequences

- Private mode, capture settings and command exclusions limit retention. Redaction can miss secrets, so users must check output before saving it.
- The private output file holds up to 16 snapshots and 4 MiB. Clearing it leaves live sessions intact.
- Retry stages a command for review. A successful rerun clears its failure.
