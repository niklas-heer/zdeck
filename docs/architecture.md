# Architecture

This page explains how `zdeck` is built. It covers the crate layout, the pure core, the Zsh bridge, rendering, and testing.

## Summary

`zdeck` runs one real Zsh process inside a pseudo-terminal (PTY). A pseudo-terminal is a pair of file descriptors that makes a program believe it runs in a real terminal. `zdeck` draws the prompt, the editor, and the completion UI in an inline area at the bottom of the screen. When you submit a command, `zdeck` hands the PTY to Zsh and passes your keys through until the command finishes.

The code follows one rule. The state machine is pure. It takes events, such as a key or a PTY chunk, and returns effects, such as "write these bytes" or "run this provider". All I/O happens in other crates. This split lets the test suite replay thousands of key and output sequences without a real terminal or a real shell.

## Crates

The workspace has eight crates. The `zdeck-core` crate uses no other workspace crate. Its three direct dependencies are libraries for Unicode text and fuzzy matching.

| Crate | Role | Depends on |
| --- | --- | --- |
| `zdeck-core` | Pure state machine: keymap, editor, completion ranking, syntax and X-Ray analysis, bounded output capture, info panel, and the OSC 7734 parser. It never reads the clock, a PTY, or a process. | Nothing in the workspace |
| `zdeck-shell` | Shell bootstrap: picks Zsh or Bash, writes the Zsh `ZDOTDIR` shim or the Bash `--rcfile` shim, creates the private runtime directory and FIFOs, encodes the request and response frames, and indexes `$PATH` for Bash. | `zdeck-core` |
| `zdeck-pty` | OS primitives: spawns Zsh or Bash on a PTY, sets raw mode with an RAII guard, opens FIFOs, and handles signals. | `zdeck-core` |
| `zdeck-tui` | Rendering: a Ratatui backend that writes bytes to any `Write`, an inline presenter, widgets, and color themes. | `zdeck-core` |
| `zdeck-providers` | Bounded worker pool with cancellation, Morrow `v1.5.0` plugin runtime (built-ins, user, and trust-gated repo plugins), local command knowledge (`whatis`/man, local `tldr`, live `$PATH` provenance), X-Ray glob preview, sandboxed `--help` discovery for commands without a built-in spec, and adapters for Carapace, Cobra, Atuin, Zoxide, Git, and the file system. | `zdeck-core` |
| `zdeck-sim` | Deterministic simulation testing (DST) harness. It also uses the `vt100` and `vte` parsers as oracles. | `zdeck-core`, `zdeck-tui` |
| `zdeck-e2e` | End-to-end test kit. It starts the compiled `zdeck` binary and a real Zsh on an outer PTY. | Nothing in the workspace |
| `zdeck-cli` | The `zdeck` binary: entrypoint, config file loader, `zdeck doctor`, and the runtime reactor. | All of the above except `zdeck-sim` and `zdeck-e2e` |

## Sans-I/O core

`zdeck-core` is sans-I/O. The crate never calls the clock, opens a file, starts a process, or reads a PTY. A caller gives the core an event and a time value. The core returns effects, and the caller carries them out.

`Deck::handle` is the entry point. It takes one `Event` and appends zero or more `Effect` values to a vector:

```rust
let mut effects = Vec::new();
deck.handle(Event::Resize(size), &mut effects);
// The caller performs each effect, such as Effect::ResizePty(size).
```

The core also holds the rules that the tests care about most. These rules include keybinding precedence, completion ranking, and the Zsh frame parsers. Because they have no I/O, a seeded simulation can run them in a loop and check the results.

Three rules follow from this split:

- Time values arrive as data in events. The core never reads the wall clock.
- Bytes from the PTY arrive as data. The core never reads the PTY.
- Provider results arrive as events. The core never runs a provider.

## Zsh integration

### Headless ZLE

Zsh runs as a real interactive shell, so your `.zshrc`, aliases, functions, history, hooks, and job control all still work. `zdeck` uses Zsh's line editor (ZLE) without showing its prompt. The line editor runs in the background and waits for requests.

`zdeck-shell` starts Zsh with `ZDOTDIR` pointing at a private shim directory. The shim does three things:

