+++
schema_version = 1
id = "01M9RYNCSBCBTT4BY9MS5QDMTH"
title = "Make daily startup reversible"
date = "2026-12-14"
status = "accepted"
tags = ["shell", "ux"]
+++

## Decision

Only an explicit daily setup action may add a marked block to the user’s shell startup file. Skip remote and noninteractive sessions. Guard hosted and native sessions against nesting.

## Why

Users need a way to start zdeck in each new terminal and a way back when their shell setup changes.

## Consequences

- Back up existing startup files before editing them.
- Allow a one-shell bypass, a persistent pause and removal.
- Starting the wrapped shell can run startup code a second time.
