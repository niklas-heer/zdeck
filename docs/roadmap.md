# zdeck roadmap

The first minute in an unfamiliar project should answer three questions. What can I run? What will it do? If it fails, where do I look?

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

## Recommended next steps

1. **Check the first minute with new users.** Give someone an unfamiliar project with a broken build. Watch where they pause between opening the picker and preparing the editor. Use the first missed shortcut to improve the tour or hint.
2. **Measure discovery on large projects.** Track time to the first task list on a cold and warm cache. Include a large monorepo and a fast directory change. Keep measuring typing latency during the scan.
3. **Show where a preview stops.** Point to the source file when X-Ray skips an import, generated step or unresolved dependency. Keep [task previews advisory](architecture.md#task-previews).
