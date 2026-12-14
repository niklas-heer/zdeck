+++
schema_version = 1
id = "01M9S3S2PH3N8MZ628A7CJT1R4"
title = "Precompile bundled Morrow completers"
date = "2026-12-14"
status = "accepted"
tags = ["performance", "plugins"]
related_to = ["01M9D2MBAS8X88MG2YGGSEK95T"]
+++

## Decision

Have Cargo compile the seven bundled Morrow sources against the embedded interface. Embed the bytecode and load each program on first use through the existing contract check and capability audit. Keep user and repository plugins on their current loading paths.

## Why

The first task search used to wait for several compilers. A cancelled search also had to wait for the current compilation. Compiling these fixed sources during the build moves that cost out of the interactive session.

## Consequences

- The executable grows by about 436 KiB on Linux x86-64. Building requires the same Morrow crate on the build host and target.
- Tests compare the embedded programs byte for byte with fresh builds from the bundled sources. Changes to the sources or host interface trigger a rebuild.