1. It sources your real `.zshenv`, `.zprofile`, and `.zshrc`.
2. It restores your original `ZDOTDIR` before your `.zshrc` runs. Nested shells and `.zlogin` see the same value they would see without `zdeck`.
3. It installs the bridge: the lifecycle markers, the request widget, and the two FIFOs.

### Request and response FIFOs

The host and Zsh talk through two first-in, first-out pipes (FIFOs) in a private runtime directory. The directory is named `zdeck-<pid>-<n>` under `$XDG_RUNTIME_DIR`, or `zd-<pid>-<n>` under `/tmp` when that variable is unset or unwritable. It has mode `0700`. The directory is removed when the session ends.

| Path | Direction | Purpose |
| --- | --- | --- |
| `zdot/` | Read by Zsh | The shim `ZDOTDIR`. |
| `req` | Host to Zsh | Requests. |
| `rsp` | Zsh to host | Responses. |

The FIFOs are opened with close-on-exec. Child processes that Zsh starts do not inherit the control file descriptors.

Zsh's `zle -F` could not run `accept-line` reliably in local tests, so `zdeck` does not use it. Instead, the host writes a trigger sequence, `ESC [ 7734 ~`, to the PTY. ZLE runs the `__zdeck_rpc` widget bound to that sequence. The widget reads a request from `req` and writes the reply to `rsp`.

The request types are:

| Request | Purpose |
| --- | --- |
| `Sync` | Return any text the user typed while a command ran. |
| `Submit` | Put a command line into the buffer and run `accept-line`. |
| `Complete` | Ask Zsh's `compadd` machinery for completions at a cursor position. |
| `Names` | Fetch aliases, functions, builtins, named directories, commands, and live `$PATH`. |
| `History` | Seed recent history entries from the active shell. |
| `Vars` | Check whether named shell variables are `set`, `empty`, or `unset` without sending values. |
| `Abort` | Leave a secondary `PS2` continuation prompt. |

Before each `end` marker, Zsh sends a shell state snapshot. It holds the prompt sequence number, the working directory, the last exit status, the pipeline statuses, the job count, and the virtual environment name. It also holds a stamp that changes when aliases, functions, `$PATH`, or editor variables change. If a user `precmd` hook (such as `direnv`) changes the working directory, virtual environment, or stamp afterward, the final hook sends a second `state` frame with the same sequence number before `ready`.

### Typeahead

While a command runs, the bridge uses a private keymap in which every byte, including Enter, inserts text. Keys you type stay in Zsh's buffer. When the prompt returns, `zdeck` sends a `Sync` request and takes that text back into its editor. Enter arrives as a carriage return, so the line discipline behaves the same as in a normal terminal.

## Bash integration

`zdeck` can host Bash 3.2 to 5.3 instead of Zsh. The user guide is [Bash](bash.md). This section explains how the bridge differs from the Zsh one.

### Shell boundary

`zdeck-cli` checks the shell flags, then the config file, then the installed shells. Automatic detection checks an absolute `$SHELL` and searches absolute `PATH` entries for Zsh and Bash in that order. `zdeck-shell` maps the choice to `ShellKind::Zsh` or `ShellKind::Bash` without doing file I/O.

For Bash, `zdeck-shell` also parses the version into a `BashTier`. Each tier enables one more capability: typeahead recovery (4.3+), `$EPOCHREALTIME` durations (5.0+), and `PROMPT_COMMAND` arrays (5.1+).

### Core stays shell-agnostic

`zdeck-core` has no `ShellKind`. Three `DeckConfig` flags describe the only behavior that differs between the shells:

| Flag | Zsh | Bash |
| --- | --- | --- |
| `strip_after_echo` | `true`: drop the newline ZLE prints after it echoes the line. | `false`: Bash sends `echoed` before the command runs, so the next byte is real output. |
| `defer_sync_to_ready` | `false`: send `Sync`, `Names`, and the history seed on `end`. | `true`: wait for the first `ready`, because Bash runs `bind -x` handlers only while Readline reads a line. |
| `abort_via_ctrl_c` | `false`: leave `PS2` with an `Abort` request. | `true`: write a raw `Ctrl-C` to the PTY, since Bash would never read the request. |

`DeckConfig::set_bash_traits()` sets all three for a Bash session. The defaults describe Zsh, so a Zsh session keeps its script, its 6.5 ms cold start, and its simulation traces unchanged.

### Requests and triggers

