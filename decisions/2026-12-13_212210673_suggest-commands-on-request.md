+++
schema_version = 1
id = "01M9RMHQKHZ5D8Q1F31T1FMJM4"
title = "Suggest commands on request"
date = "2026-12-13"
status = "accepted"
tags = ["shell", "history", "ux"]
related_to = ["01M9RGXX6W9J7W28051H8B093V", "01M9R3973T31NCK77RQ1EMP3BT"]
+++

## Decision

Open suggested commands through F4. Offer fixed command strings and explain each choice. Enter in the picker puts the command in the editor for review.

## Why

A failed command, the Git status and repeated steps can help someone decide what to do next. Copying shell output or arbitrary arguments could expose sensitive data or change the meaning of a command.

## Consequences

- Only successful steps in the same directory and session count toward a repeated sequence.
- Saved history stays out of suggestions. The picker creates no new store.
- The short catalog misses uncommon commands. Users can still search tasks and history directly.
