//! Synchronous multi-threaded runtime reactor bridging OS I/O and [`zdeck_core::Deck`].
//!
//! There is no async runtime. Dedicated OS threads read stdin, the PTY master, the
//! response FIFO, OS signals, and provider replies, and feed one
//! [`std::sync::mpsc`] channel of [`ReactorMsg`]. The main thread owns every writer
//! (terminal, PTY, request FIFO), drives [`Deck::handle`], executes the resulting
//! [`Effect`]s in order, and runs logical timers through `recv_timeout`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use zdeck_core::{
    CursorPos, Deck, DeckConfig, Effect, Event, PresentOp, QueryReply, SignalKind, Size, TimerId,
};
use zdeck_providers::atuin::AtuinProvider;
use zdeck_providers::carapace::CarapaceProvider;
use zdeck_providers::fs::{FilesystemProvider, PathCommandsProvider};
use zdeck_providers::git::GitProvider;
use zdeck_providers::pool::ProviderPool;
use zdeck_providers::zoxide::ZoxideProvider;
use zdeck_pty::fifo::{create_fifo, open_fifo_rdwr};
use zdeck_pty::guard::TerminalGuard;
use zdeck_pty::host::{PtyHost, SpawnConfig};
use zdeck_pty::signals::{SignalBridge, ignore_sigtstp};
use zdeck_shell::codec::{CodecError, decode_frame, encode_request};
use zdeck_shell::runtime::RuntimeDir;
use zdeck_tui::Presenter;

use crate::config::FileConfig;

/// Number of provider worker threads.
const PROVIDER_WORKERS: usize = 4;

/// Read buffer size for the stdin, PTY, and FIFO reader threads.
const READ_CHUNK: usize = 8192;

/// Upper bound on buffered, undecoded response FIFO bytes before resynchronizing.
const MAX_FIFO_BUFFER: usize = 8 * 1024 * 1024;

/// Number of random bytes in a session nonce (128 bits).
const NONCE_BYTES: usize = 16;

/// `CSI 6n` cursor position query emitted by the deck.
const CPR_QUERY: &[u8] = b"\x1b[6n";

/// Longest cursor position report we will buffer across reads (`ESC [ 65535 ; 65535 R`).
const MAX_CPR_LEN: usize = 16;

/// Options for an interactive session, parsed from the command line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// Launch Zsh as a login shell (`-l`).
    pub login: bool,
    /// Transparent passthrough to plain Zsh without any `zdeck` hooks.
    pub native: bool,
    /// Custom Zsh executable path.
    pub zsh_path: Option<PathBuf>,
    /// Custom config file path.
    pub config_path: Option<PathBuf>,
}

/// Message delivered to the main reactor thread.
#[derive(Debug)]
enum ReactorMsg {
    /// Event for the deck (or the native passthrough loop).
    Event(Event),
    /// The PTY master reached EOF; the main thread reaps the child.
    PtyEof,
}

/// Generates a fresh 128-bit session nonce as 32 lowercase hex characters.
///
/// The nonce is read from `/dev/urandom`. It is templated into the private shim
/// `.zshrc` and never exported into the child environment.
///
/// # Errors
/// Returns an `io::Error` if `/dev/urandom` cannot be read.
pub fn generate_nonce() -> io::Result<String> {
    let mut bytes = [0_u8; NONCE_BYTES];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(hex_encode(&bytes))
}

/// Encodes `bytes` as lowercase hex.
fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().fold(
        String::with_capacity(bytes.len().saturating_mul(2)),
        |mut out, byte| {
            // Writing into a `String` cannot fail.
            let _ = write!(out, "{byte:02x}");
            out
        },
    )
}

/// Returns `true` when `SSH_CONNECTION` or `SSH_TTY` is set to a non-empty value.
fn is_ssh_session() -> bool {
    ["SSH_CONNECTION", "SSH_TTY"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

/// Converts a shell exit code into a process [`ExitCode`], wrapping like a POSIX status.
fn exit_code_from(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code.rem_euclid(256)).unwrap_or(1))
}

