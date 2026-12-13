+++
schema_version = 1
id = "01M9R2AREGP0WGNXRP2CYHEKR7"
title = "Use the published Morrow runtime"
date = "2026-12-13"
status = "proposed"
tags = ["plugins", "rust", "packaging"]
related_to = ["01M97390BNQW05HCMK5A20AP2X", "01M9D2MBAS8X88MG2YGGSEK95T"]
+++

## Decision

Pin the Rust dependency named `morrow` to the `morrow-lang` package on crates.io, starting with 1.0.0.

## Why

The `morrow` package on crates.io is unrelated. Cargo reports an invalid package name when it scans the template manifest in the v1.0.0 Git tag. The published sources matched that tag across the seven Rust crates and the bundled standard library.

## Consequences

- Cargo.lock supplies the checksums for both Cargo and Nix builds. Nix no longer needs a separate Git source hash.
- Keep the existing feature list and host policy. Each built-in also declares its allowed host calls with `uses` so Morrow catches accidental permission changes at compile time.
