//! Terminal setup and the event loop driving the settings screen.
//!
//! The screen runs on the alternate screen in raw mode. [`TerminalGuard`]
//! restores the terminal attributes and [`AltScreen`] leaves the alternate
//! screen on every exit path, including errors and panics that unwind.

use std::collections::HashMap;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use ratatui::{Frame, Terminal};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use zdeck_core::input::InputDecoder;
use zdeck_core::{CursorPos, InputEvent, SignalKind, Size};
use zdeck_pty::guard::TerminalGuard;
use zdeck_pty::signals::SignalBridge;
use zdeck_tui::Theme;
use zdeck_tui::backend::DeckBackend;

use super::model::{Command, Model, ThemeChoice};
use super::view::{self, ViewContext};
use crate::config::{self, FileConfig, ThemeEnv, build_theme};
use crate::config_write::save_config_updates;

/// Enter the alternate screen, hide the cursor, and enable bracketed paste.
const ENTER_SCREEN: &[u8] = b"\x1b[?1049h\x1b[?25l\x1b[?2004h\x1b[2J";
/// Undo [`ENTER_SCREEN`] and reset SGR.
const LEAVE_SCREEN: &[u8] = b"\x1b[0m\x1b[?2004l\x1b[?25h\x1b[?1049l";
/// How long a lone `Esc` waits for the rest of an escape sequence.
const ESC_TIMEOUT: Duration = Duration::from_millis(25);
/// Maximum bytes decoded per read.
const READ_CHUNK: usize = 4096;

/// Input to the settings loop.
enum Msg {
    /// Raw bytes from stdin.
    Stdin(Vec<u8>),
    /// A forwarded signal.
    Signal(SignalKind),
    /// Stdin reached EOF or failed.
    Closed,
}

/// Leaves the alternate screen when dropped.
struct AltScreen;

impl AltScreen {
    fn enter() -> io::Result<Self> {
        write_stdout(ENTER_SCREEN)?;
        Ok(Self)
    }
}

impl Drop for AltScreen {
    fn drop(&mut self) {
        // Best effort: the terminal itself may be what failed.
        let _ = write_stdout(LEAVE_SCREEN);
    }
}

fn write_stdout(bytes: &[u8]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(bytes)?;
    out.flush()
}

