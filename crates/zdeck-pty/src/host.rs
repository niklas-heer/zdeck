//! Persistent shell PTY spawning, sizing, reading, writing, and process reaping.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, Read, Write};
use std::path::PathBuf;

use portable_pty::{Child, CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};
use zdeck_core::Size;

/// Environment variable pointing Zsh at the `zdeck` shim configuration directory.
pub const ZDOTDIR_VAR: &str = "ZDOTDIR";

/// Environment variable carrying the user's original `ZDOTDIR` through the shim.
pub const USER_ZDOTDIR_VAR: &str = "ZDECK_USER_ZDOTDIR";

/// Configuration for spawning the persistent shell PTY child.
///
/// The defaults describe Zsh; [`SpawnConfig::for_bash`] builds a Bash command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnConfig {
    /// Shell executable (defaults to `"zsh"`; any shell when `program_args` is set).
    pub zsh_path: PathBuf,
    /// Initial terminal size.
    pub size: Size,
    /// Optional shim `ZDOTDIR` path.
    pub zdot_dir: Option<PathBuf>,
    /// Original user `ZDOTDIR` value, if previously set.
    pub user_zdot_dir: Option<String>,
    /// Whether to launch Zsh as a login shell (`-l`).
    pub login: bool,
    /// Working directory for Zsh.
    pub cwd: Option<PathBuf>,
    /// Complete shell argument list replacing [`SpawnConfig::args`]'s Zsh
    /// `-i`/`-l` defaults when set. `login` is then ignored.
    pub program_args: Option<Vec<OsString>>,
    /// Extra environment variables set on the child after the `ZDOTDIR` handling.
    pub extra_env: Vec<(OsString, OsString)>,
}

impl Default for SpawnConfig {
    fn default() -> Self {
        Self {
            zsh_path: PathBuf::from("zsh"),
            size: Size::default(),
            zdot_dir: None,
            user_zdot_dir: None,
            login: false,
            cwd: None,
            program_args: None,
            extra_env: Vec::new(),
        }
    }
}

impl SpawnConfig {
    /// Builds a Bash spawn configuration.
    ///
    /// Interactive shells use --rcfile. Login Bash ignores that option, so
    /// let the first prompt load the same shim with profile handling enabled.
    /// Without a shim (`--native`), the arguments are `-i`, plus `-l` for a
    /// login shell.
    #[must_use]
    pub fn for_bash(
        bash_path: PathBuf,
        rcfile: Option<PathBuf>,
        login: bool,
        size: Size,
        cwd: Option<PathBuf>,
    ) -> Self {
        let mut args = Vec::new();
        let mut extra_env = Vec::new();
        if let Some(rcfile) = rcfile {
            if login {
                args.extend(["--login", "--noprofile", "-i"].map(OsString::from));
                extra_env.push(("ZDECK_BASH_BOOT".into(), rcfile.into_os_string()));
                extra_env.push((
                    "PROMPT_COMMAND".into(),
                    r#"builtin unset PROMPT_COMMAND; builtin source "$ZDECK_BASH_BOOT""#.into(),
                ));
            } else {
                args.push(OsString::from("--rcfile"));
                args.push(rcfile.into_os_string());
                args.push(OsString::from("-i"));
            }
        } else {
            args.push(OsString::from("-i"));
            if login {
                args.push(OsString::from("-l"));
            }
        }
        Self {
            zsh_path: bash_path,
            size,
            zdot_dir: None,
            user_zdot_dir: None,
            login,
            cwd,
            program_args: Some(args),
            extra_env,
        }
    }

    /// Returns the shell arguments: `program_args` when set, else `-i`, plus
    /// `-l` for a login shell.
    #[must_use]
    pub fn args(&self) -> Vec<OsString> {
        if let Some(args) = &self.program_args {
            return args.clone();
        }
        let mut args = vec![OsString::from("-i")];
        if self.login {
            args.push(OsString::from("-l"));
        }
        args
    }

