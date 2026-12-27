# zdeck roadmap

Our goal is for zdeck to be the first and last thing you need to install for a great Bash or Zsh experience.

On a fresh machine, you should get a useful prompt, completions, history search and directory navigation right away. If you’ve spent years tuning your shell, your aliases and functions should still work. Either way, you should be able to start without editing a startup file.

Optional tools should improve the same experience. For example, `Ctrl-R` should open one history search with the same filters and shortcuts whether or not you use Atuin.

## Included in 1.3

- Fix a mistyped command. When `gti` turns red, the status bar asks `did you mean git? Alt-R`, and `Alt-R` fixes the name.
- Press `Alt-S` to put `sudo` in front of the line or take it away. On an empty line, it brings back the previous command with `sudo`.
- On an empty line, press `Alt-Left` and `Alt-Right` to go back and forward through the directories you visited, or `Alt-Up` to go to the parent.
- Press `Alt-A` to expand an alias in place and `Alt-W` to copy the line to the clipboard.
- Press `Tab` on an empty line to see the commands that ran in this directory. Deleting the whole line closes the completion menu instead of listing every command.
- See your own aliases and functions before system commands that merely share a few letters. Internal helpers such as `_git` and `__atuin_mark_output_end` stay hidden until you type `_`.
- See Zsh completions by their plain names, such as `my file` instead of `my\ file`.
- [Write plugins](plugins.md) with help from your editor. `zdeck plugins editor` sets up Morrow support for completers, widgets and diagnostic parsers, and `zdeck plugins check` and `test` work with all three.
- Run the prebuilt Linux version on older systems. It needs glibc 2.28, for example Debian 10, Ubuntu 20.04 or RHEL 8. zdeck 1.2.1 has this fix, too.

## Included in 1.2

