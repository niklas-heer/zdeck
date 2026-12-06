# Configuration

`zdeck` reads one optional settings file, `config.toml`. It also reads a few environment variables and one optional theme file. This page lists every setting, its limits, and what happens when a value is wrong.

Status: the interactive session and `zdeck doctor` both read these settings at startup. Restart `zdeck` after you change the file. See [Status](#status).

## File location

The settings file is:

```text
$XDG_CONFIG_HOME/zdeck/config.toml
```

If `XDG_CONFIG_HOME` is unset or empty, `zdeck` uses `$HOME/.config/zdeck/config.toml`. If neither variable is set, `zdeck` uses built-in defaults.

The file is optional. A missing file means defaults.

To read a different file, start `zdeck` with `--config <path>`. That path replaces the default location. A missing file at that path also means defaults.

## Rules

- Every setting is optional. A setting you leave out keeps its default.
- Unknown keys are ignored.
- A file that is not valid TOML, or that has a value of the wrong type, is ignored as a whole. `zdeck` uses defaults and reports the problem. `zdeck doctor` shows the file name and the parser message.
- A number outside its range is not an error. `zdeck` moves it to the nearest limit.

## Options

| Key | Type | Default | Allowed values | Meaning |
| --- | --- | --- | --- | --- |
| `theme` | string | `"default"` | A preset name or a path to a theme file | Color theme. See [Themes](#themes). |
| `show_info_panel` | boolean | `true` | `true` or `false` | Show the info panel next to completions at startup. `F1` shows or hides it for the current session. |
| `max_menu_rows` | integer | `8` | `1` to `30` | Most completion rows visible at once. |
| `max_editor_lines` | integer | `8` | `1` to `24` | Most editor lines visible before the editor scrolls. |
| `duration_threshold_ms` | integer | `2000` | Any value from `0` up | Show the duration badge only for commands that take at least this long. |
| `boot_timeout_ms` | integer | `5000` | `500` to `30000` | How long to wait for Zsh to finish starting. If Zsh is not ready in time, `zdeck` falls back to transparent passthrough until an authenticated bridge finishes starting. |
| `cursor_query_timeout_ms` | integer | `800` | `100` to `5000` | How long to wait for the terminal's `CSI 6n` cursor position reply before falling back to the bottom row. |
| `completion_debounce_ms` | integer | `40` | `0` to `1000` | Wait this long after a keystroke before asking for completions. |

Numbers outside a range are moved to the nearest limit. For example, `max_menu_rows = 100` becomes `30`.

### Example

```toml
theme = "tokyo-night"
show_info_panel = true
max_menu_rows = 10
max_editor_lines = 6
duration_threshold_ms = 1000
boot_timeout_ms = 5000
cursor_query_timeout_ms = 800
completion_debounce_ms = 60
```

## Themes

The `theme` key takes a preset name or a file path. Run `zdeck themes` to list built-in presets, or pass `--theme <name|path>` on the command line to override `config.toml` for one session. `zdeck` resolves the active theme in this order:

1. If `NO_COLOR` is set, use the monochrome theme. `--theme` and `config.toml` are ignored.
2. If `--theme <name|path>` is passed on the command line, use that value.
3. Otherwise, if `theme` is set in `config.toml`, use that value.
4. If neither is set, use `default`.
5. If the value matches a preset name exactly, use that preset. Otherwise, read it as a path to a TOML theme file.

If the path cannot be read or the file is not valid, `zdeck` uses the default theme. `zdeck doctor` reports the error.

### Presets

| Name | Look |
| --- | --- |
| `default` | The 16 standard ANSI colors. Your terminal's own palette applies. |
| `ansi` | Same as `default`. |
| `catppuccin-mocha` | Truecolor palette. |
| `tokyo-night` | Truecolor palette. |
| `gruvbox-dark` | Truecolor palette. |

Preset names are case-sensitive. `Tokyo-Night` is not a preset, so `zdeck` looks for a file with that name.

### Custom theme files

A theme file is TOML. It has two parts:

- An optional `preset` key. It names the base theme that your overrides change. Without it, the base is `default`.
- Any number of role keys. Each key sets the style for one part of the interface.

Role keys use `snake_case` names from the table below. Each value is either a color string or a table:

```toml
preset = "gruvbox-dark"

prompt_symbol = "#b8bb26"
prompt_symbol_error = { fg = "light red", bold = true }
menu_item_selected = { fg = "black", bg = "cyan", bold = true }
syntax_comment = { fg = "dark gray", italic = true }
```

A table can set these fields:

| Field | Value |
| --- | --- |
| `fg` | A color. Sets the text color. |
| `bg` | A color. Sets the background color. |
| `bold`, `dim`, `italic`, `underlined`, `reversed` | `true` or `false`. |

A field you leave out keeps the base theme's value. A role key that is not in the table below is an error. So is a field that is not listed above.

A color can be:

- A hex value, such as `"#a6e3a1"`.
- A palette index from `0` to `255`, such as `"202"`.
- A color name, such as `"cyan"`, `"dark_gray"`, or `"light red"`. Names ignore case, and `_` works in place of a space.

### Role names

| Area | Role keys |
| --- | --- |
| General | `default`, `dimmed` |
| Prompt | `prompt_symbol` (after success), `prompt_symbol_error` (after failure) |
| Status bar | `status_cwd`, `status_git_clean`, `status_git_dirty`, `status_git_ahead_behind`, `status_exit_ok`, `status_exit_error`, `status_duration`, `status_jobs`, `status_badge` |
| Syntax highlighting | `syntax_command`, `syntax_command_invalid`, `syntax_subcommand`, `syntax_flag`, `syntax_string`, `syntax_variable`, `syntax_operator`, `syntax_path`, `syntax_comment` |
| Ghost text | `ghost_text` |
| Completion menu | `menu_border`, `menu_header`, `menu_item`, `menu_item_selected`, `menu_description`, `menu_match_highlight`, `menu_tag_system`, `menu_tag_user`, `menu_tag_alias`, `menu_tag_builtin`, `menu_tag_function`, `menu_tag_muted` |
| Info panel | `info_title`, `info_body`, `info_example` |
| Overlays | `overlay_prompt` |

## NO_COLOR

When the `NO_COLOR` environment variable is set to a non-empty value, `zdeck` turns off all colors. It still uses text styles such as bold, dim, underline, italic, and reverse video. It ignores the `theme` setting and any custom role overrides. This follows the [NO_COLOR](https://no-color.org/) convention.

An empty `NO_COLOR` counts as not set.

## Environment variables

| Variable | Use |
| --- | --- |
| `XDG_CONFIG_HOME` | Base directory for `zdeck/config.toml`. |
| `HOME` | Used for the config path when `XDG_CONFIG_HOME` is not set. |
| `NO_COLOR` | Turns off colors when set. |
| `XDG_RUNTIME_DIR` | Holds the private runtime directory for the Zsh control FIFOs. Falls back to `/tmp`. |
| `TERM` | Read by `zdeck doctor`. |
| `COLORTERM` | Read by `zdeck doctor` to report truecolor support. |

## zdeck doctor

`zdeck doctor` checks your setup and prints a report. It does not change anything.

```sh
zdeck doctor
zdeck doctor --json
```

It checks these items:

| Check | Required | What it reports |
| --- | --- | --- |
| `zsh` | Yes | The version from `zsh --version`. |
| `carapace`, `atuin`, `zoxide`, `git` | No | The version, or `missing` when the tool is not on `PATH`. |
| `TERM` | No | `warn` when unset or `dumb`. |
| `COLORTERM` | No | `missing` when unset. |
| `NO_COLOR` | No | `warn` when set, because colors are off. |
| `XDG_RUNTIME_DIR` | No | `missing` when unset. The runtime directory then falls back to `/tmp`. |
| `config` | No | The config file path, or the reason it could not be read. |
| `theme` | No | The theme in use, or the error with the default theme. |
| `settings` | No | The effective values after the file is applied. |

Each check has a status of `ok`, `warn`, or `missing`.

- Text output (the default) prints a table and ends with `result: ok` or `result: required dependency missing`.
- `--json` prints one line of JSON: `{"healthy":bool,"checks":[{"name","status","required","detail"}]}`.
- The exit code is `0` when `zsh` is present and `1` when it is not. Other warnings do not change the exit code.

## Status

The interactive session and `zdeck doctor` read `config.toml` once, at startup. The session applies the settings in the options table and the theme. A change takes effect the next time `zdeck` starts.
