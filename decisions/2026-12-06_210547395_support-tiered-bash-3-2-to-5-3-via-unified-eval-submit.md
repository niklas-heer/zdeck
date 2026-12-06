+++
schema_version = 1
id = "01M96JTPC386QSTYSSRNRRW09N"
title = "Support tiered Bash 3.2 to 5.3 via unified eval submit"
date = "2026-12-06"
status = "accepted"
tags = ["architecture", "bash", "shell", "compatibility"]
+++

## Decision

Add Bash support using one non-ESC key-triggered FIFO RPC and top-level `__zdeck_pre;eval` submit path across Bash 3.2+, progressively unlocking typeahead recovery (4.3+), EPOCHREALTIME durations (5.0+), and PROMPT_COMMAND array chaining (5.1+), while keeping Zsh as the unchanged default.

## Why

Bash 3.2 lacks READLINE_LINE, PS0, EPOCHREALTIME, and 3+ byte bind -x sequences, while Bash 5.0 exits on eval syntax errors and compgen -c takes ~100 ms. One unified top-level submit hook avoids PS0/DEBUG trap gaps and lets every Bash version run the full inline IDE while higher versions unlock richer capabilities.

## Consequences

- Zsh keeps its exact script, 6.5 ms cold boot, and simulation trace determinism with zero new startup probes.
- Stock macOS /bin/bash 3.2 works out of the box (Tier 1) and zdeck doctor reports detected Bash version, tier, and unlocked capabilities.
- Per-call FIFO open/close plus declare +x PS1 PS2 and set +x inside hooks prevent FD and nonce leaks to child processes.
- Bash reports $PATH so the host indexes external commands in Rust instead of running 100 ms compgen -c.
