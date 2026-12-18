# Configuration

`zdeck` reads one optional settings file, `config.toml`. You can edit it directly, update settings interactively with `zdeck settings`, or switch themes live with `F2`.

To host Bash instead of Zsh, see [Bash](bash.md).

Try the [tested 1.x example](config-v1.toml) with `zdeck --config docs/config-v1.toml` from the checkout. See [config recovery](recovery.md) to check, back up, migrate or restore a file.

## Guided setup

Run `zdeck` in a terminal with no zdeck config to start guided setup. Choose a shell, preview themes and status bar layouts, then decide how command help, the Up key and [local history](#local-history) should work. **Save history** starts off. The preview uses sample data.

| Key | Action |
| --- | --- |
| Left or Right | Change the selected value |
| Up or Down | Select another setting on the same page |
| Enter | Continue to the next page |
| Backspace | Go back and revise a choice |
| P or F5 | Try the prompt with your current choices |
| 1 through 8 | Jump from review to a setting. Press Enter to return to review |
| S | Save on the review page |
| Esc | Discard changes and start the shell on first launch |
| Ctrl-C | Quit without saving or dismissing setup |

**Try a failed build before you save.** Press **P** on any setup page. The practice prompt uses zdeck’s editor with sample tasks, files and history. It never starts a shell, reads your project or saves commands.

1. Press **F3** and select `mise run test`. Press **Enter** once to put it at the prompt and again to simulate the failure.
2. Press **Ctrl-O** to see the error location, then **Ctrl-E**. Check the [detected editor](editor.md) in the proposed command, such as `nvim +42 -- src/cart.rs`. Practice leaves the editor closed.
3. Press **Ctrl-C** to clear the line. Try `tar -` and **Tab** for completions, or **Ctrl-R** and `@failed` for history.
4. Press **F5** to return to the same setup page. Your choices stay in place. The review page shows previous values beside changes when space allows.

The first launch uses your choices immediately. Pressing Esc creates an empty dismissal file at `$XDG_STATE_HOME/zdeck/setup-dismissed`, usually `~/.local/state/zdeck/setup-dismissed`. It leaves your config untouched.

Run `zdeck setup` anytime to review your settings. This command exits after saving or cancelling. Changes apply when you next start zdeck. Use `zdeck setup --config <path>` to edit another TOML file. The wizard preserves comments and unrelated settings. Edit Morrow configuration directly.

Automatic setup only runs on a plain `zdeck` launch. It skips existing TOML and Morrow configs, terminals smaller than 48 columns by 17 rows, pipes, `TERM=dumb` and environments with `CI` set. Set `ZDECK_NO_SETUP=1` to always go straight to the shell.

## File location

```text
$XDG_CONFIG_HOME/zdeck/config.toml
```

If `XDG_CONFIG_HOME` is unset or empty, `zdeck` uses `$HOME/.config/zdeck/config.toml`. A missing file means defaults.

Pass `--config <path>` to load a different file for one session.

## Rules

- Every setting is optional. Omitted settings keep their defaults.
- zdeck ignores unknown keys outside `[statusbar]`. A misspelled key, wrong type or unknown position in that table resets only the bar to its defaults and triggers a warning.
- If the rest of the TOML file fails to parse, zdeck uses defaults and `zdeck doctor` reports the error.
- Out-of-range numbers clamp to the nearest limit (for example, `max_menu_rows = 100` becomes `30`).
- `zdeck settings` and `F2` save changes with `toml_edit`, preserving comments, formatting, unknown keys, and dotfiles symlinks via same-directory atomic rename.

## Options

| Key | Type | Default | Allowed values | Meaning |
| --- | --- | --- | --- | --- |
| `shell` | string | `"auto"` | `"zsh"`, `"bash"`, `"auto"` or a path | Follow [the installed shell](bash.md#how-zdeck-picks-a-shell). Command-line flags take precedence. |
| `local_history` | boolean | `false` | `true` or `false` | Save completed commands for [later searches](#local-history). |
| `history_limit` | integer | `1000` | `1` to `1000` | Maximum saved runs. A byte limit can reduce the count. |
| `history_exclude` | array of strings | `[]` | Literal text | Skip a run if its command or directory contains any listed string. |
| `theme` | string | `"auto"` | `"auto"`, `"omarchy"`, a preset name, or a TOML file path | Active color theme. See [Themes](#themes). |
| `up_key_mode` | string | `"search"` | `"search"` or `"cycle"` | `"search"` opens the History Recall drawer on `Up`; `"cycle"` steps inline without a drawer. |
| `icons` | boolean | `false` | `true` or `false` | `true` uses Nerd Font glyphs; `false` uses portable Unicode (falling back to ASCII on non-UTF-8 locales). |
| `cobra_complete` | string | `"explicit"` | `"explicit"`, `"off"`, or `"allowlist"` | Probe binary-inspected Cobra CLIs on explicit `Tab`, disable probing, or restrict to `cobra_allowlist`. |
| `cobra_allowlist` | array of strings | `[]` | Command names (no `/`) | Commands permitted when `cobra_complete = "allowlist"`. |
| `show_info_panel` | boolean | `true` | `true` or `false` | Show the contextual info panel next to completions at startup (`F1` toggles per session). |
| `output_capture` | boolean | `true` | `true` or `false` | Enable the last-output picker and [recent output](workspace.md). Only Alt-S in Past output writes a snapshot to disk. |
| `output_capture_bytes` | integer | `131072` | `4096` to `4194304` | Maximum raw bytes retained in the output capture ring buffer (default 128 KiB). |
| `guardrails` | boolean | `true` | `true` or `false` | Show advisory X-Ray warnings for prompt commands and project tasks. Warnings never block Enter. |
| `xray_preview` | boolean | `true` | `true` or `false` | Show declared task commands, approximate glob matches and shell variable status (`set` / `empty` / `unset`). Turn off `guardrails` separately to hide warnings. |
| `command_knowledge` | boolean | `true` | `true` or `false` | Enrich command completions and the info panel from disk-cached `apropos`/`whatis` summaries, local `tldr`/`tealdeer` pages, and binary path/script provenance (never executes user binaries). |
| `command_discovery` | boolean | `true` | `true` or `false` | Learn subcommands, flags and usage of installed commands without a built-in spec by running their `--help` once per version in a sandbox. See [Commands without a built-in spec](completions.md#commands-without-a-built-in-spec). |
| `max_menu_rows` | integer | `8` | `1` to `30` | Maximum visible completion, recall, or overlay rows. |
| `max_editor_lines` | integer | `8` | `1` to `24` | Maximum visible editor lines before vertical scrolling. |
| `duration_threshold_ms` | integer | `2000` | `0` or greater | Minimum command duration in milliseconds before showing the status bar duration badge. |
| `boot_timeout_ms` | integer | `5000` | `500` to `30000` | Handshake timeout before falling back to transparent passthrough until the shell finishes booting. |
| `cursor_query_timeout_ms` | integer | `800` | `100` to `5000` | Timeout waiting for the terminal's `CSI 6n` cursor position reply. |
| `completion_debounce_ms` | integer | `40` | `0` to `1000` | Debounce delay after a keystroke before requesting passive completions. |
| `[abbr]` | table of strings | `{}` | `alias = "expansion"` pairs | Fish-style abbreviations expanded on `Space` at command position (never on `Enter`). |
| `[keys]` | table | `{}` | `shortcut = "Key"` or `shortcut = ["Key", ...]` | Extra keys for pickers, such as `history = "F5"`. Keys with a built-in meaning are refused. See [Keyboard customization and accessibility](accessibility.md). |
| `[accessibility] preset` | string | `"default"` | `"default"` or `"low-distraction"` | `"low-distraction"` turns off ghost text, picker transitions and icons, and uses the monochrome theme. See [Accessibility](accessibility.md#low-distraction-preset-accessibility). |
| `[accessibility] monochrome` | boolean | `true` with `low-distraction`, otherwise `false` | `true` or `false` | Use the monochrome `NO_COLOR` theme. |
| `[plugins] enabled` | boolean | `true` | `true` or `false` | Enable sandboxed Morrow completer plugins (built-ins, user plugins, and trust-gated repo plugins). |
| `[plugins] builtins` | boolean | `true` | `true` or `false` | Enable the seven zero-config built-in project completers (`mise`, `just`, `make`, `npm`/`pnpm`/`bun`/`yarn`, `cargo`, `docker compose`, `ssh`). |
| `[plugins] dir` | path | `$XDG_CONFIG_HOME/zdeck/plugins` | Directory path (`~` allowed) | Directory scanned (and hot-reloaded on prompt boundaries) for user `.mr` and `.mrb` plugins. |
| `[plugins] allow_capabilities` | array of strings | `["git_branches", "git_remotes", "env"]` | Capability short or full names | Host capabilities permitted for user plugins (`read_project_file` and `ssh_hosts` are opt-in for user plugins). |
| `[plugins] allow_env` | array of strings | `["GIT_DEFAULT_BRANCH"]` | Environment variable names | Exact environment variables exposed to user plugins via `zdeck.env`. |
| `[plugins] fuel_limit` | integer | `50000` | `1000` to `5000000` | Per-call VM instruction fuel cap for user plugins. |
| `[plugins] memory_limit_bytes` | integer | `1048576` | `65536` to `33554432` | Per-call peak VM memory cap in bytes for user plugins. |
| `[plugins] slice_fuel` | integer | `200` | `50` to `50000` | VM fuel executed per cooperative preemption slice. |

`zdeck` also supports pure Morrow config files (`$XDG_CONFIG_HOME/zdeck/config.mr` or `--config path/to/config.mr`) that export `pub fn config()` returning the same settings structure. Pure config files are statically rejected before execution if they attempt any host call.

### Example

```toml
shell = "auto"
theme = "auto"
up_key_mode = "search"
icons = true
cobra_complete = "explicit"
command_discovery = true
show_info_panel = true
max_menu_rows = 8
max_editor_lines = 8
duration_threshold_ms = 2000

[abbr]
gs = "git status -s"
gco = "git checkout"
gp = "git push"
```

## Local history

To find a failure after restarting zdeck, open `zdeck settings`, choose **Behavior** and turn on **Save history**. The change applies at the next launch. You can also put these options above the first table in your config.

```toml
local_history = true
history_limit = 500
history_exclude = ["private-project", "customer-data"]
```

Press `Ctrl-R` and type `@here @failed`. A successful retry leaves the earlier failure searchable. Restored commands appear only in history search. Their directories also appear in `Alt-C`. Exclusions match literal, case-sensitive text on save and load. Adding an exclusion or switching off history leaves existing records on disk.

zdeck stores command text, directory, exit status, duration and time in plain text in `$XDG_STATE_HOME/zdeck/history.jsonl`, usually `~/.local/state/zdeck/history.jsonl`. Bash and Zsh share the file. Its permissions are `0600` and the directory uses `0700`. Only completed submissions qualify. zdeck never copies imported shell history into this file.

**Start a command with a space to skip saving it.**

zdeck also skips multiline commands, lines over 4 KiB and history expansion such as `!!`. It filters common credential patterns but can miss secrets. It cannot see all the history rules in your shell startup files.

- `zdeck --private` skips this file and [output history](workspace.md) for one session. Your shell and Atuin still follow their own settings.
- `zdeck history status` shows the default configuration and storage location.
- `zdeck history forget 'make test'` removes every exact match. Avoid putting a secret in the argument because the shell can record it.
- `zdeck history clear` deletes all saved zdeck runs. Open sessions keep their in-memory copies until you close them. These commands leave shell and Atuin records alone.

## Status bar

Press `F2`, then `Tab` to try different positions. To keep the default top line and show the hosted shell below the prompt, add this table.

```toml
[statusbar]
position = "both"
left = ["shell", "languages"]
center = ["project"]
right = ["clock"]
```

See the [status bar guide](status-bar.md) for all segments, Morrow widgets, Starship and optional data permissions.

## Interactive settings (`zdeck settings`)

Run `zdeck settings` in an interactive terminal. The preview shows the prompt, status bar, syntax highlighting, completion menu and colors as you edit.

- `Up` / `Down` or `j` / `k`: move between rows
- `Left` / `Right`, `Enter`, or `Space`: cycle or toggle the selected setting
- `Tab` / `Shift-Tab`: switch tabs. Press `4` to edit the status bar
- `s` or `Ctrl-S`: save changes atomically to `config.toml`
- `Esc` or `q`: quit (asks once to confirm if there are unsaved changes)

The Behavior section includes a `Shell` toggle that cycles `shell` between `zsh`, `bash`, and `auto`. The new shell applies to the next `zdeck` session.

## Themes

`zdeck` resolves the active theme in this order:

1. If `NO_COLOR` is set to a non-empty value, use the monochrome theme (`--theme` and `config.toml` are ignored).
2. If `--theme <name|path>` is passed on the command line, use that value.
3. Otherwise use `theme` from `config.toml` (default `"auto"`).
4. `"auto"` loads Omarchy's `colors.toml` if present and valid, else falls back to `default` (16 ANSI colors). `"omarchy"` requires Omarchy's `colors.toml`.
5. Otherwise match a built-in preset name exactly, or load a custom TOML theme file from disk.

On terminals whose `COLORTERM` is not `truecolor` or `24bit`, truecolor palettes downgrade cleanly to 256 ANSI colors.

### Omarchy live theme sync

When `theme` is `"auto"` or `"omarchy"`, `zdeck` reads `$XDG_STATE_HOME/omarchy/current/theme/colors.toml` (default `~/.local/state/omarchy/current/theme/colors.toml`), derives readability contrast floors for both dark and light palettes, and leaves normal backgrounds transparent so terminal translucency stays intact.

On Linux, a background `inotify` watcher monitors `~/.local/state/omarchy/current/` for `theme.generation` writes (surviving `omarchy-theme-set`'s directory swap). On macOS and for custom TOML theme files, `zdeck` also checks file modification times at each prompt boundary. Theme reloads redraw only in `Prompt` mode and never touch running program output.

### Built-in presets

Run `zdeck themes` on a color terminal to preview swatches and a highlighted sample command for every preset.

| Name | Style |
| --- | --- |
| `default` (`ansi`) | Terminal's 16 standard ANSI colors |
| `catppuccin-mocha` | Dark |
| `catppuccin-latte` | Light |
| `tokyo-night` | Dark |
| `tokyo-night-day` | Light |
| `gruvbox-dark` | Dark |
| `gruvbox-light` | Light |
| `nord` | Dark |
| `dracula` | Dark |
| `rose-pine` | Dark |
| `rose-pine-dawn` | Light |
| `kanagawa` | Dark |
| `everforest` | Dark |
| `solarized-dark` | Dark |
| `solarized-light` | Light |
| `one-dark` | Dark |
| `github-dark` | Dark |

### Custom theme files

A custom theme file is TOML with an optional `preset` base (default `"default"`) plus per-role overrides in `snake_case`:

```toml
preset = "gruvbox-dark"

prompt_symbol = "#b8bb26"
prompt_symbol_error = { fg = "light red", bold = true }
menu_item_selected = { fg = "black", bg = "cyan", bold = true }
syntax_comment = { fg = "dark gray", italic = true }
```

Each table supports `fg`, `bg`, `bold`, `dim`, `italic`, `underlined`, and `reversed`. Colors accept `#rrggbb`, palette indices `0..=255`, or standard color names (`cyan`, `dark_gray`, `light red`).

### Role names

| Area | Role keys |
| --- | --- |
| General | `default`, `dimmed` |
| Prompt | `prompt_symbol`, `prompt_symbol_error` |
| Status bar | `status_cwd`, `status_git_clean`, `status_git_dirty`, `status_git_ahead_behind`, `status_exit_ok`, `status_exit_error`, `status_duration`, `status_jobs`, `status_badge` |
| Syntax highlighting | `syntax_command`, `syntax_command_invalid`, `syntax_subcommand`, `syntax_flag`, `syntax_string`, `syntax_variable`, `syntax_operator`, `syntax_path`, `syntax_comment` |
| Ghost text | `ghost_text` |
| Menus and overlays | `menu_border`, `menu_header`, `menu_item`, `menu_item_selected`, `menu_description`, `menu_match_highlight`, `menu_tag_system`, `menu_tag_user`, `menu_tag_alias`, `menu_tag_builtin`, `menu_tag_function`, `menu_tag_muted`, `selection_accent`, `overlay_prompt`, `overlay_mark` |
| Info panel | `info_title`, `info_body`, `info_example`, `risk_caution`, `risk_danger` |

## Environment variables

| Variable | Use |
| --- | --- |
| `XDG_CONFIG_HOME` | Base directory for `zdeck/config.toml`. |
| `XDG_STATE_HOME` | Base directory for Omarchy's `omarchy/current/theme/colors.toml` and `zdeck/trusted-plugins.json` (mode `0600`). |
| `XDG_CACHE_HOME` | Cache directory for Cobra verdicts (`zdeck/cobra-verdicts.json`, mode `0600`), compiled plugin bytecode (`zdeck/plugins/`), and the local `whatis` command-summary index (`zdeck/whatis-v1.tsv`, mode `0600`). |
| `XDG_RUNTIME_DIR` | Private directory for the shell control FIFOs (falls back to `/tmp`). |
| `SHELL` | First choice for automatic detection. Use an absolute path to an executable Bash or Zsh. |
| `ZDECK_NO_SETUP` | Set to `1` to skip automatic setup. You can still run `zdeck setup`. |
| `NO_COLOR` | Disables all colors when non-empty. |
| `TERM`, `COLORTERM` | Used for truecolor detection (256-color downgrade when absent) and `zdeck doctor`. |

## `zdeck doctor`

Run `zdeck doctor` to check your shell, optional tools and local manuals. The report shows your terminal settings, theme, config path and active preferences. Use `zdeck doctor --json` for machine-readable output.

Run `zdeck doctor --shell bash` (or `--shell <path>`) to inspect a Bash executable instead. The report shows the detected Bash version, its feature tier, and which features a newer Bash would unlock. See [Bash](bash.md#check-your-setup).