    /// Builds the child command: shell arguments, then `extra_args`, with the inherited
    /// environment (including `TERM`) adjusted for the `ZDOTDIR` shim.
    ///
    /// With a shim directory, `ZDOTDIR` points at it and `ZDECK_USER_ZDOTDIR` carries the
    /// user's original value (or is removed when there was none). Without a shim, any stale
    /// `ZDECK_USER_ZDOTDIR` is removed and `ZDOTDIR` is left as inherited.
    #[must_use]
    pub fn command<I, S>(&self, extra_args: I) -> CommandBuilder
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = CommandBuilder::new(&self.zsh_path);
        for arg in self.args() {
            cmd.arg(arg);
        }
        for arg in extra_args {
            cmd.arg(arg);
        }
        match (&self.zdot_dir, &self.user_zdot_dir) {
            (Some(shim), Some(user)) => {
                cmd.env(ZDOTDIR_VAR, shim);
                cmd.env(USER_ZDOTDIR_VAR, user);
            }
            (Some(shim), None) => {
                cmd.env(ZDOTDIR_VAR, shim);
                cmd.env_remove(USER_ZDOTDIR_VAR);
            }
            (None, _) => cmd.env_remove(USER_ZDOTDIR_VAR),
        }
        for (key, value) in &self.extra_env {
            cmd.env(key, value);
        }
        if let Some(cwd) = &self.cwd {
            cmd.cwd(cwd);
        }
        cmd
    }
}

const fn pty_size(size: Size) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

#[allow(clippy::needless_pass_by_value)] // used as a `map_err` callback on owned errors
fn to_io(context: &str, error: impl fmt::Display) -> io::Error {
    io::Error::other(format!("{context}: {error}"))
}

fn exit_code(status: &ExitStatus) -> io::Result<i32> {
    i32::try_from(status.exit_code())
        .map_err(|_| to_io("exit code out of range", status.exit_code()))
}

/// Handle to a running persistent Zsh PTY session.
pub struct PtyHost {
    size: Size,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
}

impl fmt::Debug for PtyHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PtyHost")
            .field("size", &self.size)
            .field("pid", &self.child.process_id())
            .finish_non_exhaustive()
    }
}

impl PtyHost {
    /// Spawns a new persistent Zsh PTY session.
    ///
    /// # Errors
    /// Returns an `io::Error` if PTY creation or child spawning fails.
    pub fn spawn(config: &SpawnConfig) -> io::Result<Self> {
        Self::spawn_with_args(config, std::iter::empty::<&OsStr>())
    }

