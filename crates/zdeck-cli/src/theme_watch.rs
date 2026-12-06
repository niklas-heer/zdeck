//! Live theme reload for Omarchy desktop themes and custom theme files.
//!
//! `omarchy-theme-set` removes and replaces `current/theme` and then writes
//! `current/theme.generation`, so a watch on `colors.toml` itself breaks after
//! the first switch. zdeck watches the parent `current/` directory instead.
//!
//! - On Linux a `zdeck-theme-watch` thread uses inotify on the watched
//!   directories, waits for writes to settle, parses the new palette off the
//!   reactor thread, and sends only valid themes.
//! - Everywhere, [`ThemeReloader::poll_if_changed`] stats the same files at
//!   prompt boundaries, so macOS and failed watches still reload.
//!
//! A malformed or half-written palette is ignored, so the last valid theme
//! stays on screen. [`LiveTheme`] decides when a reloaded theme may be drawn:
//! never while a command runs (invariant I4) and never over an `F2` preview.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use zdeck_tui::Theme;
use zdeck_tui::theme::omarchy::load_omarchy_theme_from;

use crate::config::{AUTO_THEME, OMARCHY_THEME, ThemeEnv, build_theme};

/// File Omarchy writes after every theme switch.
const GENERATION_FILE: &str = "theme.generation";
/// Directory Omarchy replaces on every theme switch.
const THEME_DIR: &str = "theme";
/// Palette file inside [`THEME_DIR`].
const COLORS_FILE: &str = "colors.toml";
/// Pause after a change event so a multi-step switch can finish.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const SETTLE: Duration = Duration::from_millis(20);
/// Parse attempts after one change event before waiting for the next event.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const SETTLE_ATTEMPTS: u32 = 5;

/// Which theme setting a reload belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReloadSource {
    /// The Omarchy desktop theme (`auto` or `omarchy`).
    Omarchy,
    /// A custom theme file named by the `theme` setting.
    File(PathBuf),
}

/// Something on disk whose changes produce a new theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchTarget {
    /// An Omarchy `.../omarchy/current` directory.
    Omarchy {
        /// The `current` directory holding `theme/` and `theme.generation`.
        current_dir: PathBuf,
    },
    /// A custom TOML theme file.
    File(PathBuf),
}

impl WatchTarget {
    /// Returns the custom theme file named by `spec`, or `None` for `auto`,
    /// `omarchy`, and presets.
    #[must_use]
    pub fn file_for_spec(spec: &str) -> Option<Self> {
        if spec.is_empty()
            || spec == AUTO_THEME
            || spec == OMARCHY_THEME
            || Theme::preset(spec).is_some()
        {
            return None;
        }
        Some(Self::File(PathBuf::from(spec)))
    }

    /// Returns the reload source this target feeds.
    #[must_use]
    pub fn source(&self) -> ReloadSource {
        match self {
            Self::Omarchy { .. } => ReloadSource::Omarchy,
            Self::File(path) => ReloadSource::File(path.clone()),
        }
    }

    /// Directory to watch for changes.
    #[must_use]
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn watch_dir(&self) -> PathBuf {
        match self {
            Self::Omarchy { current_dir } => current_dir.clone(),
            Self::File(path) => match path.parent() {
                Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
                _ => PathBuf::from("."),
            },
        }
    }

    /// Returns whether a change to the directory entry `name` concerns this target.
    #[must_use]
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn is_relevant(&self, name: &Path) -> bool {
        match self {
            Self::Omarchy { .. } => {
                name == Path::new(GENERATION_FILE) || name == Path::new(THEME_DIR)
            }
            Self::File(path) => path.file_name().is_some_and(|file| name == Path::new(file)),
        }
    }

