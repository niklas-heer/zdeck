+++
schema_version = 1
id = "01M9R9FMSVFVFF3YYZYNWPZ1CD"
title = "Keep status widgets outside rendering"
date = "2026-12-13"
status = "accepted"
tags = ["plugins", "security", "ui"]
related_to = ["01M97390BNQW05HCMK5A20AP2X", "01M967GCBFDVYC67SYMQ10HJWP", "01M9R2AREGP0WGNXRP2CYHEKR7"]
+++
## Decision

Keep the existing top line by default. Allow an inline bar above or below the editor and drawer, in both places or hidden. Give the editor space first and keep risk warnings visible when space allows.

A background worker supplies a prompt snapshot to pure Morrow widgets from the user's configuration directory. Widgets receive no host functions. Only user settings can enable Kubernetes, resource sampling or the external Starship process.

## Why

Rendering and typing must stay independent of file reads, external commands and widget code. A terminal resize or a late Git reply should never rerun Starship commands for the current prompt.

## Consequences

Discard stale replies. Redraw only when displayed data changes. Keep the last working widget after a broken edit. Pass one plain Starship line to Morrow. Users who enable Starship trust its configuration to run in the current directory.
