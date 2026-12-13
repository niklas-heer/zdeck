//! Background status-bar fact collector.
//!
//! Gathers local time, project runner labels, declarative language version
//! pins, optional Kubernetes context, and optional Linux CPU/memory usage
//! without spawning external processes or following untrusted symlinks/FIFOs.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, openat, statat};

use crate::config::StatusBarConfig;

/// Maximum ancestor directories searched upward to an enclosing Git root.
const MAX_ANCESTOR_WALK: usize = 64;

/// Maximum size of a declarative project pin or manifest file (64 KiB).
const MAX_PIN_FILE_BYTES: u64 = 64 * 1024;

/// Maximum size of a kubeconfig file (512 KiB).
const MAX_KUBECONFIG_BYTES: u64 = 512 * 1024;

/// Maximum number of `KUBECONFIG` entries inspected.
const MAX_KUBECONFIG_FILES: usize = 16;

/// Maximum bytes read from a Linux `/proc` status file (64 KiB).
#[cfg(target_os = "linux")]
const MAX_PROC_BYTES: u64 = 64 * 1024;

/// Maximum project runner labels shown in `Sample::project`.
const MAX_PROJECT_LABELS: usize = 4;

/// Maximum language entries shown in `Sample::languages`.
const MAX_LANGUAGE_ENTRIES: usize = 4;

/// Maximum characters kept for one version token.
const MAX_VERSION_CHARS: usize = 24;

/// Maximum characters kept for a Kubernetes context name.
const MAX_KUBE_CONTEXT_CHARS: usize = 64;

/// Snapshot of background status-bar facts for the current working directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Sample {
    /// Local wall-clock time formatted as `HH:MM`.
    pub(super) clock: String,
    /// Detected project runner labels (e.g. `cargo mise`).
    pub(super) project: String,
    /// Contextual language version pins (e.g. `rust 1.84.0, node 22.11.0`).
    pub(super) languages: String,
    /// Active Kubernetes `current-context`, only when `allow_kubernetes` is set.
    pub(super) kubernetes: String,
    /// System CPU usage percentage, only when `allow_resources` is set.
    pub(super) cpu: String,
    /// System memory usage percentage, only when `allow_resources` is set.
    pub(super) memory: String,
}

/// Stateful fact collector owned by the status-bar background worker.
#[derive(Debug, Default)]
pub(super) struct Facts {
    dir_cache: Option<CachedDirFacts>,
    kube_cache: Option<CachedKubeContext>,
    #[cfg(target_os = "linux")]
    prev_cpu: Option<CpuTotals>,
    #[cfg(target_os = "linux")]
    last_cpu_pct: Option<u8>,
    #[cfg(target_os = "linux")]
    resources: Option<(std::time::Instant, (String, String))>,
}

/// Identity of a regular file or directory used to invalidate caches cheaply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EntryStamp {
    dev: u64,
    ino: u64,
    mtime_secs: i64,
    mtime_nanos: i64,
    ctime_secs: i64,
    ctime_nanos: i64,
    size: u64,
}

impl EntryStamp {
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            mtime_secs: meta.mtime(),
            mtime_nanos: meta.mtime_nsec(),
            ctime_secs: meta.ctime(),
            ctime_nanos: meta.ctime_nsec(),
            size: meta.size(),
        }
    }

    #[allow(clippy::useless_conversion)]
    fn from_stat(st: &rustix::fs::Stat) -> Self {
        Self {
            dev: u64::try_from(st.st_dev).unwrap_or(0),
            ino: u64::try_from(st.st_ino).unwrap_or(0),
            mtime_secs: i64::try_from(st.st_mtime).unwrap_or(0),
            mtime_nanos: i64::try_from(st.st_mtime_nsec).unwrap_or(0),
            ctime_secs: i64::try_from(st.st_ctime).unwrap_or(0),
            ctime_nanos: i64::try_from(st.st_ctime_nsec).unwrap_or(0),
            size: u64::try_from(st.st_size).unwrap_or(0),
        }
    }
}

#[derive(Debug, Clone)]
struct CachedDirFacts {
    cwd: String,
    home: Option<PathBuf>,
    dirs: Vec<(PathBuf, EntryStamp)>,
    files: Vec<(PathBuf, EntryStamp)>,
    project: String,
    languages: String,
}

#[derive(Debug, Clone)]
enum KubeProbe {
    DefaultHome(PathBuf),
    ExplicitPath(PathBuf),
}

#[derive(Debug, Clone)]
struct CachedKubeContext {
    kubeconfig_env: Option<OsString>,
    home_env: Option<OsString>,
    probes: Vec<(KubeProbe, Option<EntryStamp>)>,
    context: String,
}

/// Cumulative CPU jiffies parsed from the aggregate `cpu` line of `/proc/stat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(test, target_os = "linux"))]
struct CpuTotals {
    total: u64,
    idle: u64,
}

#[cfg(target_os = "linux")]
impl CpuTotals {
    const fn busy(self) -> u64 {
        self.total.saturating_sub(self.idle)
    }
}

/// Canonical language identifiers in stable display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Language {
    Rust,
    Go,
    Node,
    Deno,
    Bun,
    Python,
    Ruby,
    Java,
    Kotlin,
    Scala,
    Zig,
    Elixir,
    Erlang,
    Php,
    Dotnet,
    Swift,
    Lua,
}

impl Language {
    const fn label(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Go => "go",
            Self::Node => "node",
            Self::Deno => "deno",
            Self::Bun => "bun",
            Self::Python => "python",
            Self::Ruby => "ruby",
            Self::Java => "java",
            Self::Kotlin => "kotlin",
            Self::Scala => "scala",
            Self::Zig => "zig",
            Self::Elixir => "elixir",
            Self::Erlang => "erlang",
            Self::Php => "php",
            Self::Dotnet => "dotnet",
            Self::Swift => "swift",
            Self::Lua => "lua",
        }
    }

    fn from_tool_name(raw: &str) -> Option<Self> {
        let bare = raw.rsplit_once(':').map_or(raw, |(_, name)| name).trim();
        match bare.to_ascii_lowercase().as_str() {
            "rust" => Some(Self::Rust),
            "go" | "golang" => Some(Self::Go),
            "node" | "nodejs" => Some(Self::Node),
            "deno" => Some(Self::Deno),
            "bun" => Some(Self::Bun),
            "python" | "python3" => Some(Self::Python),
            "ruby" => Some(Self::Ruby),
            "java" => Some(Self::Java),
            "kotlin" => Some(Self::Kotlin),
            "scala" => Some(Self::Scala),
            "zig" => Some(Self::Zig),
            "elixir" => Some(Self::Elixir),
            "erlang" => Some(Self::Erlang),
            "php" => Some(Self::Php),
            "dotnet" => Some(Self::Dotnet),
            "swift" => Some(Self::Swift),
            "lua" => Some(Self::Lua),
            _ => None,
        }
    }
}

