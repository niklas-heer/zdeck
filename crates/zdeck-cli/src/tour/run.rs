//! Terminal setup and the event loop driving `zdeck tour`.
//!
//! The tour runs on the alternate screen in raw mode. [`TerminalGuard`]
//! restores the terminal attributes and [`AltScreen`] leaves the alternate
//! screen on every exit path, including errors and panics that unwind.
//! Without an interactive terminal, the tour prints a plain-text guide.

use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use ratatui::Terminal;
use zdeck_core::input::InputDecoder;
use zdeck_core::tour::{Lesson, Tour, TourOutcome, plain_guide};
use zdeck_core::{CursorPos, InputEvent, SignalKind, Size};
use zdeck_pty::guard::TerminalGuard;
use zdeck_pty::signals::SignalBridge;
use zdeck_tui::Theme;
use zdeck_tui::backend::DeckBackend;

use super::view;
use crate::config::{FileConfig, ThemeEnv};

/// Enter the alternate screen, hide the cursor, and enable bracketed paste.
const ENTER_SCREEN: &[u8] = b"\x1b[?1049h\x1b[?25l\x1b[?2004h\x1b[2J";
/// Undo [`ENTER_SCREEN`] and reset SGR.
const LEAVE_SCREEN: &[u8] = b"\x1b[0m\x1b[?2004l\x1b[?25h\x1b[?1049l";
/// How long a lone `Esc` waits for the rest of an escape sequence.
const ESC_TIMEOUT: Duration = Duration::from_millis(25);
/// Read size for the stdin thread.
const READ_CHUNK: usize = 4096;

/// Input to the tour loop.
enum Msg {
    /// Raw bytes from stdin.
    Stdin(Vec<u8>),
    /// A forwarded signal.
    Signal(SignalKind),
    /// Stdin reached EOF or failed.
    Closed,
}

/// How the interactive tour ended.
struct Ending {
    finished: bool,
    step: usize,
    total: usize,
    practiced: usize,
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

/// Runs the tour, or prints the plain-text guide without a terminal.
pub fn run() -> ExitCode {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        print!("{}", plain_guide());
        return ExitCode::SUCCESS;
    }
    match run_interactive() {
        Ok(ending) => {
            println!("{}", farewell(&ending));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("zdeck tour: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The line printed after the alternate screen closes.
fn farewell(ending: &Ending) -> String {
    if ending.finished {
        format!(
            "zdeck tour: done. You practiced {} of {} lessons. Start `zdeck` and press Alt-T \
             in a project to try it for real.",
            ending.practiced,
            Lesson::ALL.len()
        )
    } else {
        format!(
            "zdeck tour: stopped at step {} of {}. Run `zdeck tour` to start again.",
            ending.step, ending.total
        )
    }
}

fn run_interactive() -> io::Result<Ending> {
    let (file_config, _) = FileConfig::load_default();
    let theme = file_config.session_theme(ThemeEnv::detect(file_config.nerd_font_icons()));
    let mut tour = Tour::new(&editor_from_env());

    let (tx, rx) = mpsc::channel::<Msg>();
    let guard = TerminalGuard::enter_raw_mode()?;
    let (signal_tx, signal_rx) = mpsc::channel::<SignalKind>();
    let _signals = SignalBridge::start(signal_tx)?;
    forward_signals(signal_rx, tx.clone())?;
    spawn_stdin(tx)?;
    let screen = AltScreen::enter()?;
    let result = event_loop(&rx, &mut tour, &theme);
    drop(screen);
    drop(guard);
    let finished = result?;
    let (step, total) = tour.progress();
    Ok(Ending {
        finished,
        step,
        total,
        practiced: tour.practiced().len(),
    })
}

/// `VISUAL`, then `EDITOR`, as zdeck reads them for `Ctrl-E`.
fn editor_from_env() -> String {
    ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|value| value.to_string_lossy().into_owned())
        .find(|value| !value.trim().is_empty())
        .unwrap_or_default()
}

/// Reads input, updates the tour, and redraws until it exits.
///
/// Returns whether the learner reached the summary.
fn event_loop(rx: &Receiver<Msg>, tour: &mut Tour, theme: &Theme) -> io::Result<bool> {
    let mut decoder = InputDecoder::new();
    let mut terminal = new_terminal()?;
    let mut esc_armed = false;
    loop {
        terminal.draw(|frame| view::render(frame, tour, theme))?;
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
            Some(Msg::Signal(_) | Msg::Closed) => return Ok(false),
        };
        if output.arm_esc_timer {
            esc_armed = true;
        } else if output.cancel_esc_timer || timed_out {
            esc_armed = false;
        }
        for event in output.events {
            match event {
                InputEvent::Key(key) => {
                    if let TourOutcome::Exit { finished } = tour.handle_key(key) {
                        return Ok(finished);
                    }
                }
                InputEvent::Paste(text) => tour.handle_paste(&text),
                _ => {}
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

/// Forwards signals into the tour loop.
fn forward_signals(rx: Receiver<SignalKind>, tx: Sender<Msg>) -> io::Result<()> {
    std::thread::Builder::new()
        .name("zdeck-tour-signals".to_owned())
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
        .name("zdeck-tour-stdin".to_owned())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn farewell_names_progress() {
        let done = farewell(&Ending {
            finished: true,
            step: 13,
            total: 13,
            practiced: 3,
        });
        assert!(done.contains("3 of 4"), "{done}");
        let early = farewell(&Ending {
            finished: false,
            step: 5,
            total: 13,
            practiced: 1,
        });
        assert!(early.contains("step 5 of 13"), "{early}");
    }
}
