//! Pure formatting helpers for status-line labels: working directory, exit signal, and duration.

/// Shortens `cwd` by replacing a leading `home` directory with `~`.
///
/// A trailing slash on `home` is ignored. The shortening only applies on a path
/// boundary, so `/home/nik2` is not treated as living under `/home/nik`. A root
/// `home` (`/`) never shortens anything, and the root directory itself is kept.
///
/// ```
/// use zdeck_core::view::shorten_cwd;
///
/// assert_eq!(shorten_cwd("/home/nik/src", Some("/home/nik")), "~/src");
/// assert_eq!(shorten_cwd("/home/nik", Some("/home/nik")), "~");
/// assert_eq!(shorten_cwd("/", Some("/home/nik")), "/");
/// ```
#[must_use]
pub fn shorten_cwd(cwd: &str, home: Option<&str>) -> String {
    shorten_cwd_with_alias(cwd, home, None)
}

pub fn shorten_cwd_with_alias(cwd: &str, home: Option<&str>, physical: Option<&str>) -> String {
    for base in [home, physical].into_iter().flatten() {
        let prefix = base.trim_end_matches('/');
        if !prefix.is_empty()
            && let Some(rest) = cwd.strip_prefix(prefix)
            && (rest.is_empty() || rest.starts_with('/'))
        {
            return format!("~{rest}");
        }
    }
    cwd.to_owned()
}

/// Maps a Unix shell exit status of the form `128 + signal` to the signal name.
///
/// Only the signals `zdeck` reports in the status line are recognized. Any other
/// status, including plain failures such as `1`, yields `None`.
///
/// ```
/// use zdeck_core::view::signal_name;
///
/// assert_eq!(signal_name(130), Some("INT"));
/// assert_eq!(signal_name(1), None);
/// ```
#[must_use]
pub const fn signal_name(exit_code: i32) -> Option<&'static str> {
    match exit_code {
        129 => Some("HUP"),
        130 => Some("INT"),
        131 => Some("QUIT"),
        134 => Some("ABRT"),
        137 => Some("KILL"),
        139 => Some("SEGV"),
        141 => Some("PIPE"),
        142 => Some("ALRM"),
        143 => Some("TERM"),
        146 => Some("TSTP"),
        _ => None,
    }
}

/// Formats a command duration for the status line, or returns `None` below `threshold_ms`.
///
/// Durations under one second read as milliseconds (`850ms`). Under a minute they
/// show one decimal (`2.4s`, `12.4s`). Longer durations read as `1m 14s`, and
/// durations of an hour or more as `2h 05m`. Rounding never prints `60.0s`.
///
/// ```
/// use zdeck_core::view::format_duration;
///
/// assert_eq!(format_duration(2_400, 1_000).as_deref(), Some("2.4s"));
/// assert_eq!(format_duration(74_000, 1_000).as_deref(), Some("1m 14s"));
/// assert_eq!(format_duration(500, 1_000), None);
/// ```
#[must_use]
pub fn format_duration(duration_ms: u64, threshold_ms: u64) -> Option<String> {
    if duration_ms < threshold_ms {
        return None;
    }

    if duration_ms < 1_000 {
        return Some(format!("{duration_ms}ms"));
    }

    // Tenths of a second, rounded to nearest. Anything that rounds up to a full
    // minute switches to the minute format so the output never reads `60.0s`.
    let tenths = duration_ms.saturating_add(50) / 100;
    if tenths < 600 {
        let whole = tenths / 10;
        let fraction = tenths % 10;
        return Some(format!("{whole}.{fraction}s"));
    }

    let total_secs = duration_ms.saturating_add(500) / 1_000;
    let hours = total_secs / 3_600;
    let minutes = total_secs % 3_600 / 60;
    let seconds = total_secs % 60;
    if hours > 0 {
        Some(format!("{hours}h {minutes:02}m"))
    } else {
        Some(format!("{minutes}m {seconds:02}s"))
    }
}