/// Opened search directory paired with its path and current stamp.
struct SearchDir {
    path: PathBuf,
    fd: OwnedFd,
    stamp: EntryStamp,
}

impl Facts {
    /// Samples local clock, project runners, declarative language pins, and
    /// permitted system facts for `cwd`.
    #[must_use]
    pub(super) fn sample(&mut self, cwd: &str, config: &StatusBarConfig) -> Sample {
        let home_env = std::env::var_os("HOME").filter(|v| !v.is_empty());
        let home_path = home_env.as_deref().map(Path::new);
        let (project, languages) = if cwd.is_empty() {
            (String::new(), String::new())
        } else {
            self.sample_dir_facts(cwd, home_path)
        };

        let kubernetes = if config.allow_kubernetes {
            let kubeconfig_env = std::env::var_os("KUBECONFIG");
            self.sample_kubeconfig(kubeconfig_env.as_deref(), home_env.as_deref())
        } else {
            self.kube_cache = None;
            String::new()
        };

        let (cpu, memory) = if config.allow_resources {
            self.sample_resources()
        } else {
            self.clear_resource_state();
            (String::new(), String::new())
        };

        Sample {
            clock: local_clock(),
            project,
            languages,
            kubernetes,
            cpu,
            memory,
        }
    }

    fn sample_dir_facts(&mut self, cwd: &str, home: Option<&Path>) -> (String, String) {
        if let Some(cached) = &self.dir_cache
            && cached.cwd == cwd
            && cached.home.as_deref() == home
            && dir_cache_is_valid(cached)
        {
            return (cached.project.clone(), cached.languages.clone());
        }

        let search_dirs = open_search_dirs(cwd, home);
        if search_dirs.is_empty() {
            self.dir_cache = None;
            return (String::new(), String::new());
        }

        let project = detect_project_runners(&search_dirs);
        let mut tracked_files = Vec::new();
        let languages = detect_language_pins(&search_dirs, &mut tracked_files);

        let dir_stamps = search_dirs
            .iter()
            .map(|dir| (dir.path.clone(), dir.stamp))
            .collect();

        self.dir_cache = Some(CachedDirFacts {
            cwd: cwd.to_owned(),
            home: home.map(Path::to_path_buf),
            dirs: dir_stamps,
            files: tracked_files,
            project: project.clone(),
            languages: languages.clone(),
        });

        (project, languages)
    }

    fn sample_kubeconfig(
        &mut self,
        kubeconfig_env: Option<&OsStr>,
        home_env: Option<&OsStr>,
    ) -> String {
        if let Some(cached) = &self.kube_cache
            && cached.kubeconfig_env.as_deref() == kubeconfig_env
            && cached.home_env.as_deref() == home_env
            && kube_cache_is_valid(cached)
        {
            return cached.context.clone();
        }

        let (context, probes) = read_kube_context(kubeconfig_env, home_env);
        self.kube_cache = Some(CachedKubeContext {
            kubeconfig_env: kubeconfig_env.map(OsStr::to_os_string),
            home_env: home_env.map(OsStr::to_os_string),
            probes,
            context: context.clone(),
        });
        context
    }

    #[cfg(target_os = "linux")]
    fn clear_resource_state(&mut self) {
        self.resources = None;
        self.prev_cpu = None;
        self.last_cpu_pct = None;
    }

    #[cfg(not(target_os = "linux"))]
    #[allow(clippy::unused_self)]
    const fn clear_resource_state(&self) {}

    #[cfg(target_os = "linux")]
    fn sample_resources(&mut self) -> (String, String) {
        if let Some((at, values)) = &self.resources
            && at.elapsed() < std::time::Duration::from_secs(5)
        {
            return values.clone();
        }
        let Some(proc_fd) = open_dir_nofollow(Path::new("/proc")) else {
            return (String::new(), String::new());
        };

        let cpu = read_proc_cpu(&proc_fd)
            .and_then(|cur| self.update_cpu_percent(cur))
            .map_or_else(String::new, |pct| format!("{pct}%"));
        let memory =
            read_proc_memory_percent(&proc_fd).map_or_else(String::new, |pct| format!("{pct}%"));

        let values = (cpu, memory);
        self.resources = Some((std::time::Instant::now(), values.clone()));
        values
    }

    #[cfg(not(target_os = "linux"))]
    #[allow(clippy::unused_self)]
    const fn sample_resources(&self) -> (String, String) {
        (String::new(), String::new())
    }

    #[cfg(target_os = "linux")]
    fn update_cpu_percent(&mut self, cur: CpuTotals) -> Option<u8> {
        let pct = match self.prev_cpu {
            Some(prev) => cpu_percent_between(prev, cur).or(self.last_cpu_pct),
            None => percent_rounded(cur.busy(), cur.total),
        };
        self.prev_cpu = Some(cur);
        if pct.is_some() {
            self.last_cpu_pct = pct;
        }
        pct
    }
}

/// Formats the current local wall-clock time as `HH:MM`.
#[must_use]
fn local_clock() -> String {
    let Ok(ts) = jiff::Timestamp::try_from(SystemTime::now()) else {
        return String::new();
    };
    let zoned = ts.to_zoned(jiff::tz::TimeZone::system());
    format_clock(zoned.hour(), zoned.minute())
}

#[must_use]
fn format_clock(hour: i8, minute: i8) -> String {
    if (0..=23).contains(&hour) && (0..=59).contains(&minute) {
        format!("{hour:02}:{minute:02}")
    } else {
        String::new()
    }
}

/// Returns `true` if `ch` is a control, invisible, or line-breaking spoof char.
const fn is_unsafe_char(ch: char) -> bool {
    ch.is_control()
        || zdeck_core::output::is_invisible(ch)
        || matches!(ch, '\u{2028}' | '\u{2029}' | '\u{2065}')
}

/// Strips control/invisible characters, trims whitespace, and caps length.
#[must_use]
fn sanitize_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|&ch| !is_unsafe_char(ch))
        .collect::<String>()
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}

/// Cleans and validates a single language version token.
#[must_use]
fn sanitize_version(raw: &str) -> Option<String> {
    let cleaned = sanitize_text(raw, MAX_VERSION_CHARS);
    if cleaned.is_empty() || cleaned.eq_ignore_ascii_case("system") {
        return None;
    }
    if cleaned.starts_with("path:") || cleaned.contains('\0') {
        return None;
    }
    let trimmed = strip_leading_v(&cleaned);
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_owned())
}

