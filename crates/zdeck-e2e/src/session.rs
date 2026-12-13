//! A `zdeck` process running inside an outer pseudo-terminal.

use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tempfile::TempDir;

use crate::error::pty_error;
use crate::{DEFAULT_E2E_COLS, DEFAULT_E2E_ROWS, E2eError, zdeck_binary};

/// `CSI 6n` cursor position query.
const CPR_QUERY: &[u8] = b"\x1b[6n";
/// Lines of scrollback kept by the outer emulator.
const SCROLLBACK: usize = 2000;
/// Poll interval for deadline-driven waits.
const POLL: Duration = Duration::from_millis(10);
/// Default text that ends zdeck's idle prompt line.
pub const DEFAULT_PROMPT_SUFFIX: &str = "\u{276f} ";
/// Read buffer size for the outer PTY reader thread.
const READ_CHUNK: usize = 8192;

type SharedWriter = Arc<Mutex<Box<dyn Write + Send>>>;

/// Locks `mutex`, recovering the data if a reader thread panicked.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Emulator state shared with the reader thread.
struct Terminal {
    parser: vt100::Parser,
    raw: Vec<u8>,
    /// Tail of the previous chunk that may begin a split `CSI 6n`.
    carry: Vec<u8>,
    /// Number of `CSI 6n` queries answered.
    cpr_answered: usize,
    /// Whether `CSI 6n` queries get a reply, like a terminal that supports DSR.
    answer_cpr: bool,
    /// Number of `CSI 6n` queries seen, answered or not.
    cpr_seen: usize,
}

impl Terminal {
    fn new(rows: u16, cols: u16, answer_cpr: bool) -> Self {
        Self {
            parser: vt100::Parser::new(rows, cols, SCROLLBACK),
            raw: Vec::new(),
            carry: Vec::new(),
            cpr_answered: 0,
            answer_cpr,
            cpr_seen: 0,
        }
    }

    /// Feeds `chunk` into the emulator and returns one reply per completed `CSI 6n`,
    /// computed from the cursor at the moment the query was parsed.
    fn feed(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        self.raw.extend_from_slice(chunk);
        let mut data = std::mem::take(&mut self.carry);
        data.extend_from_slice(chunk);
        let mut replies = Vec::new();
        let mut rest: &[u8] = &data;
        while let Some(at) = find(rest, CPR_QUERY) {
            let end = at.saturating_add(CPR_QUERY.len());
            let (head, tail) = rest.split_at(end.min(rest.len()));
            self.parser.process(head);
            self.cpr_seen = self.cpr_seen.saturating_add(1);
            rest = tail;
            if !self.answer_cpr {
                continue;
            }
            let (row, col) = self.parser.screen().cursor_position();
            replies.push(
                format!(
                    "\x1b[{};{}R",
                    u32::from(row).saturating_add(1),
                    u32::from(col).saturating_add(1)
                )
                .into_bytes(),
            );
            self.cpr_answered = self.cpr_answered.saturating_add(1);
        }
        // Hold back a trailing partial query so a split `ESC [ 6 n` is still answered
        // with the cursor as it stands once the query is complete.
        let keep = partial_suffix(rest, CPR_QUERY);
        let (now, later) = rest.split_at(rest.len().saturating_sub(keep));
        self.parser.process(now);
        self.carry = later.to_vec();
        replies
    }
}

/// Returns the offset of the first occurrence of `needle` in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Returns the length of the longest proper prefix of `needle` that ends `haystack`.
fn partial_suffix(haystack: &[u8], needle: &[u8]) -> usize {
    (1..needle.len())
        .rev()
        .find(|len| {
            haystack.ends_with(needle.get(..*len).unwrap_or_default()) && haystack.len() >= *len
        })
        .unwrap_or(0)
}

