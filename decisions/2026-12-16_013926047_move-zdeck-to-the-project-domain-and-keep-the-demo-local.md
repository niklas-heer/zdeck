+++
schema_version = 1
id = "01M9Y8276ZK6T2CXCZDMPHY1ZD"
title = "Move zdeck to the project domain and keep the demo local"
date = "2026-12-16"
status = "accepted"
tags = ["website", "deployment"]
supersedes = ["01M9S5QX0WSY5V234K8TD7N65Y"]
superseded_by = []
depends_on = []
related_to = []
+++
## Decision

Publish [zdeck](https://zdeck.nheer.io/) on the shared project domain. Keep the existing zdeck Worker and both custom domains. Redirect zdeck.nheer.com to the same path and query on zdeck.nheer.io. The interactive [terminal](https://zdeck.nheer.io/#demo) runs entirely in the browser.

## Why

Project sites share nheer.io while personal writing stays on nheer.com. Old links to the demo and installation instructions should keep working. No shell, account, stored settings or installer depends on the old hostname.

## Consequences

Build the website from the workspace version after publishing the release. Serve static assets directly. Only `/_events/*` runs the Worker to count fixed actions through a private service binding. Keep typed filters and commands local. A blocked request or counter outage must leave the demo and installation instructions usable.

Keep fonts, artwork and the recording with the page. Load the recording on request. Check both hostnames before changing the redirect. See the [site guide](../site/README.md) for deployment and rollback.
