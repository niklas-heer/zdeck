+++
schema_version = 1
id = "01M94KJCYNA5YFGPSMFMY9TD2W"
title = "Use headless ZLE with key-triggered FIFO RPC"
date = "2026-12-06"
status = "accepted"
tags = ["architecture", "zsh", "pty"]
+++

## Decision

Keep persistent Zsh inside a headless ZLE prompt controlled over two close-on-exec FIFOs and a dedicated key-triggered widget rather than zle -F submission or PTY key forwarding.

## Why

Local Zsh 5.9.2 probes showed zle -F cannot execute accept-line reliably and zsocket leaks fds to children, whereas sysopen -o cloexec FIFOs with a key-triggered zle .accept-line preserve history, aliases, precmd/preexec, Atuin/Zoxide hooks, and PS2 continuation.

## Consequences

- Real Zsh execution, job control, hooks, and history work unchanged.
- Control fds never leak into child processes.
- Typeahead during command execution must be recovered via an explicit sync RPC on prompt return.
