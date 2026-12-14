# Bash

`zdeck` can host Bash instead of Zsh. It supports every Bash from 3.2 (the stock macOS `/bin/bash`) to 5.3. Every supported version gets the full inline editor. Newer versions unlock a few extra features, listed in [Version tiers](#version-tiers).

Plain `zdeck` starts your login shell when it is Bash or Zsh. On a machine with only Bash, it starts Bash without any setup. See [How zdeck picks a shell](#how-zdeck-picks-a-shell).

## Quickstart

Pick Bash for one session with a command-line flag.

```sh
zdeck --shell bash                      # first bash on $PATH
zdeck --shell auto                      # same choice as plain zdeck
zdeck --bash /opt/homebrew/bin/bash     # this executable is Bash
```

Set a lasting preference in `config.toml`.

```toml
shell = "bash"   # or "auto" for the same choice as plain zdeck
```

You can also switch the `Shell` setting in the Behavior section of `zdeck settings`. See [Configuration](configuration.md#options) for all values.

## How zdeck picks a shell

`zdeck` checks these sources in order.

1. A command-line flag such as `--shell`, `--zsh <path>` or `--bash <path>`. Choose one.
2. `shell` in `config.toml`.
3. `$SHELL`, your login shell, when it is a full path such as `/bin/bash` to an installed Bash or Zsh.
4. The first `zsh` on your `PATH`.
5. The first `bash` on your `PATH`.

`zdeck` skips steps 3 to 5 when you pick a shell with a flag or in `config.toml`. `shell = "auto"` and `--shell auto` run steps 3 to 5, just like plain `zdeck`.

`zdeck` ignores `$SHELL` when it is a relative name such as `bash` or `./zsh`, because it would depend on the current directory. It also skips empty and relative `PATH` entries. If your `config.toml` has a `shell` value that `zdeck` cannot use, it warns and continues with steps 3 to 5.

`zdeck doctor` shows which step chose the shell, for example `[source: $SHELL]` or `[source: PATH]`.

## Version tiers

`zdeck` detects your Bash version at startup and enables each feature that version supports. A higher tier includes everything below it.

| Tier | Bash versions | What you get |
| --- | --- | --- |
| 1 | 3.2 to 4.2, including stock macOS `/bin/bash` | The full inline editor. Live command validity checks against an index of `$PATH` synced from Bash on every prompt. Command tags, alias expansions, builtin summaries, and local command knowledge (`apropos`/`whatis`, local `tldr`, binary provenance). Live `COMPREPLY` completions from your Bash completion functions. Built-in Morrow project completers, user plugins, and trust-gated `.zdeck/plugins/*.mr` (`Alt-P`). Live Command X-Ray guardrails, glob previews, and shell variable existence checks. `Alt-T` / `F3` project tasks and `Alt-O` / `Ctrl-O` output picking with `Ctrl-E` editor and Git commands. Carapace, Cobra, Atuin, and Zoxide providers. `Up` History Recall, `Ctrl-T` fuzzy file picker, `Ctrl-R`, `Alt-C`, `F2`, `[abbr]`, and `Alt-.`. No control file descriptors leak into child processes. Keys you type while a command runs are dropped safely. |
| 2 | 4.3 and later | Typeahead recovery. Keys you type while a command runs come back into the editor, read through `READLINE_LINE`. |
| 3 | 5.0 and later | Command durations with microsecond accuracy from `$EPOCHREALTIME`. Tiers 1 and 2 measure whole seconds. |
| 4 | 5.1 and later | Native `PROMPT_COMMAND` array chaining. |

Bash 5.0 exits when `eval` hits a syntax error. On 5.0, `zdeck` checks each submitted line for syntax errors before it runs, so a typo never closes your shell.

## macOS: `/bin/bash` 3.2 or Homebrew Bash 5

Apple ships Bash 3.2 as `/bin/bash`. It works with `zdeck` out of the box at Tier 1. You do not need to install anything.

To unlock Tier 4, install a current Bash with Homebrew and point `zdeck` at it:

```sh
brew install bash
zdeck --bash /opt/homebrew/bin/bash
```

On Intel Macs, Homebrew installs to `/usr/local/bin/bash` instead.

`zdeck --shell bash` uses the first `bash` on your `PATH`. If `/opt/homebrew/bin` comes before `/bin` in `PATH`, it picks Homebrew Bash without a path flag. To make the choice permanent, set `shell = "/opt/homebrew/bin/bash"` in `config.toml`.

## Check your setup

Plain `zdeck doctor` checks the shell that plain `zdeck` would start. Run `zdeck doctor --shell bash` to inspect the Bash that `zdeck` would host:

```sh
zdeck doctor --shell bash
zdeck doctor --shell /opt/homebrew/bin/bash --json
```

The report shows the detected Bash version, the active tier, and which features a newer Bash would unlock (for example, "typeahead typed while a command runs is not recovered (needs bash 4.3+)").

## Compatibility notes

### `PROMPT_COMMAND`

`zdeck` keeps your `PROMPT_COMMAND`. It adds its own hook and still runs yours on every prompt. Both forms work:

- The string form, on every Bash version.
- The array form, on Bash 5.1 and later.

### `ble.sh`

[ble.sh](https://github.com/akinomyoga/ble.sh) replaces Bash's Readline line editor. `zdeck` drives Readline directly, so it cannot work with ble.sh loaded. `zdeck doctor` warns when it detects ble.sh. Skip loading ble.sh in sessions that `zdeck` hosts.

### Startup files

For a regular interactive session, zdeck passes a private `--rcfile` to Bash. It sources `~/.bashrc` before installing the editor hooks.

For `zdeck --login`, Bash ignores `--rcfile`. zdeck starts `bash --login --noprofile -i` and uses a one-time prompt hook to load its startup script. That script removes the hook, sources `/etc/profile` and reads the first available file among `~/.bash_profile`, `~/.bash_login` and `~/.profile`. Bash sets `login_shell` and reads `~/.bash_logout` on exit.

To always use Zsh, set `shell = "zsh"`.
