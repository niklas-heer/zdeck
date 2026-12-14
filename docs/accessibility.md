# Keyboard customization and accessibility

`zdeck` lets you add your own keys for its pickers and offers a low-distraction preset. Both live in `config.toml` (see [Configuration](configuration.md) for the file location). They only add to the built-in behavior: no setting here can change what `Enter`, `Tab`, `Esc`, paste or any other built-in key does.

## Extra keys for pickers (`[keys]`)

A picker is a searchable list such as `Ctrl-R` history or `F3` project tasks. The `[keys]` table gives a picker one or more extra keys. Each entry maps a shortcut name to a key, or to a list of keys:

```toml
[keys]
history = "F5"
tasks = ["Ctrl-G", "Alt-1"]
runs = "F6"
```

You can write keys as `F1` to `F12`, `Ctrl-<letter>`, or `Alt-<letter or digit>`. Case does not matter, and `+` works in place of `-` (`ctrl+g`). `Meta` and `Option` mean `Alt`.

### Shortcut names

| Name | Opens | Built-in key |
| --- | --- | --- |
| `actions` | The action list | `F4`, `Alt-K` |
| `history` | Command history search | `Ctrl-R` |
| `failed` | History search for failed commands | |
| `directories` | Directory jump | `Alt-C` |
| `files` | File search | `Ctrl-T` |
| `output` | Tokens from the last command's output | `Alt-O`, `Ctrl-O` |
| `tasks` | Project tasks | `F3`, `Alt-T` |
| `themes` | Theme and status bar picker | `F2` |
| `trust` | Repository plugin review | `Alt-P` |
| `info` | Command help panel (toggle) | `F1` |
| `suggestions` | Next-command suggestions | |
| `focus` | Quiet focus mode (toggle) | |
| `project` | Project overview | |
| `ask` | Offline assistant | |
| `runs` | Past output search | `Alt-H` |
| `compare` | Compare two runs | |
| `problems` | Problems from the last failure | |
| `retry` | Review the last failure before running it again | |
| `jobs` | Background jobs | |
| `extensions` | Offline extension browser | |
| `git` | Branches and changed files | |
| `workflows` | Saved workflows and sessions | |
| `saved` | Saved output | |

Every shortcut opens a list or toggles a display setting. None of them runs a command or replaces your draft.

### Rules

`zdeck` checks every entry when it starts. It skips an entry it cannot use and prints a warning, so one mistake never disables the rest of your config.

- **Reserved keys.** `Ctrl-C` (interrupt), `Ctrl-D` (end of input), `Ctrl-Z` (suspend), `Ctrl-M` and `Ctrl-J` (Enter), `Ctrl-I` (Tab), `Ctrl-H` (Backspace), and `Ctrl-S` / `Ctrl-Q` (terminal flow control) are refused.
- **Built-in keys.** A key that already does something at the prompt or inside a picker is refused, for example `Ctrl-R` or `Alt-S`. The warning names what the key already does. Free keys include `F5` to `F12`, `Ctrl-G`, `Ctrl-V`, `Ctrl-X`, digits with `Alt`, and most other `Alt` letters.
- **Duplicates.** The first entry that claims a key keeps it.
- **Limit.** `zdeck` accepts up to 32 extra keys.
- **Where they work.** Extra keys work at the prompt. Inside an open picker they do nothing, so typing and picker keys behave as usual.

Your extra keys also show up in the `F4` action list next to the built-in key, for example `Ctrl-R / F5`. Typing the key name in that list finds the row.

### Check your keys

Run `zdeck doctor`. The `keys` line lists the keys in effect, such as `F5 -> history`, and explains every skipped entry:

```text
keys               warn     F5 -> history; skipped keys.files = "ctrl-c": Ctrl-C is reserved for interrupt
```

Some terminals and window managers keep certain keys for themselves (for example `F11` for full screen). If a key does nothing, pick another one.

## Low-distraction preset (`[accessibility]`)

The low-distraction preset removes moving and decorative parts of the interface:

```toml
[accessibility]
preset = "low-distraction"
```

With the preset on:

- **No ghost text.** The grey inline suggestion after the cursor is not shown. `Right` and `End` move the cursor only.
- **No transitions.** Picker selections do not animate when you move them.
- **No icons.** Prompts, rows and markers use plain ASCII characters, and the status bar drops its icons.
- **Monochrome theme.** `zdeck` uses the same colorless theme as when the `NO_COLOR` environment variable is set. Your terminal's own foreground and background colors stay in charge of contrast, and `zdeck` marks emphasis with bold, underline and reverse video instead of color.

Completions, history and the info panel keep working as before.

### Options

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `preset` | string | `"default"` | `"default"` or `"low-distraction"`. |
| `monochrome` | boolean | on with `low-distraction`, otherwise off | Use the monochrome `NO_COLOR` theme. Set it to `false` to keep your theme's colors with the preset, or to `true` to get only the monochrome theme. |

Setting `NO_COLOR` in your environment always gives the monochrome theme, whatever these options say.

`zdeck doctor` reports the active preset on its `accessibility` line.

### Related settings

- **Quiet focus mode.** Pick "Toggle focus mode" in the `F4` action list, or give it a key with `focus = "F7"` in `[keys]`. Focus mode hides the status bar, ghost text and as-you-type completion menus for the current session.
- **Help panel.** `show_info_panel = false` starts sessions without the info panel. `F1` still shows it on demand.