/// See [`Session::history_text`].
fn history_of(terminal: &Mutex<Terminal>) -> String {
    let mut term = lock(terminal);
    term.parser.set_scrollback(usize::MAX);
    let (rows, cols) = term.parser.screen().size();
    let depth = term.parser.screen().scrollback().min(usize::from(rows));
    term.parser.set_scrollback(depth);
    let mut lines: Vec<String> = term
        .parser
        .screen()
        .rows(0, cols)
        .take(depth)
        .map(|row| row.trim_end().to_owned())
        .collect();
    term.parser.set_scrollback(0);
    lines.extend(
        term.parser
            .screen()
            .rows(0, cols)
            .map(|row| row.trim_end().to_owned()),
    );
    drop(term);
    lines.join("\n")
}

/// Configures and spawns a [`Session`].
#[derive(Debug, Clone)]
pub struct SessionBuilder {
    args: Vec<OsString>,
    cols: u16,
    rows: u16,
    files: Vec<(PathBuf, String)>,
    zdotdir: Option<PathBuf>,
    prompt_suffix: String,
    env: Vec<(OsString, OsString)>,
    cwd: Option<PathBuf>,
    answer_cpr: bool,
}

impl Default for SessionBuilder {
    fn default() -> Self {
        Self {
            args: Vec::new(),
            cols: DEFAULT_E2E_COLS,
            rows: DEFAULT_E2E_ROWS,
            files: Vec::new(),
            zdotdir: None,
            prompt_suffix: DEFAULT_PROMPT_SUFFIX.to_owned(),
            env: Vec::new(),
            cwd: None,
            answer_cpr: true,
        }
    }
}

impl SessionBuilder {
    /// Adds a command-line argument for `zdeck`.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Sets the outer PTY size.
    #[must_use]
    pub const fn size(mut self, cols: u16, rows: u16) -> Self {
        self.cols = cols;
        self.rows = rows;
        self
    }

    /// Writes `contents` to `path`, relative to the temporary `$HOME`, before spawning.
    #[must_use]
    pub fn file(mut self, path: impl Into<PathBuf>, contents: impl Into<String>) -> Self {
        self.files.push((path.into(), contents.into()));
        self
    }

    /// Exports `ZDOTDIR` as `path`, relative to the temporary `$HOME`.
    #[must_use]
    pub fn zdotdir(mut self, path: impl Into<PathBuf>) -> Self {
        self.zdotdir = Some(path.into());
        self
    }

    /// Sets the text an idle prompt line ends with, used by [`Session::wait_for_prompt`].
    #[must_use]
    pub fn prompt_suffix(mut self, suffix: impl Into<String>) -> Self {
        self.prompt_suffix = suffix.into();
        self
    }

    /// Sets an extra environment variable for `zdeck`.
    #[must_use]
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Starts `zdeck` in `path`, relative to the temporary `$HOME`, instead of `$HOME`.
    #[must_use]
    pub fn cwd(mut self, path: impl Into<PathBuf>) -> Self {
        self.cwd = Some(path.into());
        self
    }

    /// Leaves `CSI 6n` cursor position queries unanswered, like a terminal without
    /// DSR support, so `zdeck` must fall back on its cursor query timeout.
    #[must_use]
    pub const fn disable_cpr(mut self) -> Self {
        self.answer_cpr = false;
        self
    }

    /// Spawns `zdeck` in a fresh outer PTY with an isolated temporary home.
    ///
    /// # Errors
    /// Returns an error when the binary cannot be built or the PTY cannot be spawned.
    pub fn spawn(self) -> Result<Session, E2eError> {
        self.spawn_binary(&zdeck_binary()?)
    }

