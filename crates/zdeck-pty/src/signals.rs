//! Non-blocking OS signal forwarding (`SIGWINCH`, `SIGCONT`, `SIGTERM`, `SIGHUP`).

use std::io;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;

use signal_hook::consts::signal::{SIGCONT, SIGHUP, SIGTERM, SIGTSTP, SIGWINCH};
use signal_hook::iterator::{Handle, Signals};
use zdeck_core::SignalKind;

/// Signals forwarded by [`SignalBridge`].
pub const FORWARDED_SIGNALS: [i32; 4] = [SIGWINCH, SIGCONT, SIGTERM, SIGHUP];

/// Maps a raw signal number to the core [`SignalKind`], if it is one `zdeck` handles.
#[must_use]
pub const fn signal_kind(signal: i32) -> Option<SignalKind> {
    match signal {
        SIGWINCH => Some(SignalKind::SigWinch),
        SIGCONT => Some(SignalKind::SigCont),
        SIGTERM => Some(SignalKind::SigTerm),
        SIGHUP => Some(SignalKind::SigHup),
        _ => None,
    }
}

/// Subscribes to outer terminal and termination signals and forwards them into a channel.
///
/// A background thread receives signals and sends the matching [`SignalKind`]. Dropping the
/// bridge closes the signal iterator and joins the thread. The thread also stops on its own
/// once the receiving side of the channel is dropped and another signal arrives.
#[derive(Debug)]
pub struct SignalBridge {
    handle: Handle,
    thread: Option<JoinHandle<()>>,
}

impl SignalBridge {
    /// Registers signal handlers and starts forwarding events.
    ///
    /// # Errors
    /// Returns an `io::Error` if OS signal registration or thread creation fails.
    pub fn start(tx: Sender<SignalKind>) -> io::Result<Self> {
        let mut signals = Signals::new(FORWARDED_SIGNALS)?;
        let handle = signals.handle();
        let spawned = std::thread::Builder::new()
            .name("zdeck-signals".into())
            .spawn(move || {
                for signal in signals.forever() {
                    if let Some(kind) = signal_kind(signal)
                        && tx.send(kind).is_err()
                    {
                        break;
                    }
                }
            });
        match spawned {
            Ok(thread) => Ok(Self {
                handle,
                thread: Some(thread),
            }),
            Err(error) => {
                handle.close();
                Err(error)
            }
        }
    }
}

impl Drop for SignalBridge {
    fn drop(&mut self) {
        self.handle.close();
        if let Some(thread) = self.thread.take() {
            // A panicked forwarder thread has nothing left to clean up.
            let _ = thread.join();
        }
    }
}

/// Installs a handler for `SIGTSTP` so an outer `SIGTSTP` never suspends `zdeck` itself.
///
/// Raw mode already disables `ISIG`, so `Ctrl-Z` reaches Zsh as a byte. This covers
/// `SIGTSTP` sent explicitly (for example `kill -TSTP`). The handler stays installed for the
/// rest of the process lifetime; calling this more than once is harmless.
///
/// # Errors
/// Returns an `io::Error` if the handler cannot be registered.
pub fn ignore_sigtstp() -> io::Result<()> {
    signal_hook::flag::register(SIGTSTP, Arc::new(AtomicBool::new(false))).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn maps_forwarded_signals() {
        assert_eq!(signal_kind(SIGWINCH), Some(SignalKind::SigWinch));
        assert_eq!(signal_kind(SIGCONT), Some(SignalKind::SigCont));
        assert_eq!(signal_kind(SIGTERM), Some(SignalKind::SigTerm));
        assert_eq!(signal_kind(SIGHUP), Some(SignalKind::SigHup));
        assert_eq!(signal_kind(SIGTSTP), None);
    }

    #[test]
    fn forwards_sigwinch_and_shuts_down() {
        let (tx, rx) = mpsc::channel();
        let bridge = SignalBridge::start(tx).unwrap();
        signal_hook::low_level::raise(SIGWINCH).unwrap();
        let kind = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(kind, SignalKind::SigWinch);
        drop(bridge);
        // The forwarder thread is joined and its sender dropped.
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn sigtstp_does_not_stop_process() {
        ignore_sigtstp().unwrap();
        ignore_sigtstp().unwrap();
        signal_hook::low_level::raise(SIGTSTP).unwrap();
        // Reaching this line means the test process was not suspended.
    }
}
