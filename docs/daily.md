# Use zdeck every day

`zdeck daily` makes new terminal windows open zdeck instead of a plain Bash or Zsh prompt. It adds one marked block to your shell startup file. You review the block before it is written, and one command removes it again.

```sh
zdeck daily              # guided setup: shows the change and asks first
zdeck daily status       # what is set up, backups, and conflicts
zdeck daily disable      # remove the block again
```

Add `--shell bash` or `--shell zsh` to pick the shell. Without it, zdeck uses the shell named in `$SHELL`.

## Commands

| Command | What it does |
| --- | --- |
| `zdeck daily` | Shows the status and the block, then asks before changing anything. Without a terminal it only prints. |
| `zdeck daily status` | Shows the startup file, whether the block is there, backups, and conflicts with other tools. |
| `zdeck daily preview` | Prints the block without writing it. |
| `zdeck daily enable` | Adds the block, or refreshes it after a zdeck update. Running it twice changes nothing. |
| `zdeck daily disable` | Removes the block and leaves the rest of the file as it was. |
| `zdeck daily pause` | Turns daily startup off everywhere without editing the startup file. |
| `zdeck daily resume` | Undoes `pause`. |
| `zdeck daily restore` | Asks before replacing the entire startup file with the newest backup. This can undo later edits or re-enable startup. Scripts require `--yes`. |

## Which file changes

Bash uses `~/.bashrc`. Zsh uses `.zshrc` in `$ZDOTDIR`, or in your home directory when `$ZDOTDIR` is not set.

The block sits between these two lines:

```sh
# >>> zdeck daily >>>
# <<< zdeck daily <<<
```

zdeck only edits text between those lines. Your own lines and comments stay exactly as they were. Before each change, zdeck copies the file to `<file>.zdeck-backup-<time>` in the same folder. If the startup file is a symlink, for example from GNU Stow or chezmoi, zdeck edits the file the link points to and keeps the link.

If the markers are broken (only one of them, or two blocks), zdeck refuses to edit the file. Review the file and remove the leftover lines by hand.

## When zdeck does not start

The block starts zdeck only in a local, interactive terminal. It stays out of the way when:

- you connect over SSH (`SSH_CONNECTION`, `SSH_CLIENT` or `SSH_TTY` is set),
- the shell runs a script or has no terminal attached,
- `TERM` is `dumb`, `linux` or unset, or the shell runs inside Emacs,
- you are already inside a zdeck session. zdeck sets `ZDECK_DAILY_ACTIVE=1`, so the shell that zdeck hosts never starts a second zdeck,
- daily startup is paused.

When you leave zdeck normally, the terminal closes. This includes an explicit `exit 1`. If zdeck fails to launch the shell, you stay at a plain prompt with a short message.

## Escape hatches

- `ZDECK_DAILY=0 bash` (or `zsh`) starts one plain shell.
- `zdeck --native` runs your shell with no zdeck hooks inside the current terminal.
- `zdeck daily pause` turns daily startup off until `zdeck daily resume`. It creates `~/.config/zdeck/daily.off` (or the same file under `$XDG_CONFIG_HOME`). Deleting that file also resumes.
- If nothing else works, open a terminal with `bash --norc` or `zsh -f` and run `zdeck daily disable`.

## Shell frameworks and conflicts

`zdeck daily status` and `zdeck doctor` read your startup file and name what they find, with the line number.

The scan recognizes oh-my-zsh, prezto, zinit, antidote, antigen, zim, Starship, bash-it, oh-my-bash and bash-preexec. Both shells read the startup file. Check for slow plugins and commands that should only run once.

Check these conflicts before enabling startup.

| Found | What to do |
| --- | --- |
| Powerlevel10k instant prompt | It draws a prompt before zdeck starts. Set `POWERLEVEL9K_INSTANT_PROMPT=off`, or skip it inside zdeck with `[ -n "$ZDECK_DAILY_ACTIVE" ] \|\|` in front of the line. |
| zsh-autocomplete, zsh-vi-mode | They rebind the keys zdeck uses. Load them only outside zdeck with the same `ZDECK_DAILY_ACTIVE` guard. |
| ble.sh | It replaces Readline, which zdeck needs for Bash. Load it only outside zdeck. |
| tmux, zellij or screen auto-start | Both try to own new terminals. Launch the multiplexer outside zdeck. Panes that inherit `ZDECK_DAILY_ACTIVE` start a plain shell. |
| `exec fish` or `exec nu` | The shell switches before zdeck starts. zdeck hosts only Bash and Zsh. |
| A manual `zdeck` or `exec zdeck` line | It runs without the checks above. Remove it and use `zdeck daily enable`. |

A Bash login shell on macOS reads `~/.bash_profile` (or `~/.bash_login` / `~/.profile`). If that file skips `~/.bashrc`, add `[ -f ~/.bashrc ] && . ~/.bashrc` at the **end** of `~/.bash_profile`, after `brew shellenv` and other `PATH` setup so `zdeck` starts with your full environment. `zdeck daily enable`, `zdeck daily status`, and `zdeck doctor` warn when login Bash would skip `~/.bashrc`.
