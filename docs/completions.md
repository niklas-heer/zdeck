# Offline completions

zdeck ships with a built-in command catalog for subcommands, flags, and usage examples. It works immediately with no setup and no network access. It also completes [package names](#package-name-completion) from the lists your package manager already keeps on disk.

Live completion sources such as Zsh, Bash, Carapace, and plugins still take priority when they return results. Built-in specs fill in missing descriptions and make everyday developer tools work immediately on a fresh machine.

For installed commands that have no built-in spec, zdeck can [learn subcommands and flags from the command's own `--help`](#commands-without-a-built-in-spec). That is the only completion source on this page that runs another program, and it does so in a sandbox.

## How offline completions work

Every built-in command spec lives as static Rust data inside `crates/zdeck-core/src/info/builtin/`. The engine reads only the current command line, active shell aliases, and those static tables. It never spawns subprocesses, touches the filesystem, or makes network requests.

When you type a command, zdeck handles four common patterns automatically:

- **Subcommands and nested subcommands.** Typing `uv pip ` or `helm repo ` lists the valid subcommands at that depth. Prefix matches rank first, followed by word-boundary acronyms (such as `git cp` for `cherry-pick`) and aliases (such as `npm i` or `tmux lsw`).
- **Flags and short-flag bundles.** Typing `-` lists short and long flags valid at the active subcommand. Typing `--` lists long flags only. Single-dash long flags such as `go test -race`, `sqlite3 -json`, `openssl x509 -noout`, and `terraform plan -out` resolve natively alongside bundled short flags such as `tar -xzf` and `eza -la`.
- **Used-flag filtering.** Non-repeatable flags disappear from the list once you have already passed them on the current line. Repeatable flags such as `uv run --with`, `cmake -D`, and `helm upgrade --set` stay available.
- **Aliases and wrappers.** Simple shell aliases expand before lookup (for example `alias g=git` or `alias gco='git checkout'`). Precommand wrappers such as `sudo`, `env`, and `time` and leading `KEY=value` assignments are skipped automatically. If you shadow a built-in command with a custom alias, zdeck backs off instead of suggesting mismatched flags.

## Package name completion

Type `brew install rip` or `sudo pacman -S ripgr` and zdeck lists matching packages. You do not need the exact start of the name. `zdec` finds `niklas-heer/tap/zdeck`, and `studio-code` finds `visual-studio-code-bin`. Each row shows the repository or package type, the version if known, and whether the package is installed.

**Everything stays local.** zdeck reads databases and caches on this machine. Where a file is not enough, it asks the package manager for its local list with fixed arguments, such as `pacman -Sl`. It never uses the network and never passes your typed text to a package manager. New packages appear after you refresh the lists yourself, for example with `brew update`, `sudo pacman -Syu` or `sudo apt update`. `yay` and `paru` refresh their own lists of AUR names.

| Package manager | Commands | Packages offered |
| --- | --- | --- |
| Homebrew | `brew` | Formulae, casks, installed packages, and taps. Packages from third-party taps appear as `owner/repo/name`. |
| Arch Linux | `pacman`, `yay`, `paru`, `omarchy pkg` | Repository and installed packages. `yay`, `paru`, and `omarchy pkg aur add` also offer AUR names that `yay` or `paru` has cached. |
| APT | `apt`, `apt-get`, `apt-cache`, `apt-mark`, `nala` | Available and installed packages |
| DNF | `dnf`, `dnf5` | Available and installed packages |
| APK | `apk` | Available and installed packages |
| Zypper | `zypper` | Available and installed packages |
| Flatpak | `flatpak` | Applications and runtimes from cached remotes, and installed ones |
| Nix | `nix profile remove`, `nix profile upgrade` | Packages installed in your profile |

The operation decides what you see:

- Commands that add packages search everything available. Commands that remove or upgrade packages list only what is installed. `brew install --cask` lists only casks.
- Packages already on the line are left out.
- Files in the current directory stay out of the list. Start the word with `./` or `/` to complete a local package file instead.
- zdeck offers no package names when an option selects another root or database, such as `pacman --root`.

The menu shows the best 64 matches. If there are more, `Tab` highlights a row and leaves your text alone, because the list might be missing the package you want. Keep typing to narrow the list.

Package names come from remote repositories. zdeck drops any name that would need shell quoting and strips control characters from descriptions.

## Priority with live providers

Built-in candidates always carry `SourceId::Builtin`. When a live provider answers for the same token:

1. Rich provider replies (Carapace, plugins, or Zsh with descriptions) replace the built-in row so each candidate appears only once.
2. Untyped replies (such as Bash `COMPREPLY` entries without descriptions) keep their provider source while borrowing their kind and one-line description from the built-in spec.
3. The info panel ranks up to two usage examples that match your active subcommand and highlighted flag.

## Commands without a built-in spec

Many installed commands have no built-in spec, such as `cursor-agent` or a tool you wrote yourself. For these, zdeck runs `<command> --help` once, in a sandbox, and reads the subcommands, flags and usage line from its output. Type `cursor-agent ` and the menu lists its subcommands. Type `cursor-agent -` and it lists the flags. The info panel shows the usage line and the one-line summary.

### How it works

1. You type a command that has no built-in spec.
2. zdeck looks the name up on your shell's current `PATH`, the same way the shell will.
3. If the binary passes the safety checks below, zdeck runs `<command> --help` through a sandbox helper: the running zdeck binary itself, started as `zdeck __help-probe`. If `--help` prints nothing useful, it tries `-h` instead.
4. zdeck parses the output. It understands the help layouts of common CLI libraries, such as clap (Rust), Cobra (Go), commander.js (Node) and argparse (Python).
5. If the output contained help, zdeck saves it on disk for 7 days. The entry is keyed by that exact binary: its path, inode, size and modification time. A probe that failed or printed no help is remembered only until zdeck exits, so the next session tries again.
6. When you type a subcommand that the parent's help listed, zdeck runs `<command> <subcommand> --help` the same way, up to three subcommands deep.

The first answer can take a moment. Later lookups come from memory or the disk cache. An upgraded binary has a new key, so zdeck reads the new version's help once.

### Safety rules

Reading help text still means running a program, so zdeck limits what a probe can reach:

- **Trusted `PATH` directories only.** The command must be a plain name found on `PATH`, not a path like `./tool`. zdeck checks the binary the shell would run, not a later match. That `PATH` directory, the binary and the directory the binary really lives in must belong to you or to root. None of them may be world-writable. Group-writable directories are accepted, as for every other tool zdeck runs, because Fedora's default `umask` and Homebrew's admin group create them. zdeck never probes a binary inside the current directory or its Git repository, and it skips set-user-ID and set-group-ID binaries.
- **Own session.** The probe starts in a new session without a controlling terminal. It cannot open `/dev/tty`, read your keystrokes or type into your terminal.
- **Sandbox on Linux.** Two layers apply, and zdeck needs both. Landlock lets the probe write only inside its private temporary directory and to `/dev/null`. A seccomp filter makes every `socket()` call fail. The probe opens no network, UNIX or netlink socket, so it cannot reach D-Bus or the Docker socket. The filter also blocks `TIOCSTI` terminal input and `io_uring`.
- **Sandbox on macOS.** A `sandbox-exec` profile denies network access, writes outside the temporary directory and `/dev/null`, Apple Events, signals to other processes, and terminal reads.
- **No sandbox, no probe.** On a host without these layers, zdeck refuses to run the probe. `zdeck doctor` shows which sandbox applies, such as `Landlock ABI 6 + seccomp`, and warns when discovery is on but no sandbox is available. It also warns when the `zdeck` executable sits in the temporary directory or in a directory other users can write to, because zdeck runs every probe through itself and refuses a copy that someone else could replace.
- **Small environment.** The probe sees `PATH`, `HOME`, `USER`, the locale, and fixed values such as `TERM=dumb`, `NO_COLOR=1` and `CI=1`. Tokens, SSH agent and D-Bus variables and everything else in your environment stay out.
- **No input.** Standard input is `/dev/null`, so a command that waits for input cannot hang.
- **Two-second limit.** zdeck kills the probe's whole process group after 2 seconds, or when the output passes 256 KiB. The probe also gets at most 3 seconds of CPU time, writes no file larger than 1 MiB and leaves no core dump.
- **Only listed subcommands.** zdeck passes a subcommand only when the parent's help listed it, and never passes anything else you typed. It never runs a `help` subcommand.
- **Denylist.** zdeck never probes commands that change privileges or power state (such as `sudo`, `su`, `pkexec`, `passwd` and `shutdown`), commands that run another command (such as `env`, `xargs`, `timeout` and `nohup`), or `zdeck` itself.

### Cache and turning it off

Results live in `$XDG_CACHE_HOME/zdeck/help-v1`, or `~/.cache/zdeck/help-v1` when `XDG_CACHE_HOME` is not set. Each entry expires after 7 days. The expiry matters for version manager shims, such as those of rustup, mise or pyenv: the shim file stays the same while the tool behind it changes. Delete the directory to read every command's help again at once.

To turn discovery off, set `command_discovery = false` in `config.toml`, or switch off **Command discovery** under Behavior in `zdeck settings`. zdeck then runs no probes and serves nothing from the cache.

## Built-in command catalog

The catalog covers 80 top-level commands grouped by workflow.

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

### System package managers

Package names for these commands come from [local package lists](#package-name-completion), not from the built-in catalog.

| Command | Aliases | Coverage |
| --- | --- | --- |
| `brew` | | `install`, `uninstall`, `upgrade`, `list`, `info`, `search`, `services`, `bundle`, `tap`, `untap` and more |
| `pacman` | | Operations (`-S`, `-R`, `-Q`, `-U`, `-F`, `-D`, `-T`) and their options |
| `yay` | | `pacman` options plus AUR selection (`-a`, `-N`), PKGBUILD download (`-G`), and build options |
| `paru` | | `pacman` options plus AUR selection (`--aur`, `--repo`), PKGBUILD download (`-G`), and build options |
| `apt` | | `install`, `remove`, `purge`, `update`, `upgrade`, `full-upgrade`, `autoremove`, `search`, `show`, `list`, `policy` and more |
| `apt-get` | | `install`, `remove`, `purge`, `update`, `upgrade`, `dist-upgrade`, `autoremove`, `build-dep`, `source`, `download` and more |
| `dnf` | `dnf5` | `install`, `remove`, `upgrade`, `search`, `info`, `list`, `provides`, `repoquery`, `group`, `history` and more |
| `apk` | | `add`, `del`, `update`, `upgrade`, `fix`, `search`, `info`, `policy`, `list`, `dot`, `cache` |
| `zypper` | | `install`, `remove`, `update`, `dist-upgrade`, `refresh`, `search`, `info`, `patch`, `repos`, `addrepo` and more |
| `flatpak` | | `install`, `uninstall`, `update`, `run`, `list`, `search`, `info`, `override`, `remotes`, `remote-add` and more |
| `nix` | | `profile`, `run`, `shell`, `develop`, `build`, `search`, `flake`, `eval`, `repl`, `fmt`, `log`, `store` |
| `omarchy` | | `pkg` helpers: `add`, `drop`, `install`, `remove`, `missing`, `present`, `aur` |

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
