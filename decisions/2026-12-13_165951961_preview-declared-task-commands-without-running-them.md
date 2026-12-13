+++
schema_version = 1
id = "01M9R5HDRSJM7KP338VG1TC14V"
title = "Preview declared task commands without running them"
date = "2026-12-13"
status = "accepted"
tags = ["plugins", "security", "ux"]
related_to = ["01M9D2PYGKV1JP9EXN4TTHV5EC", "01M9R3973T31NCK77RQ1EMP3BT"]
+++

## Decision

Show literal task commands from the same manifest snapshot the built-in completer read. Run the existing advisory X-Ray rules on that text. Only attach a background preview to an exact task command when the directory and query generation still match.

## Why

A name like clean hides what a task does. People need a chance to see destructive commands before pressing Enter. Asking a task runner to explain a project can execute code in that project.

## Consequences

- The provider reads confined manifests on a worker. It follows named dependencies in the snapshot and npm hooks up to 32 tasks and 8192 bytes. It never evaluates templates, expands variables or follows imports.
- When a step resembles a credential, keep only a placeholder and its highest static warning level. Hidden steps, dynamic commands and edits since discovery can make a preview incomplete. A missing warning gives no assurance that a task is safe.
- The picker and prompt can show warnings independently of the info panel. Enter never waits for a lookup.