/// Runs the interactive settings screen for the config at `config_path` (or the
/// default location).
pub fn run(config_path: Option<PathBuf>) -> ExitCode {
    match run_inner(config_path) {
        Ok(message) => {
            if let Some(message) = message {
                println!("{message}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("zdeck settings: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_inner(config_path: Option<PathBuf>) -> io::Result<Option<String>> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other(
            "needs an interactive terminal; edit config.toml directly when scripting",
        ));
    }
    let path = config_path
        .or_else(FileConfig::default_path)
        .ok_or_else(|| {
            io::Error::other(
                "cannot locate config.toml: set HOME or XDG_CONFIG_HOME, or pass --config",
            )
        })?;
    let path = if !path.exists() && path.with_extension("mr").exists() {
        path.with_extension("mr")
    } else {
        path
    };
    let (file_config, warning) = FileConfig::load_from(&path);
    let mut model = Model::new(
        &file_config,
        ThemeChoice::catalog(config::omarchy_available()),
    );
    if let Some(warning) = warning {
        model.warn(format!("{warning}; saving is disabled until it is fixed"));
    }
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mr"))
    {
        model.warn(
            "Morrow configuration is read-only here. Edit the .mr file to save changes.".into(),
        );
    }
    let mut editor = Editor {
        model,
        shown_path: display_path(&path),
        path,
    };
    interact(&mut editor)?;
    Ok(editor.model.exit_message())
}

pub(super) trait Screen {
    fn model(&self) -> &Model;
    fn draw(&mut self, frame: &mut Frame<'_>, theme: &Theme);
    /// Return true to close the screen.
    fn event(&mut self, event: InputEvent, size: Size, theme: &Theme) -> bool;
}

struct Editor {
    model: Model,
    shown_path: String,
    path: PathBuf,
}

impl Screen for Editor {
    fn model(&self) -> &Model {
        &self.model
    }
    fn draw(&mut self, frame: &mut Frame<'_>, theme: &Theme) {
        view::render(
            frame,
            &self.model,
            ViewContext {
                theme,
                config_path: &self.shown_path,
            },
        );
    }
    fn event(&mut self, event: InputEvent, _size: Size, _theme: &Theme) -> bool {
        match event {
            InputEvent::Key(key) => match self.model.handle_key(key) {
                Command::None => {}
                Command::Quit => return true,
                Command::Save(updates) => {
                    let result = save_config_updates(&self.path, &updates)
                        .map(|_| self.shown_path.clone())
                        .map_err(|err| err.to_string());
                    self.model.on_saved(result);
                }
            },
            InputEvent::Paste(text) => self.model.paste(&text),
            _ => {}
        }
        false
    }
}

/// Read on this thread. When setup hands the terminal to the reactor, no
/// background reader can steal its first keystroke or hold the stdin lock.
fn next_message(rx: &Receiver<SignalKind>, esc: bool) -> io::Result<Option<Msg>> {
    let stdin = io::stdin();
    let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
    let interval = if esc {
        ESC_TIMEOUT
    } else {
        Duration::from_millis(80)
    };
    let timeout = Timespec::try_from(interval).map_err(io::Error::other)?;
    loop {
        if let Ok(signal) = rx.try_recv() {
            return Ok(Some(Msg::Signal(signal)));
        }
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) if esc => return Ok(None),
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
        let mut buf = vec![0; READ_CHUNK];
        match rustix::io::read(&stdin, &mut buf[..]) {
            Ok(0) => return Ok(Some(Msg::Closed)),
            Ok(read) => {
                buf.truncate(read);
                return Ok(Some(Msg::Stdin(buf)));
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

pub(super) fn interact(screen: &mut impl Screen) -> io::Result<()> {
    let (tx, rx) = mpsc::channel();
    let _signals = SignalBridge::start(tx)?;
    let _guard = TerminalGuard::enter_raw_mode()?;
    let _screen = AltScreen::enter()?;
    let mut themes = ThemeCache::new(crate::terminal::theme_env(Some(false)));
    let mut decoder = InputDecoder::new();
    let mut terminal = new_terminal()?;
    let mut esc_armed = false;
    loop {
        let values = screen.model().values();
        let theme = themes.get(&values.theme, values.icons);
        let frame = terminal.draw(|frame| screen.draw(frame, &theme))?;
        let size = Size::new(frame.area.width, frame.area.height);
        let msg = next_message(&rx, esc_armed)?;
        let timed_out = msg.is_none();
        let output = match msg {
            None => decoder.on_esc_timeout(),
            Some(Msg::Stdin(bytes)) => decoder.feed(&bytes),
            Some(Msg::Signal(SignalKind::SigWinch | SignalKind::SigCont)) => {
                terminal = new_terminal()?;
                continue;
            }
            Some(Msg::Signal(_) | Msg::Closed) => return Ok(()),
        };
        if output.arm_esc_timer {
            esc_armed = true;
        } else if output.cancel_esc_timer || timed_out {
            esc_armed = false;
        }
        for event in output.events {
            if screen.event(event, size, &theme) {
                return Ok(());
            }
        }
    }
}

/// Builds a full-screen terminal for the current window size.
fn new_terminal() -> io::Result<Terminal<DeckBackend<io::Stdout>>> {
    let size = TerminalGuard::query_size().unwrap_or_else(|_| Size::new(80, 24));
    let mut terminal = Terminal::new(DeckBackend::new(
        io::stdout(),
        size,
        CursorPos { row: 0, col: 0 },
    ))?;
    terminal.clear()?;
    terminal.hide_cursor()?;
    Ok(terminal)
}

/// Shortens `path` with `~` when it lives under `$HOME`.
pub(super) fn display_path(path: &Path) -> String {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf))
        .map_or_else(
            || path.display().to_string(),
            |rest| format!("~/{}", rest.display()),
        )
}

/// Resolved themes by name and icon setting, so cycling never re-reads files.
struct ThemeCache {
    env: ThemeEnv,
    themes: HashMap<(String, bool), Theme>,
}

impl ThemeCache {
    fn new(env: ThemeEnv) -> Self {
        Self {
            env,
            themes: HashMap::new(),
        }
    }

    fn get(&mut self, name: &str, nerd_font: bool) -> Theme {
        let env = self.env.with_nerd_font(nerd_font);
        self.themes
            .entry((name.to_owned(), nerd_font))
            .or_insert_with(|| {
                build_theme(name, env).unwrap_or_else(|_| env.finish(Theme::default_ansi()))
            })
            .clone()
    }
}
