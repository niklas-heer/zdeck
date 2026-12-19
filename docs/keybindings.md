# Keybindings

This page lists every key that `zdeck` handles across the prompt editor, History Recall mode, the completion menu, ghost text, overlays, and running commands.

The keymap is a pure function in `zdeck-core` (`keymap::resolve`). Notation:

- `Ctrl-x` means Control with `x`.
- `Alt-x` means Alt (Meta) with `x`.
- `Esc` means Escape.

You can give pickers extra keys with the `[keys]` config table. Extra keys never replace the keys on this page. See [Keyboard customization and accessibility](accessibility.md).

## The Enter, Tab, and Esc contract

`Enter` never drops silently, and `Esc` never edits your buffer.

| Key | Menu closed | Menu open, passive (no selection) | Menu open, row highlighted |
| --- | --- | --- | --- |
| `Enter` | Submits the visible buffer to Zsh | Submits the visible buffer to Zsh | Accepts the highlighted item without submitting |
| `Tab` | Starts explicit completion (including Cobra `__complete`). On an empty line, opens `Ctrl-R` history filtered to `@here` | Inserts shared prefix, accepts sole match, or selects next row | Inserts shared prefix, accepts sole match, or selects next row |
| `Shift-Tab` | Starts explicit completion. On an empty line, acts like `Tab` | Selects previous row (or last row) | Selects previous row |
| `Esc` | Clears ghost text; line unchanged | Closes the menu | Closes the menu |

Bracketed paste always inserts text literally and never submits, even when it contains newlines.

An empty line has nothing to complete, so `Tab` shows the commands you ran in this directory instead of every command on your system. Press `Ctrl-U` to clear `@here` and search all history. The completion menu also closes when you delete the whole line, and reopens when you type again.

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
| `Ctrl-Left`, `Alt-B` | Move left one word. `Alt-Left` does the same when the line has text. |
| `Ctrl-Right`, `Alt-F` | Move right one word (`Alt-F` accepts one word of ghost text at end of line). `Alt-Right` does the same when the line has text. |
| `Home`, `Ctrl-A` | Move to start of line. |
| `End`, `Ctrl-E` | Move to end of line (accepts ghost text at end of line). |

### Editing text

