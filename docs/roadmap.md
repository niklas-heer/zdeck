# zdeck roadmap

Our goal is for zdeck to be the first and last thing you need to install for a great Bash or Zsh experience.

On a fresh machine, you should get a useful prompt, completions, history search and directory navigation right away. If you’ve spent years tuning your shell, your aliases and functions should still work. Either way, you should be able to start without editing a startup file.

Optional tools should improve the same experience. For example, `Ctrl-R` should open one history search with the same filters and shortcuts whether or not you use Atuin.

## Priorities for the next release

These are proposed changes. Test each one with only zdeck, a shell and standard system utilities.

| Priority | What to improve | How to tell it works |
| --- | --- | --- |
| 1 | Start in the right shell | On a machine with only Bash, plain `zdeck` starts Bash. Test the same with Zsh. Respect explicit choices and preserve existing setups. Today the default is Zsh and `--shell auto` follows `$SHELL`. |
| 2 | Make `Alt-C` useful without Zoxide | Visit two directories, then jump back by typing part of a name. Keep the draft intact. Let Zoxide add results when available. |
| 3 | Recall failed commands after a restart | Today `@here @failed` works within a session. Offer local history with directory and exit status across sessions without requiring Atuin. Give users control over what gets saved, excluded and deleted. |
| 4 | Improve built-in completions and help | Type `tar -`, complete a flag and see a matching example without installing a completion engine. Use Carapace and local manuals to expand coverage when present. |

## How to test a fresh install

Run the same exercise in Bash and Zsh with no zdeck config, custom startup files or optional integrations. Repeat it with the user’s existing shell setup. Check that each shortcut still does the same job and that each result appears only once.

Give someone an unfamiliar project with a broken build. Can they find the task, understand what it runs and open the failing line? Watch where they pause and use the first missed shortcut to improve the tour or hint.

## Implemented on main

| Priority | What you can do | How to try it |
| --- | --- | --- |
| 1 | Find and inspect a project task | Press `Alt-T` or `F3`. Filter by task, description, [workspace package or path](plugins.md#workspace-packages). Review the first step, then press `Enter` to see the command at the prompt. |
| 2 | Get from a failure to the source | After a compiler error, press `Alt-O`, then `Ctrl-E`. Check the proposed editor command before pressing `Enter`. |
| 3 | Find an earlier run | Press `Ctrl-R` and type `@here @failed`. Combine a [directory and exit filter](keybindings.md#history-filters-in-ctrl-r) with a command name. |
| 4 | Learn a command while typing | Compare `tar -t` and `tar -c` in the info panel. Press `F1` to toggle it. |
| 5 | Practice without running commands | Run `zdeck tour` or [watch the recorded session](assets/demo.gif). |
| 6 | Develop a completer locally | [Preview a Morrow 1.0 plugin](plugins.md#preview-completions-with-plugins-try) with a mock host and inspect the line it would insert. [Add your runner](task-providers.md) to the task picker. |
| 7 | See which shell and project you’re in | Press `F2`, then `Tab` to preview a bottom bar. [Add a Morrow widget or Starship](status-bar.md). |

## Project task follow-ups

- **Measure discovery on large projects.** Track time to the first task list on a cold and warm cache. Include a large monorepo and a fast directory change. Keep measuring typing latency during the scan.
- **Show where a preview stops.** Point to the source file when X-Ray skips an import, generated step or unresolved dependency. Keep [task previews advisory](architecture.md#task-previews).
