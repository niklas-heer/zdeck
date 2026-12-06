//! Live theme reload watcher.
//!
//! Watches `~/.local/state/omarchy/current/` for `theme.generation` writes
//! (inotify on Linux) and falls back to a stat check at each prompt boundary
//! on other platforms or when watching fails. Reserved for the v0.2 theme
//! engine.
