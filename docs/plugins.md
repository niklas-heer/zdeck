# Plugins

See [extension compatibility](extension-compatibility.md) for the 1.x source contract and when to rebuild a compiled plugin.

`zdeck` embeds the [Morrow](https://github.com/morrow-lang/morrow) bytecode VM (`v1.2.0`) to run typed completion plugins and optional pure config files. Every plugin is typechecked and statically capability-audited before a single instruction runs, and executes in fuel-bounded slices so new keystrokes interrupt it immediately.

For the prompt, [write a Morrow status widget](status-bar.md#write-a-morrow-widget). Widgets use a separate interface with no host calls. Place them in `widgets/` next to your config file. The three layers below apply to completers.

## Three plugin layers

`zdeck` resolves completer plugins in three isolated layers, each with its own security policy:

| Layer | Location | Enabled by default | How it loads |
| --- | --- | --- | --- |
| Built-ins | Embedded in the `zdeck` binary | Yes (`[plugins] builtins = true`) | Compiles lazily on first matching command |
| User plugins | `$XDG_CONFIG_HOME/zdeck/plugins/*.mr` | Yes (`[plugins] enabled = true`) | Loads at startup and hot-reloads at prompt boundaries |
| Repository plugins | `<repo>/.zdeck/plugins/*.mr` | Trust-gated per file hash | Discovers on `cd`; runs only after you approve it in `Alt-P` |

Disable all plugins with `[plugins] enabled = false`, or disable only the built-ins with `[plugins] builtins = false`. See [Configuration](configuration.md#options) for fuel, memory, and capability settings.

## Built-in project completers

Cargo compiles seven project completers into the `zdeck` binary. On first use, zdeck loads the bytecode and checks the interface and permissions.

| Command | Reads | Completes |
| --- | --- | --- |
| `mise` | `mise.toml`, `.mise.toml` | Tasks and descriptions for `mise run`, `mise r`, `mise tasks run`, and shorthand `mise <task>` |
| `just` | `justfile`, `Justfile`, `JustFile`, `.justfile` | Recipes and doc comments |
| `make` | `GNUmakefile`, `Makefile`, `makefile` | Non-special targets and `##` descriptions |
| `npm`, `pnpm`, `bun`, `yarn` | `package.json` | Scripts with the script command shown as the description |
| `cargo` | `Cargo.toml` | `--bin`, `-p` / `--package`, and `--features` (including workspace members) |
| `docker compose`, `podman compose` | `compose.yaml`, `compose.yml`, `docker-compose.yaml`, `docker-compose.yml` | Service names for `up`, `down`, `logs`, `exec`, `restart`, `ps`, and related subcommands |
| `ssh`, `scp`, `sftp` | `~/.ssh/config` (via `ssh_hosts`) | Literal `Host` aliases (never exposes private keys, usernames, or `ProxyCommand`) |

### Search project tasks with `Alt-T` or `F3`

Type a command, description, package name or directory to filter up to 512 tasks. Press `Enter` to put the full command at the prompt. Press it again to run the command. Press `Esc` in the picker to keep your draft.

The picker reads mise, just, Make and package scripts using the completers above. The following runners also support the picker, `Tab` completion and X-Ray. You can browse tasks without installing a runner. You need the relevant command on your path when you run one.

| Example command | Project file | What zdeck reads |
| --- | --- | --- |
| `mask db seed` | `maskfile.md` or `Maskfile.md` | Nested command headings and fenced scripts. Add required arguments at the prompt. |
| `xc verify` | `README.md` or `readme.md` | Direct children of the Tasks heading or a heading marked with `<!-- xc-heading -->` |
| `task check` | `Taskfile.yml`, `Taskfile.yaml`, lowercase and `.dist` variants | Public tasks, local dependencies and commands |
| `deno task dev` | `deno.json` or `deno.jsonc` | Tasks and local dependencies |
| `cargo make verify` | `Makefile.toml` | Public, enabled tasks and local aliases |
| `poe test` | `pyproject.toml` or `poe_tasks.toml` | Poe tasks and local references |
| `uv run server` | `pyproject.toml` | Python entry points under `[project.scripts]` |
| `poetry run server` | `pyproject.toml` | Entry points under `[tool.poetry.scripts]` |
| `gradle report` | `build.gradle` or `build.gradle.kts` | Literal task declarations and recognizable external commands |

The picker prefers an executable `./gradlew` in the current directory when it finds a local Gradle build file. It checks the wrapper’s file mode without running it. Python previews show the entry point. Gradle tasks supplied by plugins, computed names, external includes and template expansion can be missing. A preview only shows what zdeck can read statically. Review the project before running an unfamiliar task.

Each runner uses its nearest task file within the project. For a Makefile one directory up, the picker prepares `make -C .. <target>`. For package scripts, the picker checks `packageManager` in the package and its workspace ancestors. Without a declaration, it looks for the nearest npm, pnpm, Yarn or Bun lockfile. It checks file names only and defaults to npm if the choice is unclear.

The picker shares its 512 rows across runners so a large Makefile leaves room for scripts from other tools. The first step appears below the list. Select a task to see its source in the info panel. X-Ray checks literal commands, including simple local dependencies and npm hooks. A hidden step can still raise a warning.

### Workspace packages

When you open the picker, zdeck looks for the nearest workspace declaration inside the repository. It reads `package.json` workspaces, `pnpm-workspace.yaml` packages, Cargo and uv workspace members, Deno workspaces and simple literal `include` lines in Gradle settings. A directory change alone never walks members.

For example, if `packages/web` contains a build script and the workspace uses pnpm, the row shows `pnpm run build` under the package name. Selecting it prepares `(builtin cd -- ./packages/web && pnpm run build)`. The subshell keeps your current directory intact. Shell hooks can affect the environment inside it. In particular, Zsh can run directory change hooks there, while Bash runs its prompt hook at the next prompt.

Patterns support `*`, `?`, character classes and `**`. Exclusions win. The scan skips symlinks, parent traversal, hidden directories, nested repositories and common dependency and build folders. It checks up to 128 patterns, six directory levels, 2,048 directory entries, 64 members and 4 MiB of member files. The picker reserves room for local tasks. Typing or recalling a generated command checks only its declared member.

### Adding another runner

A [Morrow task provider](task-providers.md) in your own plugin directory can opt in with `TASK_PREFIX`. Built-ins win when two providers suggest the same command. Repository plugins never participate in task discovery. You can disable the bundled parsers with `[plugins] builtins = false` and keep your own providers. Set `[plugins] enabled = false` to disable both.

### Project file confinement

When a plugin calls `zdeck.read_project_file(name)`, the host enforces all of these rules before opening anything:

- The plugin must declare `name` in `pub const READS: List<String>`.
- `name` must be a clean relative path with no `..`, no leading `/`, and no hidden dot-directories.
- The host searches upward from the current working directory and stops at the enclosing Git repository root (or at `$HOME` / current directory outside a repository).
- Files are opened without following symlinks (`O_NOFOLLOW | O_NONBLOCK`) and capped in size.
- Secret files (`.git/**`, `.env*`, `.envrc`, `.npmrc`, `.netrc`, `.pypirc`, `.pgpass`, `.vault-token`, `.kube/config`, `.aws/**`, `.ssh/**`, shell history, and private keys) are always denied.

## Writing a user plugin

Scaffold a starter plugin in `$XDG_CONFIG_HOME/zdeck/plugins/`:

```sh
zdeck plugins new deploy --commands deploy,ship
```

Open `deploy.mr` to see the `complete` function, mocked tests and a parameterized property test. Try the plugin on a sample command, then run its checks and tests.


```sh
zdeck plugins try ~/.config/zdeck/plugins/deploy.mr --line 'deploy b'
zdeck plugins check ~/.config/zdeck/plugins/deploy.mr
zdeck plugins test ~/.config/zdeck/plugins/deploy.mr
zdeck plugins test --fuzz --fuzz-cases 100 ~/.config/zdeck/plugins/deploy.mr
zdeck plugins diff old.mr new.mr --fail-on-added
zdeck plugins list
```

Parameterized `test "name"(arg: Type)` blocks run one deterministic sample by default and expand to shrinking property fuzzing when you pass `--fuzz` (tunable with `--fuzz-cases <n>` and `--fuzz-seed <n>`). On failure, `zdeck` prints the minimized counterexample, shrink step count, and seed so you can reproduce it locally.

`check` and `test` also work for [status bar widgets](status-bar.md) and [diagnostic parsers](registry.md#write-a-diagnostic-parser). zdeck tells the kind from the function the file exports: `complete`, `status` or `diagnose`. If a file defines more than one, pass `--kind completer`, `--kind widget` or `--kind diagnostics`.

`zdeck plugins diff <old> <new>` computes a static capability reachability diff between two `.mr` sources, compiled `.mrb` artifacts, or `morrow reach --json` snapshots. Pass `--fail-on-added` in CI to exit non-zero whenever an updated plugin widens its reachable host functions or changes an extern signature.

### Editor support

Run `zdeck plugins editor` once so your editor understands `import zdeck`:

```sh
zdeck plugins editor
```

It sets up your plugin, widget and diagnostic parser folders. Each folder gets `interface/zdeck.mr`, a copy of zdeck's interface for that kind of file, and a `morrow.toml` that points `import zdeck` at it. An editor running the Morrow language server then checks your files as you type, and the `morrow` CLI works without extra flags: `morrow check deploy.mr`, `morrow test deploy.mr`. zdeck itself reads neither file, and it never loads plugins from `interface/`.

`zdeck plugins new` sets up the folder it writes into, so a new plugin works in your editor right away. After you upgrade zdeck, run `zdeck plugins editor` again to refresh the copies. `zdeck doctor` warns when a copy is out of date. An existing `morrow.toml` is never changed; if it does not point `zdeck` at `interface/zdeck.mr`, the command tells you the line to add.

For a folder elsewhere, such as a repository's `.zdeck/plugins`, pass `--dir <path>`. zdeck picks the kind from the folder name: `widgets` and `diagnostics` hold those kinds, and any other folder holds completers. Pass `--kind` to choose it yourself.

### Preview completions with `plugins try`

`zdeck plugins try` runs your plugin's `complete` function once for a command line you type and prints the menu it would show. You can see what each row inserts before you load the plugin into a shell session.

```sh
zdeck plugins try ~/.config/zdeck/plugins/deploy.mr --line 'deploy b'
```

```text
plugin:  deploy (/home/you/.config/zdeck/plugins/deploy.mr)
line:    "deploy b" (cursor 8, cwd /mock/project, mock host)
context: words ["deploy"], current "b"

  build  compile the project  subcommand  -> "deploy build "

1 candidate · fuel 176 · peak mem 828 B · 0 host calls
```

Each row shows the value, its description, its kind, and the full command line after you accept it. The `context` line shows the words before the cursor (`ctx.words`) and the word being typed (`ctx.current`). The preview uses the same shell escaping and quote handling as the menu, so `--line "git checkout 'my"` shows `"git checkout 'my branch' "`.

The CLI reads your plugin, your configuration and any fixtures you supply. The plugin gets a mock host. Its calls cannot run Git, read your environment or open project files. The preview uses your `[plugins]` capabilities and fuel limits and leaves your config, plugins and trust decisions unchanged.

Use **test data only**. Reports can include arguments, mock environment values and text returned by the plugin. Each `--file` fixture must be a regular UTF-8 file of at most 128 KiB. The reader rejects symlinks at the file name.

You can repeat these options to override the mock data.

| Host function | Default answer | Override |
| --- | --- | --- |
| `zdeck.git_branches` | `main`, `develop`, `feature/login` | `--branch <name>` |
| `zdeck.git_remotes` | `origin`, `upstream` | `--remote <name>` |
| `zdeck.ssh_hosts` | `devbox`, `staging` | `--ssh-host <alias>` |
| `zdeck.env` | `None` | `--env NAME=VALUE` (only for names in `[plugins] allow_env`) |
| `zdeck.read_project_file` | `None` | `--file NAME=PATH` returns the text of the local file `PATH` |

Use these options to inspect a specific cursor position or save the results.

- `--cursor <n>` puts the cursor at character `n` instead of the end of the line.
- `--cwd <path>` sets `ctx.cwd` (default `/mock/project`). The mock host never reads it.
- `--json` reports the context, mock calls and fuel usage. Each candidate includes its `value`, escaped `insert` text and `line_after`.

The report lists every host call and the answer it got, for example `zdeck.env("GIT_DEFAULT_BRANCH") -> None (pass --env GIT_DEFAULT_BRANCH=VALUE)`. A `note:` line flags problems that do not stop the preview. For example, `zdeck` would skip the plugin because the command is not in `COMMANDS`, or an `--env` name is not in `allow_env`. If `complete` traps, `try` prints the trap with its source location, the host calls made before it, and exits with status 1.

### From scaffold to working completer

1. Create the plugin. `--dir .` keeps it out of your live plugin directory while you work on it.

   ```sh
   zdeck plugins new deploy --commands deploy --dir .
   ```

2. Edit `subcommands()` and `flags()` in `deploy.mr`, then preview the menu as you go.

   ```sh
   zdeck plugins try deploy.mr --line 'deploy '
   zdeck plugins try deploy.mr --line 'deploy run --'
   ```

3. If `complete` calls a host function, feed it test data.

   ```sh
   zdeck plugins try deploy.mr --line 'deploy run ma' --branch main --branch release
   ```

4. Turn the cases you checked by hand into `test` blocks, and run them with `zdeck plugins test deploy.mr`.
5. Run `zdeck plugins check deploy.mr` to confirm the host functions it may call, then move the file into `~/.config/zdeck/plugins/`. `zdeck plugins list` confirms that `zdeck` loads it, and the running shell picks it up at the next prompt.

### Host interface (`zdeck.mr`)

Run `zdeck plugins iface` at any time to print the exact interface built into your `zdeck` binary. A completer imports `zdeck` and exports `complete`:

```morrow
import zdeck

pub const COMMANDS: List<String> = ["deploy"]
pub const READS: List<String> = ["deploy.toml"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> uses [zdeck.git_branches] {
    let branches = zdeck.git_branches(ctx.cwd)
    branches
        .filter(|b| b.starts_with(ctx.current))
        .map(|b| zdeck.Candidate(
            value: b,
            description: Some("Git branch"),
            kind: zdeck.Kind::Branch,
            weight: 60,
        ))
}
```

The optional `uses` list limits which host functions the completer can call, even through helpers. Morrow rejects a call outside that list at compile time. Each built-in declares its own limit. The host still checks permissions when it loads the plugin.

Available host functions:

- `zdeck.git_branches(cwd)`: local branches in the Git repo at the host query's directory.
- `zdeck.git_remotes(cwd)`: configured remotes in that Git repo.
- `zdeck.env(name)`: reads an environment variable only if `name` is listed in `[plugins] allow_env`.
- `zdeck.read_project_file(name)`: reads a declared project file (opt-in for user plugins: add `"read_project_file"` to `[plugins] allow_capabilities` and list the file in `pub const READS`).
- `zdeck.ssh_hosts()`: lists literal `Host` aliases from `~/.ssh/config` (opt-in for user plugins via `[plugins] allow_capabilities`).

`zdeck` escapes inserted candidate values cleanly for the shell, so a plugin cannot inject commands or escape sequences into your prompt.

### Hot reload

Save a `.mr` file in your user plugin directory. At the next prompt, zdeck checks its capabilities and runs its embedded tests, even on a cache hit. Built-in completers and approved repository plugins stay untouched.

If compilation, a capability check or a test fails, zdeck keeps the previous working version. Press `Alt-P` to see the error or run `zdeck plugins test FILE.mr` for details. Compiled `.mrb` files have no source tests to run.

## Trust-prompted repository plugins

A Git repository can ship project-specific completers in `.zdeck/plugins/*.mr`.

`zdeck` never runs repository plugins automatically and never pops up a modal dialog that could catch a stray `Enter` keystroke. Instead:

1. When you enter a repository containing `.zdeck/plugins/*.mr`, `zdeck` reads each file once, hashes its bytes (SHA-256), typechecks it, and runs static capability analysis.
2. Unapproved plugins show a passive badge in the status bar, such as `1 repo plugin [Alt-P]`.
3. Press `Alt-P` to open the trust review overlay. Each entry displays its required capabilities, declared `READS`, routed `COMMANDS`, relative path, and short SHA-256 hash.
4. Pick a decision (`Deny` is selected by default):
   - **Deny**: keeps the plugin blocked and saves the denial for this file hash.
   - **Allow this session**: loads the plugin for the current `zdeck` session only.
   - **Always allow this version**: loads the plugin and saves the approval pinned to the repository, relative path, and exact SHA-256 hash.

If the file changes in a later `git pull` or branch switch, its hash no longer matches and `zdeck` asks for review again before running the new version. Because `zdeck` saves each approved plugin's static reachability snapshot alongside its trust decision, the `Alt-P` review row highlights what changed compared to the previously trusted version (`diff +caps ...`, `diff -caps ...`, `diff sig changed`, or `diff caps unchanged`). Approved repository plugins are also bound to their repository root, so they never execute in another directory.

### Managing persisted trust decisions

Persisted decisions live in `$XDG_STATE_HOME/zdeck/trusted-plugins.json` (mode `0600`, written atomically under a file lock). Inspect or clear them from the CLI:

```sh
zdeck plugins trust list
zdeck plugins trust list --json
zdeck plugins trust forget deploy.mr
zdeck plugins trust forget --all
```

## Pure Morrow configuration (`config.mr`)

Instead of `config.toml`, you can place a pure Morrow config file at `$XDG_CONFIG_HOME/zdeck/config.mr` (or pass `--config path/to/config.mr`) exporting `pub fn config()`. `zdeck` statically verifies that `config.mr` reaches zero host capabilities before running it.