    /// Cheap fingerprint of the files that define the theme.
    fn stamp(&self) -> Stamp {
        match self {
            Self::Omarchy { current_dir } => Stamp {
                generation: std::fs::read(current_dir.join(GENERATION_FILE)).ok(),
                file: FileStamp::of(&current_dir.join(THEME_DIR).join(COLORS_FILE)),
            },
            Self::File(path) => Stamp {
                generation: None,
                file: FileStamp::of(path),
            },
        }
    }

    /// Parses the theme from disk.
    fn load(&self, env: ThemeEnv) -> Option<Theme> {
        let theme = match self {
            Self::Omarchy { current_dir } => {
                load_omarchy_theme_from(&current_dir.join(THEME_DIR).join(COLORS_FILE)).ok()?
            }
            Self::File(path) => {
                let source = std::fs::read_to_string(path).ok()?;
                Theme::from_toml(&source).ok()?
            }
        };
        Some(env.finish(theme))
    }
}

/// Fingerprint of a theme's files: generation marker plus palette file metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    generation: Option<Vec<u8>>,
    file: Option<FileStamp>,
}

/// Metadata that changes whenever a file is rewritten or replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
    dev: u64,
    ino: u64,
}

impl FileStamp {
    fn of(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt as _;
        let meta = std::fs::metadata(path).ok()?;
        Some(Self {
            modified: meta.modified().ok(),
            len: meta.len(),
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }
}

/// Result of one [`ThemeReloader::poll`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Poll {
    /// Nothing changed since the last valid load.
    Unchanged,
    /// The files changed and hold a valid theme.
    Reloaded(Theme),
    /// The files changed but do not hold a valid theme (yet); the last valid
    /// theme stays and the next poll tries again.
    Invalid,
}

/// Detects changes to one [`WatchTarget`] and loads the new theme.
#[derive(Debug, Clone)]
pub struct ThemeReloader {
    target: WatchTarget,
    env: ThemeEnv,
    /// Fingerprint at the last valid load (or at creation).
    stamp: Stamp,
}

impl ThemeReloader {
    /// Creates a reloader whose baseline is the target's current state.
    #[must_use]
    pub fn new(target: WatchTarget, env: ThemeEnv) -> Self {
        let stamp = target.stamp();
        Self { target, env, stamp }
    }

    /// Returns the watched target.
    #[must_use]
    pub const fn target(&self) -> &WatchTarget {
        &self.target
    }

    /// Stats the target and reloads it when it changed.
    pub fn poll(&mut self) -> Poll {
        let stamp = self.target.stamp();
        if stamp == self.stamp {
            return Poll::Unchanged;
        }
        match self.target.load(self.env) {
            Some(theme) => {
                self.stamp = stamp;
                Poll::Reloaded(theme)
            }
            None => Poll::Invalid,
        }
    }

    /// Returns the new theme when the target changed and is valid.
    pub fn poll_if_changed(&mut self) -> Option<Theme> {
        match self.poll() {
            Poll::Reloaded(theme) => Some(theme),
            Poll::Unchanged | Poll::Invalid => None,
        }
    }

    /// Polls after a change event, retrying while a switch is still in progress.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn settle(&mut self, sleep: impl Fn(Duration)) -> Option<Theme> {
        let mut delay = SETTLE;
        for _ in 0..SETTLE_ATTEMPTS {
            sleep(delay);
            match self.poll() {
                Poll::Reloaded(theme) => return Some(theme),
                Poll::Unchanged => return None,
                Poll::Invalid => delay = delay.saturating_mul(2),
            }
        }
        None
    }
}

/// Returns the reloaders a session needs: the Omarchy directory when present,
/// plus the custom theme file named by `spec`.
#[must_use]
pub fn session_reloaders(
    spec: &str,
    omarchy_current_dir: Option<PathBuf>,
    env: ThemeEnv,
) -> Vec<ThemeReloader> {
    if env.no_color {
        return Vec::new();
    }
    omarchy_current_dir
        .map(|current_dir| WatchTarget::Omarchy { current_dir })
        .into_iter()
        .chain(WatchTarget::file_for_spec(spec))
        .map(|target| ThemeReloader::new(target, env))
        .collect()
}

