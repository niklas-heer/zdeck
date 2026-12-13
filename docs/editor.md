# Editor detection

Press **Alt-O** or **Ctrl-O** after a command prints a path or a location like `src/main.rs:42:7`. Select the location and press **Ctrl-E**. Review the editor command at the prompt. Press Enter to open the file.

Run `zdeck doctor` to see which editor zdeck chose and why. Guided setup, the tour and your shell use the same choice.

## How zdeck chooses

1. Try `$VISUAL`, then `$EDITOR`.
2. Look for an installed terminal editor on `PATH` in this order. Try `nvim`, `vim`, `hx`, `helix`, `nano`, `micro`, `vi`, `emacs`, then `kak`.
3. With a local graphical display outside SSH, also try `code`, `cursor`, `codium`, `zed`, `zeditor` and `subl`.

If none is available, zdeck shows a hint. You can still insert a path with Enter or prepare `git show` for a commit ID with Ctrl-E.

## Wrappers and flags

On Omarchy, zdeck recognizes `omarchy-launch-editor --inline` and `--terminal`. It reads `$XDG_STATE_HOME/omarchy/defaults/editor`, normally `~/.local/state/omarchy/defaults/editor`. It maps `sublime_text` to `subl`. If the file is absent, names `plain` or selects an unavailable editor, zdeck tries installed terminal editors.

zdeck understands common wrappers such as `env nvim` and symlinks such as `/usr/bin/editor`. It drops flags from settings such as `code --wait` and `nvim --clean`. Detection never runs a wrapper or interprets shell syntax.

## Supported editors

| Editor | Location (`src/main.rs:42:7`) | Path (`src/main.rs`) |
| --- | --- | --- |
| `nvim`, `vim`, `vi` | `nvim +42 -- src/main.rs` | `nvim -- src/main.rs` |
| `nano` | `nano +42,7 -- src/main.rs` | `nano -- src/main.rs` |
| `hx`, `helix` | `hx -- src/main.rs:42:7` | `hx -- src/main.rs` |
| `micro`, `emacs`, `emacsclient`, `kak` | `micro +42:7 -- src/main.rs` | `micro -- src/main.rs` |
| `code`, `codium`, `cursor` | `code --goto src/main.rs:42:7` | `code src/main.rs` |
| `zed`, `zeditor`, `subl` | `zed src/main.rs:42:7` | `zed src/main.rs` |

Paths with spaces or shell metacharacters are single-quoted automatically.

## Troubleshooting

If the editor row in `zdeck doctor` shows a warning, check that the editor is installed in an absolute directory on `PATH`. Set `VISUAL` or `EDITOR` to a supported executable and restart zdeck.

zdeck skips relative paths, network paths, URIs, control characters, shell expressions and Vim command flags such as `-c` or `--cmd`. It uses a known editor name when it prepares the command.
