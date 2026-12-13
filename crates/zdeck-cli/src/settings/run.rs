//! Terminal setup and the event loop driving the settings screen.
//!
//! The screen runs on the alternate screen in raw mode. [`TerminalGuard`]
//! restores the terminal attributes and [`AltScreen`] leaves the alternate
//! screen on every exit path, including errors and panics that unwind.

use std::collections::HashMap;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use ratatui::Terminal;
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
/// Read size for the stdin thread.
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
    let shown_path = display_path(&path);
    let env = ThemeEnv::detect(false);

    let (tx, rx) = mpsc::channel::<Msg>();
    let guard = TerminalGuard::enter_raw_mode()?;
    let (signal_tx, signal_rx) = mpsc::channel::<SignalKind>();
    let _signals = SignalBridge::start(signal_tx)?;
    forward_signals(signal_rx, tx.clone())?;
    spawn_stdin(tx)?;
    let screen = AltScreen::enter()?;
    let result = event_loop(&rx, &mut model, &path, &shown_path, env);
    drop(screen);
    drop(guard);
    result?;
    Ok(model.exit_message())
}

/// Reads input, updates the model, and redraws until the model asks to quit.
fn event_loop(
    rx: &Receiver<Msg>,
    model: &mut Model,
    path: &Path,
    shown_path: &str,
    env: ThemeEnv,
) -> io::Result<()> {
    let mut themes = ThemeCache::new(env);
    let mut decoder = InputDecoder::new();
    let mut terminal = new_terminal()?;
    let mut esc_armed = false;
    loop {
        let theme = themes.get(&model.values().theme, model.values().icons);
        terminal.draw(|frame| {
            view::render(
                frame,
                model,
                ViewContext {
                    theme: &theme,
                    config_path: shown_path,
                },
            );
        })?;
        let msg = if esc_armed {
            match rx.recv_timeout(ESC_TIMEOUT) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => Some(Msg::Closed),
            }
        } else {
            Some(rx.recv().unwrap_or(Msg::Closed))
        };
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
            let command = match event {
                InputEvent::Key(key) => model.handle_key(key),
                InputEvent::Paste(text) => {
                    model.paste(&text);
                    Command::None
                }
                _ => Command::None,
            };
            match command {
                Command::None => {}
                Command::Quit => return Ok(()),
                Command::Save(updates) => {
                    let result = save_config_updates(path, &updates)
                        .map(|_| display_path(path))
                        .map_err(|err| err.to_string());
                    model.on_saved(result);
                }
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

/// Forwards signals into the settings loop.
fn forward_signals(rx: Receiver<SignalKind>, tx: Sender<Msg>) -> io::Result<()> {
    std::thread::Builder::new()
        .name("zdeck-settings-signals".to_owned())
        .spawn(move || {
            for kind in rx {
                if tx.send(Msg::Signal(kind)).is_err() {
                    break;
                }
            }
        })
        .map(drop)
}

/// Reads stdin on a thread so the loop can wait with a timeout.
fn spawn_stdin(tx: Sender<Msg>) -> io::Result<()> {
    std::thread::Builder::new()
        .name("zdeck-settings-stdin".to_owned())
        .spawn(move || {
            let mut stdin = io::stdin();
            let mut buf = vec![0_u8; READ_CHUNK];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        let _ = tx.send(Msg::Closed);
                        return;
                    }
                    Ok(read) => {
                        let chunk = buf.get(..read).unwrap_or_default().to_vec();
                        if tx.send(Msg::Stdin(chunk)).is_err() {
                            return;
                        }
                    }
                }
            }
        })
        .map(drop)
}

/// Shortens `path` with `~` when it lives under `$HOME`.
fn display_path(path: &Path) -> String {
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