/// Runs an interactive `zdeck` session, or a native passthrough with `options.native`.
pub fn run_interactive(options: &Options) -> ExitCode {
    match run(options) {
        Ok(code) => exit_code_from(code),
        Err(error) => {
            eprintln!("zdeck: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(options: &Options) -> io::Result<i32> {
    if !io::stdin().is_terminal() {
        return Err(io::Error::other(
            "stdin is not a terminal; run zdeck from an interactive terminal (or try `zdeck doctor`)",
        ));
    }
    if options.native {
        return run_native(options);
    }

    let nonce = generate_nonce()?;
    let (file_cfg, warning) = options
        .config_path
        .as_deref()
        .map_or_else(FileConfig::load_default, FileConfig::load_from);
    if let Some(warning) = warning {
        eprintln!("zdeck: config: {warning}");
    }
    let mut deck_config = DeckConfig::default();
    file_cfg.apply_to(&mut deck_config);
    deck_config.session_nonce.clone_from(&nonce);
    deck_config.is_ssh = is_ssh_session();
    let theme = file_cfg.resolve_theme();

    // Create both FIFOs and open our ends read-write before Zsh starts, so neither side
    // ever blocks on open order.
    let runtime = RuntimeDir::create_with_fifos(&nonce, create_fifo)?;
    let req_fifo = open_fifo_rdwr(runtime.req_fifo())?;
    let rsp_fifo = open_fifo_rdwr(runtime.rsp_fifo())?;

    let (tx, rx) = mpsc::channel::<ReactorMsg>();
    let session = Session::start(options, Some(&runtime), &tx)?;
    spawn_fifo_reader(rsp_fifo, tx.clone())?;

    let (provider_tx, provider_rx) = mpsc::channel::<QueryReply>();
    let mut pool = ProviderPool::new(PROVIDER_WORKERS, provider_tx);
    pool.register(Arc::new(CarapaceProvider::new()));
    pool.register(Arc::new(FilesystemProvider::new()));
    pool.register(Arc::new(PathCommandsProvider::new()));
    pool.register(Arc::new(ZoxideProvider::new()));
    pool.register(Arc::new(AtuinProvider::new()));
    pool.register(Arc::new(GitProvider::new()));
    spawn_forwarder("zdeck-providers-fwd", provider_rx, tx.clone(), |reply| {
        ReactorMsg::Event(Event::Query(reply))
    })?;
    drop(tx);

    let size = session.size;
    let mut reactor = Reactor {
        deck: Deck::new(deck_config, size),
        presenter: Presenter::new(theme, size),
        session,
        req_fifo,
        pool,
        timers: BTreeMap::new(),
        cpr: CprSniffer::default(),
    };
    let result = reactor.run(&rx);
    reactor.shutdown();
    drop(reactor);
    // Report cleanup failures only when the session itself succeeded.
    let cleanup = runtime.cleanup();
    let code = result?;
    cleanup?;
    Ok(code)
}

/// OS-level session resources shared by deck and native mode.
struct Session {
    pty: PtyHost,
    pty_writer: Box<dyn Write + Send>,
    size: Size,
    // Field order matters: the signal bridge stops before the terminal is restored.
    _signals: SignalBridge,
    guard: TerminalGuard,
}

impl Session {
    /// Enters raw mode, installs signal forwarding, spawns Zsh, and starts the stdin and
    /// PTY reader threads.
    fn start(
        options: &Options,
        runtime: Option<&RuntimeDir>,
        tx: &Sender<ReactorMsg>,
    ) -> io::Result<Self> {
        let guard = TerminalGuard::enter_raw_mode()?;
        ignore_sigtstp()?;
        let (signal_tx, signal_rx) = mpsc::channel::<SignalKind>();
        let signals = SignalBridge::start(signal_tx)?;
        spawn_forwarder("zdeck-signals-fwd", signal_rx, tx.clone(), |kind| {
            ReactorMsg::Event(Event::Signal(kind))
        })?;
        let size = TerminalGuard::query_size().unwrap_or_default();

        let spawn = SpawnConfig {
            zsh_path: options
                .zsh_path
                .clone()
                .unwrap_or_else(|| PathBuf::from("zsh")),
            size,
            zdot_dir: runtime.map(|dir| dir.zdot_dir().to_path_buf()),
            user_zdot_dir: std::env::var("ZDOTDIR").ok().filter(|dir| !dir.is_empty()),
            login: options.login,
            cwd: None,
        };
        let pty = PtyHost::spawn(&spawn)?;
        let pty_writer = pty.take_writer()?;
        spawn_stdin_reader(tx.clone())?;
        spawn_pty_reader(pty.take_reader()?, tx.clone())?;
        Ok(Self {
            pty,
            pty_writer,
            size,
            _signals: signals,
            guard,
        })
    }

    /// Writes `bytes` to the PTY master and flushes.
    fn write_pty(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.pty_writer.write_all(bytes)?;
        self.pty_writer.flush()
    }

    /// Reaps the child after PTY EOF.
    fn reap(&mut self) -> Option<i32> {
        self.pty.wait().ok()
    }

    /// Hangs up the child if it is still running.
    fn hang_up(&mut self) {
        if matches!(self.pty.try_wait(), Ok(None)) {
            // Best effort: the child may exit between the poll and the signal.
            let _ = self.pty.kill();
        }
    }
}

/// Writes `bytes` to the outer terminal and flushes. The main thread is the only writer.
fn write_terminal(bytes: &[u8]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(bytes)?;
    out.flush()
}

/// Waits for the next message, or the next timer deadline.
fn next_msg(
    rx: &Receiver<ReactorMsg>,
    deadline: Option<Instant>,
) -> Result<ReactorMsg, RecvTimeoutError> {
    deadline.map_or_else(
        || rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        |at| rx.recv_timeout(at.saturating_duration_since(Instant::now())),
    )
}

/// Deck-mode reactor state owned by the main thread.
struct Reactor {
    deck: Deck,
    presenter: Presenter,
    session: Session,
    req_fifo: File,
    pool: ProviderPool,
    timers: BTreeMap<TimerId, Instant>,
    cpr: CprSniffer,
}

impl Reactor {
    /// Runs the event loop until the deck requests exit.
    fn run(&mut self, rx: &Receiver<ReactorMsg>) -> io::Result<i32> {
        loop {
            let deadline = self.timers.values().min().copied();
            let exit = match next_msg(rx, deadline) {
                Ok(msg) => self.on_msg(msg)?,
                Err(RecvTimeoutError::Timeout) => self.fire_timers()?,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("all reactor inputs closed unexpectedly"));
                }
            };
            if let Some(code) = exit {
                return Ok(code);
            }
        }
    }

    fn on_msg(&mut self, msg: ReactorMsg) -> io::Result<Option<i32>> {
        match msg {
            ReactorMsg::PtyEof => {
                let exit_code = self.session.reap();
                self.dispatch(Event::PtyClosed { exit_code })
            }
            ReactorMsg::Event(Event::Signal(SignalKind::SigWinch)) => {
                let size = TerminalGuard::query_size()?;
                self.presenter.set_size(size);
                self.dispatch(Event::Resize(size))
            }
            ReactorMsg::Event(Event::Signal(SignalKind::SigCont)) => {
                self.session.guard.reenter_raw_mode()?;
                self.dispatch(Event::Signal(SignalKind::SigCont))
            }
            ReactorMsg::Event(Event::Stdin(bytes)) => {
                if let Some(pos) = self.cpr.feed_stdin(&bytes) {
                    self.presenter.set_cursor_anchor(pos);
                }
                self.dispatch(Event::Stdin(bytes))
            }
            ReactorMsg::Event(event) => self.dispatch(event),
        }
    }

    /// Fires every timer whose deadline has passed.
    fn fire_timers(&mut self) -> io::Result<Option<i32>> {
        let now = Instant::now();
        let due: Vec<TimerId> = self
            .timers
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            self.timers.remove(&id);
            if let Some(code) = self.dispatch(Event::Timer(id))? {
                return Ok(Some(code));
            }
        }
        Ok(None)
    }

    /// Feeds `event` into the deck and executes every resulting effect in order.
    ///
    /// Returns the first requested exit code. Effects after an `Exit` still run so the
    /// deck can emit trailing terminal restore bytes.
    fn dispatch(&mut self, event: Event) -> io::Result<Option<i32>> {
        let mut effects = Vec::new();
        self.deck.handle(event, &mut effects);
        let mut exit = None;
        for effect in effects {
            if let Some(code) = self.execute(effect)? {
                exit.get_or_insert(code);
            }
        }
        Ok(exit)
    }

    fn execute(&mut self, effect: Effect) -> io::Result<Option<i32>> {
        match effect {
            Effect::WriteTerminal(bytes) => {
                self.cpr.feed_terminal(&bytes);
                write_terminal(&bytes)?;
            }
            Effect::WritePty(bytes) => self.write_pty(&bytes),
            Effect::SendShell(request) => {
                self.req_fifo.write_all(&encode_request(&request))?;
                self.req_fifo.flush()?;
                self.write_pty(zdeck_shell::RPC_TRIGGER);
            }
            Effect::ResizePty(size) => {
                self.presenter.set_size(size);
                self.session.pty.resize(size)?;
            }
            Effect::Present(op) => self.present(&op)?,
            Effect::StartQuery(request) => self.pool.submit(request),
            Effect::CancelQueries { before } => self.pool.cancel_before(before),
            Effect::SetTimer { id, after } => {
                let now = Instant::now();
                let at = now
                    .checked_add(Duration::from_micros(after.0))
                    .unwrap_or(now);
                self.timers.insert(id, at);
            }
            Effect::CancelTimer(id) => {
                self.timers.remove(&id);
            }
            Effect::Exit { code } => return Ok(Some(code)),
        }
        Ok(None)
    }

    /// Writes to the PTY, ignoring failures: they only happen once the shell is gone, and
    /// the PTY reader then reports EOF.
    fn write_pty(&mut self, bytes: &[u8]) {
        let _ = self.session.write_pty(bytes);
    }

    fn present(&mut self, op: &PresentOp) -> io::Result<()> {
        self.presenter.set_size(self.deck.size());
        let mut buf = Vec::new();
        self.presenter.apply(op, self.deck.view(), &mut buf)?;
        if buf.is_empty() {
            return Ok(());
        }
        self.cpr.feed_terminal(&buf);
        write_terminal(&buf)
    }

    /// Cancels in-flight queries and hangs up a still-running shell.
    fn shutdown(&mut self) {
        self.pool.cancel_before(zdeck_core::Generation(u64::MAX));
        self.session.hang_up();
    }
}