    /// Spawns the shell like [`PtyHost::spawn`], appending `extra_args` after `-i`/`-l`.
    ///
    /// # Errors
    /// Returns an `io::Error` if PTY creation or child spawning fails.
    pub fn spawn_with_args<I, S>(config: &SpawnConfig, extra_args: I) -> io::Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let pair = native_pty_system()
            .openpty(pty_size(config.size))
            .map_err(|e| to_io("openpty failed", e))?;
        let child = pair
            .slave
            .spawn_command(config.command(extra_args))
            .map_err(|e| to_io("failed to spawn shell", e))?;
        // Drop our slave handle so reads see EOF/EIO once the shell exits.
        drop(pair.slave);
        Ok(Self {
            size: config.size,
            master: pair.master,
            child,
        })
    }

    /// Returns the last configured PTY size.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// Returns the child process id, if known.
    #[must_use]
    pub fn process_id(&self) -> Option<u32> {
        self.child.process_id()
    }

    /// Returns a new reader for PTY output. May be called more than once.
    ///
    /// Once the shell exits, reads end with `Ok(0)` or an `EIO` error depending on platform.
    ///
    /// # Errors
    /// Returns an `io::Error` if the master descriptor cannot be cloned.
    pub fn take_reader(&self) -> io::Result<Box<dyn Read + Send>> {
        self.master
            .try_clone_reader()
            .map_err(|e| to_io("failed to clone PTY reader", e))
    }

    /// Takes the writer for PTY input. Only the first call succeeds.
    ///
    /// # Errors
    /// Returns an `io::Error` if the writer was already taken or cannot be created.
    pub fn take_writer(&self) -> io::Result<Box<dyn Write + Send>> {
        self.master
            .take_writer()
            .map_err(|e| to_io("failed to take PTY writer", e))
    }

    /// Resizes the PTY; the kernel delivers `SIGWINCH` to the shell's foreground job.
    ///
    /// # Errors
    /// Returns an `io::Error` if the resize ioctl fails.
    pub fn resize(&mut self, size: Size) -> io::Result<()> {
        self.master
            .resize(pty_size(size))
            .map_err(|e| to_io("failed to resize PTY", e))?;
        self.size = size;
        Ok(())
    }

    /// Returns the shell's exit code if it has exited, without blocking.
    ///
    /// A shell killed by a signal reports exit code `1`.
    ///
    /// # Errors
    /// Returns an `io::Error` if polling the child fails.
    pub fn try_wait(&mut self) -> io::Result<Option<i32>> {
        self.child
            .try_wait()?
            .map(|status| exit_code(&status))
            .transpose()
    }

    /// Blocks until the shell exits and returns its exit code.
    ///
    /// A shell killed by a signal reports exit code `1`.
    ///
    /// # Errors
    /// Returns an `io::Error` if waiting on the child fails.
    pub fn wait(&mut self) -> io::Result<i32> {
        let status = self.child.wait()?;
        exit_code(&status)
    }

    /// Asks the shell to terminate by sending `SIGHUP`, as a closing terminal would.
    ///
    /// # Errors
    /// Returns an `io::Error` if the signal cannot be delivered.
    pub fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{self, Receiver};
    use std::time::{Duration, Instant};

    fn sh_config(size: Size) -> SpawnConfig {
        SpawnConfig {
            zsh_path: PathBuf::from("/bin/sh"),
            size,
            ..SpawnConfig::default()
        }
    }

    /// Streams PTY output into a channel so tests can wait with a timeout.
    fn pump(mut reader: Box<dyn Read + Send>) -> Receiver<Vec<u8>> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0_u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        rx
    }

    fn read_until(rx: &Receiver<Vec<u8>>, seen: &mut String, needle: &str) {
        let deadline = Instant::now().checked_add(Duration::from_secs(10)).unwrap();
        while !seen.contains(needle) {
            let left = deadline.saturating_duration_since(Instant::now());
            let chunk = rx
                .recv_timeout(left)
                .unwrap_or_else(|e| panic!("waiting for {needle:?} ({e}); got {seen:?}"));
            seen.push_str(&String::from_utf8_lossy(&chunk));
        }
    }

    #[test]
    fn args_include_login_flag() {
        let mut config = SpawnConfig::default();
        assert_eq!(config.args(), vec![OsString::from("-i")]);
        config.login = true;
        assert_eq!(
            config.args(),
            vec![OsString::from("-i"), OsString::from("-l")]
        );
    }

    #[test]
    fn bash_uses_rcfile_or_a_one_time_login_prompt_hook() {
        let shim = SpawnConfig::for_bash(
            PathBuf::from("/bin/bash"),
            Some(PathBuf::from("/run/zd/bashrc")),
            false,
            Size::default(),
            None,
        );
        assert_eq!(
            shim.args(),
            vec![
                OsString::from("--rcfile"),
                OsString::from("/run/zd/bashrc"),
                OsString::from("-i"),
            ]
        );
        assert_eq!(shim.zsh_path, PathBuf::from("/bin/bash"));
        assert_eq!(shim.zdot_dir, None);

        let login = SpawnConfig::for_bash(
            "bash".into(),
            Some("/tmp/test with spaces/bashrc".into()),
            true,
            Size::default(),
            None,
        );
        assert_eq!(
            login.args(),
            ["--login", "--noprofile", "-i"].map(OsString::from)
        );
        assert!(login.extra_env.iter().any(
            |(key, value)| key == "ZDECK_BASH_BOOT" && value == "/tmp/test with spaces/bashrc"
        ));
        let native = |login| {
            SpawnConfig::for_bash(PathBuf::from("bash"), None, login, Size::default(), None).args()
        };
        assert_eq!(native(false), vec![OsString::from("-i")]);
        assert_eq!(
            native(true),
            vec![OsString::from("-i"), OsString::from("-l")]
        );
    }

    #[test]
    fn extra_env_is_applied() {
        let config = SpawnConfig {
            extra_env: vec![(OsString::from("ZDECK_TEST"), OsString::from("1"))],
            ..SpawnConfig::default()
        };
        assert_eq!(
            config
                .command(std::iter::empty::<&OsStr>())
                .get_env("ZDECK_TEST"),
            Some(OsStr::new("1"))
        );
    }

    #[test]
    fn command_sets_shim_environment() {
        let config = SpawnConfig {
            zdot_dir: Some(PathBuf::from("/shim")),
            user_zdot_dir: Some("/home/me/.zsh".into()),
            cwd: Some(PathBuf::from("/tmp")),
            ..SpawnConfig::default()
        };
        let cmd = config.command(["-c", "true"]);
        assert_eq!(cmd.get_env(ZDOTDIR_VAR), Some(OsStr::new("/shim")));
        assert_eq!(
            cmd.get_env(USER_ZDOTDIR_VAR),
            Some(OsStr::new("/home/me/.zsh"))
        );
        assert_eq!(cmd.get_cwd(), Some(&OsString::from("/tmp")));
        let argv: Vec<_> = cmd.get_argv().iter().map(OsString::as_os_str).collect();
        assert_eq!(argv, ["zsh", "-i", "-c", "true"]);

        let no_user = SpawnConfig {
            user_zdot_dir: None,
            ..config
        };
        assert_eq!(
            no_user.command(None::<&str>).get_env(USER_ZDOTDIR_VAR),
            None
        );
    }

    #[test]
    fn spawn_reports_size_resize_output_and_exit_code() {
        let mut host = PtyHost::spawn_with_args(
            &sh_config(Size::new(80, 24)),
            ["-c", "stty size; echo ready; read _line; stty size; exit 7"],
        )
        .unwrap();
        let rx = pump(host.take_reader().unwrap());
        let mut writer = host.take_writer().unwrap();
        assert!(host.take_writer().is_err());

        let mut seen = String::new();
        read_until(&rx, &mut seen, "ready");
        assert!(seen.contains("24 80"), "initial size missing: {seen:?}");

        host.resize(Size::new(100, 40)).unwrap();
        assert_eq!(host.size(), Size::new(100, 40));
        writer.write_all(b"go\n").unwrap();
        writer.flush().unwrap();
        read_until(&rx, &mut seen, "40 100");

        assert_eq!(host.wait().unwrap(), 7);
        assert_eq!(host.try_wait().unwrap(), Some(7));
    }

    #[test]
    fn spawn_applies_environment_and_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        let config = SpawnConfig {
            zdot_dir: Some(PathBuf::from("/zdeck-shim")),
            user_zdot_dir: Some("/user-zdot".into()),
            cwd: Some(cwd.clone()),
            ..sh_config(Size::default())
        };
        let mut host = PtyHost::spawn_with_args(
            &config,
            [
                "-c",
                "echo \"<$ZDOTDIR|$ZDECK_USER_ZDOTDIR|$TERM|$(pwd -P)>\"",
            ],
        )
        .unwrap();
        let rx = pump(host.take_reader().unwrap());
        let mut seen = String::new();
        read_until(&rx, &mut seen, ">");
        let expected_cwd = cwd.display().to_string();
        match std::env::var("TERM").ok().filter(|v| !v.is_empty()) {
            Some(term) => {
                let expected = format!("</zdeck-shim|/user-zdot|{term}|{expected_cwd}>");
                assert!(seen.contains(&expected), "{seen:?} lacks {expected:?}");
            }
            None => {
                // When the parent environment leaves TERM unset, portable-pty/sh may default it.
                assert!(
                    seen.contains("</zdeck-shim|/user-zdot|")
                        && seen.contains(&format!("|{expected_cwd}>")),
                    "{seen:?} lacks expected env/cwd"
                );
            }
        }
        assert_eq!(host.wait().unwrap(), 0);
    }

    #[test]
    fn kill_terminates_shell() {
        let mut host =
            PtyHost::spawn_with_args(&sh_config(Size::default()), ["-c", "sleep 30"]).unwrap();
        assert!(host.process_id().is_some());
        assert_eq!(host.try_wait().unwrap(), None);
        host.kill().unwrap();
        // Killed by SIGHUP: portable-pty reports signal deaths as exit code 1.
        assert_eq!(host.wait().unwrap(), 1);
    }
}