fn strip_leading_v(value: &str) -> &str {
    value
        .strip_prefix('v')
        .or_else(|| value.strip_prefix('V'))
        .filter(|rest| rest.chars().next().is_some_and(|ch| ch.is_ascii_digit()))
        .unwrap_or(value)
}

/// Opens directories from `cwd` upward to the nearest `.git` root (inclusive),
/// or only `cwd` outside a repository. Never ascends into `$HOME` from a child.
fn open_search_dirs(cwd: &str, home: Option<&Path>) -> Vec<SearchDir> {
    if cwd.is_empty() || cwd.contains('\0') {
        return Vec::new();
    }
    let cwd_path = Path::new(cwd);
    if !cwd_path.is_absolute() {
        return Vec::new();
    }

    let mut dirs = Vec::new();
    let mut found_repo = false;
    for dir in cwd_path.ancestors().take(MAX_ANCESTOR_WALK) {
        if home == Some(dir) && !dirs.is_empty() {
            break;
        }
        let Some(fd) = open_dir(dir) else {
            break;
        };
        let Ok(st) = rustix::fs::fstat(&fd) else {
            break;
        };
        let has_git = statat(fd.as_fd(), ".git", AtFlags::SYMLINK_NOFOLLOW).is_ok();
        dirs.push(SearchDir {
            path: dir.to_path_buf(),
            fd,
            stamp: EntryStamp::from_stat(&st),
        });
        if has_git {
            found_repo = true;
            break;
        }
        if home == Some(dir) {
            break;
        }
    }
    if !found_repo {
        dirs.truncate(1);
    }
    dirs
}

fn dir_cache_is_valid(cached: &CachedDirFacts) -> bool {
    for (dir, expected) in &cached.dirs {
        let Some(current) = stat_dir(dir) else {
            return false;
        };
        if current != *expected {
            return false;
        }
    }
    for (file_path, expected) in &cached.files {
        let Some(current) = stat_regular_nofollow(file_path) else {
            return false;
        };
        if current != *expected {
            return false;
        }
    }
    true
}

fn kube_cache_is_valid(cached: &CachedKubeContext) -> bool {
    cached
        .probes
        .iter()
        .all(|(probe, expected)| stat_kube_probe(probe) == *expected)
}

