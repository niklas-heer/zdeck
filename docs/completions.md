# Offline completions

zdeck ships with a built-in command catalog for subcommands, flags, and usage examples. It works immediately with no setup and no network access.

Live completion sources such as Zsh, Bash, Carapace, and plugins still take priority when they return results. Built-in specs fill in missing descriptions and make everyday developer tools work immediately on a fresh machine.

## How offline completions work

Every built-in command spec lives as static Rust data inside `crates/zdeck-core/src/info/builtin/`. The engine reads only the current command line, active shell aliases, and those static tables. It never spawns subprocesses, touches the filesystem, or makes network requests.

When you type a command, zdeck handles four common patterns automatically:

- **Subcommands and nested subcommands.** Typing `uv pip ` or `helm repo ` lists the valid subcommands at that depth. Prefix matches rank first, followed by word-boundary acronyms (such as `git cp` for `cherry-pick`) and aliases (such as `npm i` or `tmux lsw`).
- **Flags and short-flag bundles.** Typing `-` lists short and long flags valid at the active subcommand. Typing `--` lists long flags only. Single-dash long flags such as `go test -race`, `sqlite3 -json`, `openssl x509 -noout`, and `terraform plan -out` resolve natively alongside bundled short flags such as `tar -xzf` and `eza -la`.
- **Used-flag filtering.** Non-repeatable flags disappear from the list once you have already passed them on the current line. Repeatable flags such as `uv run --with`, `cmake -D`, and `helm upgrade --set` stay available.
- **Aliases and wrappers.** Simple shell aliases expand before lookup (for example `alias g=git` or `alias gco='git checkout'`). Precommand wrappers such as `sudo`, `env`, and `time` and leading `KEY=value` assignments are skipped automatically. If you shadow a built-in command with a custom alias, zdeck backs off instead of suggesting mismatched flags.

## Priority with live providers

Built-in candidates always carry `SourceId::Builtin`. When a live provider answers for the same token:

1. Rich provider replies (Carapace, plugins, or Zsh with descriptions) replace the built-in row so each candidate appears only once.
2. Untyped replies (such as Bash `COMPREPLY` entries without descriptions) keep their provider source while borrowing their kind and one-line description from the built-in spec.
3. The info panel ranks up to two usage examples that match your active subcommand and highlighted flag.

## Built-in command catalog

The catalog covers 68 top-level commands grouped by workflow.

### Version control and GitHub

| Command | Aliases | Coverage |
| --- | --- | --- |
| `git` | | Subcommands, nested `stash`/`worktree`/`remote` specs, everyday flags, examples |
| `gh` | | `pr`, `issue`, `repo`, `run`, `auth`, `api` with inherited `--repo` flag |

### Languages, package managers, and test tools

| Command | Aliases | Coverage |
| --- | --- | --- |
| `cargo` | | `build`, `run`, `test`, `check`, `clippy`, `fmt`, `add`, `update`, `doc`, `bench`, `clean`, `nextest`, `install`, `new` |
| `rustup` | | `update`, `toolchain`, `default`, `show`, `target`, `component`, `override`, `run`, `which`, `doc`, `check`, `self` |
| `uv` | | `run`, `add`, `remove`, `sync`, `lock`, `init`, `venv`, `pip`, `tool`, `python`, `build`, `publish`, `tree`, `export`, `cache`, `self` |
| `pip` | `pip3` | `install`, `uninstall`, `list`, `show`, `freeze`, `check`, `download`, `cache` |
| `python3` | `python` | Script, module (`-m`), inline (`-c`), buffering, and warning flags |
| `pytest` | | Test selection (`-k`, `-m`), failure handling (`-x`, `--last-failed`), traceback, and reporting flags |
| `ruff` | | `check`, `format`, `rule`, `linter`, `clean`, `server`, `version` |
| `npm` | | `install`, `ci`, `run`, `test`, `start`, `exec`, `uninstall`, `update`, `init`, `audit`, `outdated`, `ls`, `publish`, `pack`, `cache`, `version` |
| `pnpm` | | `install`, `add`, `remove`, `update`, `run`, `exec`, `dlx`, `test`, `outdated`, `list`, `why`, `audit`, `publish`, `store`, `env` |
| `bun` | | `run`, `test`, `install`, `add`, `remove`, `update`, `build`, `x`, `init`, `create`, `outdated`, `pm`, `upgrade` |
| `go` | | `build`, `run`, `test`, `mod`, `get`, `install`, `vet`, `fmt`, `doc`, `env`, `list`, `generate`, `work`, `clean`, `version` |
| `mise` | | `install`, `use`, `run`, `tasks`, `exec`, `ls`, `upgrade`, `doctor`, `trust` |

### Build systems and task runners

| Command | Aliases | Coverage |
| --- | --- | --- |
| `cmake` | | Configure (`-S`, `-B`, `-G`, `-D`, `--preset`, `--fresh`), `--build`, and `--install` flags |
| `ninja` | | Directory (`-C`), parallel jobs (`-j`), dry run (`-n`), debug modes (`-d`), and subtools (`-t`) |
| `make` | | Makefiles (`-f`), directory (`-C`), jobs (`-j`), dry run (`-n`), keep going (`-k`) |
| `just` | | Recipe listing (`--list`), dry run (`--dry-run`), formatting (`--fmt`), chooser (`--choose`) |

