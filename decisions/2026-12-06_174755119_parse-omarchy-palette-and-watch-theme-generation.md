+++
schema_version = 1
id = "01M967GCBFDVYC67SYMQ10HJWP"
title = "Parse Omarchy palette and watch theme generation"
date = "2026-12-06"
status = "accepted"
tags = ["theme", "omarchy", "ui"]
+++

## Decision

Default theme to auto (Omarchy colors.toml when present, else terminal ANSI), enforce a contrast floor without painting solid backgrounds, and watch ~/.local/state/omarchy/current/ for theme.generation writes.

## Why

omarchy-theme-set removes and replaces current/theme before writing theme.generation, so watching colors.toml directly breaks on the first switch. Several Omarchy themes have low-contrast muted values or dark-grey red, and Omarchy terminals rely on translucent backgrounds.

## Consequences

- Theme switches reload live in Prompt mode without touching Running output (I4).
- Terminal translucency stays intact because zdeck never paints a solid background fill.
- Readability holds across dark and light Omarchy themes via luminance-derived contrast floors and non-color error cues.
- Adds a prompt-boundary stat fallback so macOS and manual edits also reload.
