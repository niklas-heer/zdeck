+++
schema_version = 1
id = "01M9R7WGA10KVBPG9H5W6ZFXRZ"
title = "Discover declared workspace tasks without invoking runners"
date = "2026-12-13"
status = "accepted"
tags = ["plugins", "security", "completion"]
related_to = ["01M9D2MBAS8X88MG2YGGSEK95T", "01M9R3973T31NCK77RQ1EMP3BT", "01M9R5HDRSJM7KP338VG1TC14V"]
+++
## Decision

Use one task list for local runners, declared workspace members and Morrow task providers that the user installs. Keep the existing embedded Morrow completers. Allow static Rust parsers for additional runner formats. Each new parser supplies the same recipe data to completion, the picker and Command X-Ray.

This narrows the Morrow-only choice in 01M9D2MBAS8X88MG2YGGSEK95T. Both kinds of built-in obey the same configuration switch and confined file reader. A user plugin opts in with a literal `TASK_PREFIX` and declared `READS`. Discovery grants only the permitted project file reads. Even trusted repository plugins stay outside task discovery.

## Why

A project can define its commands in a Markdown heading, a YAML dependency list or a Gradle registration. Shelling out to ask the tool can evaluate project code before the user has chosen to run anything. Reimplementing every parser inside Morrow would duplicate the host's structured data readers. Static parsing keeps discovery independent of installed runners and gives the picker and preview one snapshot of each task.

## Consequences

- Opening the picker scans declared workspace patterns within fixed depth, file, byte and entry limits. A directory change only checks for likely task files. Each member directory opens relative to the project descriptor without following symlinks.
- Selecting a member task stages a quoted subshell using `builtin cd`. Enter at the prompt runs it. Recalling that command checks the exact member and command again without walking the workspace.
- The host now maintains two implementations of built-ins. Test each runner through completion, selection and typed lookup. Treat previews as partial evidence because scripts can import files, compute task names or change after discovery.
- The optional script field changes the Morrow candidate record. Source plugins recompile automatically. Users of compiled plugins need to rebuild them against the new interface.
