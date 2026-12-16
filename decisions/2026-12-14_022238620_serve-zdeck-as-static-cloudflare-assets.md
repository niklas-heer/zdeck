+++
schema_version = 1
id = "01M9S5QX0WSY5V234K8TD7N65Y"
title = "Serve zdeck as static Cloudflare assets"
date = "2026-12-14"
status = "superseded"
superseded_by = ["01M9Y8276ZK6T2CXCZDMPHY1ZD"]
tags = ["website", "deployment"]
+++
## Decision

Serve zdeck.nheer.com from a separate Cloudflare Worker with static assets. Keep the site in the zdeck repository and read its release version from Cargo.toml.

## Why

Niklas asked for a product site on a subdomain of his main site. An independent deployment keeps changes to the demo and release links away from the personal site's Worker, database and scheduled jobs.

## Consequences

- The interactive prompt filters fixed examples in the browser. It never needs a shell, a database or access to the visitor’s files.
- Fonts, artwork and the recording ship with the page. The recording loads only on request.
- The release maintainer runs the site deployment after the archives are public. See the [site guide](../site/README.md) for checks and rollback.
