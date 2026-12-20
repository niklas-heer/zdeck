# Working in zdeck

`zdeck` is a Rust binary that wraps a persistent Zsh PTY in a Ratatui inline IDE frontend.

## Architecture boundaries

- Keep state transitions, input handling, completion ranking, and protocol parsing pure and deterministic inside `crates/zdeck-core` (sans-I/O). Never call wall-clock time, real PTYs, or external processes directly from `zdeck-core`.
- Keep OS/PTY I/O, terminal rendering, and external tool bridges inside `crates/zdeck-cli` (and dedicated adapter crates when the workspace grows).
- Design new state transitions so they can be exercised by seeded deterministic simulation tests that verify terminal and keybinding invariants (for example: Enter never drops when the menu is closed, alt-screen always restores cleanly, and scrollback above the inline viewport is never corrupted).

## Decisions

Durable architectural and tooling choices live in `decisions/` using [vrdx](https://github.com/niklas-heer/vrdx).

- Install `vrdx` with `brew install niklas-heer/tap/vrdx` (or from source) and run `vrdx guide` for conventions.
- Consult existing records with `vrdx context "<question>" --json` before making consequential architectural or tooling changes.
- Create new records with `vrdx new --from-json - --json` (or `vrdx new "<title>" --body-file <file>`) and validate with `vrdx validate --json`.

## Verification

Run the baseline checks before committing:

```sh
mise run check
```

This runs formatting (`cargo fmt`), strict Clippy lints (`cargo clippy --workspace --all-targets --all-features -- -D warnings`), unit/integration/doc tests, and `vrdx validate --json`.

The Morrow files under `crates/zdeck-providers` work with the stock `morrow` CLI and language server: `morrow check`, `morrow test` and `morrow run` need no `--lib` flags. The nearest `morrow.toml` binds `import zdeck` to the right interface. Completers use the manifest at the crate root. Each `widgets/` and `diagnostics/` folder has its own. Put a new widget or parser in such a folder, and keep the manifests' limits in step with the Rust constants (`tests/morrow_manifests.rs` checks this).

Keep production code free of `unwrap`, `expect`, `panic`, and unchecked indexing (configured in workspace Clippy lints; test allowances live in `clippy.toml`). Remove heavy debug artifacts with `mise run clean-debug` when disk space matters.