| Key | Action |
| --- | --- |
| `Space` | Expands a matching `[abbr]` at command position, then inserts a space. |
| `Alt-.` | Insert the last argument from recent history (press repeatedly to cycle older commands). |
| `Alt-A` | Replace the alias under or before the cursor with what it stands for, so you can edit it before running. A `[keys]` alias on `Alt-A` takes precedence. |
| `Alt-S` | Put `sudo` in front of the line, or take it away. On an empty line, bring back the previous command with `sudo` in front. |
| `Alt-W` | Copy the line to the clipboard, or the previous command when the line is empty. This uses OSC 52, so your terminal needs clipboard support. A `[keys]` alias on `Alt-W` takes precedence. |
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
| `Alt-X` | [Edit a command example](#editing-command-examples). A custom alias already assigned to this key takes precedence. |
| `F4`, `Alt-K` | Search actions by name. Try `next`, `failed`, `tasks` or `status bar`. Choosing an action keeps the draft intact. |
| `Ctrl-R` | Open multi-token fuzzy history search overlay. |
| `Ctrl-T` | Open streaming fuzzy file picker overlay. |
| `Alt-T`, `F3` | Search project tasks by command, description, package or path. |
| `Alt-H` | [Search recent output](workspace.md) here. Enter opens tokens, Alt-P pins a baseline and Alt-S saves a filtered snapshot. |
| `Alt-R` | When the status bar asks `did you mean …?`, fix the mistyped command name. Otherwise put the last failed command here back at the prompt. Also works in Output and Problems. |
| `Alt-O`, `Ctrl-O` | Open last-command output token picker overlay (`Alt-o` or `Ctrl-O`, safe on macOS where Option-o types `ø`). |
| `Alt-P` | Open repository plugin trust review overlay (or inspect plugin notices). |
| `Alt-C` | Jump to a recent directory and keep the draft. Zoxide can add more results. |
| `Alt-Left`, `Alt-Right` | On an empty line, go back to the previous directory or forward again, like a browser. A plain `cd` back counts as going back. |
| `Alt-Up` | On an empty line, go to the parent directory. |
| `F1` | Toggle contextual command info panel. |
| `F2` | Preview themes and [status bar placement](status-bar.md). |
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

### Suggested commands

Press `F4`, type `next` and press `Enter`. Each suggestion explains why it appears. Search by command or reason. Press `Enter` to put the command at your prompt, `Esc` to keep your draft, or `Ctrl-_` after accepting to undo.

- **After an error** zdeck highlights **Suggest next commands** in `F4` when it recognizes a mistake. For example, if `git statsu` fails, you can review `git status`. A failed `cd` offers `ls -a` so you can check directory names.
- **In a Git repository** the list reflects staged, unstaged and untracked files. Use `F3` for tasks declared by the project.
- **After a repeated sequence** zdeck can suggest the next step. If you twice followed `cargo check` with `cargo test` successfully here, look for `cargo test` after the next successful check.

Suggestions use a small list of built-in commands. The picker looks at up to 256 recent pairs of commands from this session. It ignores saved history, commands from other directories and arbitrary arguments. It creates no new history file. A separate `Enter` at the prompt runs the command.

### Editing command examples

Type `tar -c`, press `Alt-X` and choose the example with `backup.tar.gz`. You can also press `F4` and search for `edit examples`.

Type the archive name, press Tab and type the source directory. Use Shift-Tab to go back. A blank field keeps its original value. The preview updates as you type.

Press Enter to put the command at your prompt, or Esc to keep your draft. Check the command before pressing Enter again. zdeck quotes each replacement as a literal shell word. It offers fields for simple arguments. Edit flags and shell expressions directly at the prompt.

### History filters in `Ctrl-R`

The draft you bring into `Ctrl-R` stays literal, even if it includes `@here`. Type a filter word in the picker to narrow history by where a command ran or how it ended. Filter words mix with search text in any order, so `@failed cargo` and `cargo @failed` find the same commands.

| Word | Keeps commands that |
| --- | --- |
| `@here` | ran in the current directory. |
| `@below` | ran in the current directory or one of its subdirectories. Press `Ctrl-R` from a project root to search the whole project. |
| `@failed` | exited with a non-zero status. |
| `@ok` | exited with status 0. |
| `@>2s` | took longer than two seconds. |
| `@<1m` | finished in under a minute. |

Use whole numbers with `ms`, `s`, `m` or `h`. Combine bounds to search a range, such as `cargo @failed @>5s @<2m`. A run with no recorded duration cannot match a duration filter. zdeck checks the runs it has locally and the results Atuin returns.

An empty search keeps the most recent commands first. When you type search text, successful runs in this directory get the largest ranking boost. Other successes under the nearest Git root get a smaller boost. Ties keep their original order.

You can use one directory word and one exit word together, such as `@here @failed`. If you type two words from the same group, the last one wins. Words are case-insensitive. Any other word that starts with `@`, such as `@team`, is ordinary search text.

The overlay footer shows the available filter words, suggests completions while you type one, and lists the active filters. zdeck searches for the plain text only. It never sends filter words to Atuin as text. `@here`, `@ok`, and `@failed` become Atuin's `--cwd`, `--exit`, and `--exclude-exit` options, so Atuin applies these filters before its result limit. zdeck applies `@below` locally to the results it receives.

The filters use recorded directories, exit statuses and durations. Atuin and zdeck can supply all three. zdeck can [keep completed runs across restarts](configuration.md#local-history). Lines loaded from your shell's history file lack this information, so filters hide them. The footer then says how many commands it hid this way, for example `3 hidden, no exit status`.

## Workspace actions

Press F4 and type `overview`, `problems`, `compare`, `branches`, `saved output`, `workflows` or `focus`. The [workspace guide](workspace.md) follows a failed test through editing and retry. Type `ask` to [find a command offline](assistant.md).

## Overlays (`F4`, `Ctrl-R`, `Ctrl-T`, `Alt-T` / `F3`, `Alt-O` / `Ctrl-O`, `Alt-C`, `Alt-P`, `F2`)

The search overlays share one multi-token fuzzy matcher (`nucleo-matcher` with smart case, whitespace AND, `'exact`, `^prefix`, `suffix$`, `!not`).

| Key | Action |
| --- | --- |
| Printable characters | Filter the overlay list live (ignored inside `Alt-P` trust review so choices stay in safest-first order). |
| `Backspace` / `Ctrl-U` | Edit or clear the filter query. |
| `Up`, `Ctrl-P` / `Down`, `Ctrl-N` | Move selection (`F2` previews the highlighted theme live). |
| `PageUp` / `PageDown` | Page through results. |
| `Tab` | In `F2`, cycle through top, bottom, both and hidden. In Files and Output, toggle the highlighted row’s mark and advance. |
| `Ctrl-B` | In Output, prepare `open` on macOS or `xdg-open` on Linux for an HTTP or HTTPS URL. |
| `Ctrl-D` | In Output, prepare `cd --` for a directory path. Choose a directory yourself. The picker does no filesystem lookup. |
| `Ctrl-Y` | In Output, request a copy of the selected token via OSC 52. This requires terminal clipboard support and is unavailable for private or hidden output. |
| `Ctrl-E` | In Output, clear any marks first. Prepare an editor command for a path or location, or `git show` for a 7 to 40 character hex ID. This replaces the draft. Press `Enter` at the prompt to run it. |
| `Enter` | `Ctrl-R`, `Alt-T` and `F3` load the selection into the editor. `Ctrl-T` inserts quoted paths. `Alt-O` and `Ctrl-O` insert quoted tokens in source order. `Alt-C` changes directory. `Alt-P` applies the selected trust decision (default `Deny`). `F2` applies the theme and bar placement. It saves changes to TOML when you use a TOML config. |
| `Esc`, `Ctrl-C` | Keep the draft and close the overlay. In `F2`, revert both previews. In `Ctrl-T`, cancel the file search. In `Alt-P`, dismiss without deciding. |

## While a command runs

Once you submit a command, `zdeck` forwards every byte directly to the PTY unchanged. Full-screen apps (`vim`, `btop`, `less`, `ssh`) behave identically to plain Zsh, and typeahead typed during execution is recovered when the prompt returns.