    /// Starts a specific build in the same isolated PTY used by the tests.
    ///
    /// # Errors
    /// Returns an error when the terminal or process cannot be started.
    pub fn spawn_binary(self, binary: &Path) -> Result<Session, E2eError> {
        let home = tempfile::Builder::new().prefix("zdeck-e2e-").tempdir()?;
        let config = home.path().join(".config");
        let runtime = home.path().join("run");
        fs::create_dir_all(&config)?;
        fs::create_dir_all(&runtime)?;
        set_private(&runtime)?;
        for (path, contents) in &self.files {
            let target = home.path().join(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(target, contents)?;
        }

        let pty = native_pty_system()
            .openpty(PtySize {
                rows: self.rows,
                cols: self.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| pty_error("openpty", error))?;
        let mut cmd = CommandBuilder::new(binary);
        cmd.args(&self.args);
        cmd.env_clear();
        cmd.env("HOME", home.path());
        // portable-pty may inherit the account shell independently of env_clear.
        // Leave detection to the fixture PATH unless the test specifies SHELL.
        cmd.env("SHELL", "");
        // Most tests exercise an established session. First-run tests override this.
        cmd.env("ZDECK_NO_SETUP", "1");
        cmd.env("PATH", std::env::var_os("PATH").unwrap_or_default());
        cmd.env("TERM", "xterm-256color");
        cmd.env("LANG", "C.UTF-8");
        cmd.env("USER", std::env::var_os("USER").unwrap_or_default());
        cmd.env("XDG_CONFIG_HOME", &config);
        cmd.env("XDG_RUNTIME_DIR", &runtime);
        cmd.env("GIT_CONFIG_NOSYSTEM", "1");
        if let Some(zdotdir) = &self.zdotdir {
            cmd.env("ZDOTDIR", home.path().join(zdotdir));
        }
        for (key, value) in &self.env {
            cmd.env(key, value);
        }
        let cwd = self
            .cwd
            .as_ref()
            .map_or_else(|| home.path().to_path_buf(), |dir| home.path().join(dir));
        cmd.cwd(cwd);
        let child = pty
            .slave
            .spawn_command(cmd)
            .map_err(|error| pty_error("spawn zdeck", error))?;
        drop(pty.slave);

        let reader = pty
            .master
            .try_clone_reader()
            .map_err(|error| pty_error("clone reader", error))?;
        let writer: SharedWriter = Arc::new(Mutex::new(
            pty.master
                .take_writer()
                .map_err(|error| pty_error("take writer", error))?,
        ));
        let terminal = Arc::new(Mutex::new(Terminal::new(
            self.rows,
            self.cols,
            self.answer_cpr,
        )));
        let pump = spawn_pump(reader, Arc::clone(&terminal), Arc::clone(&writer))?;
        Ok(Session {
            child,
            master: pty.master,
            writer,
            terminal,
            pump: Some(pump),
            prompt_suffix: self.prompt_suffix,
            exit_code: None,
            home,
        })
    }
}

/// Restricts `path` to its owner, as `XDG_RUNTIME_DIR` requires.
fn set_private(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

/// Reads the outer PTY master into the emulator and answers cursor position queries.
fn spawn_pump(
    mut reader: Box<dyn Read + Send>,
    terminal: Arc<Mutex<Terminal>>,
    writer: SharedWriter,
) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("zdeck-e2e-pump".to_owned())
        .spawn(move || {
            let mut buf = vec![0_u8; READ_CHUNK];
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let chunk = buf.get(..n).unwrap_or_default();
                let replies = lock(&terminal).feed(chunk);
                if !replies.is_empty() {
                    let mut out = lock(&writer);
                    for reply in replies {
                        // A failed reply means the child is gone; EOF follows.
                        let _ = out.write_all(&reply);
                    }
                    let _ = out.flush();
                }
            }
        })
}

/// A running `zdeck` process attached to an outer PTY and a `vt100` emulator.
pub struct Session {
    child: Box<dyn Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
    writer: SharedWriter,
    terminal: Arc<Mutex<Terminal>>,
    pump: Option<JoinHandle<()>>,
    prompt_suffix: String,
    exit_code: Option<i32>,
    home: TempDir,
}

impl Session {
    /// Starts configuring a session.
    #[must_use]
    pub fn builder() -> SessionBuilder {
        SessionBuilder::default()
    }

    /// The isolated temporary `$HOME` (also the initial working directory).
    #[must_use]
    pub fn home(&self) -> &Path {
        self.home.path()
    }

    /// The visible outer screen as plain text, one line per row.
    #[must_use]
    pub fn screen_text(&self) -> String {
        lock(&self.terminal).parser.screen().contents()
    }

