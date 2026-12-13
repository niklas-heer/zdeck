+++
schema_version = 1
id = "01M9RK2CF1GZ52DGV3GG6QPZW1"
title = "Offer guided setup before shell startup"
date = "2026-12-13"
status = "accepted"
tags = ["ux", "shell"]
related_to = ["01M9RGXX6W9J7W28051H8B093V", "01M9RGXX6ZXNPVD7ARVRNX0ECA"]
+++

## Decision

Offer setup before starting the shell on a plain interactive launch without a config or prior dismissal. Reuse the settings editor and require explicit confirmation on the review page.

## Why

New users can see what changes before saving. Existing configurations and scripted launches need predictable startup. Setup must release the terminal before the shell starts.

## Consequences

- Escape remembers dismissal in the state directory and starts the shell with defaults. Ctrl-C leaves setup pending.
- Only the review page can save. Local history remains off by default and setup never grants widget permissions.
- Setup and settings share a foreground input loop. The shell can take over without competing with a background reader.
- Users can rerun zdeck setup. Morrow configuration stays read-only.
