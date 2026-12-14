# Workflows and sessions

Use a workflow for a command you repeat. Save a session when you want to come back to a project.

- A **workflow** is a named command with parameters, such as `kubectl -n {ns} rollout restart {app}`.
- A **session** is a project directory plus the command you were about to type, an optional context label, a few recent commands, and the commands and notes you pin to it.

Nothing you save here ever runs on its own. zdeck only places saved commands in the editor, where you can read and change them before you press Enter.

## Workflows

Quote the template when you save it. Declare each parameter with `--param`. You can give it a default value.

```sh
zdeck workflow save restart 'kubectl -n {ns} rollout restart deploy/{app}' \
  --param ns=prod --param app --description "Restart one deployment"
```

Check the proposed command before you run it.

```text
Saved workflow 'restart'. It inserts:
  kubectl -n prod rollout restart deploy/'<app>'
```

A parameter without a default shows as a quoted `<name>` marker, so you can see what still needs filling in.

| Command | What it does |
| --- | --- |
| `zdeck workflow list [--json]` | Lists saved workflows, their parameters and defaults. |
| `zdeck workflow show NAME [--param k=v]... [--json]` | Prints the command with the given values, else the defaults. |
| `zdeck workflow fill NAME [--param k=v]... [--print \| --shell [-- OPTIONS]]` | Asks for each parameter, then prints the command or opens it in a new zdeck. |
| `zdeck workflow save NAME 'TEMPLATE' [--param k[=v]]... [--description TEXT] [--here \| --dir PATH] [--force]` | Saves a workflow. `--force` replaces one with the same name. |
| `zdeck workflow set NAME k=v...` | Changes saved defaults. `k=` clears a default. |
| `zdeck workflow forget NAME` | Deletes a workflow. |

### Fill in parameters

`zdeck workflow fill` asks for each parameter in turn and shows its default.

```text
$ zdeck workflow fill restart
Fill in 'restart'. Enter keeps the default; Ctrl-D cancels.
  ns (default prod): staging
  app (no default): web
Review this command before you run it; nothing has run:
kubectl -n staging rollout restart deploy/web
```

- Press Enter to keep the default. A parameter without a default stays as a quoted `<name>` marker for you to edit.
- Press Ctrl-D or Ctrl-C to cancel. zdeck prints nothing and runs nothing.
- `--param k=v` fills a parameter up front, so the form skips it.
- zdeck asks again when a value looks like a secret or holds control characters. After three refusals it gives up.

The command never runs. By default (`--print`), zdeck writes only the command to standard output and the prompts to standard error, so you can pipe or copy it. With `--shell`, zdeck starts a new session with the command waiting in the editor. Put session options after `--`, as in `zdeck workflow fill restart --shell -- --private`. `--native` is refused, because the plain shell has no zdeck editor.

The values you type stay in memory. zdeck does not save them as defaults, and they do not enter shell history, because you type them into the form rather than at the prompt. Use `zdeck workflow set` to change a saved default.

### Parameters are always quoted

Write parameters in simple unquoted arguments, as in `rg {pattern}`. zdeck adds shell quoting for you. It rejects placeholders after quotes, backslashes, parentheses or a heredoc opener, and inside shell expressions. Review the resulting command, especially if your template invokes a shell or passes a value that starts with a dash.

```sh
zdeck workflow show restart --param app='web; rm -rf ~'
# kubectl -n prod rollout restart deploy/'web; rm -rf ~'
```

zdeck replaces only declared parameters. Other braces stay as written, including `git log @{u}..HEAD` and `${HOME}`. A `{name}` directly after `$` is never treated as a parameter.

### Project workflows

By default a workflow is global. Use `--here` to tie it to the current directory, or `--dir PATH` for another one. A project workflow is offered only in that directory and its subdirectories.

## Sessions

Save a session from the directory you are working in:

```sh
zdeck session save login-bug --draft 'cargo test login -- --nocapture' \
  --context "flaky login test" --recent 5
```

| Option | Meaning |
| --- | --- |
| `--dir PATH` | Save this directory instead of the current one. |
| `--draft TEXT` | The command line to restore in the editor. It may span several lines. |
| `--context TEXT` | A short note about what you were doing. |
| `--recent N` | Keep up to N (at most 10) recent commands from this directory. The default is 0. |
| `--force` | Replace the directory, draft, context and recent commands of a session with the same name. Pinned commands and notes stay. |

Other session commands:

| Command | What it does |
| --- | --- |
| `zdeck session list [--json]` | Lists saved sessions, most recently used first. |
| `zdeck session show NAME [--json]` | Prints the directory, context, draft, pinned commands, notes and recent commands. |
| `zdeck session update NAME [--dir PATH] [--draft TEXT \| --no-draft] [--context TEXT \| --no-context] [--recent N]` | Changes only the given fields. Everything else stays. |
| `zdeck session pin NAME 'COMMAND'` | Pins a command to the session. F4 offers it in the session's directory. |
| `zdeck session unpin NAME N\|'COMMAND'` | Removes a pinned command by its number in `show`, or by its exact text. |
| `zdeck session note NAME 'TEXT'` | Adds a short note. |
| `zdeck session unnote NAME N\|'TEXT'` | Removes a note by number or exact text. |
| `zdeck session forget NAME` | Deletes a session. |
| `zdeck session resume NAME [options]` | Starts zdeck in the saved directory with the draft in the editor. |

`resume` accepts the usual session options, such as `--private`, `--shell zsh` or `--theme`. It refuses `--native`, because the plain shell has no zdeck editor to hold the draft. The draft waits in the editor until you press Enter yourself. zdeck prints the session's notes before the deck starts.

### Switching between projects

Two short names save typing. Saved names never start with `-` or `.`, so they cannot clash.

- `-` (or `--last`) is the most recently used session. `zdeck session resume -` returns to it.
- `.` is the session saved for the current directory, as in `zdeck session pin . 'cargo nextest run'`.

`show`, `update`, `pin`, `unpin`, `note`, `unnote` and `resume` accept both. `save` and `forget` need a real name.

A session counts as used when you save, change or resume it. zdeck stores only the time, also under `--private`. `zdeck session list` marks the last session with `-` and the one for this directory with `.`:

```text
- api  /home/me/src/api  (auth bug)  [2 pinned, 1 notes]
. web  /home/me/src/web
  docs  /home/me/src/docs
```

Inside zdeck, press F4 and pick `cd -- DIR` to switch directories without starting a second zdeck.

### What a session keeps

Recent commands come only from zdeck's opt-in local history (Save history in `zdeck settings`). zdeck copies them only when you pass `--recent`, and skips any command that:

- looks like it holds a secret, such as a token or a URL with a password,
- matches a `history_exclude` entry in your config,
- starts with a space, or holds control or invisible characters.

zdeck refuses to save a draft, context, note, pinned command, template or default value that looks like it holds a secret. Pins and notes must fit on one line. A session keeps at most 16 pinned commands and 16 notes. Write an environment variable into the template instead, for example `curl -H "Authorization: Bearer $API_TOKEN"`. Don't pass `$API_TOKEN` as a parameter value: values are quoted, so the shell would not expand it.

## Finding saved commands with F4

Press F4 and search for `workflows`. Each badge identifies the source of a command.

- `workflow NAME` opens a form in the same prompt when the workflow takes parameters. Otherwise it puts the command directly in the editor.
- `Repeated here` offers a pair of commands you have run successfully together at least twice in this directory.
- `session NAME`, outside that session's directory, inserts `cd -- DIR`. The most recently used session comes first. zdeck does not start a second zdeck inside the first.
- `session NAME`, inside that directory, offers the saved draft, then pinned commands, then recent commands.

### Fill a command in the current shell

Try `zdeck workflow save archive 'tar -czf {file} {source}' --param file --param source=src`. Open F4, choose Workflows and select `archive`. Type `project backup.tar.gz`, press Tab and leave the source blank to use `src`. Press Enter to review `tar -czf 'project backup.tar.gz' src` at the prompt.

Shift-Tab goes back. Ctrl-U clears a field. Esc cancels the form and keeps your draft. Filling the form leaves saved defaults unchanged. If you run the resulting command, normal shell history rules apply.

### Save a repeated pair

If you run `cargo check` followed by `cargo test` twice, F4 suggests Workflows. Choose the row marked `Repeated here` and press Enter to review `cargo check && cargo test`. The second command runs only if the first succeeds.

Press Alt-S on that row to prepare a project-local save command instead. Edit the proposed name or command, then press Enter at the prompt to save. Reopen Workflows to see the result.

zdeck checks up to 256 recent commands in this session. It recognizes common commands and simple named tasks. Failures, excluded commands and directory changes break a pair. Private sessions and restored history stay out of discovery.

## Where the file lives

Workflows and sessions share one file, `workflows.json`, next to the local history in `$XDG_STATE_HOME/zdeck/` (default `~/.local/state/zdeck/`).

- zdeck creates the directory with mode `0700` and the file with mode `0600`, and removes group and other permissions if it finds them.
- zdeck refuses symlinks, hard links, non-regular files, and files owned by another user.
- The file holds at most 128 workflows and 64 sessions, and at most 1 MiB. zdeck checks every record when loading and drops any that fail, so a malformed record stays out of the list. Review any saved command before you run it.
- Writes take a lock and replace the file atomically, so two zdeck processes cannot corrupt it.