/// Starts the background watcher thread for `reloaders`.
///
/// `send` receives every valid reloaded theme and returns `false` once nobody
/// listens, which stops the thread. Returns `Ok(true)` when a watcher runs and
/// `Ok(false)` when this platform has none (callers then rely on
/// [`ThemeReloader::poll_if_changed`]).
///
/// # Errors
///
/// Returns an error when the watch cannot be set up or the thread cannot start.
pub fn spawn_watcher<F>(reloaders: Vec<ThemeReloader>, send: F) -> io::Result<bool>
where
    F: FnMut(ReloadSource, Theme) -> bool + Send + 'static,
{
    if reloaders.is_empty() {
        return Ok(false);
    }
    platform::spawn(reloaders, send)
}

#[cfg(target_os = "linux")]
mod platform {
    use std::io;
    use std::path::Path;

    use nix::errno::Errno;
    use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify};

    use super::{ReloadSource, ThemeReloader};
    use zdeck_tui::Theme;

    /// Starts the inotify thread. Directories that cannot be watched are skipped.
    pub fn spawn<F>(mut reloaders: Vec<ThemeReloader>, mut send: F) -> io::Result<bool>
    where
        F: FnMut(ReloadSource, Theme) -> bool + Send + 'static,
    {
        let inotify = Inotify::init(InitFlags::IN_CLOEXEC)?;
        let flags =
            AddWatchFlags::IN_CLOSE_WRITE | AddWatchFlags::IN_MOVED_TO | AddWatchFlags::IN_CREATE;
        reloaders.retain(|reloader| {
            inotify
                .add_watch(reloader.target().watch_dir().as_path(), flags)
                .is_ok()
        });
        if reloaders.is_empty() {
            return Ok(false);
        }
        std::thread::Builder::new()
            .name("zdeck-theme-watch".to_owned())
            .spawn(move || {
                loop {
                    let events = match inotify.read_events() {
                        Ok(events) => events,
                        Err(Errno::EINTR) => continue,
                        Err(_) => return,
                    };
                    for reloader in &mut reloaders {
                        let relevant = events.iter().any(|event| {
                            event
                                .name
                                .as_deref()
                                .is_some_and(|name| reloader.target().is_relevant(Path::new(name)))
                        });
                        if !relevant {
                            continue;
                        }
                        if let Some(theme) = reloader.settle(std::thread::sleep)
                            && !send(reloader.target().source(), theme)
                        {
                            return;
                        }
                    }
                }
            })?;
        Ok(true)
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use std::io;

    use super::{ReloadSource, ThemeReloader};
    use zdeck_tui::Theme;

    /// No background watcher here; prompt-boundary polling covers reloads.
    #[allow(clippy::unnecessary_wraps)]
    pub fn spawn<F>(_reloaders: Vec<ThemeReloader>, _send: F) -> io::Result<bool>
    where
        F: FnMut(ReloadSource, Theme) -> bool + Send + 'static,
    {
        Ok(false)
    }
}

/// Session theme state: the committed theme, `F2` previews, and live reloads.
///
/// Pure bookkeeping. The reactor applies the themes it returns to the presenter
/// and redraws only in `Mode::Prompt`.
#[derive(Debug, Clone)]
pub struct LiveTheme {
    env: ThemeEnv,
    /// Committed theme setting (`auto`, `omarchy`, a preset, or a file path).
    spec: String,
    /// Theme for `spec`, restored when a preview ends.
    base: Theme,
    /// An `F2` preview is on screen.
    previewing: bool,
    /// A reload that arrived while a command was running.
    pending: Option<Theme>,
}