fn stat_kube_probe(probe: &KubeProbe) -> Option<EntryStamp> {
    match probe {
        KubeProbe::DefaultHome(home) => {
            let home_fd = open_dir(home)?;
            let kube_dir_fd = openat(
                home_fd.as_fd(),
                ".kube",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()?;
            let st = statat(kube_dir_fd.as_fd(), "config", AtFlags::SYMLINK_NOFOLLOW).ok()?;
            (FileType::from_raw_mode(st.st_mode) == FileType::RegularFile)
                .then(|| EntryStamp::from_stat(&st))
        }
        KubeProbe::ExplicitPath(path) => stat_regular_nofollow(path),
    }
}

fn open_dir(path: &Path) -> Option<OwnedFd> {
    openat(
        CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()
}

#[cfg(target_os = "linux")]
fn open_dir_nofollow(path: &Path) -> Option<OwnedFd> {
    openat(
        CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()
}

fn stat_dir(path: &Path) -> Option<EntryStamp> {
    let st = statat(CWD, path, AtFlags::empty()).ok()?;
    (FileType::from_raw_mode(st.st_mode) == FileType::Directory).then(|| EntryStamp::from_stat(&st))
}

fn stat_regular_nofollow(path: &Path) -> Option<EntryStamp> {
    let parent = path.parent()?;
    let name = path.file_name()?;
    let parent_fd = open_dir(parent)?;
    let st = statat(parent_fd.as_fd(), name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    (FileType::from_raw_mode(st.st_mode) == FileType::RegularFile)
        .then(|| EntryStamp::from_stat(&st))
}

/// Returns `true` only when `name` exists directly under `dir_fd` as a regular
/// file (never follows symlinks and never opens FIFOs or devices).
fn has_regular_file_at(dir_fd: &OwnedFd, name: &str) -> bool {
    if !is_safe_single_name(name) {
        return false;
    }
    statat(dir_fd.as_fd(), name, AtFlags::SYMLINK_NOFOLLOW)
        .is_ok_and(|st| FileType::from_raw_mode(st.st_mode) == FileType::RegularFile)
}

fn is_safe_single_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
}

/// Safely opens a single regular file relative to `dir_fd` without following
/// symlinks or blocking on FIFOs/devices, returning its `File` and `EntryStamp`.
fn open_regular_at(dir_fd: &OwnedFd, name: &str, max_bytes: u64) -> Option<(File, EntryStamp)> {
    if !is_safe_single_name(name) {
        return None;
    }
    let st = statat(dir_fd.as_fd(), name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return None;
    }
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    let fd = openat(dir_fd.as_fd(), name, flags, Mode::empty()).ok()?;
    let file = File::from(fd);
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_file() || meta.size() > max_bytes {
        return None;
    }
    Some((file, EntryStamp::from_metadata(&meta)))
}

/// Reads a bounded UTF-8 file relative to `dir_fd`, rejecting NUL bytes and
/// oversized files.
fn read_regular_text_at(
    dir_fd: &OwnedFd,
    name: &str,
    max_bytes: u64,
) -> Option<(String, EntryStamp)> {
    let (file, stamp) = open_regular_at(dir_fd, name, max_bytes)?;
    let text = read_capped_utf8(&file, max_bytes)?;
    Some((text, stamp))
}

fn read_capped_utf8(file: &File, max_bytes: u64) -> Option<String> {
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    let len = u64::try_from(buf.len()).ok()?;
    if len > max_bytes || buf.contains(&0) {
        return None;
    }
    String::from_utf8(buf).ok()
}

// ---------------------------------------------------------------------------
// Project runner detection (safe metadata only)
// ---------------------------------------------------------------------------

/// Detects project runner labels using `statat(..., SYMLINK_NOFOLLOW)` metadata
/// alone (never reads file contents or executes processes).
fn detect_project_runners(dirs: &[SearchDir]) -> String {
    let mut labels: Vec<&'static str> = Vec::new();
    let has_any = |names: &[&str]| {
        dirs.iter()
            .any(|dir| names.iter().any(|name| has_regular_file_at(&dir.fd, name)))
    };

    let mut push = |label: &'static str| {
        if labels.len() < MAX_PROJECT_LABELS && !labels.contains(&label) {
            labels.push(label);
        }
    };

    if has_any(&["Cargo.toml"]) {
        push("cargo");
    }
    if has_any(&["mise.toml", ".mise.toml"]) {
        push("mise");
    }
    if has_any(&["justfile", "Justfile", "JustFile", ".justfile"]) {
        push("just");
    }
    if has_any(&["Makefile", "GNUmakefile", "makefile"]) {
        push("make");
    }
    if has_any(&["package.json"]) {
        push(detect_js_lockfile_runner(dirs));
    }
    if has_any(&["deno.json", "deno.jsonc"]) {
        push("deno");
    }
    if has_any(&[
        "Taskfile.yml",
        "taskfile.yml",
        "Taskfile.yaml",
        "taskfile.yaml",
        "Taskfile.dist.yml",
        "taskfile.dist.yml",
        "Taskfile.dist.yaml",
        "taskfile.dist.yaml",
    ]) {
        push("task");
    }
    if has_any(&["build.gradle", "build.gradle.kts"]) {
        push("gradle");
    }
    if has_any(&["uv.lock"]) {
        push("uv");
    } else if has_any(&["poetry.lock"]) {
        push("poetry");
    } else if has_any(&["pyproject.toml"]) {
        push("python");
    }
    if has_any(&["go.mod"]) {
        push("go");
    }
    if has_any(&[
        "compose.yaml",
        "compose.yml",
        "docker-compose.yaml",
        "docker-compose.yml",
    ]) {
        push("compose");
    }
    if has_any(&["maskfile.md", "Maskfile.md"]) {
        push("mask");
    }
    if has_any(&["flake.nix"]) {
        push("nix");
    }

    labels.join(" ")
}

/// Picks a JS package manager from local lockfile metadata alone.
fn detect_js_lockfile_runner(dirs: &[SearchDir]) -> &'static str {
    const LOCKFILES: &[(&str, &str)] = &[
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
        ("package-lock.json", "npm"),
        ("npm-shrinkwrap.json", "npm"),
    ];

    for dir in dirs {
        let mut found: Option<&'static str> = None;
        for &(file, runner) in LOCKFILES {
            if has_regular_file_at(&dir.fd, file) {
                if found.is_some_and(|prior| prior != runner) {
                    return "npm";
                }
                found = Some(runner);
            }
        }
        if let Some(runner) = found {
            return runner;
        }
    }
    "npm"
}

// ---------------------------------------------------------------------------
// Declarative local language version pins
// ---------------------------------------------------------------------------

/// Collects contextual language versions from safe declarative project pin
/// files without spawning any external tool.
fn detect_language_pins(dirs: &[SearchDir], tracked: &mut Vec<(PathBuf, EntryStamp)>) -> String {
    let mut pins: Vec<(Language, String)> = Vec::new();
    let mut record = |lang: Language, version: String| {
        if !pins.iter().any(|(existing, _)| *existing == lang) {
            pins.push((lang, version));
        }
    };

    for dir in dirs {
        scan_dir_language_pins(dir, tracked, &mut record);
    }

    pins.sort_by_key(|(lang, _)| *lang);
    pins.truncate(MAX_LANGUAGE_ENTRIES);
    pins.into_iter()
        .map(|(lang, ver)| format!("{} {ver}", lang.label()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn scan_dir_language_pins(
    dir: &SearchDir,
    tracked: &mut Vec<(PathBuf, EntryStamp)>,
    record: &mut impl FnMut(Language, String),
) {
    const PLAIN_PINS: &[(&str, Language)] = &[
        (".node-version", Language::Node),
        (".nvmrc", Language::Node),
        (".python-version", Language::Python),
        (".go-version", Language::Go),
        (".ruby-version", Language::Ruby),
        (".java-version", Language::Java),
    ];

    // 1. Dedicated single-language pin files.
    if let Some((text, stamp)) =
        read_regular_text_at(&dir.fd, "rust-toolchain.toml", MAX_PIN_FILE_BYTES)
    {
        tracked.push((dir.path.join("rust-toolchain.toml"), stamp));
        if let Some(ver) = parse_rust_toolchain_toml(&text) {
            record(Language::Rust, ver);
        }
    } else if let Some((text, stamp)) =
        read_regular_text_at(&dir.fd, "rust-toolchain", MAX_PIN_FILE_BYTES)
    {
        tracked.push((dir.path.join("rust-toolchain"), stamp));
        if let Some(ver) = parse_plain_version_file(&text) {
            record(Language::Rust, ver);
        }
    }

    for &(file, lang) in PLAIN_PINS {
        if let Some((text, stamp)) = read_regular_text_at(&dir.fd, file, MAX_PIN_FILE_BYTES) {
            tracked.push((dir.path.join(file), stamp));
            if let Some(ver) = parse_plain_version_file(&text) {
                record(lang, ver);
            }
        }
    }

    // 2. Multi-tool declarative pin files.
    for file in ["mise.toml", ".mise.toml"] {
        if let Some((text, stamp)) = read_regular_text_at(&dir.fd, file, MAX_PIN_FILE_BYTES) {
            tracked.push((dir.path.join(file), stamp));
            for (lang, ver) in parse_mise_toml_tools(&text) {
                record(lang, ver);
            }
        }
    }
    if let Some((text, stamp)) = read_regular_text_at(&dir.fd, ".tool-versions", MAX_PIN_FILE_BYTES)
    {
        tracked.push((dir.path.join(".tool-versions"), stamp));
        for (lang, ver) in parse_tool_versions(&text) {
            record(lang, ver);
        }
    }

    // 3. Project manifest fallbacks (only fill languages not yet pinned).
    if let Some((text, stamp)) = read_regular_text_at(&dir.fd, "package.json", MAX_PIN_FILE_BYTES) {
        tracked.push((dir.path.join("package.json"), stamp));
        for (lang, ver) in parse_package_json_versions(&text) {
            record(lang, ver);
        }
    }
    if let Some((text, stamp)) = read_regular_text_at(&dir.fd, "Cargo.toml", MAX_PIN_FILE_BYTES) {
        tracked.push((dir.path.join("Cargo.toml"), stamp));
        if let Some(ver) = parse_cargo_toml_rust_version(&text) {
            record(Language::Rust, ver);
        }
    }
    if let Some((text, stamp)) = read_regular_text_at(&dir.fd, "go.mod", MAX_PIN_FILE_BYTES) {
        tracked.push((dir.path.join("go.mod"), stamp));
        if let Some(ver) = parse_go_mod_version(&text) {
            record(Language::Go, ver);
        }
    }
    if let Some((text, stamp)) = read_regular_text_at(&dir.fd, "pyproject.toml", MAX_PIN_FILE_BYTES)
    {
        tracked.push((dir.path.join("pyproject.toml"), stamp));
        if let Some(ver) = parse_pyproject_python_version(&text) {
            record(Language::Python, ver);
        }
    }
}

fn parse_plain_version_file(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let body = trimmed.split('#').next().unwrap_or(trimmed).trim();
        let token = body.split_whitespace().next()?;
        return sanitize_version(token);
    }
    None
}

fn parse_rust_toolchain_toml(text: &str) -> Option<String> {
    let doc: toml::Value = toml::from_str(text).ok()?;
    let channel = doc.get("toolchain")?.get("channel")?.as_str()?;
    sanitize_version(channel)
}

fn parse_mise_toml_tools(text: &str) -> Vec<(Language, String)> {
    let Ok(doc) = toml::from_str::<toml::Value>(text) else {
        return Vec::new();
    };
    let Some(tools) = doc.get("tools").and_then(toml::Value::as_table) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (key, value) in tools {
        let Some(lang) = Language::from_tool_name(key) else {
            continue;
        };
        if let Some(raw) = extract_mise_tool_version(value)
            && let Some(ver) = sanitize_version(raw)
        {
            out.push((lang, ver));
        }
    }
    out
}

fn extract_mise_tool_version(value: &toml::Value) -> Option<&str> {
    match value {
        toml::Value::String(s) => Some(s.as_str()),
        toml::Value::Table(tbl) => tbl.get("version").and_then(toml::Value::as_str),
        toml::Value::Array(arr) => arr.iter().find_map(extract_mise_tool_version),
        _ => None,
    }
}

fn parse_tool_versions(text: &str) -> Vec<(Language, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let body = line.split('#').next().unwrap_or(line).trim();
        if body.is_empty() {
            continue;
        }
        let mut parts = body.split_whitespace();
        let Some(tool) = parts.next() else {
            continue;
        };
        let Some(version) = parts.next() else {
            continue;
        };
        if let Some(lang) = Language::from_tool_name(tool)
            && let Some(ver) = sanitize_version(version)
        {
            out.push((lang, ver));
        }
    }
    out
}

fn parse_package_json_versions(text: &str) -> Vec<(Language, String)> {
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(node) = doc
        .get("volta")
        .and_then(|v| v.get("node"))
        .and_then(serde_json::Value::as_str)
        .and_then(sanitize_version)
    {
        out.push((Language::Node, node));
    }
    if let Some(engines) = doc.get("engines").and_then(serde_json::Value::as_object) {
        for (key, lang) in [
            ("node", Language::Node),
            ("bun", Language::Bun),
            ("deno", Language::Deno),
        ] {
            if !out.iter().any(|(existing, _)| *existing == lang)
                && let Some(ver) = engines
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .and_then(sanitize_version)
            {
                out.push((lang, ver));
            }
        }
    }
    out
}

fn parse_cargo_toml_rust_version(text: &str) -> Option<String> {
    let doc: toml::Value = toml::from_str(text).ok()?;
    let raw = doc
        .get("package")
        .and_then(|pkg| pkg.get("rust-version"))
        .and_then(toml::Value::as_str)
        .or_else(|| {
            doc.get("workspace")
                .and_then(|ws| ws.get("package"))
                .and_then(|pkg| pkg.get("rust-version"))
                .and_then(toml::Value::as_str)
        })?;
    sanitize_version(raw)
}

fn parse_go_mod_version(text: &str) -> Option<String> {
    let mut go_ver: Option<String> = None;
    let mut toolchain_ver: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("toolchain")
            && rest.starts_with(char::is_whitespace)
            && let Some(token) = rest.split_whitespace().next()
        {
            let cleaned = token.strip_prefix("go").unwrap_or(token);
            if let Some(ver) = sanitize_version(cleaned) {
                toolchain_ver = Some(ver);
            }
        } else if let Some(rest) = trimmed.strip_prefix("go")
            && rest.starts_with(char::is_whitespace)
            && let Some(token) = rest.split_whitespace().next()
            && let Some(ver) = sanitize_version(token)
        {
            go_ver = Some(ver);
        }
    }
    toolchain_ver.or(go_ver)
}

fn parse_pyproject_python_version(text: &str) -> Option<String> {
    let doc: toml::Value = toml::from_str(text).ok()?;
    let raw = doc
        .get("project")
        .and_then(|proj| proj.get("requires-python"))
        .and_then(toml::Value::as_str)?;
    sanitize_version(raw)
}

// ---------------------------------------------------------------------------
// Kubernetes context (opt-in only, zero secrets retained, no kubectl)
// ---------------------------------------------------------------------------

/// Reads only `current-context` from `KUBECONFIG` or `$HOME/.kube/config`.
fn read_kube_context(
    kubeconfig_env: Option<&OsStr>,
    home_env: Option<&OsStr>,
) -> (String, Vec<(KubeProbe, Option<EntryStamp>)>) {
    let mut tracked = Vec::new();

    if let Some(raw) = kubeconfig_env.filter(|v| !v.is_empty()) {
        for path in std::env::split_paths(raw)
            .filter(|p| !p.as_os_str().is_empty())
            .take(MAX_KUBECONFIG_FILES)
        {
            if !is_safe_kubeconfig_path(&path) {
                continue;
            }
            let stamp = stat_regular_nofollow(&path);
            tracked.push((KubeProbe::ExplicitPath(path.clone()), stamp));
            if stamp.is_some()
                && let Some(file) = open_safe_kubeconfig_path(&path)
                && let Some(ctx) = extract_kube_current_context(&file)
            {
                return (ctx, tracked);
            }
        }
        return (String::new(), tracked);
    }

    let Some(home) = home_env.filter(|v| !v.is_empty()).map(Path::new) else {
        return (String::new(), tracked);
    };
    if !is_safe_kubeconfig_path(home) {
        return (String::new(), tracked);
    }

    let probe = KubeProbe::DefaultHome(home.to_path_buf());
    if let Some((file, stamp)) = open_default_kubeconfig(home) {
        tracked.push((probe, Some(stamp)));
        let ctx = extract_kube_current_context(&file).unwrap_or_default();
        (ctx, tracked)
    } else {
        tracked.push((probe, None));
        (String::new(), tracked)
    }
}

fn is_safe_kubeconfig_path(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    if path.as_os_str().as_encoded_bytes().contains(&0) {
        return false;
    }
    !path
        .components()
        .any(|comp| matches!(comp, Component::ParentDir))
}

/// Opens `$HOME/.kube/config` with `O_NOFOLLOW` on both `.kube` and `config`.
fn open_default_kubeconfig(home: &Path) -> Option<(File, EntryStamp)> {
    let home_fd = open_dir(home)?;
    let kube_dir_fd = openat(
        home_fd.as_fd(),
        ".kube",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    open_regular_at(&kube_dir_fd, "config", MAX_KUBECONFIG_BYTES)
}

/// Opens an explicit absolute kubeconfig path without following a leaf symlink
/// or blocking on a FIFO/device.
fn open_safe_kubeconfig_path(path: &Path) -> Option<File> {
    let parent = path.parent()?;
    let name = path.file_name()?.to_str()?;
    let parent_fd = open_dir(parent)?;
    let (file, _) = open_regular_at(&parent_fd, name, MAX_KUBECONFIG_BYTES)?;
    Some(file)
}

/// Streams a kubeconfig file and extracts only the top-level `current-context`
/// field, discarding every other line immediately so secrets are never kept.
fn extract_kube_current_context(file: &File) -> Option<String> {
    let mut reader = BufReader::new(file.take(MAX_KUBECONFIG_BYTES.saturating_add(1)));
    let mut first_line = String::new();
    let mut total_bytes: u64 = 0;

    loop {
        first_line.clear();
        let read = reader.read_line(&mut first_line).ok()?;
        if read == 0 {
            return None;
        }
        total_bytes = total_bytes.saturating_add(u64::try_from(read).ok()?);
        if total_bytes > MAX_KUBECONFIG_BYTES || first_line.contains('\0') {
            return None;
        }
        let trimmed = first_line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('{') {
            return extract_json_kube_context(first_line, &mut reader, total_bytes);
        }
        if let Some(ctx) = parse_yaml_current_context_line(&first_line) {
            return Some(ctx);
        }
        break;
    }

    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line).ok()?;
        if read == 0 {
            return None;
        }
        total_bytes = total_bytes.saturating_add(u64::try_from(read).ok()?);
        if total_bytes > MAX_KUBECONFIG_BYTES || line.contains('\0') {
            return None;
        }
        if let Some(ctx) = parse_yaml_current_context_line(&line) {
            return Some(ctx);
        }
    }
}

