# Task providers

A task provider is a user plugin that adds its own tasks to the `Alt-T` task picker. You write it as a normal Morrow completer plugin and add one constant, `TASK_PREFIX`. zdeck then asks the plugin for tasks with the same `complete` function it uses for `Tab`.

Read [plugins.md](plugins.md) first if you have not written a zdeck plugin before.

## Example

This plugin reads `deploy.tasks` from the project and offers each line as a `deploy run <name>` task.

```text
# deploy.tasks
staging: kubectl apply -f k8s/staging.yaml
prod: ./scripts/release.sh --prod
```

```morrow
// ~/.config/zdeck/plugins/deploy.mr
import zdeck
import std.text

pub const COMMANDS: List<String> = ["deploy"]
pub const READS: List<String> = ["deploy.tasks"]
pub const TASK_PREFIX: List<String> = ["deploy", "run"]

fn rows(src: String) -> List<zdeck.Candidate> {
    let mut out: List<zdeck.Candidate> = []
    for line in src.lines() {
        if let Some(parts) = text.split_once(line, ":") {
            let name = parts.before.trim()
            out.push(zdeck.Candidate(
                value: name,
                description: Some("Deploy " + name),
                kind: zdeck.Kind::Value,
                script: Some(parts.after.trim()),
            ))
        }
    }
    out
}

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> uses [zdeck.read_project_file] {
    if ctx.words != ["deploy", "run"] {
        return []
    }
    match zdeck.read_project_file("deploy.tasks") {
        Some(src) => rows(src),
        None => [],
    }
}
```

The plugin reads a project file, so add `read_project_file` to `[plugins] allow_capabilities` in your zdeck config. Leave `[plugins] enabled = true`. The plugin works even with `builtins = false`. With this plugin loaded, `Alt-T` lists `deploy run staging` and `deploy run prod`. Selecting a task shows its `script` in the X-Ray panel, with `deploy.mr` as the source.

## How discovery works

When the picker opens, zdeck calls `complete` once for each task provider. The call looks like the user typed the prefix words and pressed `Tab` on an empty word. In the example, `ctx.words` is `["deploy", "run"]` and `ctx.current` is `""`.

Each returned candidate becomes one task. zdeck builds the command from the prefix and the candidate `value`, and quotes the value as one literal shell word. The candidate `description` appears in the picker.

When you type a command, X-Ray only asks providers whose prefix matches the start of the command. It returns a task only if the staged command matches exactly.

## Rules for `TASK_PREFIX`

zdeck checks these rules when it loads the plugin. A plugin that breaks one fails to load. Run `zdeck plugins check <file>` to see the reason.

- The list holds one to four words.
- Each word uses only ASCII letters, digits, `.`, `_`, `:`, `+`, or `-`, and starts with a letter or digit.
- The first word also appears in `COMMANDS`.
- The plugin declares a non-empty `READS` list of valid project file names.

## The `script` field

`script` is an optional field on `zdeck.Candidate`. It defaults to `None`, so existing plugins compile unchanged. zdeck uses it only for the task X-Ray. It never inserts it, runs it, or shows it in the `Tab` menu.

Put the literal command the task will run in `script`. X-Ray checks it for risky commands. If the script looks like it contains a secret, X-Ray hides it and keeps only the risk level.

## Limits during discovery

- Built-ins supply tasks first. Only plugins in your own plugin directory can add tasks. Repository plugins cannot opt in.
- During discovery, a provider can only read the files listed in `READS`, through `read_project_file`. Calls to `git_branches`, `git_remotes`, `env`, or `ssh_hosts` fail, and zdeck skips that provider for this picker.
- The usual plugin fuel, memory, and time limits apply. The picker shows at most 512 tasks.
- zdeck skips candidates that look like flags (a `Flag` kind or a value starting with `-`) and partial words ending in `/`, `=`, or `:`.

## Upgrading precompiled plugins

Adding `script` changed the shape of `zdeck.Candidate`. Plugins loaded from `.mr` source recompile automatically. Rebuild any precompiled `.mrb` plugin against the new interface, or it fails the contract check at load time.