    /// The visible rows, right-trimmed.
    #[must_use]
    pub fn screen_rows(&self) -> Vec<String> {
        let term = lock(&self.terminal);
        let (_, cols) = term.parser.screen().size();
        term.parser
            .screen()
            .rows(0, cols)
            .map(|row| row.trim_end().to_owned())
            .collect()
    }

    /// The last scrollback lines followed by the visible screen, right-trimmed.
    ///
    /// `vt100` 0.15 can only page back one screen height: a scrollback offset larger
    /// than the row count underflows inside `Grid::visible_rows`. So this returns at
    /// most one screen of scrollback above the visible rows.
    #[must_use]
    pub fn history_text(&self) -> String {
        history_of(&self.terminal)
    }

    /// The foreground color of the visible cell at zero-based `(row, col)`, or
    /// `None` outside the screen.
    #[must_use]
    pub fn fg_color_at(&self, row: u16, col: u16) -> Option<vt100::Color> {
        lock(&self.terminal)
            .parser
            .screen()
            .cell(row, col)
            .map(vt100::Cell::fgcolor)
    }

    /// The cursor position as zero-based `(row, col)`.
    #[must_use]
    pub fn cursor_position(&self) -> (u16, u16) {
        lock(&self.terminal).parser.screen().cursor_position()
    }

    /// Whether the outer emulator is currently on the alternate screen.
    #[must_use]
    pub fn alternate_screen(&self) -> bool {
        lock(&self.terminal).parser.screen().alternate_screen()
    }

    /// Every byte `zdeck` has written to the outer PTY so far.
    #[must_use]
    pub fn raw_output(&self) -> Vec<u8> {
        lock(&self.terminal).raw.clone()
    }

    /// Number of raw output bytes so far, usable as a mark for [`Self::raw_since`].
    #[must_use]
    pub fn raw_len(&self) -> usize {
        lock(&self.terminal).raw.len()
    }

    /// Raw output bytes written after `mark`.
    #[must_use]
    pub fn raw_since(&self, mark: usize) -> Vec<u8> {
        lock(&self.terminal)
            .raw
            .get(mark..)
            .map(<[u8]>::to_vec)
            .unwrap_or_default()
    }

    /// Number of `CSI 6n` queries the emulator has answered.
    #[must_use]
    pub fn cpr_answered(&self) -> usize {
        lock(&self.terminal).cpr_answered
    }

    /// Number of `CSI 6n` queries `zdeck` has sent, answered or not.
    #[must_use]
    pub fn cpr_seen(&self) -> usize {
        lock(&self.terminal).cpr_seen
    }

    /// The process ID of the `zdeck` child, while it is known.
    #[must_use]
    pub fn child_pid(&self) -> Option<u32> {
        self.child.process_id()
    }

    /// Sends `signal` (a `kill(1)` name such as `TERM`) to the `zdeck` child.
    ///
    /// # Errors
    /// Returns an error when the PID is unknown or `kill` fails.
    pub fn send_signal(&self, signal: &str) -> Result<(), E2eError> {
        let pid = self
            .child_pid()
            .ok_or_else(|| pty_error("send_signal", "zdeck PID unknown"))?;
        let status = Command::new("kill")
            .arg(format!("-{signal}"))
            .arg(pid.to_string())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(pty_error(
                "send_signal",
                format!("kill -{signal} {pid}: {status}"),
            ))
        }
    }

    /// Sends `SIGTERM` to the `zdeck` child.
    ///
    /// # Errors
    /// Returns an error when the PID is unknown or `kill` fails.
    pub fn send_sigterm(&self) -> Result<(), E2eError> {
        self.send_signal("TERM")
    }

    /// Writes raw input bytes, as if typed into the outer terminal.
    ///
    /// # Errors
    /// Returns an error when the PTY write fails.
    pub fn send_bytes(&self, bytes: &[u8]) -> Result<(), E2eError> {
        let mut out = lock(&self.writer);
        out.write_all(bytes)?;
        out.flush()?;
        drop(out);
        Ok(())
    }

    /// Types `line` and presses Enter (`\r`).
    ///
    /// # Errors
    /// Returns an error when the PTY write fails.
    pub fn send_line(&self, line: &str) -> Result<(), E2eError> {
        let mut bytes = line.as_bytes().to_vec();
        bytes.push(b'\r');
        self.send_bytes(&bytes)
    }

