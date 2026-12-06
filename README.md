# zdeck

A flight deck for Zsh: one fast Rust binary that wraps a real, persistent Zsh session in a modern IDE-style terminal interface.

## Vision

Zsh already owns the shell ecosystem: `.zshrc`, aliases, functions, job control, scripts, and every tool's `init zsh`. Instead of replacing Zsh, `zdeck` sits in front of a persistent Zsh PTY and gives interactive editing a modern application feel:

- **Inline IDE frontend:** Powered by Ratatui (`Viewport::Inline`) with syntax-aware editing, live autocomplete where Enter and Tab behave predictably, and a contextual info panel describing the active command, subcommands, and flags.
- **Native passthrough during execution:** Once a command is submitted, `zdeck` hands the raw PTY to Zsh so full-screen TUIs (`vim`, `btop`, `less`, SSH) run untouched, while tracking cwd, exit status, and duration.
- **Ecosystem integration:** Designed to combine real Zsh completions and Carapace specs with Atuin history and Zoxide directory ranking.
- **Deterministic simulation testing (DST):** The interaction state machine lives in a pure sans-I/O crate (`zdeck-core`) so keyboard bytes, PTY chunks, terminal resizes, and async provider races can be fuzzed deterministically against a virtual terminal.

## Workspace layout

- `crates/zdeck-core`: Sans-I/O state machine, protocol model, and deterministic simulation logic.
- `crates/zdeck-cli`: The `zdeck` binary (PTY host, Zsh bridge, terminal UI).
- `decisions/`: Architecture and tooling decisions in [vrdx](https://github.com/niklas-heer/vrdx) format.

## Development

Prerequisites:

- Rust (`stable`, pinned in `rust-toolchain.toml`)
- [mise](https://mise.jdx.dev/) for task shortcuts
- [vrdx](https://github.com/niklas-heer/vrdx) (`brew install niklas-heer/tap/vrdx`) for decision records

Run the full verification suite:

```sh
mise run check
```

Or run Cargo checks directly:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo test --workspace --doc
```

Clean generated build output when finished:

```sh
mise run clean-debug
```

## License

MIT. See [LICENSE](LICENSE).
