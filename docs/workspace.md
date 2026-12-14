# From a failed test to the next run

Press **F4** or **Alt-K**, type a few letters and press **Enter** to open an action. In a command list, Enter puts the selection at your prompt. You can edit it, undo with Ctrl-_, or press Enter again to run it.

## Try it in an unfamiliar project

1. Search for `overview`. Check the README steps, pinned tools, Git status and tasks. A README step opens the document for review. The text of the step stays in the description.
2. Open **Alt-T** or **F3** and choose a test. Review the command, then run it.
3. If the test fails, open **Alt-O** or **Ctrl-O**. Pick a location such as `src/cart.rs:42:7` and press **Ctrl-E**. Check the [editor command](editor.md) and press Enter.
4. After closing the editor, press **Alt-O** again. The same location stays selected. Move to the next error or press **Alt-R** to put the failed command back at the prompt. Run it when ready.
5. Search for `compare` in F4. Look for lines that disappeared, new lines and the change in exit status.

The **Problems** action lists locations from the last eligible failure in this directory. It can also show messages from [installed Morrow parsers](registry.md). Open a location from Problems, run the proposed editor command and return to Problems to pick up at the same command.

**Alt-R remembers a separate failure in each directory.** If the frontend and backend both fail, you can switch between their directories and retry each one. A successful rerun clears that directory’s failure. Older failures expire as the in-memory list fills up.

If you need help interpreting an error, open [Ask local AI](assistant.md) and leave the question empty.

## Search and compare output

**Alt-H** searches recent output in the current directory. Each result names the run, command and exit status. Enter opens that run’s token picker. It never turns an entire log line into a command.

| In Past output | What happens |
| --- | --- |
| Alt-P | Pin or unpin one run as a comparison baseline in memory. |
| Alt-S | Save the selected run’s filtered text on this machine. |
| Esc | Return to your draft. |

By default, Compare uses the latest two runs of a repeated command. A pinned run becomes the baseline for the newest other run here. The comparison counts duplicate lines and reports when only the order changed. It compares visible text, so truncated or hidden lines may differ in the original logs.

Open **F4** and search for `saved output` to read snapshots from this directory. Run `zdeck output clear` to delete saved snapshots across directories. Open sessions keep their own memory until you close them.

## What stays on this machine

- The current capture defaults to 128 KiB. Past output keeps up to 16 runs and 1 MiB of captured bytes in memory. It searches up to 512 recent lines per run and shows up to 4,096 rows.
- Leading whitespace, history exclusions, likely secrets and commands such as `printenv` keep a run out of the archive. Full-screen applications have no searchable output. These checks can miss sensitive data. Review the whole run before saving it.
- Alt-S writes up to 16 filtered snapshots and 4 MiB to `$XDG_STATE_HOME/zdeck/output.json`, normally `~/.local/state/zdeck/output.json`. The file is private to your user and contains plain text. Saving is separate from [local command history](configuration.md#local-history).
- Use `zdeck --private` to skip output history for a session. The last command’s token picker still works. Set `output_capture = false` to turn off both. Your shell and external history tools have their own settings.

## Keep the prompt small

Search for `focus` in F4 to hide the status bar, ghost text, automatic completions and routine help. The prompt expands for a multiline command, an explicit Tab or a risk warning. Choose Focus again to restore the usual layout.

**Ctrl-T** previews a selected text file in a wide terminal. Search for `branches` in F4 to inspect Git changes and recent branches. On a narrow terminal the list keeps the available width. Try [saved workflows and sessions](workflows.md) to return to a draft later.