    /// Resizes the outer PTY and the emulator; the kernel delivers `SIGWINCH`.
    ///
    /// # Errors
    /// Returns an error when the PTY resize fails.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), E2eError> {
        lock(&self.terminal).parser.set_size(rows, cols);
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| pty_error("resize", error))
    }

    /// Polls `check` against the session until it holds or `timeout` passes.
    ///
    /// # Errors
    /// Returns [`E2eError::Timeout`] with a screen dump when the deadline passes.
    pub fn wait_until(
        &self,
        what: &str,
        timeout: Duration,
        mut check: impl FnMut(&Self) -> bool,
    ) -> Result<(), E2eError> {
        let deadline = Instant::now().checked_add(timeout);
        loop {
            if check(self) {
                return Ok(());
            }
            if deadline.is_none_or(|at| Instant::now() >= at) {
                return Err(E2eError::Timeout {
                    what: what.to_owned(),
                    screen: self.history_text(),
                });
            }
            thread::sleep(POLL);
        }
    }

    /// Waits until the visible screen contains `needle`.
    ///
    /// # Errors
    /// Returns [`E2eError::Timeout`] with a screen dump when the deadline passes.
    pub fn wait_for_screen_contains(
        &self,
        needle: &str,
        timeout: Duration,
    ) -> Result<(), E2eError> {
        self.wait_until(&format!("screen to contain {needle:?}"), timeout, |s| {
            s.screen_text().contains(needle)
        })
    }

    /// Waits until the visible screen no longer contains `needle`.
    ///
    /// # Errors
    /// Returns [`E2eError::Timeout`] with a screen dump when the deadline passes.
    pub fn wait_for_screen_lacks(&self, needle: &str, timeout: Duration) -> Result<(), E2eError> {
        self.wait_until(&format!("screen to lose {needle:?}"), timeout, |s| {
            !s.screen_text().contains(needle)
        })
    }

    /// Waits until scrollback plus screen contain `needle`.
    ///
    /// # Errors
    /// Returns [`E2eError::Timeout`] with a screen dump when the deadline passes.
    pub fn wait_for_history_contains(
        &self,
        needle: &str,
        timeout: Duration,
    ) -> Result<(), E2eError> {
        self.wait_until(&format!("history to contain {needle:?}"), timeout, |s| {
            s.history_text().contains(needle)
        })
    }

    /// Waits until the raw output after `mark` contains `needle`.
    ///
    /// # Errors
    /// Returns [`E2eError::Timeout`] with a screen dump when the deadline passes.
    pub fn wait_for_raw_since(
        &self,
        mark: usize,
        needle: &[u8],
        timeout: Duration,
    ) -> Result<(), E2eError> {
        let what = format!(
            "raw output to contain {:?}",
            String::from_utf8_lossy(needle)
        );
        self.wait_until(&what, timeout, |s| {
            find(&s.raw_since(mark), needle).is_some()
        })
    }

    /// The number of rows whose text ends with the prompt suffix.
    #[must_use]
    pub fn prompt_count(&self) -> usize {
        let suffix = self.prompt_suffix.trim_end();
        self.history_text()
            .lines()
            .filter(|line| line.ends_with(suffix))
            .count()
    }

    /// Waits until the cursor sits right after an idle prompt with an empty buffer.
    ///
    /// # Errors
    /// Returns [`E2eError::Timeout`] with a screen dump when the deadline passes.
    pub fn wait_for_prompt(&self, timeout: Duration) -> Result<(), E2eError> {
        let suffix = self.prompt_suffix.clone();
        self.wait_until("an idle prompt", timeout, |s| s.cursor_after(&suffix))
    }

    /// Whether the text left of the cursor on its row ends with `text`.
    #[must_use]
    pub fn cursor_after(&self, text: &str) -> bool {
        let (row, col) = self.cursor_position();
        let rows = self.screen_rows();
        rows.get(usize::from(row)).is_some_and(|line| {
            let left: String = line.chars().take(usize::from(col)).collect();
            let padded = format!("{left:<width$}", width = usize::from(col));
            padded.ends_with(text) || left.trim_end().ends_with(text.trim_end())
        })
    }

    /// The exit code, if `zdeck` has exited.
    ///
    /// # Errors
    /// Returns an error when polling the child fails.
    pub fn try_exit_code(&mut self) -> Result<Option<i32>, E2eError> {
        if self.exit_code.is_none() {
            let status = self
                .child
                .try_wait()
                .map_err(|error| pty_error("try_wait", error))?;
            self.exit_code = status.map(|status| i32::try_from(status.exit_code()).unwrap_or(-1));
        }
        Ok(self.exit_code)
    }

    /// Waits for `zdeck` to exit and returns its exit code.
    ///
    /// # Errors
    /// Returns [`E2eError::Timeout`] when `zdeck` is still running at the deadline.
    pub fn wait_exit(&mut self, timeout: Duration) -> Result<i32, E2eError> {
        let deadline = Instant::now().checked_add(timeout);
        loop {
            if let Some(code) = self.try_exit_code()? {
                return Ok(code);
            }
            if deadline.is_none_or(|at| Instant::now() >= at) {
                return Err(E2eError::Timeout {
                    what: "zdeck to exit".to_owned(),
                    screen: self.history_text(),
                });
            }
            thread::sleep(POLL);
        }
    }

    /// Kills `zdeck` if it is still running and reaps it.
    pub fn ensure_reaped(&mut self) {
        if matches!(self.try_exit_code(), Ok(None)) {
            // Best effort: the child may exit between the poll and the kill.
            let _ = self.child.kill();
            if let Ok(status) = self.child.wait() {
                self.exit_code = Some(i32::try_from(status.exit_code()).unwrap_or(-1));
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.ensure_reaped();
        // The pump ends at EOF once every slave handle is closed; do not block on it
        // when a grandchild still holds the slave open.
        if let Some(pump) = self.pump.take()
            && pump.is_finished()
        {
            let _ = pump.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_split_cursor_queries_with_parser_cursor() {
        let mut term = Terminal::new(5, 20, true);
        assert_eq!(term.feed(b"ab\x1b["), Vec::<Vec<u8>>::new());
        assert_eq!(term.feed(b"6nxyz"), vec![b"\x1b[1;3R".to_vec()]);
        assert_eq!(term.parser.screen().contents(), "abxyz");
        assert_eq!(
            term.feed(b"\r\nq\x1b[6n\x1b[6n"),
            vec![b"\x1b[2;2R".to_vec(), b"\x1b[2;2R".to_vec()]
        );
        assert_eq!(term.cpr_answered, 3);
    }

    #[test]
    fn disabled_cpr_counts_queries_without_replying() {
        let mut term = Terminal::new(5, 20, false);
        assert_eq!(term.feed(b"ab\x1b[6ncd\x1b["), Vec::<Vec<u8>>::new());
        assert_eq!(term.feed(b"6n"), Vec::<Vec<u8>>::new());
        assert_eq!(term.parser.screen().contents(), "abcd");
        assert_eq!((term.cpr_seen, term.cpr_answered), (2, 0));
    }

    #[test]
    fn history_survives_scrollback_deeper_than_the_screen() {
        let terminal = Arc::new(Mutex::new(Terminal::new(3, 10, true)));
        let mut text = Vec::new();
        for n in 0..20 {
            text.extend_from_slice(format!("line{n}\r\n").as_bytes());
        }
        let _ = lock(&terminal).feed(&text);
        let history = history_of(&terminal);
        assert_eq!(history, "line15\nline16\nline17\nline18\nline19\n");
    }

    #[test]
    fn partial_suffix_matches_query_prefixes() {
        assert_eq!(partial_suffix(b"abc\x1b", CPR_QUERY), 1);
        assert_eq!(partial_suffix(b"abc\x1b[6", CPR_QUERY), 3);
        assert_eq!(partial_suffix(b"abc", CPR_QUERY), 0);
        assert_eq!(partial_suffix(b"", CPR_QUERY), 0);
    }
}
