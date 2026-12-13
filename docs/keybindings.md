# Keybindings

This page lists every key that `zdeck` handles across the prompt editor, History Recall mode, the completion menu, ghost text, overlays, and running commands.

The keymap is a pure function in `zdeck-core` (`keymap::resolve`). Notation:

- `Ctrl-x` means Control with `x`.
- `Alt-x` means Alt (Meta) with `x`.
- `Esc` means Escape.

## The Enter, Tab, and Esc contract

`Enter` never drops silently, and `Esc` never edits your buffer.

| Key | Menu closed | Menu open, passive (no selection) | Menu open, row highlighted |
| --- | --- | --- | --- |
| `Enter` | Submits the visible buffer to Zsh | Submits the visible buffer to Zsh | Accepts the highlighted item without submitting |
| `Tab` | Starts explicit completion (including Cobra `__complete`) | Inserts shared prefix, accepts sole match, or selects next row | Inserts shared prefix, accepts sole match, or selects next row |
| `Shift-Tab` | Starts explicit completion | Selects previous row (or last row) | Selects previous row |
| `Esc` | Clears ghost text; line unchanged | Closes the menu | Closes the menu |

Bracketed paste always inserts text literally and never submits, even when it contains newlines.

## Editor

### Submitting and lines

| Key | Action |
| --- | --- |
| `Enter` | Submit the visible line (never expands `[abbr]`). |
| `Alt-Enter`, `Shift-Enter` | Insert a literal newline without submitting. |
| `Ctrl-C` | Cancel the current line (or restore draft if History Recall is open). |
| `Ctrl-L` | Clear the screen and redraw the prompt. |

### Moving the cursor

| Key | Action |
| --- | --- |
| `Left`, `Ctrl-B` | Move left one character. |
| `Right`, `Ctrl-F` | Move right one character (accepts ghost text at end of line). |
| `Ctrl-Left`, `Alt-B` | Move left one word. |
| `Ctrl-Right`, `Alt-F` | Move right one word (`Alt-F` accepts one word of ghost text at end of line). |
| `Home`, `Ctrl-A` | Move to start of line. |
| `End`, `Ctrl-E` | Move to end of line (accepts ghost text at end of line). |

### Editing text

| Key | Action |
| --- | --- |
| `Space` | Expands a matching `[abbr]` at command position, then inserts a space. |
| `Alt-.` | Insert the last argument from recent history (press repeatedly to cycle older commands). |
| `Backspace`, `Ctrl-H` | Delete one character before cursor. |
| `Delete` | Delete one character at cursor. |
| `Ctrl-D` | Delete at cursor, or exit when the prompt is empty. |
| `Ctrl-W` | Delete one shell word before cursor. |
| `Alt-Backspace` | Delete one path segment before cursor. |
| `Ctrl-K` | Kill from cursor to end of line. |
| `Ctrl-U` | Kill from start of line to cursor. |
| `Ctrl-Y` | Yank (paste) the latest kill-ring entry. |
| `Alt-Y` | Cycle older kill-ring entries after `Ctrl-Y`. |
| `Ctrl-_`, `Ctrl-/` | Undo last edit group. |
| `Alt-_` | Redo last undone edit group. |

### Overlays, panels, and job control

| Key | Action |
| --- | --- |
| `Up`, `Ctrl-P` | Open History Recall mode (`up_key_mode = "search"`), step older, or move up in multiline / selected completion menu. |
| `Down`, `Ctrl-N` | Step newer in History Recall, enter completion menu, or move down in multiline buffer. |
| `Ctrl-R` | Open multi-token fuzzy history search overlay. |
| `Ctrl-T` | Open streaming fuzzy file picker overlay. |
| `Alt-T`, `F3` | Search project tasks by command or description. |
| `Alt-O`, `Ctrl-O` | Open last-command output token picker overlay (`Alt-o` or `Ctrl-O`, safe on macOS where Option-o types `ø`). |
| `Alt-P` | Open repository plugin trust review overlay (or inspect plugin notices). |
| `Alt-C` | Open Zoxide directory jump overlay. |
| `F1` | Toggle contextual command info panel. |
| `F2` | Open live theme switcher overlay. |
| `Ctrl-Z` | Run `fg` on an empty prompt when jobs exist; no-op otherwise. |

## History Recall mode (`Up`)

With `up_key_mode = "search"` (the default), pressing `Up` on a single-line prompt opens History Recall directly underneath the prompt while placing the selected match live in the editor:

| Key | Action |
| --- | --- |
| `Up`, `Ctrl-P` | Step to older match (stops at oldest). |
| `Down`, `Ctrl-N` | Step to newer match; past newest restores original draft and closes. |
| `Enter` | Close recall and submit the visible command immediately. |
| `Right`, `End`, `Tab`, or any edit key | Keep the selected command, close recall, and apply the key. |
| `Ctrl-R` | Upgrade to the full `Ctrl-R` fuzzy history overlay seeded with your draft. |
| `Esc`, `Ctrl-C` | Restore original draft and cursor, and close recall. |

Late Atuin replies enrich row metadata and append older entries below the selection without ever changing the text in the editor (invariant I14). Set `up_key_mode = "cycle"` in `config.toml` for drawer-free inline cycling.

## Overlays (`Ctrl-R`, `Ctrl-T`, `Alt-T` / `F3`, `Alt-O` / `Ctrl-O`, `Alt-C`, `Alt-P`, `F2`)

The search overlays share one multi-token fuzzy matcher (`nucleo-matcher` with smart case, whitespace AND, `'exact`, `^prefix`, `suffix$`, `!not`).

| Key | Action |
| --- | --- |
| Printable characters | Filter the overlay list live (ignored inside `Alt-P` trust review so choices stay in safest-first order). |
| `Backspace` / `Ctrl-U` | Edit or clear the filter query. |
| `Up`, `Ctrl-P` / `Down`, `Ctrl-N` | Move selection (`F2` previews the highlighted theme live). |
| `PageUp` / `PageDown` | Page through results. |
| `Tab` | In `Ctrl-T` (`Files`) and `Alt-O` / `Ctrl-O` (`Output`): toggle multi-select mark on the highlighted row and advance. |
| `Ctrl-E` | In Output, clear any marks first. Prepare an editor command for a path or location, or `git show` for a 7 to 40 character hex ID. This replaces the draft. Press `Enter` at the prompt to run it. |
| `Enter` | `Ctrl-R`, `Alt-T` and `F3` load the selection into the editor. `Ctrl-T` inserts quoted paths. `Alt-O` and `Ctrl-O` insert quoted tokens in source order. `Alt-C` changes directory. `Alt-P` applies the selected trust decision (default `Deny`). `F2` applies the theme and saves it to `config.toml`. |
| `Esc`, `Ctrl-C` | Close overlay without editing the buffer (`F2` reverts the previewed theme; `Ctrl-T` cancels any running walk; `Alt-P` dismisses without deciding). |

## While a command runs

Once you submit a command, `zdeck` forwards every byte directly to the PTY unchanged. Full-screen apps (`vim`, `btop`, `less`, `ssh`) behave identically to plain Zsh, and typeahead typed during execution is recovered when the prompt returns.
