+++
schema_version = 1
id = "01M9D2DHPS648T214VQMBV13Y5"
title = "Gate repository plugins behind hash-pinned non-modal trust"
date = "2026-12-09"
status = "accepted"
tags = ["plugins", "security", "ux"]
related_to = ["01M97390BNQW05HCMK5A20AP2X"]
+++

## Decision

Load `<repo>/.zdeck/plugins/*.mr` only after the user approves that exact file version through the `Alt-P` review. Key each decision by `(git_common_dir, rel_path, source_sha256)`, persist `AllowAlways` and `Deny` in `$XDG_STATE_HOME/zdeck/trusted-plugins.json` (0600, `O_NOFOLLOW`, `flock`-guarded atomic writes, fail closed on corrupt data), keep `AllowSession` in memory, read each plugin once and promote the already-compiled program on approval, and run repository plugins under `CapabilityPolicy::repo_ceiling()` (intersected with the user's policy) with a mandatory non-empty `COMMANDS`.

## Why

Repository content is attacker-controlled: auto-running it would hand any cloned repo code execution inside the completer, and a modal prompt risks typeahead `Enter` approving it. Hashing the raw bytes binds approval to what the user reviewed, the single read removes the window between audit and load, and keying by the Git common directory lets linked worktrees share approvals without a `git` subprocess. Ownership checks against the effective uid block a planted `/tmp/.git`.

## Consequences

- Pending plugins only surface as a status badge; nothing opens or steals keys until the user presses `Alt-P`, and the review defaults to `Deny`.
- Any edit to a plugin file changes its hash and asks again; denied versions stay quiet until edited.
- Repository plugins can never reach `ssh_hosts` or `env`, never run as wildcard completers, and `.mrb` bytecode, symlinks, files over 64 KiB, and more than 16 plugins per repo are refused.
- Bytecode caches for repository plugins live under `<cache_dir>/repo/<source_sha256>.mrbc`, separate from user plugin caches.
- Plugins are rescanned when the prompt's working directory changes, so edits in the same directory are picked up on the next `cd`.
