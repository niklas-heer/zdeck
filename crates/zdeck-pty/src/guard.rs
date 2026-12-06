//! Idempotent raw-mode terminal guard restoring outer termios on drop, panic, or signal.
//!
//! The original terminal attributes live in a process-wide slot. Whichever path runs first
//! (the guard's `Drop`, the chained panic hook, or an explicit
//! [`TerminalGuard::restore_saved`] call from a signal path) takes the saved state and
//! restores it; every later call finds the slot empty and does nothing.

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::{Mutex, MutexGuard, Once, PoisonError};

use rustix::termios::{OptionalActions, Termios, tcgetattr, tcgetwinsize, tcsetattr};
use zdeck_core::Size;

/// Terminal attributes captured before entering raw mode, plus the terminal to restore.
struct Saved {
    fd: OwnedFd,
    termios: Termios,
}

/// Process-wide saved terminal state; `Some` while raw mode is in effect.
static SAVED: Mutex<Option<Saved>> = Mutex::new(None);

/// Ensures the restoring panic hook is chained in exactly once.
static PANIC_HOOK: Once = Once::new();

fn saved_slot() -> MutexGuard<'static, Option<Saved>> {
    SAVED.lock().unwrap_or_else(PoisonError::into_inner)
}

fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // Restore first so the panic message lands on a sane terminal.
            let _ = TerminalGuard::restore_saved();
            previous(info);
        }));
    });
}

fn raw_from(original: &Termios) -> Termios {
    let mut raw = original.clone();
    raw.make_raw();
    raw
}

fn size_from_fd(fd: impl AsFd) -> io::Result<Size> {
    let winsize = tcgetwinsize(fd)?;
    Ok(Size::new(winsize.ws_col, winsize.ws_row))
}

/// Restores outer terminal attributes when dropped.
///
/// Only one guard may hold raw mode at a time, because the saved state is process-wide.
#[derive(Debug)]
pub struct TerminalGuard {
    fd: OwnedFd,
    active: bool,
}

impl TerminalGuard {
    /// Enters raw mode on stdin and returns a guard that restores original termios on drop.
    ///
    /// # Errors
    /// Returns an `io::Error` if stdin is not a TTY, termios fails, or another guard is
    /// already active (`AlreadyExists`).
    pub fn enter_raw_mode() -> io::Result<Self> {
        Self::enter_raw_mode_on(io::stdin())
    }

