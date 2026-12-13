+++
schema_version = 1
id = "01M9RVP7Q4EB1GP61ZKS88NE4P"
title = "Match questions and errors to a local command catalog"
date = "2026-12-13"
status = "accepted"
tags = ["shell", "privacy", "ux"]
related_to = ["01M9R3973T31NCK77RQ1EMP3BT", "01M9RMHQKHZ5D8Q1F31T1FMJM4"]
+++

## Decision

Use a local classifier for explicit questions and common failure messages. It ranks fixed commands with explanations and can decline a weak match. Only filtered failure context from the current session can inform the empty Ask page.

## Why

People often know what they want to inspect without knowing a flag or subcommand. Fixed suggestions keep paths, secrets and arbitrary arguments out of generated shell syntax.

## Consequences

- New intents require examples and tests. The assistant cannot invent a command outside its catalog.
- No prompt, history or error text leaves the machine. Accepting a suggestion changes the draft and requires a separate Enter to run.
