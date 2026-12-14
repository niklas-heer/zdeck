+++
schema_version = 1
id = "01M9RZH8R9S714MYMF64M92266"
title = "Add shortcuts without displacing existing shell controls"
date = "2026-12-14"
status = "accepted"
tags = ["accessibility", "settings", "shell"]
+++

## Decision

Allow aliases for action picker entries only on free keys. Reject collisions and reserved terminal controls. Report skipped aliases in doctor and keep the rest of the configuration when an optional table has a typo.

## Why

People need alternatives for keys intercepted by a terminal, keyboard layout or multiplexer. Commands and paste must still behave predictably after a configuration change.

## Consequences

- Aliases can open a picker or change a display preference. They cannot submit commands.
- The action picker shows effective aliases and the original shortcuts.
- Recovery previews changes and backs up settings before writing.
