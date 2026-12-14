+++
schema_version = 1
id = "01M9S272YDKGZMSKFAY582MYR2"
title = "Review workflows in the current prompt"
date = "2026-12-14"
status = "accepted"
related_to = ["01M9RMHQKHZ5D8Q1F31T1FMJM4", "01M9RGXX6W9J7W28051H8B093V"]
+++
## Decision

Use one inline form for contextual examples and saved workflows. Substitute each value at the original argument positions and quote it as one shell word. Enter returns a draft to the current editor. Esc restores the previous draft.

## Why

Starting another shell loses the current editing context. A form lets people inspect substitutions before they run anything.

## Consequences

- The host sends the template and its parameter positions from one validated read. The editor performs no file access.
- Only simple arguments in examples get fields. Shell expressions stay available for manual editing.
- F4 recognizes repeated successful command pairs in the same directory and session. This extends the fixed suggestion catalog to simple named tasks. Private sessions, excluded commands and restored history stay out.
- Saving a proposal requires reviewing and running a separate save command.
