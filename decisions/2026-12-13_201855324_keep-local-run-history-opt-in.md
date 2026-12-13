+++
schema_version = 1
id = "01M9RGXX6W9J7W28051H8B093V"
title = "Keep local run history opt-in"
date = "2026-12-13"
status = "accepted"
tags = ["history", "security"]
related_to = ["01M967GCBAMWGNY85FY44FE8HG"]
+++
## Decision

Save completed runs only when the user enables local history. Keep a bounded, private JSON Lines file in the user's state directory. Send completed commands and their original directories, durations and exit codes to a writer outside the terminal loop. Skip leading whitespace, history expansion, likely credentials and user exclusions. A private session skips both reading and writing this file.

## Why

Shell history can lack the directory and exit status that Ctrl-R filters need. Saving the shell's entire history would copy commands the user never chose to store in zdeck. Consecutive attempts can have different outcomes.

## Consequences

Filter before deduplicating. Use restored runs in Ctrl-R and their directories in Alt-C. Keep them out of automatic suggestions. Shell and Atuin history have independent privacy rules. Users can delete local records without modifying either source. Secret detection is best effort.