fn extract_json_kube_context(
    mut buf: String,
    reader: &mut impl BufRead,
    initial_bytes: u64,
) -> Option<String> {
    let mut total_bytes = initial_bytes;
    let mut chunk = String::new();
    loop {
        chunk.clear();
        let read = reader.read_line(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        total_bytes = total_bytes.saturating_add(u64::try_from(read).ok()?);
        if total_bytes > MAX_KUBECONFIG_BYTES || chunk.contains('\0') {
            return None;
        }
        buf.push_str(&chunk);
    }
    let doc: serde_json::Value = serde_json::from_str(&buf).ok()?;
    let raw = doc.get("current-context")?.as_str()?;
    let cleaned = sanitize_text(raw, MAX_KUBE_CONTEXT_CHARS);
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Parses a top-level YAML `current-context: <value>` line.
fn parse_yaml_current_context_line(line: &str) -> Option<String> {
    let line = line.strip_suffix('\n').unwrap_or(line);
    let line = line.strip_suffix('\r').unwrap_or(line);
    // Top-level YAML key starts at column 0 (optional UTF-8 BOM stripped).
    let line = line.strip_prefix('\u{feff}').unwrap_or(line);
    let rest = line.strip_prefix("current-context")?;
    let rest = rest.trim_start_matches([' ', '\t']);
    let value = rest.strip_prefix(':')?.trim();
    if value.is_empty() {
        return None;
    }
    let unquoted = parse_yaml_scalar(value)?;
    if matches!(unquoted.as_str(), "" | "~" | "null" | "Null" | "NULL") {
        return None;
    }
    let cleaned = sanitize_text(&unquoted, MAX_KUBE_CONTEXT_CHARS);
    (!cleaned.is_empty()).then_some(cleaned)
}

fn parse_yaml_scalar(raw: &str) -> Option<String> {
    if let Some(inner) = raw.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '"' => return Some(out),
                '\\' => match chars.next()? {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' | 'r' | 't' => {}
                    other => out.push(other),
                },
                other => out.push(other),
            }
        }
        return None;
    }
    if let Some(inner) = raw.strip_prefix('\'') {
        let mut out = String::new();
        let mut chars = inner.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\'' {
                if chars.peek() == Some(&'\'') {
                    let _ = chars.next();
                    out.push('\'');
                } else {
                    return Some(out);
                }
            } else {
                out.push(ch);
            }
        }
        return None;
    }
    // Reject block scalar indicators or flow collections.
    if raw.starts_with(['|', '>', '[', '{', '&', '*']) {
        return None;
    }
    // Strip inline `# comment` when preceded by whitespace.
    let mut end = raw.len();
    let mut prev_ws = false;
    for (idx, ch) in raw.char_indices() {
        if ch == '#' && prev_ws {
            end = idx;
            break;
        }
        prev_ws = ch == ' ' || ch == '\t';
    }
    let plain = raw.get(..end)?.trim();
    (!plain.is_empty()).then(|| plain.to_owned())
}