/// Runs a transparent raw passthrough to plain Zsh: no shim, no hooks, no deck.
fn run_native(options: &Options) -> io::Result<i32> {
    let (tx, rx) = mpsc::channel::<ReactorMsg>();
    let mut session = Session::start(options, None, &tx)?;
    drop(tx);
    let code = loop {
        let Ok(msg) = rx.recv() else {
            break 1;
        };
        match msg {
            ReactorMsg::Event(Event::Stdin(bytes)) => {
                // A failed write means the shell is gone; EOF follows.
                let _ = session.write_pty(&bytes);
            }
            ReactorMsg::Event(Event::Pty(bytes)) => write_terminal(&bytes)?,
            ReactorMsg::Event(Event::Signal(SignalKind::SigWinch)) => {
                let size = TerminalGuard::query_size()?;
                session.pty.resize(size)?;
            }
            ReactorMsg::Event(Event::Signal(SignalKind::SigCont)) => {
                session.guard.reenter_raw_mode()?;
            }
            ReactorMsg::Event(Event::Signal(SignalKind::SigTerm | SignalKind::SigHup)) => {
                session.hang_up();
            }
            ReactorMsg::PtyEof => break session.reap().unwrap_or(1),
            ReactorMsg::Event(_) => {}
        }
    };
    Ok(code)
}