    /// Enters raw mode on the given terminal and returns a guard that restores it on drop.
    ///
    /// The descriptor is duplicated, so the caller keeps ownership of `terminal`.
    ///
    /// # Errors
    /// Returns an `io::Error` if `terminal` is not a TTY, termios fails, or another guard is
    /// already active (`AlreadyExists`).
    pub fn enter_raw_mode_on(terminal: impl AsFd) -> io::Result<Self> {
        let fd = terminal.as_fd().try_clone_to_owned()?;
        install_panic_hook();

        let mut slot = saved_slot();
        if slot.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "raw mode is already active",
            ));
        }
        let original = tcgetattr(&fd)?;
        let saved_fd = fd.try_clone()?;
        tcsetattr(&fd, OptionalActions::Now, &raw_from(&original))?;
        *slot = Some(Saved {
            fd: saved_fd,
            termios: original,
        });
        drop(slot);

        Ok(Self { fd, active: true })
    }

    /// Returns whether this guard currently holds the terminal in raw mode.
    ///
    /// This reflects the guard's own `restore`/`reenter_raw_mode` calls; a global
    /// [`TerminalGuard::restore_saved`] does not clear it, but leaves `Drop` harmless.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Re-applies raw mode, for example after `SIGCONT` when a job-control shell may have
    /// reset the terminal.
    ///
    /// If the saved state was already restored, the current attributes are captured again
    /// as the new original before switching to raw mode.
    ///
    /// # Errors
    /// Returns an `io::Error` if termios fails.
    pub fn reenter_raw_mode(&mut self) -> io::Result<()> {
        let mut slot = saved_slot();
        let raw = if let Some(saved) = slot.as_ref() {
            raw_from(&saved.termios)
        } else {
            let original = tcgetattr(&self.fd)?;
            let raw = raw_from(&original);
            *slot = Some(Saved {
                fd: self.fd.try_clone()?,
                termios: original,
            });
            raw
        };
        tcsetattr(&self.fd, OptionalActions::Now, &raw)?;
        drop(slot);
        self.active = true;
        Ok(())
    }

    /// Restores the original attributes now; later restores and `Drop` become no-ops.
    ///
    /// # Errors
    /// Returns an `io::Error` if termios fails.
    pub fn restore(&mut self) -> io::Result<()> {
        self.active = false;
        Self::restore_saved().map(|_| ())
    }

    /// Restores the saved original terminal attributes, if any are pending.
    ///
    /// Safe to call from any path (panic hook, signal handling thread, shutdown) any number
    /// of times. Returns `true` when this call performed the restoration.
    ///
    /// # Errors
    /// Returns an `io::Error` if termios fails.
    pub fn restore_saved() -> io::Result<bool> {
        let taken = saved_slot().take();
        match taken {
            Some(saved) => {
                tcsetattr(&saved.fd, OptionalActions::Now, &saved.termios)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Queries the current size of the terminal on stdin.
    ///
    /// # Errors
    /// Returns an `io::Error` if stdin is not a TTY.
    pub fn query_size() -> io::Result<Size> {
        size_from_fd(io::stdin())
    }

    /// Queries the current size of the given terminal.
    ///
    /// # Errors
    /// Returns an `io::Error` if `terminal` is not a TTY.
    pub fn query_size_of(terminal: impl AsFd) -> io::Result<Size> {
        size_from_fd(terminal)
    }

    /// Queries the current size of the terminal this guard controls.
    ///
    /// # Errors
    /// Returns an `io::Error` if termios fails.
    pub fn size(&self) -> io::Result<Size> {
        size_from_fd(&self.fd)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            let _ = Self::restore_saved();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use portable_pty::{PtySize, native_pty_system};
    use rustix::fs::{Mode, OFlags};
    use rustix::termios::{InputModes, LocalModes};

    /// The saved state is process-wide, so guard tests must not overlap.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    struct Fixture {
        // Keep the master alive so the slave stays a usable terminal.
        _pair: portable_pty::PtyPair,
        slave: OwnedFd,
    }

    fn fixture() -> Fixture {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 30,
                cols: 100,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let name = pair.master.tty_name().unwrap();
        let slave = rustix::fs::open(
            &name,
            OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();
        Fixture { _pair: pair, slave }
    }

    fn assert_cooked(fd: &OwnedFd) {
        let t = tcgetattr(fd).unwrap();
        assert!(t.local_modes.contains(LocalModes::ICANON));
        assert!(t.local_modes.contains(LocalModes::ECHO));
        assert!(t.local_modes.contains(LocalModes::ISIG));
    }

    fn assert_raw(fd: &OwnedFd) {
        let t = tcgetattr(fd).unwrap();
        assert!(!t.local_modes.contains(LocalModes::ICANON));
        assert!(!t.local_modes.contains(LocalModes::ECHO));
        assert!(!t.local_modes.contains(LocalModes::ISIG));
        assert!(!t.input_modes.contains(InputModes::ICRNL));
    }

    fn assert_same(a: &Termios, b: &Termios) {
        assert_eq!(a.input_modes, b.input_modes);
        assert_eq!(a.output_modes, b.output_modes);
        assert_eq!(a.control_modes, b.control_modes);
        // BSD/macOS kernels transiently set PENDIN when restoring ICANON via tcsetattr.
        assert_eq!(
            a.local_modes.difference(LocalModes::PENDIN),
            b.local_modes.difference(LocalModes::PENDIN),
        );
    }

    #[test]
    fn raw_mode_enters_and_restores_on_drop() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let fx = fixture();
        let original = tcgetattr(&fx.slave).unwrap();
        assert_cooked(&fx.slave);

        let guard = TerminalGuard::enter_raw_mode_on(&fx.slave).unwrap();
        assert!(guard.is_active());
        assert_raw(&fx.slave);
        assert_eq!(guard.size().unwrap(), Size::new(100, 30));
        assert_eq!(
            TerminalGuard::query_size_of(&fx.slave).unwrap(),
            Size::new(100, 30)
        );

        drop(guard);
        assert_same(&tcgetattr(&fx.slave).unwrap(), &original);
        assert!(!TerminalGuard::restore_saved().unwrap());
    }

    #[test]
    fn restoration_is_idempotent_and_reentrant() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let fx = fixture();
        let original = tcgetattr(&fx.slave).unwrap();

        let mut guard = TerminalGuard::enter_raw_mode_on(&fx.slave).unwrap();
        let second = TerminalGuard::enter_raw_mode_on(&fx.slave).unwrap_err();
        assert_eq!(second.kind(), io::ErrorKind::AlreadyExists);

        assert!(TerminalGuard::restore_saved().unwrap());
        assert!(!TerminalGuard::restore_saved().unwrap());
        assert_same(&tcgetattr(&fx.slave).unwrap(), &original);

        // SIGCONT path: raw mode comes back and is restored again on drop.
        guard.reenter_raw_mode().unwrap();
        assert_raw(&fx.slave);
        guard.reenter_raw_mode().unwrap();
        assert_raw(&fx.slave);
        guard.restore().unwrap();
        assert!(!guard.is_active());
        assert_same(&tcgetattr(&fx.slave).unwrap(), &original);
        drop(guard);
        assert_same(&tcgetattr(&fx.slave).unwrap(), &original);
    }

    #[test]
    fn panic_restores_terminal() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let fx = fixture();
        let original = tcgetattr(&fx.slave).unwrap();

        let guard = TerminalGuard::enter_raw_mode_on(&fx.slave).unwrap();
        assert_raw(&fx.slave);
        let probe = fx.slave.try_clone().unwrap();
        let after_hook = std::thread::spawn(move || {
            let observed = std::panic::catch_unwind(|| {
                panic!("boom");
            });
            assert!(observed.is_err());
            // The hook ran before unwinding reached here.
            tcgetattr(&probe).unwrap()
        })
        .join()
        .unwrap();
        assert_same(&after_hook, &original);

        // The guard outlived the panic; dropping it must not re-apply anything.
        drop(guard);
        assert_same(&tcgetattr(&fx.slave).unwrap(), &original);
    }
}