// ---------------------------------------------------------------------------
// Linux /proc resource usage (opt-in only, graceful unsupported elsewhere)
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
fn open_proc_regular(proc_fd: &OwnedFd, name: &str) -> Option<File> {
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    let fd = openat(proc_fd.as_fd(), name, flags, Mode::empty()).ok()?;
    let file = File::from(fd);
    let meta = file.metadata().ok()?;
    meta.file_type().is_file().then_some(file)
}

#[cfg(target_os = "linux")]
fn read_proc_cpu(proc_fd: &OwnedFd) -> Option<CpuTotals> {
    let file = open_proc_regular(proc_fd, "stat")?;
    let mut reader = BufReader::new(file.take(MAX_PROC_BYTES));
    let mut first_line = String::new();
    let read = reader.read_line(&mut first_line).ok()?;
    if read == 0 {
        return None;
    }
    parse_proc_stat_line(&first_line)
}

#[cfg(target_os = "linux")]
fn read_proc_memory_percent(proc_fd: &OwnedFd) -> Option<u8> {
    let file = open_proc_regular(proc_fd, "meminfo")?;
    let text = read_capped_utf8(&file, MAX_PROC_BYTES)?;
    parse_proc_meminfo(&text)
}

/// Parses the aggregate `cpu ...` line from `/proc/stat`.
///
/// Columns 8+ (`guest`, `guest_nice`) are already included in `user`/`nice` by
/// the Linux kernel and are therefore excluded from the sum.
#[must_use]
#[cfg(any(test, target_os = "linux"))]
fn parse_proc_stat_line(line: &str) -> Option<CpuTotals> {
    let rest = line.strip_prefix("cpu")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let mut fields = rest.split_whitespace().take(8);
    let user: u64 = fields.next()?.parse().ok()?;
    let nice: u64 = fields.next()?.parse().ok()?;
    let system: u64 = fields.next()?.parse().ok()?;
    let idle: u64 = fields.next()?.parse().ok()?;
    let iowait: u64 = fields.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let irq: u64 = fields.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let softirq: u64 = fields.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let steal: u64 = fields.next().and_then(|s| s.parse().ok()).unwrap_or(0);

    let idle_total = idle.saturating_add(iowait);
    let busy = user
        .saturating_add(nice)
        .saturating_add(system)
        .saturating_add(irq)
        .saturating_add(softirq)
        .saturating_add(steal);
    let total = idle_total.saturating_add(busy);
    Some(CpuTotals {
        total,
        idle: idle_total,
    })
}

