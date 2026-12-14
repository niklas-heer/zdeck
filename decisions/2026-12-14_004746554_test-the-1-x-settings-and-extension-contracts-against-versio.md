+++
schema_version = 1
id = "01M9S0A6BTECTN3JT6RYBXD24M"
title = "Test the 1.x settings and extension contracts against versioned fixtures"
date = "2026-12-14"
status = "accepted"
tags = ["compatibility", "config", "morrow"]
+++

## Decision

Keep documented 1.0 configuration keys and Morrow source contracts compatible through 1.x. Exercise an unchanged sample configuration and versioned completers, widgets and diagnostics on every build. Keep the existing compiled-plugin contract check.

## Why

People should be able to upgrade their shell without silently losing preferences, granting new access or rebuilding scripts that worked on 1.0.

## Consequences

- Add settings with compatible defaults and keep permissions opt-in. Preview migrations before changing user files.
- Review contract changes against the checked-in source and bytecode examples. Reject incompatible bytecode before running it and direct users to rebuild from source.
