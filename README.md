<p align="center">
  <img src="docs/assets/header.png" alt="zdeck - A flight deck for Zsh" width="100%">
</p>

<p align="center">
  <strong>A modern inline IDE interface for your real Zsh session.</strong><br>
  Keep your <code>.zshrc</code>, aliases, functions, hooks, and full-screen terminal apps.<br>
  Add live completions, a command info panel, inline ghost text, and fast overlays.
</p>

<p align="center">
  <a href="#install-and-quickstart">Quickstart</a> ·
  <a href="#what-you-get">Features</a> ·
  <a href="#everyday-keys">Keys</a> ·
  <a href="#themes-and-configuration">Themes</a> ·
  <a href="docs/architecture.md">Architecture</a>
</p>

---

<p align="center">
  <img src="docs/assets/demo.gif" alt="Live zdeck session showing git status, live completions with the contextual info panel, ghost text acceptance, and Ctrl-R history search" width="90%">
</p>

## Why zdeck

Most modern shells ask you to leave Zsh behind and rewrite your setup. Plain Zsh plugins fight Zsh's line editor over cursor rows and keystrokes.

`zdeck` takes a different path. It runs your real Zsh inside a persistent pseudo-terminal (PTY) and draws a compact interactive prompt at the bottom of your terminal. While you edit a command, `zdeck` owns the prompt. Once you press `Enter`, `zdeck` steps aside and hands the raw terminal to Zsh. Full-screen tools like `vim`, `btop`, `less`, and `ssh` behave as before, along with pipelines and job control.

## What you get

### Live command tags and alias expansions

Type any command prefix to see grouped completions tagged by kind (`alias`, `builtin`, `function`, `user command`, and `system`). Aliases show their expansion (`→ git status -s`). Tools you installed under `$HOME` (`~/.local/bin`, `~/.cargo/bin`) rank ahead of generic system binaries.

<p align="center">
  <img src="docs/assets/screenshot-commands.png" alt="zdeck command-position completion showing aliases, builtins, functions, user commands, and system tools with right-aligned color tags" width="90%">
</p>

### Live completions paired with a command info panel

As you type, `zdeck` highlights commands, flags, strings, variables, and paths. Completions group by category, tag each candidate (`subcmd`, `flag`, `branch`, `dir`, `file`), and highlight matched characters. A side-by-side info panel shows the command summary, expected arguments, active flag help, and short examples.

<p align="center">
  <img src="docs/assets/screenshot-completion.png" alt="zdeck completion menu grouped by command category next to the contextual info panel for git checkout" width="90%">
</p>

### Instant history search and directory jump

Press `Ctrl-R` to filter your history in a rounded overlay, or `Alt-C` to jump to frequent directories with Zoxide. `Ctrl-R` loads your Zsh history file on startup, so it works even without Atuin. Dim ghost text previews your likely command as you type. Press `Right` to accept the whole suggestion, or `Alt-F` to take one word.

<p align="center">
  <img src="docs/assets/screenshot-overlay.png" alt="zdeck Ctrl-R interactive history search overlay filtering git commands" width="90%">
</p>

### Predictable keys and clean scrollback

- **`Enter` runs what you see.** Automatic suggestions open with no row highlighted, so `Enter` still submits your line. After you pick a row with `Tab` or `Down`, `Enter` inserts that choice without running it.
- **`Up` reaches history right away.** Even when suggestions pop up while you type, `Up` still walks your history. Press `Down` or `Tab` to enter the menu.
- **`Esc` never edits your line.** It closes the open overlay or menu and leaves your text untouched.
- **Clean scrollback.** Submitted commands collapse to `❯ command` with no right-side clutter. Copying lines from scrollback stays clean.
- **Safe fallback.** Start plain Zsh at any time with `zdeck --native`. If shell startup stalls, `zdeck` drops into plain passthrough until the bridge is ready.

### Status bar and ecosystem helpers

`zdeck` needs only `zsh` on your `PATH`. When these optional tools are installed, extra features turn on automatically:

| Tool | Required | What it adds |
| --- | --- | --- |
| `zsh` | Yes | Persistent shell, `.zshrc`, aliases, functions, job control, and live completions |
| `carapace` | Optional | Subcommand, flag, and value completions with descriptions and usage info |
| `atuin` | Optional | Cross-session history search for `Ctrl-R` and directory-aware ghost text |
| `zoxide` | Optional | Frecency-ranked directory completions for `cd` and the `Alt-C` overlay |
| `git` | Optional | Branch, dirty count, and ahead/behind badges (`core.fsmonitor=false` for safety) |

## Install and quickstart

`zdeck` ships prebuilt binaries for Linux (`x86_64`, `aarch64`) and macOS (`arm64`, `x86_64`), a Nix flake, and an Arch Linux package.

### Arch Linux and Omarchy (`[nheer]`)

If you use the [`[nheer]` repository](https://github.com/niklas-heer/arch-repo):

```sh
sudo pacman -S nheer/zdeck
# or on Omarchy:
omarchy pkg add zdeck
```

### NixOS and Nix

Run without installing or add to your profile:

```sh
nix run github:niklas-heer/zdeck
nix profile install github:niklas-heer/zdeck
```

In a NixOS flake, add `inputs.zdeck.url = "github:niklas-heer/zdeck";` and use `inputs.zdeck.packages.${system}.default` (or `inputs.zdeck.overlays.default`).

### From source (Cargo)

You need `zsh` and a stable Rust toolchain (pinned in [rust-toolchain.toml](rust-toolchain.toml)).

```sh
# Install zdeck into ~/.cargo/bin
cargo install --path crates/zdeck-cli

# Start zdeck in your current terminal
zdeck

# Try a built-in color theme right away
zdeck --theme tokyo-night

# Inspect your environment and optional integrations
zdeck doctor
```

Prebuilt tarballs and `SHA256SUMS` are also attached to every [GitHub Release](https://github.com/niklas-heer/zdeck/releases).

### Command-line options

| Command or flag | Effect |
| --- | --- |
| `zdeck` | Start the interactive flight deck wrapping your Zsh session |
| `-l`, `--login` | Start Zsh as a login shell |
| `--theme <name\|path>` | Pick a built-in preset (`default`, `catppuccin-mocha`, `tokyo-night`, `gruvbox-dark`) or a TOML theme file |
| `--native` | Run plain Zsh with no `zdeck` hooks (raw passthrough) |
| `--config <path>` | Load a specific config file instead of the default path |
| `--zsh <path>` | Use a specific `zsh` executable instead of searching `PATH` |
| `zdeck themes` | List every built-in color theme and how to activate it |
| `zdeck doctor [--json]` | Check `zsh`, optional tools, terminal variables, and config health |
| `zdeck version` | Print the installed version |

## Everyday keys

| Key | Action |
| --- | --- |
| `Enter` | Submit the command (or accept the highlighted row when a menu item is selected) |
| `Alt-Enter` | Insert a newline for multi-line editing |
| `Tab` / `Shift-Tab` | Trigger completions, insert the longest common prefix, or move selection |
| `Right` / `End` / `Ctrl-E` | Accept inline ghost text at the end of the line (`Alt-F` accepts one word) |
| `Up` / `Down` | Walk history or move through the completion menu |
| `Ctrl-R` | Open interactive history search |
| `Alt-C` | Open interactive directory jump (preserves your draft line) |
| `Ctrl-C` | Cancel the current prompt line (or interrupt the running command) |
| `Ctrl-D` | Delete forward, or exit when the prompt is empty |
| `Ctrl-Z` | Resume a suspended job (`fg`) when jobs exist at an empty prompt, or suspend the running command |
| `F1` | Show or hide the contextual info panel |
| `Esc` | Close the open overlay or completion menu without changing your line |

See [docs/keybindings.md](docs/keybindings.md) for the full keybinding reference, including kill ring (`Ctrl-K`, `Ctrl-U`, `Ctrl-Y`, `Alt-Y`), shell word editing (`Ctrl-W`, `Alt-Backspace`), and undo/redo (`Ctrl-_`).

## Themes and configuration

`zdeck` ships with four built-in themes: `default` (your terminal's 16 ANSI colors), `catppuccin-mocha`, `tokyo-night`, and `gruvbox-dark`. Set `NO_COLOR` to disable all colors regardless of theme.

Create `$XDG_CONFIG_HOME/zdeck/config.toml` (or `~/.config/zdeck/config.toml`) to make settings permanent:

```toml
theme = "tokyo-night"
show_info_panel = true
max_menu_rows = 8
max_editor_lines = 8
duration_threshold_ms = 2000
boot_timeout_ms = 5000
cursor_query_timeout_ms = 800
completion_debounce_ms = 40
```

See [docs/configuration.md](docs/configuration.md) for custom TOML theme overrides and every option limit.

## Architecture and reliability

The interactive state machine, lexer, input decoder, PTY scanner, and completion ranker live in `zdeck-core`. That crate performs zero OS I/O and never reads a wall clock. Terminal frames render through a custom byte-deterministic Ratatui backend (`DeckBackend`) without `crossterm`, so tests drive the real renderer into a `vt100` virtual terminal.

Two test suites and automated soak/benchmark jobs verify every change:

- **Deterministic simulation (`mise run test-sim` / `mise run soak`):** runs 2,000 seeded fault schedules on every PR and a daily 20,000-seed rotating soak campaign in CI (~3 simulated usage hours per run). Any failure is automatically minimized and filed as a GitHub issue with a reproducer trace.
- **Real Zsh end-to-end tests (`mise run test-e2e`):** spawns the compiled `zdeck` binary inside an outer PTY with real Zsh. It verifies 100 KB pastes, `Ctrl-C`/`Ctrl-Z`/`Ctrl-D`, alt-screen recovery, disowned jobs, `ZDOTDIR` profiles, and completion menus.
- **Release hot-path benchmarks (`mise run bench-check`):** measures input decoding, PTY scanning, syntax highlighting, 1,000-candidate ranking, and full keystroke-to-ANSI frame latency (sub-100 µs p95 in release builds).

### Workspace crates

| Crate | Role |
| --- | --- |
| `zdeck-core` | Pure sans-I/O state machine, editor, input/PTY parsers, Zsh lexer, completion ranker, and view model |
| `zdeck-shell` | Headless ZLE `ZDOTDIR` bootstrap, close-on-exec FIFO RPC, and wire codec |
| `zdeck-pty` | Unix PTY host, idempotent raw-mode `TerminalGuard`, FIFOs, and OS signals |
| `zdeck-tui` | Custom `DeckBackend`, inline presenter with synchronized output, widgets, overlays, and themes |
| `zdeck-providers` | Bounded worker pool with process-group reaping, plus Carapace, filesystem/`PATH`, Atuin, Zoxide, and Git providers |
| `zdeck-sim` | Deterministic simulation harness, virtual terminal oracle, and delta-debugging trace minimizer |
| `zdeck-e2e` | Real-Zsh outer-PTY integration suite driving the compiled `zdeck` binary |
| `zdeck-cli` | The `zdeck` binary: CLI flags, config loader, `zdeck doctor`, `zdeck themes`, and runtime reactor |

### Documentation

- [docs/architecture.md](docs/architecture.md): crate boundaries, headless ZLE protocol, and rendering model
- [docs/keybindings.md](docs/keybindings.md): complete key reference
- [docs/configuration.md](docs/configuration.md): config file, custom themes, and `zdeck doctor`
- [decisions/](decisions/): accepted architecture decisions in [vrdx](https://github.com/niklas-heer/vrdx) format

## Development

Prerequisites: Rust (`stable`, pinned in `rust-toolchain.toml`), [mise](https://mise.jdx.dev/), [vrdx](https://github.com/niklas-heer/vrdx), and `zsh`.

```sh
mise run check       # format, strict Clippy (-D warnings), all tests + doctests, vrdx validate
mise run test-sim    # 2,000-seed deterministic simulation suite
mise run test-e2e    # real-Zsh outer PTY end-to-end suite
mise run bench-check # release hot-path latency benchmarks with p95 budget checks
mise run soak        # 20,000-seed release DST soak campaign
mise run clean-debug # clear Rust debug build artifacts
```

## License

MIT. See [LICENSE](LICENSE).