/// Spawns a named thread.
fn spawn_named<F>(name: &str, body: F) -> io::Result<()>
where
    F: FnOnce() + Send + 'static,
{
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(body)
        .map(drop)
}

/// Forwards every message from `rx` into the reactor channel, wrapped by `wrap`.
fn spawn_forwarder<T: Send + 'static>(
    name: &str,
    rx: Receiver<T>,
    tx: Sender<ReactorMsg>,
    wrap: fn(T) -> ReactorMsg,
) -> io::Result<()> {
    spawn_named(name, move || {
        for item in rx {
            if tx.send(wrap(item)).is_err() {
                break;
            }
        }
    })
}

/// Reads raw stdin chunks into [`Event::Stdin`].
fn spawn_stdin_reader(tx: Sender<ReactorMsg>) -> io::Result<()> {
    spawn_named("zdeck-stdin", move || {
        let mut stdin = io::stdin();
        read_chunks(&mut stdin, |chunk| {
            tx.send(ReactorMsg::Event(Event::Stdin(chunk))).is_ok()
        });
    })
}

/// Reads raw PTY master chunks into [`Event::Pty`], then reports EOF.
fn spawn_pty_reader(mut reader: Box<dyn Read + Send>, tx: Sender<ReactorMsg>) -> io::Result<()> {
    spawn_named("zdeck-pty", move || {
        let open = read_chunks(&mut reader, |chunk| {
            tx.send(ReactorMsg::Event(Event::Pty(chunk))).is_ok()
        });
        if open {
            let _ = tx.send(ReactorMsg::PtyEof);
        }
    })
}