Bash uses the same request and response FIFOs, with two differences:

- **NUL-delimited requests.** `encode_bash_request` ends every request field with a NUL byte, so Bash reads each field with `IFS= read -r -d ''`. Embedded NULs are dropped. Responses use the same frame format as Zsh.
- **Two-byte triggers without `ESC`.** Bash 3.2 rejects longer `bind -x` sequences, so the host writes `US r` (`0x1f 0x72`) to run a request and `US s` (`0x1f 0x73`) to submit. A typed-ahead `Escape` can never combine with either trigger.

### Unified submit

Every Bash version from 3.2 to 5.3 and later submits the same way. The submit trigger loads the line from the request FIFO, and Bash runs `__zdeck_pre;eval` on it at top level. `__zdeck_pre` emits the `accept` and `start` markers, then `eval` runs the line. This path avoids `PS0`, which Bash 3.2 lacks, and the gaps of a `DEBUG` trap. On Bash 5.0, which exits on an `eval` syntax error, the bridge checks the line's syntax first.

### File descriptor isolation

The Bash bridge opens each FIFO when a handler needs it and closes it before the handler returns. No control file descriptor stays open while a command runs, so child processes never inherit one. The hooks also run `declare +x PS1 PS2` and `set +x`, so the nonce never reaches a child's environment or a trace.

### Command indexing on the host

Bash has no cheap equivalent of Zsh's `${(ko)commands}`. `compgen -c` takes about 100 ms. Instead, the `names` frame from Bash carries `@PATH@` followed by the value of `$PATH`. The host lists those directories in Rust with `scan_path_commands`, which feeds live command validity and command tags.

Neither list sees a command installed after the last prompt. Before the editor marks a command word as unknown, the deck asks the `PathCommands` provider to stat that one name on the live `$PATH` (`QueryKind::ResolveCommand`). A found command joins the known set at once. A missing one is asked about once per names update, so typing never turns into a stream of lookups. Each names update or scan starts a new round. An answer to a question from an earlier round is ignored, because `$PATH` may have changed since, for example after leaving a `direnv` directory.

## Lifecycle markers

Zsh reports its state with private OSC 7734 sequences:

```text
ESC ] 7734 ; <nonce> ; <kind> [; args] BEL
```

| Kind | Arguments | Emitted by |
| --- | --- | --- |
| `end` | `<seq>;<exit>;<EPOCHREALTIME>` | First `precmd` hook |
| `ready` | `<seq>` | `PROMPT` render |
| `accept` | none | `Submit` request, before `accept-line` |
| `start` | `<seq>;<EPOCHREALTIME>` | Last `preexec` hook |
| `cont` | none | `PS2` render |

The nonce is a 128-bit hex value, created for each session. `zdeck` gives it to Zsh through the private shim, so other programs in the terminal cannot read it. The parser checks the nonce before it accepts a marker. A marker with the wrong nonce, the wrong number of fields, or a bad value passes through to the screen unchanged. It never changes state. This stops a program that prints fake markers from taking over the prompt. Both BEL and `ESC \` work as terminators.

The outer terminal does not see the private markers. `zdeck` emits standard sequences instead:

- OSC 133 `A`, `B`, `C`, and `D;<exit>` mark the prompt, the command input, the command start, and the command end. Terminals use these for prompt jumps.
- OSC 7 reports the working directory as a percent-encoded `file://` URL.

## Rendering

### DeckBackend

`zdeck-tui` uses Ratatui, but not crossterm. `DeckBackend` implements Ratatui's `Backend` trait and writes bytes to any `Write`. It does not read from stdin or query the terminal. Its size and cursor come from values the caller provides and from the moves it writes. The same calls always produce the same bytes.

This design gives `zdeck` sole ownership of stdin. Two readers on stdin would fight for keys.

The inline presenter places the UI in a band at the bottom of the screen. When the band needs more rows than the screen has below the cursor, the presenter scrolls the screen. It writes only inside the band or below it. Output above the band is never changed. Blank trailing cells are trimmed and cleared with `CSI K`, which avoids corruption when the terminal reflows on resize.

## Runtime

The runtime uses dedicated OS threads instead of an async runtime. One thread reads stdin, one reads the PTY, one reads the FIFOs, and one handles signals. Each sends events into one channel. The reactor in `zdeck-cli` reads that channel. For each event, it calls `Deck::handle` and carries out the returned effects.