#[must_use]
#[cfg(any(test, target_os = "linux"))]
fn cpu_percent_between(prev: CpuTotals, cur: CpuTotals) -> Option<u8> {
    let delta_total = cur.total.saturating_sub(prev.total);
    if delta_total == 0 {
        return None;
    }
    let delta_idle = cur.idle.saturating_sub(prev.idle);
    let delta_busy = delta_total.saturating_sub(delta_idle);
    percent_rounded(delta_busy, delta_total)
}

/// Parses `/proc/meminfo` and returns used memory as an integer percentage.
#[must_use]
#[cfg(any(test, target_os = "linux"))]
fn parse_proc_meminfo(text: &str) -> Option<u8> {
    let mut mem_total: Option<u64> = None;
    let mut mem_available: Option<u64> = None;
    let mut mem_free: Option<u64> = None;
    let mut buffers: u64 = 0;
    let mut cached: u64 = 0;

    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(value) = rest
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<u64>().ok())
        else {
            continue;
        };
        match key {
            "MemTotal" => mem_total = Some(value),
            "MemAvailable" => mem_available = Some(value),
            "MemFree" => mem_free = Some(value),
            "Buffers" => buffers = value,
            "Cached" => cached = value,
            _ => {}
        }
        if mem_total.is_some() && mem_available.is_some() {
            break;
        }
    }

    let total = mem_total.filter(|&v| v > 0)?;
    let available = mem_available
        .or_else(|| mem_free.map(|free| free.saturating_add(buffers).saturating_add(cached)))?;
    let used = total.saturating_sub(available);
    percent_rounded(used, total)
}

