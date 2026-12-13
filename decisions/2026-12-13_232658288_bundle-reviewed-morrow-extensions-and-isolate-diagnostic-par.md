+++
schema_version = 1
id = "01M9RVP7QGPHQB83PP0HAY2XMW"
title = "Bundle reviewed Morrow extensions and isolate diagnostic parsers"
date = "2026-12-13"
status = "accepted"
tags = ["morrow", "plugins", "privacy"]
related_to = ["01M9R9FMSVFVFF3YYZYNWPZ1CD", "01M9R3973T31NCK77RQ1EMP3BT"]
+++

## Decision

Ship the registry inside the binary. Show file destinations and permissions before installation. Load diagnostic parsers from the user configuration only, in a bounded Morrow VM without host functions.

## Why

Developers need a way to try a plugin without granting a repository access to command output or trusting an online catalog. The host can turn a reported location into a reviewable editor command.

## Consequences

- Updating the bundled catalog requires a new binary. Installation preserves existing edits and permissions.
- Opening Problems sends filtered lines to matching user parsers. Repository completers never receive this input.
