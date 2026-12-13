# Bash

`zdeck` can host Bash instead of Zsh. It supports every Bash from 3.2 (the stock macOS `/bin/bash`) to 5.3. Every supported version gets the full inline editor. Newer versions unlock a few extra features, listed in [Version tiers](#version-tiers).

Zsh stays the default. If you never set `shell` or pass a shell flag, `zdeck` starts Zsh exactly as before.

## Quickstart

Pick Bash for one session with a command-line flag:

```sh
zdeck --shell bash                      # first bash on $PATH
zdeck --shell auto                      # follow $SHELL (bash or zsh)
zdeck --bash /opt/homebrew/bin/bash     # this executable is Bash
```

Or make it permanent in `config.toml`:

```toml
shell = "bash"   # or "auto" to follow $SHELL
```

You can also switch the `Shell` setting in the Behavior section of `zdeck settings`. See [Configuration](configuration.md#options) for all values.

`zdeck` picks the shell in this order:

1. A command-line flag: `--shell`, `--zsh <path>`, or `--bash <path>`. Only one of them may be given.
2. `shell` in `config.toml`.
3. Zsh.

`auto` reads `$SHELL`. If `$SHELL` is unset or names neither Zsh nor Bash, `zdeck` uses Zsh.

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

Run `zdeck doctor --shell bash` to inspect the Bash that `zdeck` would host:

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

`zdeck` starts Bash with a private `--rcfile`. That file sources your normal startup files first, then adds the `zdeck` hooks:

- An interactive shell sources `~/.bashrc`.
- A login shell (`zdeck --login`) sources `/etc/profile`, then the first of `~/.bash_profile`, `~/.bash_login`, or `~/.profile`.

### Zsh is unchanged

Zsh remains the default (`shell = "zsh"`). Adding Bash support did not change how Zsh starts or behaves.