/// Reads the response FIFO, decodes control frames, and forwards [`Event::Shell`].
fn spawn_fifo_reader(mut fifo: File, tx: Sender<ReactorMsg>) -> io::Result<()> {
    spawn_named("zdeck-rsp-fifo", move || {
        let mut decoder = FrameStream::default();
        read_chunks(&mut fifo, |chunk| {
            decoder
                .push(&chunk)
                .into_iter()
                .all(|frame| tx.send(ReactorMsg::Event(Event::Shell(frame))).is_ok())
        });
    })
}

/// Reads `reader` in chunks, passing each to `sink` until EOF, an error, or `sink`
/// returns `false`. Returns `true` when reading stopped because of EOF or an error, and
/// `false` when the sink asked to stop.
fn read_chunks(reader: &mut dyn Read, mut sink: impl FnMut(Vec<u8>) -> bool) -> bool {
    let mut buf = vec![0_u8; READ_CHUNK];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return true,
            Ok(n) => {
                let chunk = buf.get(..n).map(<[u8]>::to_vec).unwrap_or_default();
                if !sink(chunk) {
                    return false;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return true,
        }
    }
}

/// Streaming decoder for response FIFO frames.
#[derive(Debug, Default)]
struct FrameStream {
    buf: Vec<u8>,
}