- Complete [package names](completions.md#package-name-completion) offline for Homebrew (including third-party taps), `pacman`, `yay`, `paru`, `omarchy pkg`, APT, DNF, APK, Zypper, Flatpak and Nix profiles.
- Complete subcommands and flags for [tools without a built-in spec](completions.md#commands-without-a-built-in-spec). zdeck reads their `--help` once per version in a sandbox and caches the result.
- See a tool you just installed turn valid while you type. zdeck checks the current `$PATH` before it marks a command as unknown.
- Use tools from Homebrew when a desktop launcher starts zdeck. Completions, the status bar, Starship and your editor all follow the shell's current `$PATH`.
- Keep [daily startup](daily.md) working after `brew upgrade`. `zdeck doctor` warns about a startup block that points at a removed Homebrew version.
- Install completions for the `zdeck` command itself with `zdeck completions bash`, `zsh` or `fish`.

## Included in 1.1.1

- Open `Alt-T` without waiting for the bundled Morrow plugins to compile. Cargo now compiles them when it builds zdeck.
- Search large file lists with `Ctrl-T`. Editing the query reuses earlier matches, even as more paths arrive.
- Browse large completion menus and capture long command output with fewer copies. See the [measurements](../README.md#measured-performance).

## Included in 1.1

- Press `Alt-X` to [edit a command example](keybindings.md#editing-command-examples). Use Tab to move between arguments.
- Open [workflows](workflows.md#finding-saved-commands-with-f4) in F4. Fill parameters in your current prompt or save a pair of tasks you often run together.
- Search history with `@>2s` and `@<1m`. Successful commands from your directory and repository get a ranking boost.
- In `Alt-O`, prepare a browser command with `Ctrl-B`, prepare a directory change with `Ctrl-D` or request a clipboard copy with `Ctrl-Y`.
- [Hot reload](plugins.md#hot-reload) checks embedded Morrow tests before replacing a user completer.

## Included in 1.0

- [Upgrade or remove zdeck](upgrading.md) without losing your shell settings.
- Try the [1.x configuration](config-v1.toml). Every build checks how the editor and plugin permissions interpret it.
- Develop [Morrow extensions](extension-compatibility.md) against versioned interfaces. The tests load older source files and compiled examples.
- [Watch a real failing build](assets/demo.gif), then try the [first-minute exercise](first-minute.md). The Bash and Zsh tests verify the path from task discovery to a passing run.

## What we still need to learn

Can four of five new users reach the failing line without coaching in under a minute? After seven days, do people keep zdeck enabled in their normal terminals? The [observation guide](first-minute.md) separates those questions from automated compatibility results. We have no field results yet.

## Included in 0.9

- [Add shortcuts and reduce distractions](accessibility.md) without displacing your current keys.
- [Check, back up and restore your settings](recovery.md). Preview migrations before applying them.
- [Run the compatibility lab](compatibility.md) against startup files, frameworks, terminal types and multiplexers. Check login Bash and Zsh on terminals without cursor movement.

## Included in 0.8

- [Start a build in the background](jobs.md), follow the log and find the result at your next prompt.
- Use F4 to inspect changes, [prepare Git commands](git.md) and [browse bundled extensions](registry.md).
- [Fill a workflow](workflows.md) and pin commands or notes to a project session.
- Try [offline completion](completions.md) for 68 tools, including uv, npm, Go and Terraform.

## Included in 0.7

- Open F4 after a failure, an edit or a second test run. The picker puts relevant actions first and explains why. Type to search all actions in the usual order.
- Use `zdeck doctor` to check your shell setup. Review [daily startup](daily.md) before you decide whether to enable it.
- Run the [first-minute exercise](first-minute.md) in a disposable project. We measure first-time use separately from automated tests.

## Included in 0.6

1. [Find your way around a project](project.md). Press F4 and search for `overview` or `branches`.
2. [Fix a failing test](workspace.md). Open the source, retry the command and compare output. Check that your draft survives closing each picker.
3. [Find a command offline](assistant.md). Try `list hidden files` in Ask, then try a question outside the catalog.
4. [Pick up where you left off](workflows.md). Save a session with a draft and resume it in a new terminal.
5. [Browse extensions](registry.md). Review the files and permissions for the Docker, Git and Kubernetes bundles.

## First install priorities in 0.5

| Priority | What works | How to test it |
| --- | --- | --- |
| 1 | [Automatic shell selection](bash.md#how-zdeck-picks-a-shell) | Run `zdeck` with only Bash or only Zsh on the path. Explicit choices still win. |
| 2 | Directory jumping | Visit two directories, then use `Alt-C` to jump back with a draft. Zoxide can supply more matches. |
| 3 | [Local run history](configuration.md#local-history) | Enable Save history, restart, run a failing command and restart again. Find it with `Ctrl-R` and `@here @failed`. |
| 4 | Offline completions | Type `tar -`, press `Tab` and browse the flags and examples. |
| 5 | Shortcut discovery | Press `F4` or `Alt-K`, type `failed` and press `Enter` to open filtered history. |

## How to test a fresh install

Start with [guided setup](configuration.md#guided-setup). Press P and try a sample failure. Return with F5, revise a numbered setting from review and check that the practice prompt reflects the change. Save and compare the first prompt with the preview. On another fresh install, press Esc and check that the next launch goes straight to the shell.

Run the same exercise in Bash and Zsh with no zdeck config, custom startup files or optional integrations. Repeat it with the user’s existing shell setup. Check that each shortcut still does the same job and that each result appears only once.

Give someone an unfamiliar project with a broken build. Can they find the task, understand what it runs and open the failing line? Watch where they pause and use the first missed shortcut to improve the tour or hint.

## Included in 0.5

| Priority | What you can do | How to try it |
| --- | --- | --- |
| 1 | Find and inspect a project task | Press `Alt-T` or `F3`. Filter by task, description, [workspace package or path](plugins.md#workspace-packages). Review the first step, then press `Enter` to see the command at the prompt. |
| 2 | Get from a failure to the source | After a compiler error, press `Alt-O`, then `Ctrl-E`. Check the proposed editor command before pressing `Enter`. |
| 3 | Find an earlier run | Press `Ctrl-R` and type `@here @failed`. Combine a [directory and exit filter](keybindings.md#history-filters-in-ctrl-r) with a command name. |
| 4 | Learn a command while typing | Compare `tar -t` and `tar -c` in the info panel. Press `F1` to toggle it. |
| 5 | Practice without running commands | Run `zdeck tour` or [watch the recorded session](assets/demo.gif). |
| 6 | Develop a completer locally | [Preview a Morrow 1.0 plugin](plugins.md#preview-completions-with-plugins-try) with a mock host and inspect the line it would insert. [Add your runner](task-providers.md) to the task picker. |
| 7 | See which shell and project you’re in | Press `F2`, then `Tab` to preview a bottom bar. [Add a Morrow widget or Starship](status-bar.md). |
| 8 | [Choose the next command](keybindings.md#suggested-commands) | Press `F4` and search for `next`. Review a correction or inspect staged changes. |

## Project task performance and preview limits

Run [the discovery benchmark](task-benchmark.md) to compare a first scan with later scans and to test a directory change during discovery. Run `mise run bench-input` to measure how quickly typed characters appear in the task picker during a scan in Bash and Zsh.

[Task previews](architecture.md#task-previews) show the source and flag skipped includes, imports and unresolved steps. Generated commands can still differ from the preview.
