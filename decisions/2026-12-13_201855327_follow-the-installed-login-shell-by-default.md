+++
schema_version = 1
id = "01M9RGXX6ZXNPVD7ARVRNX0ECA"
title = "Follow the installed login shell by default"
date = "2026-12-13"
status = "accepted"
tags = ["shell"]
related_to = ["01M96JTPC386QSTYSSRNRRW09N"]
+++
## Decision

Use automatic shell selection when the user has made no explicit choice. Prefer an executable Bash or Zsh from the SHELL environment variable. Otherwise look for Zsh and then Bash on PATH. Respect explicit shell options and existing configuration.

## Why

Someone installing zdeck on a Bash-only machine should be able to start it immediately. People who already chose a supported login shell should keep their aliases and functions.

## Consequences

This changes the default in the Bash support decision. Both shell adapters and their version tiers stay in place. Users who previously relied on the implicit Zsh default can set `shell = "zsh"`.