impl FrameStream {
    /// Appends `bytes` and returns every complete frame now available.
    ///
    /// Unknown frame kinds are skipped. A malformed or oversized frame discards the
    /// buffered bytes so the stream resynchronizes on the next write.
    fn push(&mut self, bytes: &[u8]) -> Vec<zdeck_core::ShellFrame> {
        self.buf.extend_from_slice(bytes);
        let mut frames = Vec::new();
        while !self.buf.is_empty() {
            match decode_frame(&self.buf) {
                Ok((frame, consumed)) => {
                    frames.push(frame);
                    self.consume(consumed);
                }
                Err(CodecError::UnknownKind { consumed, .. }) => self.consume(consumed),
                Err(CodecError::UnexpectedEof) => break,
                Err(CodecError::InvalidHeader(_) | CodecError::FrameTooLarge) => {
                    self.buf.clear();
                }
            }
        }
        if self.buf.len() > MAX_FIFO_BUFFER {
            self.buf.clear();
        }
        frames
    }

    fn consume(&mut self, consumed: usize) {
        let end = consumed.clamp(1, self.buf.len());
        self.buf.drain(..end);
    }
}

/// Watches terminal output for `CSI 6n` queries and stdin for the matching
/// `CSI row ; col R` reply, so the presenter's cursor anchor tracks the real cursor.
///
/// Replies are only recognized while a query is outstanding, because the same shape
/// also encodes modified `F3` key presses.
#[derive(Debug, Default)]
struct CprSniffer {
    pending: usize,
    partial: Vec<u8>,
}

impl CprSniffer {
    /// Records every `CSI 6n` query in `bytes` written to the terminal.
    fn feed_terminal(&mut self, bytes: &[u8]) {
        let queries = bytes
            .windows(CPR_QUERY.len())
            .filter(|window| *window == CPR_QUERY)
            .count();
        self.pending = self.pending.saturating_add(queries);
    }

    /// Scans `bytes` read from stdin and returns the last complete cursor position report
    /// as zero-based coordinates.
    fn feed_stdin(&mut self, bytes: &[u8]) -> Option<CursorPos> {
        if self.pending == 0 {
            self.partial.clear();
            return None;
        }
        let mut data = std::mem::take(&mut self.partial);
        data.extend_from_slice(bytes);
        let mut found = None;
        let mut start = 0_usize;
        while let Some(offset) = data
            .get(start..)
            .and_then(|rest| rest.iter().position(|b| *b == 0x1b))
        {
            let at = start.saturating_add(offset);
            let tail = data.get(at..).unwrap_or_default();
            match parse_cpr(tail) {
                Cpr::Complete(pos, len) => {
                    found = Some(pos);
                    self.pending = self.pending.saturating_sub(1);
                    start = at.saturating_add(len);
                }
                Cpr::Partial => {
                    if tail.len() <= MAX_CPR_LEN {
                        self.partial = tail.to_vec();
                    }
                    break;
                }
                Cpr::Mismatch => start = at.saturating_add(1),
            }
            if self.pending == 0 {
                break;
            }
        }
        found
    }
}

/// Result of matching a cursor position report at the front of a byte slice.
#[derive(Debug, PartialEq, Eq)]
enum Cpr {
    /// Full report and its encoded length.
    Complete(CursorPos, usize),
    /// A valid prefix that needs more bytes.
    Partial,
    /// Not a cursor position report.
    Mismatch,
}

/// Matches `ESC [ row ; col R` (one-based) at the front of `bytes`.
fn parse_cpr(bytes: &[u8]) -> Cpr {
    let mut iter = bytes.iter().copied().enumerate();
    match (iter.next(), iter.next()) {
        (Some((_, 0x1b)), None) => return Cpr::Partial,
        (Some((_, 0x1b)), Some((_, b'['))) => {}
        _ => return Cpr::Mismatch,
    }
    let mut row: u32 = 0;
    let mut col: u32 = 0;
    let mut in_col = false;
    let mut digits = 0_u8;
    for (index, byte) in iter {
        match byte {
            b'0'..=b'9' => {
                let target = if in_col { &mut col } else { &mut row };
                *target = target
                    .saturating_mul(10)
                    .saturating_add(u32::from(byte.saturating_sub(b'0')));
                digits = digits.saturating_add(1);
            }
            b';' if !in_col && digits > 0 => {
                in_col = true;
                digits = 0;
            }
            b'R' if in_col && digits > 0 => {
                let to_zero_based =
                    |value: u32| u16::try_from(value.saturating_sub(1)).unwrap_or(u16::MAX);
                let pos = CursorPos {
                    row: to_zero_based(row),
                    col: to_zero_based(col),
                };
                return Cpr::Complete(pos, index.saturating_add(1));
            }
            _ => return Cpr::Mismatch,
        }
    }
    Cpr::Partial
}