impl LiveTheme {
    /// Creates the state for a session that started with `base` from `spec`.
    #[must_use]
    pub fn new(spec: impl Into<String>, base: Theme, env: ThemeEnv) -> Self {
        Self {
            env,
            spec: spec.into(),
            base,
            previewing: false,
            pending: None,
        }
    }

    /// Returns the committed theme setting.
    #[cfg(test)]
    #[must_use]
    pub fn spec(&self) -> &str {
        &self.spec
    }

    /// Returns the committed theme.
    #[cfg(test)]
    #[must_use]
    pub const fn base(&self) -> &Theme {
        &self.base
    }

    /// Resolves `name` for an `F2` preview. Returns `None` when it cannot be
    /// resolved, so the screen keeps what it shows.
    pub fn preview(&mut self, name: &str) -> Option<Theme> {
        let theme = build_theme(name, self.env).ok()?;
        self.previewing = true;
        Some(theme)
    }

    /// Commits `name` as the session theme.
    ///
    /// Returns the theme to show and whether `name` resolved (and so should be
    /// persisted). An unresolvable name keeps the previous theme.
    pub fn commit(&mut self, name: &str) -> (Theme, bool) {
        self.previewing = false;
        self.pending = None;
        match build_theme(name, self.env) {
            Ok(theme) => {
                name.clone_into(&mut self.spec);
                self.base = theme;
                (self.base.clone(), true)
            }
            Err(_) => (self.base.clone(), false),
        }
    }

    /// Ends a preview and returns the committed theme to restore.
    pub fn revert(&mut self) -> Theme {
        self.previewing = false;
        self.pending.take().unwrap_or_else(|| self.base.clone())
    }

    /// Returns whether reloads from `source` apply to the committed setting.
    #[must_use]
    pub fn follows(&self, source: &ReloadSource) -> bool {
        match source {
            ReloadSource::Omarchy => self.spec == AUTO_THEME || self.spec == OMARCHY_THEME,
            ReloadSource::File(path) => Path::new(&self.spec) == path,
        }
    }

    /// Records a reloaded theme. Returns the theme to show now, if any.
    ///
    /// Outside `Mode::Prompt` the theme is stashed for [`LiveTheme::take_pending`];
    /// during a preview it only becomes the theme a revert restores.
    pub fn on_reload(
        &mut self,
        source: &ReloadSource,
        theme: Theme,
        prompt: bool,
    ) -> Option<Theme> {
        if !self.follows(source) {
            return None;
        }
        self.base = theme;
        if self.previewing {
            return None;
        }
        if !prompt {
            self.pending = Some(self.base.clone());
            return None;
        }
        self.pending = None;
        Some(self.base.clone())
    }

