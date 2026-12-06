+++
schema_version = 1
id = "01M967GCBAMWGNY85FY44FE8HG"
title = "Use dedicated recall state for Up history mode"
date = "2026-12-06"
status = "accepted"
tags = ["ux", "architecture", "history"]
+++

## Decision

Implement Up-key history mode as a dedicated Deck.recall state with up_key_mode defaulting to search, rather than overloading OverlayKind.

## Why

In Up history mode, the live editor displays the selected command so Enter submits it directly without breaking invariant I1. Keeping recall separate from Ctrl-R search preserves Up-Up-Enter muscle memory and lets Ctrl-R upgrade into full fuzzy search.

## Consequences

- Invariant I1 stays intact because Enter submits the visible editor buffer.
- Adds invariant I14: provider query replies never mutate editor_text().
- History recall stops mutating the prompt on late Atuin replies and enriches metadata below the selection.
- Adds a small recall module in zdeck-core that must stay synchronized with completion debounce cancellation.
