# Plugin registry

Press **F4**, type `extensions` and press **Enter**. Select a bundle to preview its files and host access. Press **Enter** again to put the install command at the prompt. Run it to review the full list and confirm. Browsing works offline and leaves your config alone.


zdeck ships a small registry of ready-made Morrow plugins inside its binary. Each entry bundles the files one workflow needs: a completer with command help, optional `Alt-T` tasks, status bar widgets, and diagnostic parsers that find problems in command output. Browsing and installing work offline. zdeck never downloads anything.

```sh
zdeck plugins browse
zdeck plugins browse kubernetes
zdeck plugins install kubernetes
```

Read [plugins.md](plugins.md) for how completers work and [status-bar.md](status-bar.md#write-a-morrow-widget) for widgets.

## See problems in your shell

After a command fails, press F4 and search for `problems`. The picker checks the first eight user parsers in filename order in the diagnostics directory next to your config. Matching parsers receive filtered output from the failed run. Repository plugins cannot register these parsers. See [output privacy](workspace.md#what-stays-on-this-machine).

## Entries

| Entry | Command help | Tasks | Widgets | Diagnostics |
| --- | --- | --- | --- | --- |
| `docker` | `docker` subcommands and the flags of `run`, `build`, `exec`, `logs` and `prune` | `docker compose up <service>` for each Compose service | | `docker_build`: BuildKit failures, parse errors and build-check warnings, pointed at Dockerfile lines |
| `git-workflows` | `rebase`, `stash`, `worktree`, `bisect` and other branch workflows, with safer flags such as `--force-with-lease`. Completes branches and remotes. | | `git_branch_guard`: shows the branch and warns on `main`, `master`, `trunk`, `develop` and `release/*` | `git_conflicts`: merge conflicts with the file to fix, rejected pushes, `fatal:` and `error:` lines |
| `kubernetes` | `kubectl` subcommands, resource types, `-o` output formats and common flags | | `kube_context`: the active context, as a warning when the name contains `prod`, `production`, `live` or `prd` | |

Each completer explains its rows in the menu description. That description is the command help: type `kubectl ro` and press `Tab` to see what `rollout` does before you run it.

## Browse

`zdeck plugins browse` lists every entry, what it adds and whether it is installed. Pass a word to search names, summaries and tags, for example `zdeck plugins browse k8s`. Pass an exact entry name to see the details zdeck shows before an install:

```text
kubernetes 1.0.0  [not installed]
  kubectl help, resource types, output formats, and a context warning widget

  completer    /home/you/.config/zdeck/plugins/kubernetes.mr  (new)
               explains kubectl subcommands; completes resource types, -o formats, and common flags (pure)
               runs for: kubectl, kubecolor
               can: nothing outside zdeck (pure)
  widget       /home/you/.config/zdeck/widgets/kube_context.mr  (new)
               shows the active context and warns when it looks like production
               can: nothing outside zdeck (this interface has no host functions)

Install: zdeck plugins install kubernetes
```

Add `--json` for a machine-readable list. Each file then reports its `path`, its `state` (`new`, `installed` or `conflict`), the host functions it can call (`may_call`) and the capabilities your config does not allow yet (`needs_opt_in`).

## Install

`zdeck plugins install <name>` prints the same preview, then asks before it writes anything:

```text
Write 2 new files? [y/N]
```

Only `y` or `yes` installs. Anything else cancels and writes nothing. When stdin is not a terminal, for example in a script, zdeck cannot ask. Review the preview with `zdeck plugins browse <name>` and pass `--yes`.

### Where files go

| Kind | Directory |
| --- | --- |
| Completer | `[plugins] dir`, by default `~/.config/zdeck/plugins` |
| Widget | `widgets/` next to your config file |
| Diagnostic parser | `diagnostics/` next to your config file |

`--root <dir>` puts all three under `<dir>/plugins`, `<dir>/widgets` and `<dir>/diagnostics` instead. `--config <path>` uses the directory of that config file.

### Existing files are never replaced

Before writing, zdeck checks every destination:

- A file with exactly the bundled content counts as installed and is kept.
- Any other file, a symlink or a directory is a conflict. zdeck then writes nothing and lists each conflict. Move or delete those paths and run the install again.

Each new file is created only if the path is still free at that moment. If a write fails part way, zdeck removes the files this install created. Running the same install twice is safe: the second run reports that the entry is already installed.

### Capability preview

Each completer line lists the host functions the file can reach, worked out by the same static analysis `zdeck plugins check` uses. Nothing runs during the preview. Widgets and diagnostic parsers use interfaces with no host functions, so they can never read files, the environment or the network.

When a completer needs a capability your `[plugins] allow_capabilities` does not include, the preview says so and shows the line to add. The `docker` completer reads Compose files, so it needs `read_project_file`:

```toml
[plugins]
allow_capabilities = ["git_branches", "git_remotes", "env", "read_project_file"]
```

zdeck still installs the file, but `zdeck plugins list` reports it as refused until you allow the capability. The other entries work with the default capabilities.

### After installing

- `zdeck plugins list` confirms that completers load. A running shell picks them up at the next prompt.
- Widgets appear once you add their name to a `[statusbar]` lane, for example `right = ["kube_context"]`.
- Diagnostic parsers run with `zdeck plugins diagnose`.

To uninstall, delete the files the install created.

## Diagnose command output

A diagnostic parser reads the text a command printed and returns problems with a severity, a message and, when it knows them, a file, line, column and code. Pipe output into `zdeck plugins diagnose`:

```sh
git merge feature 2>&1 | zdeck plugins diagnose git_conflicts --command 'git merge feature'
```

```text
error   src/lib.rs: merge conflict (content): resolve, then git add the file [conflict]  (git_conflicts)

1 diagnostic (1 error)
```

The first argument picks the parser:

- A bundled parser name, such as `git_conflicts` or `docker_build`, works without installing anything.
- A path to your own `.mr` file.
- No argument runs every parser in your `diagnostics/` directory whose `COMMANDS` list contains the command name from `--command`. Parsers without `COMMANDS` always run.

`--exit-code <n>` passes the command's exit status to the parser. `--json` prints the diagnostics with `parser`, `severity`, `message`, `file`, `line`, `column` and `code`. zdeck reads up to 8 MiB of input and removes color codes before the parser sees it. The command exits with status 1 only when a parser fails to compile or run. Finding problems is not a failure.

### Write a diagnostic parser

A parser imports the `zdeck` diagnostic interface and exports `diagnose`:

```morrow
import zdeck

pub const COMMANDS: List<String> = ["make"]

pub fn diagnose(out: zdeck.Output) -> List<zdeck.Diagnostic> {
    out.lines
        .filter(|line| line.starts_with("make: *** "))
        .map(|line| zdeck.Diagnostic(severity: zdeck.Severity::Error, message: line))
}

test "make failures" {
    let out = zdeck.Output(command: "make", lines: ["make: *** [all] Error 2"], exit_code: 2)
    assert_eq(diagnose(out).len(), 1)
}
```

`zdeck.Output` holds the `command` line, the output `lines` and the `exit_code`. `zdeck.Diagnostic` takes a `severity` (`Error`, `Warning` or `Note`) and a `message`. The `file`, `line`, `column` and `code` fields are optional. Leave them out, or use `""` and `0`, when the output does not say. The full interface is in [`diagnostics.mr`](../crates/zdeck-providers/diagnostics.mr).

Parsers follow the same rules as widgets:

- They declare no externs, so they cannot read files, the environment or the network, or run programs.
- Each call runs on a fresh VM with 5,000,000 units of fuel, 8 MiB of memory and a call depth of 64. A runaway loop stops with an error.
- Source files are limited to 64 KiB.
- zdeck passes at most the last 2,000 lines, each cut to 512 characters, with color codes and control characters removed.
- zdeck keeps at most 200 diagnostics per call. It cuts messages to 240 characters and drops rows with an empty message or unsafe characters. A `line` needs a `file`, and a `column` needs a `line`.

Test a parser by piping sample output into `zdeck plugins diagnose ./my_parser.mr`, and run its `test` blocks with `zdeck plugins test ./my_parser.mr`. Run `zdeck plugins editor` once so your editor understands `import zdeck` in the diagnostics folder ([editor support](plugins.md#editor-support)). Put it in `diagnostics/` next to your config file to run it without naming it.