/// Computes `round(used * 100 / total)` clamped to `0..=100` without floats.
#[must_use]
#[cfg(any(test, target_os = "linux"))]
fn percent_rounded(used: u64, total: u64) -> Option<u8> {
    if total == 0 {
        return None;
    }
    let used = u128::from(used.min(total));
    let total = u128::from(total);
    let half = total.checked_div(2)?;
    let num = used.saturating_mul(100).saturating_add(half);
    let pct = num.checked_div(total)?;
    u8::try_from(pct.min(100)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    #[test]
    fn clock_formats_hh_mm_and_validates_bounds() {
        assert_eq!(format_clock(0, 0), "00:00");
        assert_eq!(format_clock(9, 5), "09:05");
        assert_eq!(format_clock(23, 59), "23:59");
        assert_eq!(format_clock(24, 0), "");
        assert_eq!(format_clock(-1, 10), "");

        let live = local_clock();
        assert_eq!(live.len(), 5, "live clock should be HH:MM: {live:?}");
        assert_eq!(live.as_bytes().get(2), Some(&b':'));
    }

    #[test]
    fn detects_project_runners_from_safe_metadata_and_ignores_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(&root.join(".git/HEAD"), "ref: refs/heads/main\n");
        write(&root.join("Cargo.toml"), "[package]\nname = \"demo\"\n");
        write(&root.join("mise.toml"), "[tasks.check]\nrun = \"true\"\n");
        write(&root.join("package.json"), "{}");
        write(&root.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n");

        // A symlinked justfile must never be counted.
        let target = root.join("real_justfile");
        write(&target, "build:\n\techo hi\n");
        symlink(&target, root.join("justfile")).unwrap();

        let subdir = root.join("crates/app");
        fs::create_dir_all(&subdir).unwrap();

        let mut facts = Facts::default();
        let cfg = StatusBarConfig::default();
        let sample = facts.sample(subdir.to_str().unwrap(), &cfg);

        assert_eq!(sample.project, "cargo mise pnpm");
    }

    #[test]
    fn collects_declarative_language_pins_with_nearest_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(&root.join(".git/HEAD"), "ref: refs/heads/main\n");
        write(
            &root.join("rust-toolchain.toml"),
            "[toolchain]\nchannel = \"1.84.0\"\n",
        );
        write(
            &root.join(".tool-versions"),
            "# comment\nnodejs 20.11.0\npython 3.11.9\njq 1.7\n",
        );
        write(
            &root.join("mise.toml"),
            "[tools]\nnode = \"22.5.0\"\ngo = { version = \"1.23.1\" }\n",
        );

        let child = root.join("sub");
        fs::create_dir_all(&child).unwrap();
        write(&child.join(".node-version"), "v22.12.0\n");

        let mut facts = Facts::default();
        let cfg = StatusBarConfig::default();
        let sample = facts.sample(child.to_str().unwrap(), &cfg);

        // Child `.node-version` wins over parent `mise.toml`/`.tool-versions`,
        // while parent pins for rust, go, and python are inherited up to `.git`.
        assert_eq!(
            sample.languages,
            "rust 1.84.0, go 1.23.1, node 22.12.0, python 3.11.9"
        );
    }

    #[test]
    fn falls_back_to_package_json_cargo_toml_and_filters_control_chars() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            &root.join("package.json"),
            r#"{"engines":{"node":">=20.0.0\u001b[31m\u202e"}}"#,
        );
        write(
            &root.join("Cargo.toml"),
            "[workspace.package]\nrust-version = \"1.97\"\n",
        );

        let mut facts = Facts::default();
        let sample = facts.sample(root.to_str().unwrap(), &StatusBarConfig::default());

        assert_eq!(sample.languages, "rust 1.97, node >=20.0.0[31m");
        assert!(!sample.languages.chars().any(is_unsafe_char));
    }

    #[test]
    fn refuses_symlink_and_fifo_language_pins() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let outside = dir.path().join("secret");
        write(&outside, "99.0.0\n");
        symlink(&outside, root.join(".node-version")).unwrap();

        let fifo_path = root.join(".python-version");
        nix::unistd::mkfifo(
            fifo_path.as_path(),
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .unwrap();

        let mut facts = Facts::default();
        let sample = facts.sample(root.to_str().unwrap(), &StatusBarConfig::default());

        assert_eq!(sample.languages, "");
    }

    #[test]
    fn dir_cache_invalidates_when_pin_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(&root.join(".node-version"), "20.11.0\n");

        let mut facts = Facts::default();
        let cfg = StatusBarConfig::default();
        let first = facts.sample(root.to_str().unwrap(), &cfg);
        assert_eq!(first.languages, "node 20.11.0");

        // Different size guarantees invalidation even on coarse mtime ticks.
        write(&root.join(".node-version"), "22.14.0-rc1\n");
        let second = facts.sample(root.to_str().unwrap(), &cfg);
        assert_eq!(second.languages, "node 22.14.0-rc1");
    }

    #[test]
    fn kubernetes_is_gated_by_allow_kubernetes_and_never_leaks_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let kube_file = dir.path().join("config");
        write(
            &kube_file,
            "apiVersion: v1\nkind: Config\nusers:\n- name: admin\n  user:\n    token: super-secret-bearer-token\n    client-key-data: c2VjcmV0LWtleQ==\ncurrent-context: \"prod-eu\x1b[31m\u{202e}\" # active cluster\n",
        );

        let mut facts = Facts::default();
        let denied = facts.sample(dir.path().to_str().unwrap(), &StatusBarConfig::default());
        assert_eq!(denied.kubernetes, "");

        let ctx = facts.sample_kubeconfig(Some(kube_file.as_os_str()), None);
        assert_eq!(ctx, "prod-eu[31m");
        assert!(!ctx.contains("super-secret"));
        assert!(!ctx.contains("c2VjcmV0"));
        assert!(!ctx.chars().any(is_unsafe_char));

        // FIFO kubeconfig must never block and yields empty.
        let fifo = dir.path().join("kube.fifo");
        nix::unistd::mkfifo(
            fifo.as_path(),
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .unwrap();
        assert_eq!(facts.sample_kubeconfig(Some(fifo.as_os_str()), None), "");

        // Missing current-context yields empty string, never secret lines.
        let secret_only = dir.path().join("secret-only");
        write(
            &secret_only,
            "apiVersion: v1\nusers:\n- user:\n    token: never-leak\n",
        );
        let empty = facts.sample_kubeconfig(Some(secret_only.as_os_str()), None);
        assert_eq!(empty, "");
    }

    #[test]
    fn kubernetes_reads_default_home_and_rejects_symlinks_or_relative_paths() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        write(
            &home.join(".kube/config"),
            "apiVersion: v1\ncurrent-context: kind-dev # local\n",
        );

        let mut facts = Facts::default();
        assert_eq!(
            facts.sample_kubeconfig(None, Some(home.as_os_str())),
            "kind-dev"
        );

        // Multi-path KUBECONFIG: skip relative, fall through missing, pick valid.
        let second = dir.path().join("second.yaml");
        write(&second, "current-context: 'staging''1'\n");
        let missing = dir.path().join("missing.yaml");
        let joined =
            std::env::join_paths([PathBuf::from("relative/config"), missing, second.clone()])
                .unwrap();
        assert_eq!(facts.sample_kubeconfig(Some(&joined), None), "staging'1");

        // Symlinked kubeconfig must be rejected.
        let link = dir.path().join("link.yaml");
        symlink(&second, &link).unwrap();
        assert_eq!(facts.sample_kubeconfig(Some(link.as_os_str()), None), "");

        // JSON kubeconfig is also supported.
        let json_cfg = dir.path().join("kube.json");
        write(
            &json_cfg,
            r#"{"apiVersion":"v1","current-context":"json-cluster","users":[{"token":"secret"}]}"#,
        );
        assert_eq!(
            facts.sample_kubeconfig(Some(json_cfg.as_os_str()), None),
            "json-cluster"
        );
    }

    #[test]
    fn proc_parsers_compute_cpu_delta_and_memory_percentages() {
        let t0 = parse_proc_stat_line("cpu  100 0 50 850 0 0 0 0 999 999").unwrap();
        let t1 = parse_proc_stat_line("cpu  150 10 90 950 0 0 0 0 1200 1200").unwrap();
        // Delta total = 200 (busy 100, idle 100) => 50%.
        assert_eq!(cpu_percent_between(t0, t1), Some(50));
        // Zero delta returns None rather than dividing by zero.
        assert_eq!(cpu_percent_between(t1, t1), None);

        let meminfo = "\
MemTotal:       16000000 kB
MemFree:         2000000 kB
MemAvailable:    4000000 kB
Buffers:          500000 kB
";
        // Used = 12_000_000 / 16_000_000 = 75%.
        assert_eq!(parse_proc_meminfo(meminfo), Some(75));

        // Legacy fallback without MemAvailable.
        let legacy = "\
MemTotal:       1000 kB
MemFree:         200 kB
Buffers:         100 kB
Cached:          200 kB
";
        assert_eq!(parse_proc_meminfo(legacy), Some(50));
    }

    #[test]
    fn rejects_oversized_pin_files_and_invalidates_kube_cache_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // Exceeds MAX_PIN_FILE_BYTES (64 KiB) -> must be ignored without reading all.
        let oversized = "a".repeat(70_000);
        write(&root.join(".node-version"), &oversized);
        let mut facts = Facts::default();
        let sample = facts.sample(root.to_str().unwrap(), &StatusBarConfig::default());
        assert_eq!(sample.languages, "");

        // Kube cache invalidates when file content changes, and rejects symlinked `.kube` dir.
        let kube = root.join("kube.yaml");
        write(&kube, "current-context: alpha\n");
        assert_eq!(
            facts.sample_kubeconfig(Some(kube.as_os_str()), None),
            "alpha"
        );
        write(&kube, "current-context: beta-cluster\n");
        assert_eq!(
            facts.sample_kubeconfig(Some(kube.as_os_str()), None),
            "beta-cluster"
        );

        let fake_home = root.join("home_symlink_kube");
        let real_kube = root.join("real_kube");
        write(&real_kube.join("config"), "current-context: leaked\n");
        fs::create_dir_all(&fake_home).unwrap();
        symlink(&real_kube, fake_home.join(".kube")).unwrap();
        assert_eq!(
            facts.sample_kubeconfig(None, Some(fake_home.as_os_str())),
            ""
        );
    }

    #[test]
    fn resources_are_gated_by_allow_resources() {
        let dir = tempfile::tempdir().unwrap();
        let mut facts = Facts::default();

        let off = StatusBarConfig::default();
        let sample_off = facts.sample(dir.path().to_str().unwrap(), &off);
        assert_eq!(sample_off.cpu, "");
        assert_eq!(sample_off.memory, "");

        let on = StatusBarConfig {
            allow_resources: true,
            ..StatusBarConfig::default()
        };
        let sample_on = facts.sample(dir.path().to_str().unwrap(), &on);
        #[cfg(target_os = "linux")]
        {
            assert!(sample_on.cpu.ends_with('%'), "cpu: {:?}", sample_on.cpu);
            assert!(
                sample_on.memory.ends_with('%'),
                "memory: {:?}",
                sample_on.memory
            );
        }
        #[cfg(not(target_os = "linux"))]
        {
            assert_eq!(sample_on.cpu, "");
            assert_eq!(sample_on.memory, "");
        }
    }
}
