# Workflows and sessions

Use a workflow for a command you repeat. Save a session when you want to come back to a project.

- A **workflow** is a named command with parameters, such as `kubectl -n {ns} rollout restart {app}`.
- A **session** is a project directory plus the command you were about to type, an optional note, and a few recent commands.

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
| `zdeck workflow save NAME 'TEMPLATE' [--param k[=v]]... [--description TEXT] [--here \| --dir PATH] [--force]` | Saves a workflow. `--force` replaces one with the same name. |
| `zdeck workflow set NAME k=v...` | Changes saved defaults. `k=` clears a default. |
| `zdeck workflow forget NAME` | Deletes a workflow. |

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
| `--force` | Replace a session with the same name. |

Other session commands:

| Command | What it does |
| --- | --- |
| `zdeck session list [--json]` | Lists saved sessions. |
| `zdeck session show NAME [--json]` | Prints the directory, note, draft and recent commands. |
| `zdeck session forget NAME` | Deletes a session. |
| `zdeck session resume NAME [options]` | Starts zdeck in the saved directory with the draft in the editor. |

`resume` accepts the usual session options, such as `--private`, `--shell zsh` or `--theme`. It refuses `--native`, because the plain shell has no zdeck editor to hold the draft. The draft waits in the editor until you press Enter yourself.

### What a session keeps

Recent commands come only from zdeck's opt-in local history (Save history in `zdeck settings`). zdeck copies them only when you pass `--recent`, and skips any command that:

- looks like it holds a secret, such as a token or a URL with a password,
- matches a `history_exclude` entry in your config,
- starts with a space, or holds control or invisible characters.

zdeck refuses to save a draft, note, template or default value that looks like it holds a secret. Write an environment variable into the template instead, for example `curl -H "Authorization: Bearer $API_TOKEN"`. Don't pass `$API_TOKEN` as a parameter value: values are quoted, so the shell would not expand it.

## Finding saved commands with F4

Press F4 and search for `workflows`. Each badge identifies the source of a command.

- `workflow NAME` inserts the workflow with its saved defaults.
- `session NAME`, outside that session's directory, inserts `cd -- DIR`. zdeck does not start a second zdeck inside the first.
- `session NAME`, inside that directory, offers the saved draft and recent commands.

Reopen the list to see changes you just made.

## Where the file lives

Workflows and sessions share one file, `workflows.json`, next to the local history in `$XDG_STATE_HOME/zdeck/` (default `~/.local/state/zdeck/`).

- zdeck creates the directory with mode `0700` and the file with mode `0600`, and removes group and other permissions if it finds them.
- zdeck refuses symlinks, hard links, non-regular files, and files owned by another user.
- The file holds at most 128 workflows and 64 sessions, and at most 1 MiB. zdeck checks every record when loading and drops any that fail, so a malformed record stays out of the list. Review any saved command before you run it.
- Writes take a lock and replace the file atomically, so two zdeck processes cannot corrupt it.
