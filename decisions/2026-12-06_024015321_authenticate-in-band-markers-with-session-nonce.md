+++
schema_version = 1
id = "01M94KJCYSCZSQXNXS83AK1R8T"
title = "Authenticate in-band markers with session nonce"
date = "2026-12-06"
status = "accepted"
tags = ["protocol", "security", "terminal"]
+++

## Decision

Frame Zsh lifecycle markers with private OSC 7734 sequences authenticated by a per-session 128-bit hex nonce, while emitting standard OSC 133 and OSC 7 to the outer terminal.

## Why

Unauthenticated markers can be spoofed by nested shells or program output, corrupting prompt ownership; keeping the nonce private to Zsh prevents spoofing while outer OSC 133/7 keeps terminal shell integration working.

## Consequences

- Wrong-nonce or malformed OSC 7734 sequences pass through verbatim and never trigger mode transitions.
- Outer terminals retain native prompt-jump and cwd integration.
- The streaming PTY scanner must handle arbitrary chunk splits across ESC, OSC, and BEL/ST boundaries.