Completion, history, and Git providers run on a bounded worker pool. Each request has a generation number, and the pool can cancel every request older than a given generation. A provider that times out or is superseded has its child process group killed.

Blocking reads stay on their own threads, so a slow provider or a slow PTY read never delays a keypress.

### History and directory visits

Each completed submission supplies a run with the working directory from before it ran. Ctrl-R filters these runs before it deduplicates them, so a retry that succeeds leaves the earlier failure visible under `@failed`. Alt-C ranks directory visits by frequency and recency. Atuin and Zoxide can add results to these lists.

When [local history](configuration.md#local-history) is on, the CLI filters completed submissions before queuing them for a background writer. It restores saved runs for explicit searches at startup. The shell history seed and the ghost suggestion list stay separate from the file.

### Task previews

The plugin worker gives each built-in completer and the task preview parser the same snapshot of the nearest project files. It never asks a runner to execute or expand a task. For steps that look like they contain credentials, the worker keeps only a placeholder and the highest warning level. It discards the raw text and any explanation that could quote an argument.

If static inspection skips a step, the picker flags the preview as partial and names the source file. The picker passes the selected preview to the prompt. Typed commands use a debounced lookup instead. The core drops late replies if the command, directory or generation changed. See the [decision on task previews](../decisions/2026-12-13_165951961_preview-declared-task-commands-without-running-them.md) for the limits.

### Practice and plugin development

`zdeck tour` drives a pure state machine with sample data. The CLI handles input, resize events and terminal restoration. The tour starts no shell. `zdeck plugins try` runs one completion against a mock host and uses the same insertion logic as the live menu.

## Testing

Each crate has unit and integration tests. Three suites go further:

- **Deterministic simulation (`zdeck-sim`).** The harness runs the production `Deck` and presenter. It uses a virtual terminal, a fake Zsh actor, fake providers, and a seeded scheduler. One `u64` seed fixes every random choice: byte chunking, latency, and the workload. A failing seed can be replayed exactly. `minimize_steps` reduces a failing event sequence to a smaller one that still fails. The harness runs fifteen checks, labeled I1 through I15, over terminal state and keybinding behavior.
- **Virtual terminal oracle.** Every byte that `zdeck` writes goes through two independent parsers, `vt100` and `vte`. The oracle checks that the screen state matches the model.
- **End-to-end (`zdeck-e2e`).** These tests drive the binary in a PTY with Zsh, Bash or the standalone tour.

Run them with the commands in the [README](../README.md#development).

## Decisions

The `decisions/` directory holds the accepted architecture and tooling decisions. It uses the [vrdx](https://github.com/niklas-heer/vrdx) format. The current records cover:

- Wrapping a persistent Zsh with a sans-I/O Rust frontend.
- Using headless ZLE with key-triggered FIFO RPC.
- Authenticating in-band markers with a session nonce.
- Rendering the inline UI through a custom `DeckBackend`.
- Using dedicated OS threads without an async runtime.
- Supporting tiered Bash 3.2 to 5.3 through one unified `eval` submit path.
- Shipping embedded Morrow completers and [static task parsers](../decisions/2026-12-13_174052161_discover-declared-workspace-tasks-without-invoking-runners.md) with confined file reads.
- Keeping live command X-Ray strictly advisory so `Enter` is never blocked.
- Gating `.zdeck/plugins/*.mr` repository plugins behind hash-pinned, non-modal trust review.
- Enriching command completions and the info panel from non-executing local sources (`apropos`/`whatis`, local `tldr`, live `$PATH` provenance, and shell builtin summaries).

## Status bar

The CLI sends the latest prompt snapshot to a background worker. It samples local data, reloads user widgets and optionally runs Starship. The worker shares a single Starship result across resizes and Git updates. The reactor discards replies from superseded requests. The core checks the prompt sequence and directory before drawing changed segments.

The [widget interface](../crates/zdeck-providers/status.mr) has no host functions. Only the CLI can collect external data. The [status bar decision](../decisions/2026-12-13_180847931_keep-status-widgets-outside-rendering.md) explains the permission boundary.

## Status

All eight crates in the workspace are implemented and verified in CI on Linux (`x86_64`) and macOS (`arm64`) across unit, simulation, and real-shell end-to-end suites.
