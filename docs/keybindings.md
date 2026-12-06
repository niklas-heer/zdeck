# Keybindings

This page lists every key that `zdeck` handles. That covers the prompt editor, the completion menu, ghost text, and overlays. It also covers how keys behave while a command runs.

The keymap is a pure function in `zdeck-core` (`keymap::resolve`). It takes a key event and a small set of context flags, such as whether the menu is open, and returns one action. Each action has its own name in the code. This page uses the key names you press.

Notation:

- `Ctrl-x` means Control with the letter `x`.
- `Alt-x` means Alt (Meta) with the letter `x`.
- `Esc` means the Escape key.

## The Enter, Tab, and Esc contract

These three keys always do the same thing in the prompt. Enter never gets lost, even when the menu is open.

| Key | Menu closed | Menu open, no row highlighted | Menu open, row highlighted |
| --- | --- | --- | --- |
| `Enter` | Submits the line to Zsh | Submits the line to Zsh | Accepts the highlighted item. Does not submit. |
| `Tab` | Starts completion for the word at the cursor | Inserts the shared prefix, or accepts the only match. Otherwise selects the next row. | Inserts the shared prefix, or accepts the only match. Otherwise selects the next row. |
| `Shift-Tab` | Starts completion, like `Tab` | Selects the previous row. With no row selected, selects the last row. | Selects the previous row. |
| `Esc` | Clears ghost text. The line is unchanged. | Closes the menu | Closes the menu |

Rules behind the table:

- `Enter` accepts a completion only after a row is highlighted. A menu that only shows suggestions does not take your Enter.
- `Esc` never edits the buffer. It closes what is open: the menu or an overlay.
- Bracketed paste always inserts text. A paste never submits, even when it contains a newline.

## Editor

These keys work when the prompt has focus and no menu or overlay is open.

### Submitting and lines

| Key | Action |
| --- | --- |
| `Enter` | Submit the line (see the contract above). |
| `Alt-Enter` | Insert a newline without submitting. |
| `Shift-Enter` | Insert a newline without submitting. Only works in terminals that send this key combination separately. |
| `Ctrl-C` | Cancel the current line. |
| `Ctrl-L` | Clear the screen and redraw the prompt. |

### Moving the cursor

| Key | Action |
| --- | --- |
| `Left`, `Ctrl-B` | Move left one character. |
| `Right`, `Ctrl-F` | Move right one character. |
| `Ctrl-Left`, `Alt-B` | Move left one word. |
| `Ctrl-Right`, `Alt-F` | Move right one word. |
| `Home`, `Ctrl-A` | Move to the start of the line. |
| `End`, `Ctrl-E` | Move to the end of the line. |

When ghost text is showing at the end of the line, `Right`, `End`, and `Ctrl-E` accept the suggestion instead of moving the cursor. `Alt-F` accepts one word of it. See [Ghost text](#ghost-text).

### Up and down

What `Up` and `Down` do depends on the state of the prompt. `Ctrl-P` and `Ctrl-N` do the same as `Up` and `Down`.

| State | `Up` | `Down` |
| --- | --- | --- |
| Completion menu open with a selected row | Select the previous row | Select the next row |
| Completion menu open with no selected row | Previous history entry (or move up in a multiline buffer) | Enter the menu and select the first row |
| Buffer has more than one line | Move the cursor up one line | Move the cursor down one line |
| Otherwise | Previous history entry | Next history entry |

When suggestions pop up automatically while you type, no row is selected yet. `Up` stays bound to history so you can recall commands immediately, while `Down` or `Tab` enters the menu.

### Editing text

| Key | Action |
| --- | --- |
| `Backspace`, `Ctrl-H` | Delete the character before the cursor. |
| `Delete` | Delete the character at the cursor. |
| `Ctrl-D` | Delete the character at the cursor, or submit `exit` when the prompt is empty. |
| `Ctrl-W` | Delete the word before the cursor. |
| `Alt-Backspace` | Delete one path segment before the cursor. |
| `Ctrl-K` | Cut from the cursor to the end of the line. |
| `Ctrl-U` | Cut from the start of the line to the cursor. |
| `Ctrl-Y` | Paste (yank) the most recent cut text. |
| `Alt-Y` | After `Ctrl-Y`, replace the yanked text with an older cut. |
| `Ctrl-_`, `Ctrl-/` | Undo the last edit group. |
| `Alt-_` | Redo the last undone edit group. |

### Other prompt keys

| Key | Action |
| --- | --- |
| `Ctrl-R` | Open the history overlay. |
| `Alt-C` | Open the directory jump overlay. |
| `F1` | Show or hide the info panel for this session. |
| `Ctrl-Z` | When the buffer is empty, run `fg` to resume a suspended job. With text in the buffer, it does nothing. |

## Completion menu

`Tab` starts completion. Completions are requested after a short debounce while you type. See [`completion_debounce_ms`](configuration.md#options). Accepting a row or pressing `Esc` closes the menu.

| Key | Action |
| --- | --- |
| `Tab` | Start completion when the menu is closed. When it is open, insert the shared prefix, accept the only match, or select the next row. |
| `Shift-Tab` | Start completion when the menu is closed. When it is open, select the previous row. |
| `Up`, `Ctrl-P` | Select the previous row when a row is already selected; otherwise move through history (or up in a multiline buffer). |
| `Down`, `Ctrl-N` | Next row. With no row selected, select the first row. |
| `PageUp` | Move up one page of rows. |
| `PageDown` | Move down one page of rows. |
| `Enter` | Accept the highlighted row without submitting. Submits when no row is highlighted. |
| `Esc` | Close the menu. |

Any other key goes to the editor. Typing changes the line, and the menu rows follow the new text.

## Ghost text

Ghost text is a dimmed suggestion after the cursor. It appears only at the end of the line.

| Key | Action |
| --- | --- |
| `Right`, `End`, `Ctrl-E` | Accept the whole suggestion. |
| `Alt-F` | Accept the next word of the suggestion. |

Any key not in this table goes to the editor. Typing a character edits the line as usual.

## Overlays

An overlay takes over the keyboard while it is open. The history overlay (`Ctrl-R`) searches Atuin history. The directory overlay (`Alt-C`) jumps to directories ranked by Zoxide. Keys that the overlay does not handle do nothing. They do not reach the editor.

| Key | Action |
| --- | --- |
| Printable characters | Add to the search query. |
| `Backspace` | Delete one character from the query. |
| `Ctrl-U` | Delete the query text before the cursor. |
| `Up`, `Ctrl-P` | Select the previous entry. |
| `Down`, `Ctrl-N` | Select the next entry. |
| `PageUp` | Move up one page. |
| `PageDown` | Move down one page. |
| `Enter` | Accept the highlighted entry. |
| `Esc`, `Ctrl-C` | Close the overlay. The line is unchanged. |

## While a command runs

After you submit a command, `zdeck` stops handling keys. Every key goes to the running program through the pseudo-terminal (PTY), unchanged. This includes `Ctrl-C`, `Ctrl-Z`, and arrow keys. Full-screen programs such as `vim`, `less`, and `btop` work without any special handling.

Keys that you type while a command runs are not lost. Zsh keeps them in its line buffer, and `zdeck` takes them back when the prompt returns. See [`docs/architecture.md`](architecture.md) for how the buffer is recovered.

## Status

The keymap in `zdeck-core` defines these bindings, and the interactive session uses it for every key in the prompt. Tests in `zdeck-core` check the keymap and the editor rules on this page.
