<h1 align="center">zdeck</h1>

<p align="center">
  <strong>One install for a great Bash or Zsh experience.</strong><br>
  Get completions, searchable history, project tasks and a customizable prompt in one place.<br>
  Keep your shell, aliases, functions and startup files.
</p>

<p align="center">
  <a href="https://zdeck.nheer.io/#demo">Try the interactive demo</a> ·
  <a href="#install-and-quickstart">Quickstart</a> ·
  <a href="#measured-performance">Performance</a> ·
  <a href="#what-you-get">Features</a> ·
  <a href="docs/plugins.md">Plugins</a> ·
  <a href="#everyday-keys">Keys</a> ·
  <a href="#themes-and-settings">Themes &amp; Settings</a> ·
  <a href="docs/architecture.md">Architecture</a> ·
  <a href="docs/roadmap.md">Roadmap</a>
</p>

---

<p align="center">
  <img src="docs/assets/demo.gif" alt="In Zsh, Alt-T shows what make check runs. F4 finds a Rust error, Neovim fixes it, Alt-R retries the build and Compare shows the change." width="90%">
</p>

**[Install zdeck](#install-and-quickstart)** and run `zdeck`. zdeck follows your Bash or Zsh login shell. It also works when only one of them is installed.

**New in [1.2](docs/roadmap.md#included-in-12)** · Type `brew install rip` or `yay -S studio` and pick a [package](docs/completions.md#package-name-completion) from the list. Tools without a built-in spec, such as `cursor-agent`, now complete their subcommands and flags. zdeck [learns them from `--help`](docs/completions.md#commands-without-a-built-in-spec) in a sandbox. A tool you install while a prompt is open stops showing as unknown before you press Enter.

Already using zdeck? [Upgrade to 1.x](docs/upgrading.md) and check your [Morrow extensions](docs/extension-compatibility.md).

On your first launch, [guided setup](docs/configuration.md#guided-setup) helps you choose a shell, theme, status bar and history preferences. **Press P to try your prompt before saving.** Pick a sample task, see a test fail and find the line that broke. Practice commands never run. Press **F5** to return to setup or **Esc** from setup to start with defaults. Run **`zdeck setup`** to revisit your choices.

**Press `F4` or `Alt-K` to find an action.** Try `tasks`, `failed` or `status bar`. Type [`next`](docs/keybindings.md#suggested-commands) to see what you can do in this directory. Run `zdeck tour` to practice on sample data.

**Let a long build run in the background.** Start it with `zdeck jobs run -- cargo build`. Press F4 and search for [jobs](docs/jobs.md) to follow its output. Search for `extensions` to see which files and permissions a bundled plugin needs.

[Choose extra keys or a low-distraction layout](docs/accessibility.md). Check a configuration with `zdeck config check` and [preview a migration or restore](docs/recovery.md) before writing changes.

**Try [daily startup](docs/daily.md)** with `zdeck daily preview`. Run `zdeck daily` to review the change before enabling it. Check for conflicts with `zdeck doctor`. A plain installation leaves your shell files alone.

**[Work through a failing test](docs/workspace.md)** · Search for `overview` in F4 to see a project’s setup steps, tools and tasks. After a test fails, open `problems` to find the source line. Fix it, press `Alt-R` to prepare another run, then search for `compare` to see what changed.

You can also [ask a question offline](docs/assistant.md), [save a workflow or resume a draft](docs/workflows.md), or [browse bundled Morrow extensions](docs/registry.md).

## Try it in a minute

1. Type `tar -` and press `Tab`. Browse flags and examples. Press `Ctrl-C` to clear the line.
2. Run `false`. Press `F4`, type `failed` and press `Enter`. Pick the command with `Enter` to edit it. Press `Ctrl-C` to cancel.
3. In a Git repository, press `F4`, type `next` and press `Enter`. If you have staged changes, select `git diff --staged`. Press `Enter` to review the command, then `Ctrl-C` to clear it.
4. Change directories. Start typing a command, press `Alt-C` and jump back. Your draft comes with you.

To search runs after a restart, turn on **Save history** under **Behavior** in `zdeck settings`. [Local history](docs/configuration.md#local-history) starts off. Shell history and Atuin have their own settings.

## Why zdeck

On a fresh machine, you can start using zdeck without editing `.bashrc` or `.zshrc`. Get suggestions as you type, check what a flag does and search for the command you ran earlier. Pick a theme with `F2`.

In a new project, press `Alt-T` to see what you can run. If a test fails, `Alt-O` lets you pick a source location from its output. You can do all of this without installing a plugin manager or a separate history or prompt tool.

When you run a command, your shell takes over. Pipelines, job control and full-screen programs like `vim` and `less` work as usual. If you already use [other shell tools](#ecosystem-integrations), zdeck can use them too.

## Measured performance

The first `Alt-T` search in a generated workspace of 2,000 packages took **10.68 ms** on this build. The same search took 70.46 ms in 1.1.0. Repeat scans took about 8 ms in both builds. See [task discovery results](docs/task-benchmark.md) for the fixture and cancellation timings.

| Operation | 1.1.0 median | New median | 1.1.0 p95 | New p95 |
| --- | ---: | ---: | ---: | ---: |
| Rank 1,000 completions | 507 µs | 118 µs | 732 µs | 131 µs |
| Edit a command with 500 matching completions | 456 µs | 156 µs | 642 µs | 200 µs |
| Open a picker with 20,000 files and type `src mod rs` | 28.32 ms | 10.08 ms | 35.39 ms | 17.37 ms |
| Type and erase the last letter of that search | 2.33 ms | 0.03 ms | 3.40 ms | 0.61 ms |
| Scan 256 KiB of terminal output | 570 µs | 235 µs | 760 µs | 266 µs |
| Capture 256 KiB of command output | 122 µs | 11 µs | 139 µs | 15 µs |

Backspace can reuse the previous file matches. The 95th percentile (p95) includes slower edits that score the remaining files again. The first search includes loading the paths into the picker and building the view after each letter. It excludes walking the filesystem.

We also timed how long a key took to appear in the task filter during discovery. Across 150 keys per shell and build, the median stayed near 0.18 ms in both Bash and Zsh. This measures the terminal emulator through a real PTY, before display refresh.

We alternated five pairs of release builds on a Ryzen 7 PRO 7840U running Linux. Each column shows the median of the five runs. We used the same benchmark code for both versions and pinned the table workloads to one CPU. Run `mise run bench-check` for the latency budgets and `mise run bench-input` for the shell tests.

## What you get

### Find a project task and jump to a failing line

Press **`Alt-T`** or **`F3`** in a project. Search by task, description, package name or path. The picker groups matching commands by workspace member. In this repository, try typing `test-e2e`. Press `Esc` to keep your draft or `Enter` to put `mise run test-e2e` at the prompt. Review the command and press `Enter` again to run it.

Highlight a task to preview its first step. At the prompt, Task X-Ray shows the source file and the declared commands. You can also type the exact command the picker would prepare.

If a command fails and prints `src/lib.rs:42:7`, press **`Alt-O`** then **`Ctrl-E`**. The picker focuses the first source location and prepares an editor command such as `vim +42 -- src/lib.rs`. Review it and press `Enter` to open the file.

To find the failed command again, press **`Ctrl-R`** and type `@here @failed`. Add a word like `make` to narrow the results. [History filters](docs/keybindings.md#history-filters-in-ctrl-r) work on commands from the current session even without Atuin.

### Live command tags, alias expansions, and validity highlighting

Type any command prefix to see grouped completions tagged by kind (`alias`, `builtin`, `function`, `user command`, and `system`), with optional Nerd Font icons (`icons = true`). Aliases display their expansion (`→ git status -s`), shell builtins carry built-in summaries, installed tools show live one-line descriptions from your OS man-page index (`apropos`/`whatis`, disk-cached in the background), and tools in `$HOME` (`~/.local/bin`, `~/.cargo/bin`) rank ahead of generic system binaries. An exact match comes first, then names that start with what you typed, with your own aliases and functions ahead of system commands. Looser matches such as `git-shell` for `gs` come last. `zdeck` syncs your shell's live `$PATH` across prompts so binaries added by `mise`, `direnv`, or `nix develop` appear right away.

Shell functions whose names start with `_`, such as Zsh completion functions and plugin helpers, stay out of the list. Type `_` first to see them.

Commands highlight in real time against your live Zsh aliases, functions, builtins, and `$PATH` commands: valid commands stay highlighted, partial prefixes stay neutral while you type, and typos turn red as soon as they stop matching any known command. Before a name turns red, zdeck checks the current `$PATH` itself, so a tool you installed in another terminal is valid right away, without pressing Enter first. When a red name is a likely typo, such as `gti` for `git`, the status bar asks `did you mean git? Alt-R`, and `Alt-R` fixes the name. After a failed run, the first `Alt-R` brings the command back and the second fixes it.

<p align="center">
  <img src="docs/assets/screenshot-commands.png" alt="zdeck command-position completion showing aliases, builtins, functions, user commands, and system tools with Nerd Font icons and color tags" width="90%">
</p>

### Grouped completions, Cobra probing, and a command info panel

Type `tar -t` and look for the example that lists an archive. Change `-t` to `-c` to see how to create one. The panel ranks up to two examples by the subcommand and flags you type or highlight. Press `F1` to show or hide it. Built-in examples work offline.

Completions combine Carapace, live Zsh `compadd`, filesystem paths, Zoxide directories, and safe binary-inspected Cobra `__complete` probing on explicit `Tab` (covering Go CLIs like `kubectl`, `gh`, `helm`, and `docker` without executing untrusted binaries). A side-by-side info panel merges Carapace metadata with local command knowledge: disk-cached `apropos`/`whatis` summaries, local `tldr`/`tealdeer` markdown pages (summaries and examples for commands and subcommands), and resolved binary path, symlink target, or `#!` script doc-comment provenance.

Installed CLIs without a built-in spec, such as `cursor-agent` or your own tools, still get subcommand and flag completions. zdeck runs their `--help` once per version in a sandbox that blocks file writes, sockets and terminal access, then caches what it learned. See [commands without a built-in spec](docs/completions.md#commands-without-a-built-in-spec).

<p align="center">
  <img src="docs/assets/screenshot-completion.png" alt="zdeck completion menu grouped by command category next to the contextual info panel for git checkout" width="90%">
</p>

**Find a package without knowing its exact name.** Type `brew install rip` or `yay -S studio-code` and pick a match. zdeck searches the lists your package manager keeps on disk and never goes online. It works with Homebrew (including third-party taps), Arch and the AUR, APT, DNF, APK, Zypper and Flatpak. It also completes the packages in your Nix profile. See [package name completion](docs/completions.md#package-name-completion).

### Up-key History Recall mode

Press `Up` to open History Recall right under the prompt (`up_key_mode = "search"`, on by default). Your active match stays pinned at the top of the drawer and live in the editor, paired with exit status (`✓` / `✗ code`), duration, age, and working directory:

- Press `Up` / `Down` to walk older and newer matches (past the newest restores your draft).
- Press `Enter` to run the visible command immediately.
- Press `Right`, `Tab`, or start typing to keep the command and edit it.
- Press `Ctrl-R` to upgrade into the full fuzzy search overlay seeded with your draft, or `Esc` to restore your original draft.

<p align="center">
  <img src="docs/assets/screenshot-recall.png" alt="zdeck Up-key History Recall drawer pinned below the prompt with duration, cwd, and exit badges" width="90%">
</p>

### Pick tokens from the last command's output (`Alt-O` / `Ctrl-O`)

Because `zdeck` sits cleanly between you and the shell's PTY, it keeps a bounded in-memory snapshot of the last foreground command's output (skipped automatically for full-screen apps like `vim`, `btop`, and `less`). Press **`Alt-O`** (or **`Ctrl-O`** on macOS) to open a fuzzy picker over extracted tokens:

- File paths and `file:line` compiler locations
- Git commit SHAs and hex IDs
- URLs, IP addresses, and UUIDs

With no rows marked, `Ctrl-E` replaces your draft with a command. Paths and source locations use your editor. Hex IDs of 7 to 40 characters use `git show`. zdeck [detects an installed editor](docs/editor.md) from `VISUAL`, `EDITOR` and `PATH`. Run `zdeck doctor` to check which editor it chose.

Press `Tab` to mark multiple tokens in source order and `Enter` to insert them as shell-quoted literal words at your cursor. Output capture strips ANSI escapes, skips secret-looking tokens (such as AWS keys, GitHub tokens, JWTs, PEM blocks, and `SECRET=...` assignments). Output stays in memory unless you [save a run](docs/workspace.md#search-and-compare-output) with Alt-S in Past output.

<p align="center">
  <img src="docs/assets/screenshot-output.png" alt="zdeck Alt-O output token picker showing extracted file locations, hex SHAs, IPs, and URLs with multi-select marks while filtering out secret tokens" width="90%">
</p>

### Project tasks and completions

Use `Alt-T` to see what a project offers, or press `Tab` after a runner such as `just `, `mise run ` or `deno task `. For Markdown projects, zdeck reads Mask commands in `maskfile.md` and xc tasks under a Tasks heading in `README.md`. It also reads Taskfiles, Cargo Make, Poe, Python and Poetry scripts, and literal Gradle task declarations.

In a monorepo, search for `web build` to narrow the list to a package and task. Press `Enter` to review the full command, including the directory change. Running it leaves your shell in the original directory. See [supported task files and workspaces](docs/plugins.md#search-project-tasks-with-alt-t-or-f3) or [add a runner in Morrow](docs/task-providers.md).

### Embedded Morrow plugins

**Upgrading from 0.4 or earlier?** zdeck recompiles `.mr` plugins automatically. [Rebuild precompiled `.mrb` plugins](docs/task-providers.md) against the new interface.

`zdeck` embeds [Morrow](https://github.com/morrow-lang/morrow) (`v1.5.0`). Cargo compiles the seven built-in completers when it builds zdeck. Each loads on first use.

- **`mise`**: completes tasks from `mise.toml` / `.mise.toml` with descriptions
- **`just`** and **`make`**: completes recipes and targets from `justfile` / `Makefile`
- **`npm`**, **`pnpm`**, **`bun`**, and **`yarn`**: completes `package.json` scripts with the actual script command shown in the description
- **`cargo`**: completes `--bin`, `-p`/`--package`, and `--features` from `Cargo.toml`
- **`docker compose`** / **`podman compose`**: completes services from `compose.yaml` / `docker-compose.yml`
- **`ssh`**, **`scp`**, **`sftp`**: completes literal `Host` aliases parsed safely from `~/.ssh/config` (never exposing keys, users, or `ProxyCommand`)

The project reader checks the working directory and its ancestors up to the Git root. The picker can also read declared workspace members. It rejects symlinks and secret files (`.env*`, `.git/**`, `.npmrc`, `.netrc`, keys, and shell history). Disable built-ins at any time with `[plugins] builtins = false`.

<p align="center">
  <img src="docs/assets/screenshot-project-tasks.png" alt="zdeck built-in mise completer showing project tasks and descriptions from mise.toml alongside the contextual info panel" width="90%">
</p>

### Live Command X-Ray

X-Ray checks the text of project tasks for the same risky commands it looks for at the prompt. It reads a snapshot of the nearest manifests, including simple local dependencies and npm pre/post scripts. It checks up to 32 tasks and 8 KiB of script text. It hides scripts that look like they contain credentials.

Treat this as a preview. X-Ray cannot see through imports, variable expansion, generated commands or files changed since the scan. Review unfamiliar project files before you run a task, even if you see no warning.

While you type, `zdeck` runs a pure local analyzer over the entire command buffer (expanding aliases and unwrapping `sudo`/`doas`/`env`) and surfaces pre-flight checks in the info panel and status bar:

- **Advisory safety badges (`CAUTION` / `DANGER`)**: flags destructive patterns such as `rm -rf` on broad or unquoted paths, `git push --force` on `main`/`master`, `git reset --hard`, `kubectl delete` in production contexts, `chmod -R 777`, `dd of=/dev/...`, `mkfs`, and `curl ... | sh`. Warnings appear in the status bar even when `F1` hides the info panel, and they never block or delay `Enter`.
- **Approximate glob previews**: shows a bounded sample and count (`~14 files: build/a.tmp, ...`) for unquoted globs without invoking a shell or following symlinks.
- **Live variable existence checks**: queries the active Zsh or Bash session to report whether `$VAR` is `set`, `empty`, or `unset` without ever evaluating expressions or transmitting values.

<p align="center">
  <img src="docs/assets/screenshot-xray.png" alt="zdeck Live Command X-Ray showing a DANGER badge, warning explanation, approximate glob preview, and unset variable pill for rm -rf" width="90%">
</p>

### Sandboxed user and repository plugins (`zdeck plugins`)

Try a completion before installing it. Run `zdeck plugins new deploy --dir .`, then `zdeck plugins try deploy.mr --line 'deploy b'`. The [mock host](docs/plugins.md#preview-completions-with-plugins-try) shows which data the plugin requested and what each match would insert.

Write custom completers in typed `.mr` files (or configure `zdeck` with a pure `config.mr` file). Every plugin is typechecked, contract-verified, and statically capability-audited via `export_reaches` before executing a single instruction, and runs in cooperative fuel-bounded slices so new keystrokes preempt running scripts immediately:

- **Scaffold, fuzz, and diff in seconds**: run `zdeck plugins new mytool`, audit capabilities with `zdeck plugins check` or `zdeck plugins diff <old> <new> --fail-on-added`, and run unit plus shrinking property fuzz tests with `zdeck plugins test --fuzz`.
- **Prompt-boundary hot reload**: edits to `$XDG_CONFIG_HOME/zdeck/plugins/*.mr` reload automatically on the next prompt; broken edits keep the previous working plugin alive and surface a notice.
- **Trust-prompted repository plugins (`.zdeck/plugins/*.mr`)**: when a Git repository ships completers, `zdeck` never runs them automatically and never pops a modal that could steal typeahead `Enter`. Instead, a status badge (`1 repo plugin [Alt-P]`) lets you review each file's capabilities, declared `READS`, commands, and source SHA-256 hash, then choose `Deny`, `Allow this session`, or `Always allow this version`. When a previously trusted plugin changes, `Alt-P` highlights its static capability diff (`diff +caps ...` or `diff caps unchanged`). Manage persisted decisions with `zdeck plugins trust list` and `zdeck plugins trust forget`.

See [docs/plugins.md](docs/plugins.md) for the full authoring guide, host interface, and security model.

<p align="center">
  <img src="docs/assets/screenshot-repo-trust.png" alt="zdeck Alt-P non-modal repository plugin trust review showing declared capabilities, READS, commands, and SHA-256 hash with Deny selected by default" width="90%">
</p>

### Ctrl-T fuzzy file picker and multi-token fuzzy search

Press `Ctrl-T` to open a streaming fuzzy file picker (`git ls-files` inside repos, bounded BFS outside, skipping `.git`, `node_modules`, `target`, and directory symlinks). Press `Tab` to mark multiple paths, and `Enter` to insert them at the cursor with Zsh-safe quoting (including `./` prefixes for hyphen-leading filenames).

Every overlay (`Ctrl-T`, `Ctrl-R`, `Alt-C`, `F2`) uses one multi-token `nucleo-matcher` engine with smart case: whitespace-separated terms AND together, and `'exact`, `^prefix`, `suffix$`, and `!not` work out of the box with exact per-character match highlighting.

<p align="center">
  <img src="docs/assets/screenshot-files.png" alt="zdeck Ctrl-T fuzzy file picker showing multi-select marks, file icons, and highlighted fuzzy matches" width="90%">
</p>

<p align="center">
  <img src="docs/assets/screenshot-overlay.png" alt="zdeck Ctrl-R interactive multi-token fuzzy history search overlay" width="90%">
</p>

### A status bar for your shell

Press **`F2`**, then **`Tab`** to preview a bottom bar with the active shell, project tools and clock. Press `Enter` to keep it or `Esc` to go back. The original top line stays the default.

Run `zdeck settings` and press `4` to choose a layout. You can [write a Morrow widget or display your Starship prompt](docs/status-bar.md). Starship, Kubernetes and Linux resource usage each need explicit permission.

### Omarchy themes, 17 presets, F2 live switcher, and `zdeck settings`

`zdeck` defaults to `theme = "auto"`: on an [Omarchy](https://omarchy.org) desktop it reads `~/.local/state/omarchy/current/theme/colors.toml`, enforces WCAG readability contrast floors, leaves normal backgrounds transparent for translucent terminals, and reloads live whenever you switch Omarchy themes. Everywhere else it follows your terminal's 16 ANSI colors or any of 17 built-in dark and light presets.

- Press **`F2`** inside any prompt to preview all themes live (`Enter` saves to `config.toml`, `Esc` reverts).
- Run **`zdeck settings`** to preview themes, key behavior, abbreviations and the status bar. Saving preserves comments and dotfile symlinks.
- Run **`zdeck themes`** to inspect every theme with truecolor swatches and a highlighted sample command.

<p align="center">
  <img src="docs/assets/screenshot-settings.png" alt="zdeck settings standalone terminal UI with Appearance controls on the left and a live theme preview on the right" width="90%">
</p>

### Abbreviations, `Alt-.`, and predictable keys

- **Fish-style `[abbr]`:** Define abbreviations in `config.toml` (`gs = "git status -s"`). They expand when you press `Space` at command position, never on `Enter`, so `Enter` always runs the exact line you see.
- **`Alt-.` last argument:** Insert the last argument of your previous command and press again to cycle older commands.
- **`Alt-A` expands an alias:** Replace the alias under the cursor with what it stands for, then edit it before you run it.
- **`Alt-S` sudo:** Put `sudo` in front of the line, or take it away. On an empty line, it brings back the previous command with `sudo` in front.
- **`Enter` runs what you see.** Passive suggestions open with no row highlighted, so `Enter` still submits your line. After you pick a row with `Tab` or `Down`, `Enter` inserts that choice without running it.
- **`Esc` never edits your line.** It closes the open menu, recall drawer, or overlay without changing your buffer.
- **Clean scrollback.** Submitted commands collapse to `❯ command` with no right-side clutter.
- **Safe fallback.** Start plain Zsh at any time with `zdeck --native`.

### First-class Zsh and tiered Bash support (Bash 3.2 through 5.3+)

Choose a shell for one session with `zdeck --shell bash` or `zdeck --shell zsh`. Set `shell` in `config.toml` or `zdeck settings` to keep that choice. With automatic selection, zdeck checks `$SHELL`, then looks on `PATH` for Zsh followed by Bash.

Bash support works on every version from stock macOS `/bin/bash` 3.2 up through Bash 5.3+ and progressively unlocks more capabilities on newer versions:

| Tier | Bash version | Capabilities |
| --- | --- | --- |
| Tier 1 | 3.2 – 4.2 (inc. macOS `/bin/bash`) | Full inline IDE editor, live validity, command tags, `COMPREPLY` completion, Carapace/Cobra/Atuin/Zoxide, `Up` recall, `Ctrl-T`, `Ctrl-R`, `Alt-C`, `F2`, `[abbr]`, `Alt-.`, zero leaked FIFO FDs |
| Tier 2 | 4.3+ | Unlocks lossless typeahead recovery (`READLINE_LINE`) |
| Tier 3 | 5.0+ | Unlocks microsecond command durations (`$EPOCHREALTIME`) and Bash 5.0 syntax precheck |
| Tier 4 | 5.1+ | Unlocks native `PROMPT_COMMAND` array chaining |

Run `zdeck doctor --shell bash` to inspect your installed Bash version, active tier, and unlocked capabilities. See [docs/bash.md](docs/bash.md) for details.

### Ecosystem integrations

Start with Bash or Zsh. zdeck includes its own prompt, editor, fuzzy file search and Morrow runtime. You’ll still need the tools that run your project’s commands. For example, zdeck can show a Makefile target before you install Make.

These integrations add to the built-in features. The `Alt-C` picker ranks directories you visit by frequency and recency. On an empty line, `Alt-Left` and `Alt-Right` step back and forward through the directories you visited, and `Alt-Up` goes to the parent. Zoxide can add more destinations. Starship runs only if you [enable it](docs/status-bar.md#use-starship-with-morrow).

| Tool | Required | What it adds |
| --- | --- | --- |
| `zsh` or `bash` | Yes (one) | Persistent shell, `.zshrc`/`.bashrc`, aliases, functions, `$PATH` commands, job control, and live `compadd`/`COMPREPLY` |
| `carapace` | Optional | Subcommand, flag, and value completions with descriptions and usage info |
| `apropos` / `tldr` | Optional | Disk-cached OS man-page summaries (`whatis`) and local `tldr`/`tealdeer` examples for thousands of installed commands |
| Cobra CLIs | Optional | Binary-inspected, trust-checked `__complete` completions on explicit `Tab` |
| `atuin` | Optional | Cross-session history search (`Ctrl-R`), recall enrichment (`Up`), relative ages, and cwd-aware ghost text |
| `zoxide` | Optional | Directory suggestions for `cd` and `Alt-C` jumps ranked by how often and recently you visited |
| `starship` | Optional | Show the first visible line of your Starship prompt in the status bar |
| `git` | Optional | Branch, dirty count, ahead/behind badges (`core.fsmonitor=false`), and fast `.gitignore`-aware `Ctrl-T` file walks |
| Omarchy | Optional | Automatic palette sync from `colors.toml` with live inotify reload on theme switches |

## Install and quickstart

`zdeck` ships prebuilt binaries for Linux (`x86_64`, `aarch64`) and macOS (`arm64`, `x86_64`), a Homebrew tap, a Nix flake, and an Arch Linux package.

### macOS and Linux (Homebrew)

```sh
brew install niklas-heer/tap/zdeck
```

The prebuilt Linux release archives require glibc 2.28 or newer (for example Debian 10, Ubuntu 20.04 or RHEL 8). On older Linux distributions, build from source with `brew install --HEAD niklas-heer/tap/zdeck` or Cargo.

### Arch Linux and Omarchy (`[nheer]`)

If you use the [`[nheer]` repository](https://github.com/niklas-heer/arch-repo):

```sh
sudo pacman -S nheer/zdeck
# or on Omarchy:
omarchy pkg add zdeck
```

### NixOS and Nix

Run without installing or add to your profile:

```sh
nix run github:niklas-heer/zdeck
nix profile install github:niklas-heer/zdeck
```

In a NixOS flake, add `inputs.zdeck.url = "github:niklas-heer/zdeck";` and use `inputs.zdeck.packages.${system}.default` (or `inputs.zdeck.overlays.default`).

### From source (Cargo)

Use Bash or Zsh and the [pinned Rust toolchain](rust-toolchain.toml).

```sh
# Install zdeck into ~/.cargo/bin
cargo install --locked --path crates/zdeck-cli

# Practice the shortcuts on sample data
zdeck tour

# Open guided setup on first launch, then start Bash or Zsh
zdeck

# Open the interactive settings UI with live theme preview
zdeck settings

# Preview all built-in themes with color swatches
zdeck themes

# Inspect your environment and optional integrations
zdeck doctor
```

Prebuilt tarballs and `SHA256SUMS` are also attached to every [GitHub Release](https://github.com/niklas-heer/zdeck/releases).

See [upgrading and removing zdeck](docs/upgrading.md) for archive verification and instructions for each package manager.

### Command-line options

| Command or flag | Effect |
| --- | --- |
| `zdeck` | Start an interactive session in Bash or Zsh |
| `-l`, `--login` | Start the wrapped shell as a login shell |
| `--shell <auto\|zsh\|bash\|path>` | Select Zsh, Bash, `auto` (from `$SHELL`), or a specific shell path |
| `--zsh <path>` / `--bash <path>` | Explicitly select a `zsh` or `bash` executable path |
| `--theme <name\|path>` | Pick `auto`, `omarchy`, any built-in preset, or a TOML theme file |
| `--private` | Skip [local history](docs/configuration.md#local-history) and [past output](docs/workspace.md) for one session. The last command’s token picker still works |
| `zdeck project [--json]` | Show [setup steps, pinned tools, Git changes and project tasks](docs/project.md) |
| `zdeck ask "list hidden files"` | Find a command in the [offline catalog](docs/assistant.md) |
| `zdeck workflow list` | List [saved commands and parameters](docs/workflows.md) |
| `zdeck session resume <name>` | Restore a directory and an editable draft |
| `zdeck output clear` | Delete saved output snapshots across directories |
| `zdeck history` | Check local history settings. Use `clear` to delete saved runs or `forget 'make test'` to remove one command |
| `--native` | Run the resolved shell with no `zdeck` hooks (raw passthrough) |
| `--config <path>` | Load a specific config file instead of the default path |
| `zdeck jobs` | List background jobs. Use `logs --follow ID` to watch one or `stop ID` to request a stop |
| `zdeck workflow fill NAME` | Fill in a saved template and print a command for review |
| `zdeck config check` | Check settings and review [backup, restore and migration](docs/recovery.md) options |
| `zdeck daily` | Review automatic startup for local terminals. Use `pause`, `resume` or `disable` to change it later |
| `zdeck tour` | Practice four shortcuts on sample data or pipe the guide as plain text |
| `zdeck setup` | Reopen guided setup and review changes before saving |
| `zdeck settings` | Open the interactive terminal settings UI with live preview |
| `zdeck themes` | List built-in color themes (with swatches on color TTYs, plain names when piped) |
| `zdeck doctor [--shell ...] [--json]` | Check active shell, Bash version/tier, optional tools, Omarchy theme, and config health |
| `zdeck plugins browse [name]` | Review [bundled extensions](docs/registry.md), files and permissions |
| `zdeck plugins install <name>` | Install a bundle after reviewing the preview |
| `zdeck plugins diagnose [parser]` | Parse command output from standard input |
| `zdeck plugins new <name> [--commands a,b]` | Scaffold a typed Morrow `.mr` completer with built-in mocked tests |
| `zdeck plugins try <file> --line <text> [--json]` | Preview completions, insertion and mock host calls |
| `zdeck plugins check <file> [--kind <kind>] [--json]` | Typecheck a completer, widget, or diagnostic parser and statically audit its capabilities |
| `zdeck plugins test <file> [--kind <kind>] [--fuzz] [--json]` | Run the sandboxed `test`, `mock`, and shrinking property fuzz suite of any `.mr` plugin kind |
| `zdeck plugins editor [--dir <path>] [--kind <kind>]` | Let editors and the `morrow` CLI resolve `import zdeck` in your plugin, widget, and diagnostic parser folders |
| `zdeck plugins diff <old> <new> [--fail-on-added] [--json]` | Diff static host capability reachability between two plugin versions or reach snapshots |
| `zdeck plugins list [--json]` | List loaded user plugins and any load errors |
| `zdeck plugins trust [list\|forget <filter\|--all>]` | Inspect or clear persisted `.zdeck/plugins/*.mr` trust decisions |
| `zdeck plugins iface` | Print the embedded `zdeck.mr` host interface module |
| `zdeck completions <bash\|zsh\|fish>` | Print shell completion scripts for the `zdeck` CLI |
| `zdeck version` | Print the installed version |

## Everyday keys

| Key | Action |
| --- | --- |
| `Enter` | Submit the command (or accept the highlighted completion row when selected) |
| `Alt-Enter` | Insert a newline for multi-line editing |
| `Tab` / `Shift-Tab` | Trigger completions (including Cobra `__complete`), insert LCP, or move selection. On an empty line, search the commands you ran in this directory |
| `Right` / `End` / `Ctrl-E` | Accept inline ghost text at the end of the line (`Alt-F` accepts one word) |
| `Up` / `Down` | Open and browse History Recall mode (or cycle history / move completion selection) |
| `F4`, `Alt-K` | Search actions by name and see their shortcuts |
| `Ctrl-R` | Search history by directory, exit status or duration. Try `@here @failed @>2s` |
| `Ctrl-T` | Open streaming fuzzy file picker (`Tab` marks multiple paths, `Enter` inserts quoted) |
| `Alt-T`, `F3` | Search project tasks and press `Enter` to edit the selected command |
| `Alt-O`, `Ctrl-O` | Pick from the last output. [Insert, edit, open a URL, change directory or copy](docs/keybindings.md#workspace-actions) |
| `Alt-H` | Search recent output here. Use `Alt-P` to pin a run or `Alt-S` to save a filtered snapshot |
| `Alt-R` | Fix a mistyped command name on the line, or bring this directory’s last eligible failed command back to the prompt for editing |
| `Alt-P` | Open non-modal repository plugin trust review (or view plugin notices) |
| `Alt-C` | Jump to a recent directory and keep your draft |
| `Alt-Left` / `Alt-Right` / `Alt-Up` | On an empty line, go back, forward or up one directory |
| `Alt-.` | Insert the last argument from recent history (press repeatedly to cycle older commands) |
| `Alt-A` | Expand the alias under the cursor in place, for example `gs` to `git status -s` |
| `Alt-S` | Put `sudo` in front of the line or take it away. On an empty line, bring back the previous command with `sudo` |
| `Alt-W` | Copy the line, or the previous command on an empty line, to the clipboard (OSC 52) |
| `Alt-X` | Edit a contextual command example |
| `F1` | Show or hide the contextual info panel |
| `F2` | Open live theme switcher (`Up`/`Down` preview, `Enter` saves, `Esc` reverts) |
| `Ctrl-C` | Cancel the current prompt line (or interrupt the running command) |
| `Ctrl-D` | Delete forward, or exit when the prompt is empty |
| `Ctrl-Z` | Resume a suspended job (`fg`) when jobs exist at an empty prompt, or suspend the running command |
| `Esc` | Close the open overlay, recall drawer, or completion menu without changing your line |

See [docs/keybindings.md](docs/keybindings.md) for the complete keybinding reference, including kill ring (`Ctrl-K`, `Ctrl-U`, `Ctrl-Y`, `Alt-Y`), word editing (`Ctrl-W`, `Alt-Backspace`), and undo/redo (`Ctrl-_`).

## Themes and settings

`zdeck` ships with `auto` (Omarchy `colors.toml` if present, else ANSI), `omarchy`, and 17 built-in themes covering dark and light palettes (`default`, `catppuccin-mocha`, `catppuccin-latte`, `tokyo-night`, `tokyo-night-day`, `gruvbox-dark`, `gruvbox-light`, `nord`, `dracula`, `rose-pine`, `rose-pine-dawn`, `kanagawa`, `everforest`, `solarized-dark`, `solarized-light`, `one-dark`, `github-dark`). Set `NO_COLOR` to disable all colors regardless of theme.

Edit settings interactively with `zdeck settings`, switch themes live with `F2`, or edit `$XDG_CONFIG_HOME/zdeck/config.toml` directly:

```toml
shell = "auto"            # Follow $SHELL, or choose "zsh", "bash" or a shell path
theme = "auto"            # "auto", "omarchy", any built-in preset, or a TOML file path
up_key_mode = "search"    # "search" (History Recall drawer) or "cycle" (inline only)
icons = true              # true = Nerd Font glyphs, false = portable Unicode
cobra_complete = "explicit" # "explicit" (Tab only, binary-inspected) or "off"
command_discovery = true  # learn other CLIs from their sandboxed --help
show_info_panel = true
output_capture = true
guardrails = true
xray_preview = true
command_knowledge = true
max_menu_rows = 8
max_editor_lines = 8
duration_threshold_ms = 2000

[plugins]
enabled = true
builtins = true

[abbr]
gs = "git status -s"
gco = "git checkout"
gp = "git push"
```

See [docs/configuration.md](docs/configuration.md) for every option, custom theme TOML overrides, and `zdeck doctor`.

## Architecture and reliability

The interactive state machine, lexer, input decoder, PTY scanner, fuzzy matcher, and completion ranker live in `zdeck-core`. That crate performs zero OS I/O and never reads a wall clock. Terminal frames render through a custom byte-deterministic Ratatui backend (`DeckBackend`) without `crossterm`, so tests drive the real renderer into a `vt100` virtual terminal.

The simulation checks 15 invariants. I14 protects the draft from late provider replies. I15 checks that task and output actions prepare commands without submitting them.

- **Deterministic simulation (`mise run test-sim` / `mise run soak`):** runs 2,000 seeded fault schedules on every PR and a daily 20,000-seed rotating soak campaign in CI (~3 simulated usage hours per run; verified locally across 120,000 seeds and 85.6 million invariant checks with zero failures). Any failure is automatically minimized and filed as a GitHub issue with a reproducer trace.
- The [compatibility lab](docs/compatibility.md) exercises Bash and Zsh startup files, tmux, Zellij, shell frameworks and simulated SSH environments.
- **Real shell tests (`mise run test-e2e`)** run zdeck in a PTY with Zsh and Bash. They cover project tasks, output actions, history recall, file picking and theme preview. They also exercise abbreviations, `Alt-.`, 100 KB pastes, `Ctrl-C`/`Ctrl-Z`/`Ctrl-D`, alt-screen recovery and disowned jobs.
- **Release hot-path benchmarks (`mise run bench-check`):** enforces p95 latency budgets on input decoding, PTY scanning, output capture, syntax checks, completion ranking and editing, first searches and edits across 20,000 files, history recall and frame rendering.

### Workspace crates

| Crate | Role |
| --- | --- |
| `zdeck-core` | Pure sans-I/O state machine, editor, recall, fuzzy overlays, output token capture, live X-Ray analyzer, lexer, and view model |
| `zdeck-shell` | Zsh `ZDOTDIR` and tiered Bash `--rcfile` bootstraps, close-on-exec FIFO RPC (`vars`, live `$PATH`), and wire codec |
| `zdeck-pty` | Unix PTY host, idempotent raw-mode `TerminalGuard`, FIFOs, and OS signals |
| `zdeck-tui` | Custom `DeckBackend`, inline presenter, 17 presets, Omarchy parser, contrast derivation, icons, and widgets |
| `zdeck-providers` | Bounded worker pool, Morrow `v1.5.0` plugins, local command knowledge (`whatis`/`tldr`/provenance), X-Ray glob preview, Carapace, Cobra, Atuin, Zoxide, and Git |
| `zdeck-sim` | Deterministic simulation harness (I1–I15), virtual terminal oracle, delta minimizer, soak, and benchmarks |
| `zdeck-e2e` | Real-Zsh and real-Bash outer-PTY integration suite driving the compiled `zdeck` binary |
| `zdeck-cli` | The `zdeck` binary: CLI flags, config loader, `toml_edit` writer, Omarchy & plugin watchers, `zdeck settings`, `zdeck plugins`, `zdeck doctor`, and reactor |

### Documentation

- [docs/plugins.md](docs/plugins.md): built-in completers, authoring `.mr` plugins, hot reload, and `.zdeck/plugins` trust model
- [docs/bash.md](docs/bash.md): tiered Bash 3.2–5.3+ support, macOS `/bin/bash`, and compatibility notes
- [docs/architecture.md](docs/architecture.md): crate boundaries, Zsh/Bash bridge protocols, and rendering model
- [docs/keybindings.md](docs/keybindings.md): complete key reference
- [docs/configuration.md](docs/configuration.md): config file, Omarchy live reload, custom themes, and `zdeck doctor`
- [decisions/](decisions/): accepted architecture decisions in [vrdx](https://github.com/niklas-heer/vrdx) format

## Development

Prerequisites: Rust (`stable`, pinned in `rust-toolchain.toml`), [mise](https://mise.jdx.dev/), [vrdx](https://github.com/niklas-heer/vrdx), Bash, Zsh and Make.

```sh
mise run check       # format, strict Clippy (-D warnings), all tests + doctests, vrdx validate
mise run test-sim    # 2,000-seed deterministic simulation suite
mise run test-e2e    # real Bash and Zsh sessions, including the first-minute exercise
mise run compatibility  # Linux terminal and framework matrix (requires uv)
mise run bench-check # release hot-path latency benchmarks with p95 budget checks
mise run soak        # 20,000-seed release DST soak campaign
mise run clean-debug # clear Rust debug build artifacts
```

To regenerate the demo on Linux, run `mise run build` and `uv run scripts/demo.py`. The script records a real Zsh session in a temporary home. It compiles a Rust project, corrects a type error in Neovim, runs the build again and opens the comparison. The script adds key labels and playback timing. It uses rustup, Make, Neovim, Git, fontconfig, JetBrainsMono Nerd Font and Liberation Sans.

## License

MIT. See [LICENSE](LICENSE).