#[cfg(test)]
mod tests {
    use super::*;
    use zdeck_core::{Seq, ShellFrame, ShellMeta};
    use zdeck_shell::codec::encode_frame;

    #[test]
    fn hex_encode_is_lowercase_and_padded() {
        assert_eq!(hex_encode(&[0x00, 0x0a, 0xff]), "000aff");
    }

    #[test]
    fn exit_codes_wrap_like_posix() {
        assert_eq!(exit_code_from(0), ExitCode::SUCCESS);
        assert_eq!(exit_code_from(3), ExitCode::from(3));
        assert_eq!(exit_code_from(256), ExitCode::from(0));
        assert_eq!(exit_code_from(-1), ExitCode::from(255));
    }

    #[test]
    fn parses_cursor_position_reports() {
        assert_eq!(
            parse_cpr(b"\x1b[12;40R"),
            Cpr::Complete(CursorPos { row: 11, col: 39 }, 8)
        );
        assert_eq!(parse_cpr(b"\x1b"), Cpr::Partial);
        assert_eq!(parse_cpr(b"\x1b[12;"), Cpr::Partial);
        assert_eq!(parse_cpr(b"\x1b[A"), Cpr::Mismatch);
        assert_eq!(parse_cpr(b"\x1b[;1R"), Cpr::Mismatch);
        assert_eq!(parse_cpr(b"x"), Cpr::Mismatch);
    }

    #[test]
    fn sniffer_ignores_reports_without_a_query() {
        let mut sniffer = CprSniffer::default();
        assert_eq!(sniffer.feed_stdin(b"\x1b[1;5R"), None);
    }

    #[test]
    fn sniffer_matches_reply_after_query_even_when_split() {
        let mut sniffer = CprSniffer::default();
        sniffer.feed_terminal(b"abc\x1b[6n");
        assert_eq!(sniffer.feed_stdin(b"typed\x1b[5"), None);
        assert_eq!(
            sniffer.feed_stdin(b";9Rmore"),
            Some(CursorPos { row: 4, col: 8 })
        );
        // The query is answered; a second report is a key press, not a reply.
        assert_eq!(sniffer.feed_stdin(b"\x1b[1;5R"), None);
    }

    #[test]
    fn frame_stream_decodes_split_and_back_to_back_frames() {
        let frame = ShellFrame::State(ShellMeta {
            seq: Seq(3),
            cwd: "/tmp".to_owned(),
            exit_code: 0,
            pipestatus: vec![0],
            jobs: 0,
            venv: None,
            names_stamp: 1,
        });
        let encoded = encode_frame(&frame);
        let mut both = encoded.clone();
        both.extend_from_slice(&encoded);
        let (head, tail) = both.split_at(5);
        let mut stream = FrameStream::default();
        assert_eq!(stream.push(head), Vec::new());
        assert_eq!(stream.push(tail), vec![frame.clone(), frame]);
        assert_eq!(stream.buf, Vec::<u8>::new());
    }

    #[test]
    fn frame_stream_resyncs_after_garbage() {
        let mut stream = FrameStream::default();
        assert_eq!(stream.push(b"!!! not a frame\n"), Vec::new());
        assert_eq!(stream.buf, Vec::<u8>::new());
    }
}
