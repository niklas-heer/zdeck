+++
schema_version = 1
id = "01M94KJCYX7DJTHYKQVZVS87HW"
title = "Use dedicated OS threads without async runtime"
date = "2026-12-06"
status = "accepted"
tags = ["runtime", "architecture", "performance"]
+++

## Decision

Drive the zdeck runtime with dedicated OS threads for stdin, PTY, FIFO, and signals feeding an mpsc event channel plus a bounded provider worker pool, without tokio or another async runtime.

## Why

Terminal PTY I/O, blocking FIFO reads, raw termios restoration, and subprocess killing map directly to synchronous OS primitives with lower compile cost, smaller binaries, and simpler deterministic reasoning.

## Consequences

- Fast workspace builds and minimal dependency footprint.
- Provider cancellation cleanly kills child process groups on timeout or supersession.
- Blocking reads stay isolated on dedicated threads so key-to-frame latency never blocks on I/O.
