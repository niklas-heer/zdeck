# Architecture

This page explains how `zdeck` is built. It covers the crate layout, the pure core, the Zsh bridge, rendering, and testing.

## Summary

`zdeck` runs one real Zsh process inside a pseudo-terminal (PTY). A pseudo-terminal is a pair of file descriptors that makes a program believe it runs in a real terminal. `zdeck` draws the prompt, the editor, and the completion UI in an inline area at the bottom of the screen. When you submit a command, `zdeck` hands the PTY to Zsh and passes your keys through until the command finishes.

The code follows one rule. The state machine is pure. It takes events, such as a key or a PTY chunk, and returns effects, such as "write these bytes" or "run this provider". All I/O happens in other crates. This split lets the test suite replay thousands of key and output sequences without a real terminal or a real shell.

## Crates

The workspace has eight crates. The `zdeck-core` crate uses no other workspace crate. Its three direct dependencies are libraries for Unicode text and fuzzy matching.

| Crate | Role | Depends on |
| --- | --- | --- |
| `zdeck-core` | Pure state machine: keymap, editor, completion ranking, syntax analysis, info panel, and the OSC 7734 parser. It never reads the clock, a PTY, or a process. | Nothing in the workspace |
| `zdeck-shell` | Zsh bootstrap: writes the `ZDOTDIR` shim, creates the private runtime directory and FIFOs, and encodes the request and response frames. | `zdeck-core` |
| `zdeck-pty` | OS primitives: spawns Zsh on a PTY, sets raw mode with an RAII guard, opens FIFOs, and handles signals. | `zdeck-core` |
| `zdeck-tui` | Rendering: a Ratatui backend that writes bytes to any `Write`, an inline presenter, widgets, and color themes. | `zdeck-core` |
| `zdeck-providers` | Bounded worker pool with cancellation, and adapters for Carapace, Atuin, Zoxide, Git, and the file system. | `zdeck-core` |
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

The host and Zsh talk through two first-in, first-out pipes (FIFOs) in a private runtime directory. The directory is named `zdeck-<pid>-<n>` under `$XDG_RUNTIME_DIR`, or `zd-<pid>-<n>` under `/tmp` when that variable is unset. It has mode `0700`. The directory is removed when the session ends.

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
| `Names` | Fetch aliases, functions, builtins, and named directories. |
| `Abort` | Leave a secondary `PS2` continuation prompt. |

Before each `end` marker, Zsh sends a shell state snapshot. It holds the prompt sequence number, the working directory, the last exit status, the pipeline statuses, the job count, and the virtual environment name. It also holds a stamp that changes when aliases or functions change.

### Typeahead

While a command runs, the bridge uses a private keymap in which every byte, including Enter, inserts text. Keys you type stay in Zsh's buffer. When the prompt returns, `zdeck` sends a `Sync` request and takes that text back into its editor. Enter arrives as a carriage return, so the line discipline behaves the same as in a normal terminal.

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

## Testing

Each crate has unit and integration tests. Three suites go further:

- **Deterministic simulation (`zdeck-sim`).** The harness runs the production `Deck` and presenter. It uses a virtual terminal, a fake Zsh actor, fake providers, and a seeded scheduler. One `u64` seed fixes every random choice: byte chunking, latency, and the workload. A failing seed can be replayed exactly. `minimize_steps` reduces a failing event sequence to a smaller one that still fails. The harness runs thirteen checks, labeled I1 through I13, over terminal state and keybinding behavior.
- **Virtual terminal oracle.** Every byte that `zdeck` writes goes through two independent parsers, `vt100` and `vte`. The oracle checks that the screen state matches the model.
- **End-to-end (`zdeck-e2e`).** These tests start a real Zsh on an outer PTY and drive the `zdeck` binary with real keys.

Run them with the commands in the [README](../README.md#verification).

## Decisions

The `decisions/` directory holds the accepted architecture and tooling decisions. It uses the [vrdx](https://github.com/niklas-heer/vrdx) format. The current records cover:

- Wrapping a persistent Zsh with a sans-I/O Rust frontend.
- Using headless ZLE with key-triggered FIFO RPC.
- Authenticating in-band markers with a session nonce.
- Rendering the inline UI through a custom `DeckBackend`.
- Using dedicated OS threads without an async runtime.

## Status

The crates in the table above are implemented. The reactor in `zdeck-cli` connects the terminal, the PTY, and the state machine, so `zdeck` runs an interactive session. The end-to-end suite runs that session against a real Zsh. Known gap: `Ctrl-D` on an empty line does nothing. See [keybindings](keybindings.md#editing-text).