    /// Returns a stashed reload to apply on entering `Mode::Prompt`.
    pub const fn take_pending(&mut self) -> Option<Theme> {
        if self.previewing {
            return None;
        }
        self.pending.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zdeck_tui::icons::IconMode;

    const VALID: &str = "foreground = \"#cdd6f4\"\nbackground = \"#1e1e2e\"\nred = \"#f38ba8\"\ngreen = \"#a6e3a1\"\nyellow = \"#f9e2af\"\nblue = \"#89b4fa\"\nmagenta = \"#cba6f7\"\ncyan = \"#94e2d5\"\n";
    const OTHER: &str = "foreground = \"#4c4f69\"\nbackground = \"#eff1f5\"\nred = \"#d20f39\"\ngreen = \"#40a02b\"\nyellow = \"#df8e1d\"\nblue = \"#1e66f5\"\nmagenta = \"#8839ef\"\ncyan = \"#179299\"\n";

    fn env() -> ThemeEnv {
        ThemeEnv {
            no_color: false,
            truecolor: true,
            icons: IconMode::Unicode,
        }
    }

    fn omarchy_dir(colors: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let theme = dir.path().join(THEME_DIR);
        std::fs::create_dir_all(&theme).expect("theme dir");
        std::fs::write(theme.join(COLORS_FILE), colors).expect("colors");
        std::fs::write(dir.path().join(GENERATION_FILE), "1\n").expect("generation");
        dir
    }

    /// Mimics `omarchy-theme-set`: replace `theme/`, then bump the generation.
    fn switch(dir: &Path, colors: &str, generation: &str) {
        let theme = dir.join(THEME_DIR);
        std::fs::remove_dir_all(&theme).expect("remove theme");
        std::fs::create_dir_all(&theme).expect("theme dir");
        std::fs::write(theme.join(COLORS_FILE), colors).expect("colors");
        std::fs::write(dir.join(GENERATION_FILE), generation).expect("generation");
    }

    #[test]
    fn detects_a_generation_bump_after_the_theme_dir_is_replaced() {
        let dir = omarchy_dir(VALID);
        let target = WatchTarget::Omarchy {
            current_dir: dir.path().to_path_buf(),
        };
        let mut reloader = ThemeReloader::new(target, env());
        assert_eq!(reloader.poll(), Poll::Unchanged);
        switch(dir.path(), OTHER, "2\n");
        let theme = reloader.poll_if_changed().expect("reloaded theme");
        assert!(theme.is_light());
        assert_eq!(reloader.poll(), Poll::Unchanged);
    }

    #[test]
    fn a_partial_write_keeps_the_last_valid_theme_and_recovers() {
        let dir = omarchy_dir(VALID);
        let target = WatchTarget::Omarchy {
            current_dir: dir.path().to_path_buf(),
        };
        let mut reloader = ThemeReloader::new(target, env());
        switch(dir.path(), "foreground = \"#4c4f69\"\nred = ", "2\n");
        assert_eq!(reloader.poll(), Poll::Invalid);
        assert_eq!(reloader.poll(), Poll::Invalid);
        std::fs::write(dir.path().join(THEME_DIR).join(COLORS_FILE), OTHER).expect("colors");
        assert!(matches!(reloader.poll(), Poll::Reloaded(theme) if theme.is_light()));
    }

    #[test]
    fn settle_retries_while_the_palette_is_mid_swap() {
        let dir = omarchy_dir(VALID);
        let current = dir.path().to_path_buf();
        let mut reloader = ThemeReloader::new(
            WatchTarget::Omarchy {
                current_dir: current.clone(),
            },
            env(),
        );
        std::fs::remove_dir_all(current.join(THEME_DIR)).expect("remove theme");
        std::fs::write(current.join(GENERATION_FILE), "2\n").expect("generation");
        let calls = std::cell::Cell::new(0_u32);
        let theme = reloader.settle(|_| {
            calls.set(calls.get().saturating_add(1));
            if calls.get() == 3 {
                std::fs::create_dir_all(current.join(THEME_DIR)).expect("theme dir");
                std::fs::write(current.join(THEME_DIR).join(COLORS_FILE), OTHER).expect("colors");
            }
        });
        assert!(theme.is_some_and(|theme| theme.is_light()));
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn custom_theme_files_reload_too() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mine.toml");
        std::fs::write(&path, "preset = \"nord\"\n").expect("theme");
        let target = WatchTarget::file_for_spec(path.to_str().expect("utf-8 path")).expect("file");
        assert!(target.is_relevant(Path::new("mine.toml")));
        assert!(!target.is_relevant(Path::new("other.toml")));
        let mut reloader = ThemeReloader::new(target, env());
        std::fs::write(&path, "preset = \"dracula\"\nprompt_symbol = \"#ff0000\"\n")
            .expect("theme");
        assert!(reloader.poll_if_changed().is_some());
        std::fs::write(&path, "prompt_symbol = \"not-a-color\"\n").expect("theme");
        assert_eq!(reloader.poll(), Poll::Invalid);
    }

    #[test]
    fn presets_and_auto_need_no_file_watch() {
        for spec in ["auto", "omarchy", "default", "ansi", "tokyo-night", ""] {
            assert_eq!(WatchTarget::file_for_spec(spec), None, "{spec}");
        }
        let reloaders = session_reloaders("nord", None, env());
        assert!(reloaders.is_empty());
        let no_color = ThemeEnv {
            no_color: true,
            ..env()
        };
        assert!(session_reloaders("/x/theme.toml", Some(PathBuf::from("/x")), no_color).is_empty());
    }

    #[test]
    fn omarchy_target_reacts_to_generation_and_theme_entries_only() {
        let target = WatchTarget::Omarchy {
            current_dir: PathBuf::from("/state/omarchy/current"),
        };
        assert!(target.is_relevant(Path::new("theme.generation")));
        assert!(target.is_relevant(Path::new("theme")));
        assert!(!target.is_relevant(Path::new("background")));
        assert_eq!(target.watch_dir(), PathBuf::from("/state/omarchy/current"));
    }

    #[test]
    fn reloads_wait_for_the_prompt_and_never_override_a_preview() {
        let start = Theme::default_ansi();
        let reloaded = Theme::preset("nord").expect("nord");
        let mut live = LiveTheme::new("auto", start, env());

        // Running: stash, then apply on the next prompt.
        assert_eq!(
            live.on_reload(&ReloadSource::Omarchy, reloaded.clone(), false),
            None
        );
        assert_eq!(live.take_pending(), Some(reloaded.clone()));
        assert_eq!(live.take_pending(), None);

        // Prompt: apply immediately.
        assert_eq!(
            live.on_reload(&ReloadSource::Omarchy, reloaded.clone(), true),
            Some(reloaded.clone())
        );

        // Preview: keep the preview, restore the reloaded base on revert.
        let dracula = live.preview("dracula").expect("preview");
        assert_ne!(dracula, reloaded);
        let newer = Theme::preset("tokyo-night").expect("tokyo-night");
        assert_eq!(
            live.on_reload(&ReloadSource::Omarchy, newer.clone(), true),
            None
        );
        assert_eq!(live.revert(), newer);
    }

    #[test]
    fn commit_switches_what_reloads_follow() {
        let mut live = LiveTheme::new("omarchy", Theme::default_ansi(), env());
        assert!(live.follows(&ReloadSource::Omarchy));
        let (theme, persist) = live.commit("nord");
        assert!(persist);
        assert_eq!(live.spec(), "nord");
        assert_eq!(&theme, live.base());
        assert!(!live.follows(&ReloadSource::Omarchy));
        let other = Theme::preset("dracula").expect("dracula");
        assert_eq!(live.on_reload(&ReloadSource::Omarchy, other, true), None);
        assert_eq!(live.base(), &theme);

        let (kept, persist) = live.commit("/no/such/theme.toml");
        assert!(!persist);
        assert_eq!(kept, theme);
        assert_eq!(live.spec(), "nord");
    }

    #[test]
    fn file_reloads_follow_only_their_own_path() {
        let live = LiveTheme::new("/t/mine.toml", Theme::default_ansi(), env());
        assert!(live.follows(&ReloadSource::File(PathBuf::from("/t/mine.toml"))));
        assert!(!live.follows(&ReloadSource::File(PathBuf::from("/t/other.toml"))));
        assert!(!live.follows(&ReloadSource::Omarchy));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn inotify_watcher_sends_a_reloaded_theme() {
        let dir = omarchy_dir(VALID);
        let reloader = ThemeReloader::new(
            WatchTarget::Omarchy {
                current_dir: dir.path().to_path_buf(),
            },
            env(),
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let started = spawn_watcher(vec![reloader], move |source, theme| {
            tx.send((source, theme)).is_ok()
        })
        .expect("watcher");
        assert!(started);
        switch(dir.path(), OTHER, "2\n");
        let (source, theme) = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("reload message");
        assert_eq!(source, ReloadSource::Omarchy);
        assert!(theme.is_light());
    }
}