### Containers, clusters, and infrastructure

| Command | Aliases | Coverage |
| --- | --- | --- |
| `docker` | | `run`, `ps`, `exec`, `build`, `compose`, `logs`, `images`, `rm`, `pull`, `stop`, `rmi` |
| `podman` | | `run`, `ps`, `exec`, `build`, `logs`, `images`, `rm`, `rmi`, `pull`, `push`, `stop`, `start`, `inspect`, `pod`, `machine`, `system`, `kube` |
| `kubectl` | | `get`, `describe`, `logs`, `apply`, `exec`, `delete`, `ctx`, `ns`, `port-forward`, `rollout`, `config` |
| `helm` | | `install`, `upgrade`, `uninstall`, `list`, `status`, `history`, `rollback`, `template`, `lint`, `repo`, `search`, `show`, `get`, `dependency`, `pull`, `version` |
| `terraform` | `tofu` | `init`, `plan`, `apply`, `destroy`, `fmt`, `validate`, `output`, `show`, `state`, `workspace`, `import`, `providers` |
| `systemctl` | | `start`, `stop`, `restart`, `reload`, `status`, `enable`, `disable`, `daemon-reload`, `list-units`, `is-active` |

### Modern CLI, search, and terminal tools

| Command | Aliases | Coverage |
| --- | --- | --- |
| `rg` | | Regex, literal, case, file type, glob, context, and replacement flags |
| `fd` | | Type, extension, hidden/ignore, depth, size, modified-time, format, and exec flags |
| `bat` | `batcat` | Language, line ranges, highlight lines, Git diff mode, themes, paging, and style flags |
| `fzf` | | Multi-select, search modes, layout, preview, bindings, and NUL-delimited I/O flags |
| `eza` | `exa` | Tree, long view, Git status, icons, sorting, filtering, and size flags |
| `zoxide` | | `query`, `add`, `remove`, `init`, `edit`, `import` |
| `jq` | | Raw/compact/slurp/join output, filter files (`-f`), module paths, and variable bindings (`--arg`, `--argjson`, `--rawfile`, `--slurpfile`) |
| `tmux` | | Session, window, and pane lifecycle (`new-session`, `attach-session`, `list-sessions`, `list-windows`, `list-panes`, `split-window`, `send-keys`, `capture-pane`, `set-option`, and more) |

### Databases, crypto, and networking

| Command | Aliases | Coverage |
| --- | --- | --- |
| `psql` | | Connection, single-command (`-c`), script (`-f`), single-transaction (`-1`), CSV/expanded/tuples-only formatting |
| `sqlite3` | | Read-only, table/box/csv/json/markdown output modes, init scripts, and batch/bail flags |
| `openssl` | | `x509`, `s_client`, `req`, `genpkey`, `dgst`, `enc`, `rand`, `pkcs12`, `verify`, `version` |
| `gpg` | | Signing (`-s`, `-b`, `--clear-sign`), encryption/decryption (`-e`, `-c`, `-d`), verification, key listing, export, and import |
| `curl` | | HTTP methods, headers, data, JSON, redirects, output files, and silent/fail flags |
| `ssh` | | Ports, keys, local/remote/SOCKS forwarding, jump hosts, and config options |
| `scp` | | Recursive copy, ports, keys, jump hosts, and bandwidth limits |
| `rsync` | | Archive, dry run, progress, deletion, exclusions, and remote shell flags |
| `ss` | | TCP/UDP, listening, numeric, and process socket inspection flags |
| `ip` | | `addr`, `route`, `link`, `neigh`, `netns` |

### Shell builtins and core Unix utilities

- **Core file and directory utilities:** `cd`, `export`, `chmod`, `ln`, `ls`, `cp`, `mv`, `rm`, `mkdir`, `chown`, `du`, `df`, `find`, `tar`.
- **Text and process tools:** `grep`, `sed`, `awk`, `sort`, `head`, `tail`, `wc`, `xargs`, `diff`, `ps`, `kill`, `journalctl`.
- **Shell builtins:** One-line summaries for common Zsh and Bash builtins live in `crates/zdeck-core/src/info/builtin/shell.rs`.

## Adding or updating a built-in spec

1. Place the `pub static` `CommandSpec` in the matching module under `crates/zdeck-core/src/info/builtin/`.
2. Register the spec in `BUILTIN_SPECS` inside `crates/zdeck-core/src/info/builtin/mod.rs`.
3. Only set `.inherit_flags()` on commands that actually accept those parent flags after subcommands.
4. Keep at most 4 real-world examples per spec, without a leading `$ ` prompt.
5. Verify against the tool's actual `--help` output or man page so flag spellings and value requirements stay accurate.
6. Run `cargo test -p zdeck-core` to execute the catalog integrity, uniqueness, and determinism tests.
