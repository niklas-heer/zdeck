# zdeck

`zdeck` is a flight deck for Zsh. It runs your real Zsh session inside a small inline interface with a multi-line editor, completions, and a context panel. Your `.zshrc`, aliases, functions, hooks, and job control keep working as before.

Full-screen programs such as `vim`, `less`, `btop`, and `ssh` run without changes. When a command starts, `zdeck` steps aside and passes your keys straight to the program.

Status: early development. The interactive session, the Zsh bridge, the renderer, the config loader, and `zdeck doctor` are built and tested. See [Status](#status).

## Key capabilities

- **Inline flight deck.** The editor, completions, and status bar draw in a band at the bottom of the screen. Output above the band stays in your scrollback.
- **Persistent real Zsh.** `zdeck` runs one Zsh process in a pseudo-terminal (PTY). A PTY makes a program think it runs in a real terminal. Commands, history, and state persist between prompts.
- **Passthrough while running.** After you submit a command, every key goes to the running program unchanged.
- **Predictable keys.** In the prompt, `Enter` submits the line unless a completion row is highlighted. `Tab` drives completion. `Esc` closes whatever is open and never edits the line.
- **Ecosystem integration.** Built to use Carapace completions and info, Atuin history (`Ctrl-R`), Zoxide directories (`Alt-C`), Git status, and live Zsh completions and aliases.
- **Contextual info panel.** Shows a short synopsis, subcommands, and flags for the command you are typing.
- **Deterministic testing.** The state machine has no I/O. A seeded simulation runs keystrokes, PTY output, resizes, and slow providers, and checks the terminal state after each step.

## Quickstart

You need a stable Rust toolchain. The version is pinned in `rust-toolchain.toml`. You also need `zsh` on your `PATH`.

```sh
# Start the flight deck in the current terminal
cargo run

# Check your setup: zsh, optional helpers, terminal variables, and config file
cargo run -- doctor

# Same report as JSON
cargo run -- doctor --json

# Install the zdeck binary into ~/.cargo/bin
cargo install --path crates/zdeck-cli
```

`zdeck` needs an interactive terminal on stdin. When stdin is a pipe or a file, it exits with an error. Use `zdeck doctor` in scripts.

### Command-line options

| Option | Effect |
| --- | --- |
| `zdeck` | Start the interactive session. `zdeck` runs Zsh in a PTY and draws the editor and panels below the output. |
| `-l`, `--login` | Start Zsh as a login shell. |
| `--native` | Run plain Zsh with no zdeck hooks. Keys and output pass straight through. |
| `--zsh <path>` | Use this Zsh executable instead of `zsh` from `PATH`. `--zsh=<path>` also works. |
| `--config <path>` | Read this config file instead of the default file. `--config=<path>` also works. |
| `zdeck doctor` | Print the environment report. Exits with failure when `zsh` is missing. |
| `zdeck doctor --json` | Print the report as one line of JSON. |
| `zdeck version`, `zdeck --version`, `zdeck -V` | Print the version. |
| `zdeck help`, `zdeck --help`, `zdeck -h` | Print the usage text. |

`doctor`, `version`, and `help` must be the first argument. For example, `zdeck --login doctor` is an error.

## Configuration

`zdeck` reads an optional file at `$XDG_CONFIG_HOME/zdeck/config.toml`. When `XDG_CONFIG_HOME` is unset, it reads `$HOME/.config/zdeck/config.toml`. The file sets the theme, the info panel, menu and editor sizes, and timing limits. The interactive session and `zdeck doctor` both read it at startup, so restart `zdeck` after you change it. See [docs/configuration.md](docs/configuration.md) for every option.

## Documentation

- [docs/architecture.md](docs/architecture.md): crate layout, the sans-I/O core, the Zsh bridge, rendering, and testing.
- [docs/keybindings.md](docs/keybindings.md): every key in the editor, completion menu, ghost text, overlays, and running mode.
- [docs/configuration.md](docs/configuration.md): config file, options and limits, themes, `NO_COLOR`, and `zdeck doctor`.
- [decisions/](decisions/): accepted architecture and tooling decisions, in [vrdx](https://github.com/niklas-heer/vrdx) format.

## Workspace crates

| Crate | Description |
| --- | --- |
| `zdeck-core` | Sans-I/O state machine, keymap, editor, completion ranking, and protocol model. Its only dependencies are three libraries for Unicode text and fuzzy matching. |
| `zdeck-shell` | Headless ZLE Zsh bootstrap, runtime directory, and FIFO frame codec. |
| `zdeck-pty` | Unix PTY host, raw-mode terminal guard, FIFOs, and signal handling. |
| `zdeck-tui` | Ratatui `DeckBackend` without crossterm, inline presenter, widgets, and themes. |
| `zdeck-providers` | Bounded worker pool and completion, history, directory, and Git providers. |
| `zdeck-sim` | Deterministic simulation testing harness. |
| `zdeck-e2e` | End-to-end tests. They run the compiled `zdeck` binary and a real Zsh on an outer PTY. |
| `zdeck-cli` | The `zdeck` binary: entrypoint, config loader, `zdeck doctor`, and the runtime reactor. |

## Development

Prerequisites:

- Rust, using the `stable` channel from `rust-toolchain.toml`.
- [mise](https://mise.jdx.dev/) for task shortcuts.
- [vrdx](https://github.com/niklas-heer/vrdx) (`brew install niklas-heer/tap/vrdx`) to validate decision records.
- `zsh`, for the end-to-end tests.

### Verification

Run the full check before you commit. It runs formatting, Clippy with warnings denied, unit, integration and doc tests, and decision record validation:

```sh
mise run check
```

Run the simulation and end-to-end suites on their own:

```sh
mise run test-sim   # deterministic simulation tests
mise run test-e2e   # real-Zsh outer PTY tests
```

The Cargo commands behind these tasks:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo test --workspace --doc
```

Remove debug build output when disk space is tight:

```sh
mise run clean-debug
```

## Status

Built and tested:

- The keymap, editor, completion ranking, syntax highlighting, and info panel, in `zdeck-core`.
- The Zsh bridge: the shim `ZDOTDIR`, the lifecycle markers, and the request and response FIFOs.
- The renderer, the presenter, the color themes, and the TOML theme loader.
- The completion, history, directory, and Git providers, on a bounded worker pool.
- The config loader and `zdeck doctor`.
- The interactive session. The reactor connects the terminal, the PTY, and the state machine. The end-to-end suite runs the `zdeck` binary against a real Zsh.

Known gaps:

- `Ctrl-D` on an empty line does nothing. It does not exit `zdeck`. Type `exit` to end the session.

## License

MIT. See [LICENSE](LICENSE).
