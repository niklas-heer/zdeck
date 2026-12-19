//! `zdeck project`: a read-only overview of the project in the current directory.
//!
//! The overview answers "how do I work in this repository?" in one screen:
//! README getting-started steps, pinned tool versions, Git state, recent runs
//! in this directory, real project tasks, and test/dev recommendations.
//!
//! Safety rules:
//!
//! - Nothing from the project is executed. Files are read from a fixed
//!   allowlist of names in the project root, without following symlinks, and
//!   each read is capped. FIFOs and devices are refused.
//! - Tasks come from the same static providers as the `Alt-T` picker. Git state
//!   comes from the status bar provider, which disables hooks and fsmonitor.
//! - All displayed text is stripped of control and invisible characters and
//!   capped. Text that looks like it holds a secret is dropped (README steps,
//!   pins) or hidden (history).
//! - Suggested commands are catalog constants or provider-built task
//!   commands. README text is shown as a description, never as a command.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{IsTerminal as _, Read as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rustix::fs::{Mode, OFlags};
use serde::Serialize;
use serde_json::Value;
use zdeck_core::output::{is_invisible, sensitive_script};
use zdeck_core::{
    Generation, GitStatusInfo, HistoryEntry, ProjectTask, QueryData, QueryKind, QueryRequest,
    SourceId,
};
use zdeck_providers::git::GitProvider;
use zdeck_providers::plugin::PluginProvider;
use zdeck_providers::{CancelToken, Provider as _};

use crate::config::{self, FileConfig};
use crate::history_store;

/// Largest manifest or pin file read, in bytes.
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
/// Largest README read, in bytes.
const MAX_README_BYTES: u64 = 128 * 1024;
/// Most README lines inspected.
const MAX_README_LINES: usize = 4000;
/// Most README steps kept.
const MAX_STEPS: usize = 8;
/// Longest README step, in characters.
const MAX_STEP_CHARS: usize = 160;
/// Most pins kept.
const MAX_PINS: usize = 16;
/// Most recent runs shown.
const MAX_HISTORY: usize = 5;
/// Saved history rows inspected for recent runs.
const HISTORY_SCAN: usize = zdeck_core::session::MAX_LOCAL_HISTORY;
/// Tasks shown per group in the text view.
const TEXT_TASKS_PER_GROUP: usize = 10;
/// Groups shown in the text view.
const TEXT_GROUPS: usize = 8;
/// Rows returned by [`overview`].
const MAX_OVERVIEW_ROWS: usize = 24;
/// Directory levels searched upward for `.git`.
const MAX_ROOT_DEPTH: usize = 64;

/// README file names checked, in order.
const README_NAMES: &[&str] = &[
    "README.md",
    "readme.md",
    "Readme.md",
    "README.markdown",
    "README.rst",
    "README.txt",
    "README",
];

/// Manifests that identify a language or ecosystem.
const LANGUAGES: &[(&str, &str)] = &[
    ("Cargo.toml", "Rust"),
    ("go.mod", "Go"),
    ("package.json", "JavaScript"),
    ("tsconfig.json", "TypeScript"),
    ("deno.json", "Deno"),
    ("pyproject.toml", "Python"),
    ("requirements.txt", "Python"),
    ("setup.py", "Python"),
    ("Gemfile", "Ruby"),
    ("pom.xml", "Java"),
    ("build.gradle", "Java"),
    ("build.gradle.kts", "Kotlin"),
    ("mix.exs", "Elixir"),
    ("composer.json", "PHP"),
    ("Package.swift", "Swift"),
    ("build.zig", "Zig"),
    ("CMakeLists.txt", "C/C++"),
    ("flake.nix", "Nix"),
    ("Brewfile", "Homebrew"),
];

/// Single-line version files and the tool each pins.
const VERSION_FILES: &[(&str, &str)] = &[
    (".nvmrc", "node"),
    (".node-version", "node"),
    (".python-version", "python"),
    (".ruby-version", "ruby"),
    (".go-version", "go"),
    (".java-version", "java"),
    (".terraform-version", "terraform"),
];

/// Fenced code languages treated as shell steps.
const SHELL_FENCES: &[&str] = &[
    "", "sh", "bash", "shell", "zsh", "fish", "console", "terminal",
];

/// Heading words that mark a getting-started section.
const START_HEADINGS: &[&str] = &[
    "getting started",
    "get started",
    "quick start",
    "quickstart",
    "install",
    "setup",
    "set up",
    "usage",
    "develop",
    "building",
    "build",
    "running",
    "run locally",
    "contributing",
    "local",
];

/// Order of recommendation kinds.
const KINDS: &[&str] = &["setup", "check", "test", "dev", "build"];

/// One pinned tool version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Pin {
    /// Tool name, such as `node` or `rust`.
    tool: String,
    /// Version or requirement as written.
    version: String,
    /// File the pin came from.
    source: &'static str,
}

/// Getting-started facts from the README.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
struct Readme {
    /// README file name.
    file: &'static str,
    /// First level-one heading.
    title: Option<String>,
    /// First prose paragraph line.
    summary: Option<String>,
    /// Shell lines from getting-started sections. Display only.
    steps: Vec<String>,
}

/// One suggested command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Recommendation {
    /// `setup`, `check`, `test`, `dev`, or `build`.
    kind: &'static str,
    /// Command to stage in the editor.
    command: String,
    /// Why the command is suggested.
    reason: String,
}

/// Facts read from files only, without tasks, Git, or history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Facts {
    root: PathBuf,
    name: String,
    languages: Vec<&'static str>,
    pins: Vec<Pin>,
    readme: Option<Readme>,
    recommendations: Vec<Recommendation>,
}

/// One task row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct TaskRow {
    command: String,
    name: String,
    description: Option<String>,
}

/// Tasks that share a runner and workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct TaskGroup {
    workspace: Option<String>,
    runner: String,
    tasks: Vec<TaskRow>,
}

/// Git state for the JSON report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct GitSummary {
    branch: String,
    detached: bool,
    staged: u32,
    unstaged: u32,
    untracked: u32,
    ahead: u32,
    behind: u32,
}

impl From<GitStatusInfo> for GitSummary {
    fn from(info: GitStatusInfo) -> Self {
        Self {
            branch: clean(&info.branch, 80),
            detached: info.detached,
            staged: info.staged,
            unstaged: info.unstaged,
            untracked: info.untracked,
            ahead: info.ahead,
            behind: info.behind,
        }
    }
}

/// One recent run in this project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct RecentRun {
    /// `None` when the command looked like it held a secret.
    command: Option<String>,
    exit_code: Option<i32>,
    age_secs: Option<u64>,
}

/// Everything `zdeck project` reports.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Report {
    facts: Facts,
    git: Option<GitSummary>,
    groups: Vec<TaskGroup>,
    task_count: usize,
    tasks_truncated: bool,
    history: Option<Vec<RecentRun>>,
}

/// Safe, short overview rows for the deck's actions list.
///
/// Each command is a catalog constant (or a fixed README viewer); README
/// steps appear only in descriptions. Excludes tasks and Git, which the
/// caller merges separately. Reads a bounded set of files and runs nothing.
pub fn overview(cwd: &str) -> Vec<ProjectTask> {
    overview_rows(&facts(Path::new(cwd)))
}

fn overview_rows(facts: &Facts) -> Vec<ProjectTask> {
    let mut rows = Vec::new();
    let mut push = |command: String, description: String| {
        if rows.len() < MAX_OVERVIEW_ROWS && !description.is_empty() {
            rows.push(ProjectTask {
                workspace: None,
                command,
                preview: None,
                description: Some(description),
            });
        }
    };
    let viewer = facts
        .readme
        .as_ref()
        .map(|readme| readme_command(readme.file));
    let mut about = facts.name.clone();
    if !facts.languages.is_empty() {
        let _ = write!(about, " · {}", facts.languages.join(", "));
    }
    if let Some(summary) = facts.readme.as_ref().and_then(|r| r.summary.as_deref()) {
        let _ = write!(about, " · {summary}");
    }
    push(
        viewer.clone().unwrap_or_else(|| String::from("ls -a")),
        clean(&format!("Project: {about}"), 240),
    );
    if let (Some(readme), Some(viewer)) = (&facts.readme, &viewer) {
        for (index, step) in readme.steps.iter().enumerate() {
            push(
                viewer.clone(),
                format!("README step {}: {step}", index.saturating_add(1)),
            );
        }
    }
    for pin in &facts.pins {
        push(
            pin_command(pin).to_owned(),
            format!("Pinned {} {} in {}", pin.tool, pin.version, pin.source),
        );
    }
    for rec in &facts.recommendations {
        push(
            rec.command.clone(),
            format!("{}: {}", capitalize(rec.kind), rec.reason),
        );
    }
    rows
}

/// Runs `zdeck project [--json]`.
pub fn run(json: bool) -> ExitCode {
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(error) => {
            eprintln!("zdeck: cannot read the current directory: {error}");
            return ExitCode::FAILURE;
        }
    };
    let (config, _) = FileConfig::load_default();
    let report = collect(&cwd, &config);
    if json {
        crate::report::write(&format!("{}\n", render_json(&report)))
    } else {
        let style = Style {
            color: std::io::stdout().is_terminal() && !config::no_color_requested(),
        };
        crate::report::write(&render_text(&report, style, home().as_deref()))
    }
}

fn collect(cwd: &Path, config: &FileConfig) -> Report {
    let mut facts = facts(cwd);
    let cancel = CancelToken::new();
    let (tasks, tasks_truncated) = cwd.to_str().map_or_else(
        || (Vec::new(), false),
        |cwd| {
            PluginProvider::from_config(&config.plugin_config())
                .project_tasks(cwd, &cancel)
                .map_or_else(|_| (Vec::new(), false), |t| (t.entries, t.truncated))
        },
    );
    facts.recommendations = merge_recommendations(&tasks, &facts.recommendations);
    let git = facts
        .root
        .to_str()
        .and_then(|root| git_status(root, &cancel));
    let history = config.local_history.then(|| {
        history_store::load(HISTORY_SCAN)
            .map(|rows| recent_runs(&rows, &facts.root, &config.history_exclude))
            .unwrap_or_default()
    });
    Report {
        task_count: tasks.len(),
        groups: group_tasks(&tasks),
        tasks_truncated,
        git,
        history,
        facts,
    }
}

fn git_status(root: &str, cancel: &CancelToken) -> Option<GitSummary> {
    let request = QueryRequest {
        generation: Generation(0),
        source: SourceId::Git,
        kind: QueryKind::GitStatus {
            cwd: root.to_owned(),
        },
    };
    match GitProvider::new().run(&request, cancel).outcome {
        Ok(QueryData::GitStatus(Some(info))) => Some(info.into()),
        _ => None,
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
}

// ---------------------------------------------------------------------------
// File facts
// ---------------------------------------------------------------------------

/// Reads the static facts for the project containing `cwd`.
fn facts(cwd: &Path) -> Facts {
    let root = project_root(cwd);
    let reader = |name: &str| read_capped(&root, name, MAX_MANIFEST_BYTES);
    let mut name = None;
    let mut pins: Vec<(String, String, &'static str)> = Vec::new();
    let cargo = reader("Cargo.toml").and_then(|text| text.parse::<toml::Table>().ok());
    let package = reader("package.json").and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let pyproject = reader("pyproject.toml").and_then(|text| text.parse::<toml::Table>().ok());

    pins.extend(file_pins(&reader));
    if let Some(cargo) = &cargo {
        name = name.or_else(|| table_str(cargo, &["package", "name"]));
        if let Some(version) = table_str(cargo, &["package", "rust-version"])
            .or_else(|| table_str(cargo, &["workspace", "package", "rust-version"]))
        {
            pins.push((String::from("rust"), format!(">={version}"), "Cargo.toml"));
        }
    }
    if let Some(package) = &package {
        name = name.or_else(|| {
            package
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        pins.extend(
            package_json_pins(package)
                .into_iter()
                .map(|(t, v)| (t, v, "package.json")),
        );
    }
    if let Some(pyproject) = &pyproject {
        name = name.or_else(|| table_str(pyproject, &["project", "name"]));
        if let Some(version) = table_str(pyproject, &["project", "requires-python"]) {
            pins.push((String::from("python"), version, "pyproject.toml"));
        }
    }

    let has = |file: &str| exists(&root, file);
    let mut languages: Vec<&'static str> = Vec::new();
    for (file, language) in LANGUAGES {
        if has(file) && !languages.contains(language) {
            languages.push(language);
        }
    }
    let readme = README_NAMES.iter().find_map(|file| {
        read_capped(&root, file, MAX_README_BYTES).map(|text| parse_readme(file, &text))
    });
    let recommendations = manifest_recommendations(&Manifests {
        has: &has,
        cargo: cargo.as_ref(),
        package: package.as_ref(),
    });
    let dir_name = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Facts {
        name: [name.as_deref(), Some(dir_name.as_str())]
            .into_iter()
            .flatten()
            .map(|name| clean(name, 60))
            .find(|name| !name.is_empty() && !sensitive_script(name))
            .unwrap_or_else(|| String::from("project")),
        root,
        languages,
        pins: pins
            .into_iter()
            .filter_map(|(tool, version, source)| pin(&tool, &version, source))
            .fold(Vec::new(), |mut out, pin| {
                if out.len() < MAX_PINS && !out.contains(&pin) {
                    out.push(pin);
                }
                out
            }),
        readme,
        recommendations,
    }
}

/// Pins from dedicated tool and version files.
fn file_pins(reader: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String, &'static str)> {
    let mut pins = Vec::new();
    for file in ["mise.toml", ".mise.toml"] {
        if let Some(text) = reader(file) {
            pins.extend(mise_tools(&text).into_iter().map(|(t, v)| (t, v, file)));
        }
    }
    if let Some(text) = reader(".tool-versions") {
        pins.extend(
            tool_versions(&text)
                .into_iter()
                .map(|(t, v)| (t, v, ".tool-versions")),
        );
    }
    if let Some(text) = reader("rust-toolchain.toml") {
        if let Some(channel) = rust_toolchain_toml(&text) {
            pins.push((String::from("rust"), channel, "rust-toolchain.toml"));
        }
    } else if let Some(line) = reader("rust-toolchain").as_deref().and_then(first_line) {
        pins.push((String::from("rust"), line.to_owned(), "rust-toolchain"));
    }
    for (file, tool) in VERSION_FILES {
        if let Some(line) = reader(file).as_deref().and_then(first_line) {
            pins.push(((*tool).to_owned(), line.to_owned(), file));
        }
    }
    if let Some(text) = reader("go.mod") {
        pins.extend(go_mod(&text).into_iter().map(|(t, v)| (t, v, "go.mod")));
    }
    pins
}

/// Nearest ancestor holding `.git`, or `cwd` itself.
fn project_root(cwd: &Path) -> PathBuf {
    cwd.ancestors()
        .take(MAX_ROOT_DEPTH)
        .find(|dir| exists(dir, ".git"))
        .unwrap_or(cwd)
        .to_path_buf()
}

fn exists(dir: &Path, name: &str) -> bool {
    dir.join(name).symlink_metadata().is_ok()
}

/// Reads at most `cap` bytes of a regular file, refusing symlinks and FIFOs.
fn read_capped(dir: &Path, name: &str, cap: u64) -> Option<String> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = rustix::fs::open(dir.join(name), flags, Mode::empty()).ok()?;
    let file = File::from(fd);
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(cap).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn table_str(table: &toml::Table, path: &[&str]) -> Option<String> {
    let (last, parents) = path.split_last()?;
    let mut current = table;
    for key in parents {
        current = current.get(*key)?.as_table()?;
    }
    current.get(*last)?.as_str().map(str::to_owned)
}

fn first_line(text: &str) -> Option<&str> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
}

fn tool_versions(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let line = line.split('#').next()?;
            let mut words = line.split_whitespace();
            Some((words.next()?.to_owned(), words.next()?.to_owned()))
        })
        .collect()
}

fn mise_tools(text: &str) -> Vec<(String, String)> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    let Some(tools) = table.get("tools").and_then(toml::Value::as_table) else {
        return Vec::new();
    };
    tools
        .iter()
        .filter_map(|(tool, value)| {
            let version = match value {
                toml::Value::String(s) => Some(s.clone()),
                toml::Value::Array(items) => items.first()?.as_str().map(str::to_owned),
                toml::Value::Table(t) => t.get("version")?.as_str().map(str::to_owned),
                _ => None,
            }?;
            Some((tool.clone(), version))
        })
        .collect()
}

fn rust_toolchain_toml(text: &str) -> Option<String> {
    table_str(
        &text.parse::<toml::Table>().ok()?,
        &["toolchain", "channel"],
    )
}

fn go_mod(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(version) = line.strip_prefix("go ") {
            out.push((String::from("go"), version.trim().to_owned()));
        } else if let Some(version) = line.strip_prefix("toolchain go") {
            out.push((String::from("go toolchain"), version.trim().to_owned()));
        }
    }
    out
}

fn package_json_pins(package: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(manager) = package.get("packageManager").and_then(Value::as_str)
        && let Some((tool, version)) = manager.split_once('@')
    {
        let version = version.split('+').next().unwrap_or_default();
        out.push((tool.to_owned(), version.to_owned()));
    }
    if let Some(engines) = package.get("engines").and_then(Value::as_object) {
        for (tool, version) in engines {
            if let Some(version) = version.as_str() {
                out.push((tool.clone(), version.to_owned()));
            }
        }
    }
    out
}

/// Validates a pin, or drops it when a field is malformed or looks secret.
fn pin(tool: &str, version: &str, source: &'static str) -> Option<Pin> {
    let tool = tool.trim();
    let version = version.trim();
    let tool_ok = !tool.is_empty()
        && tool.len() <= 40
        && tool
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || "-_./@: ".contains(ch));
    let version_ok = !version.is_empty()
        && version.len() <= 40
        && version
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || "._+-~^<>=*, |@/:!".contains(ch));
    (tool_ok && version_ok && !sensitive_script(version)).then(|| Pin {
        tool: tool.to_owned(),
        version: version.to_owned(),
        source,
    })
}

/// Static command that confirms a pin, from a fixed catalog.
fn pin_command(pin: &Pin) -> &'static str {
    match (pin.source, pin.tool.as_str()) {
        ("mise.toml" | ".mise.toml" | ".tool-versions", _) => "mise install",
        ("rust-toolchain.toml" | "rust-toolchain", _) => "rustup show",
        (_, "rust") => "rustc --version",
        (_, "node") => "node --version",
        (_, "python") => "python3 --version",
        (_, "ruby") => "ruby --version",
        (_, "go" | "go toolchain") => "go version",
        (_, "java") => "java -version",
        (_, "pnpm") => "pnpm --version",
        (_, "yarn") => "yarn --version",
        (_, "bun") => "bun --version",
        (_, "npm") => "npm --version",
        (_, "terraform") => "terraform version",
        _ => "mise ls --current",
    }
}

/// A fixed pager command for an allowlisted README name.
fn readme_command(file: &str) -> String {
    format!("less {file}")
}

// ---------------------------------------------------------------------------
// README
// ---------------------------------------------------------------------------

fn parse_readme(file: &'static str, text: &str) -> Readme {
    let mut readme = Readme {
        file,
        ..Readme::default()
    };
    let mut fence: Option<(char, bool, bool)> = None;
    let mut in_start = false;
    let mut pending = String::new();
    for raw in text.lines().take(MAX_README_LINES) {
        let line = raw.trim();
        if let Some((marker, lang)) = fence_open(line) {
            match fence {
                Some((open, _, _)) if open == marker => {
                    fence = None;
                    pending.clear();
                }
                Some(_) => {}
                None => {
                    let lang = lang.to_ascii_lowercase();
                    let console = matches!(lang.as_str(), "console" | "terminal");
                    fence = Some((marker, SHELL_FENCES.contains(&lang.as_str()), console));
                }
            }
            continue;
        }
        if let Some((_, shell, console)) = fence {
            if shell && in_start && readme.steps.len() < MAX_STEPS {
                take_step(line, console, &mut pending, &mut readme.steps);
            }
            continue;
        }
        if let Some((level, heading)) = heading(line) {
            let lower = heading.to_ascii_lowercase();
            if level == 1 && readme.title.is_none() {
                readme.title = safe(&strip_markdown(heading), 80);
            }
            in_start = level > 1 && START_HEADINGS.iter().any(|w| lower.contains(w));
            continue;
        }
        if readme.summary.is_none() && is_prose(line) {
            readme.summary = safe(&strip_markdown(line), 160);
        }
    }
    readme
}

/// Returns the fence character and info string of a code fence line.
fn fence_open(line: &str) -> Option<(char, &str)> {
    for (marker, open) in [('`', "```"), ('~', "~~~")] {
        if let Some(rest) = line.strip_prefix(open) {
            let lang = rest
                .trim_start_matches(marker)
                .trim()
                .split([' ', ',', '{'])
                .next()
                .unwrap_or_default();
            return Some((marker, lang));
        }
    }
    None
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.chars().take_while(|ch| *ch == '#').count();
    let rest = line.get(level..)?;
    ((1..=6).contains(&level) && rest.starts_with(' ')).then(|| (level, rest.trim()))
}

fn is_prose(line: &str) -> bool {
    line.len() > 20 && line.chars().next().is_some_and(char::is_alphanumeric)
}

fn take_step(line: &str, console: bool, pending: &mut String, steps: &mut Vec<String>) {
    let command = if pending.is_empty() {
        let prompt = ["$ ", "% "].iter().find_map(|p| line.strip_prefix(p));
        match (prompt, console) {
            (Some(command), _) => command,
            (None, true) => return,
            (None, false) if line.is_empty() || line.starts_with('#') => return,
            (None, false) => line,
        }
    } else {
        line
    };
    if let Some(head) = command.strip_suffix('\\') {
        pending.push_str(head.trim());
        pending.push(' ');
        return;
    }
    pending.push_str(command.trim());
    let step = std::mem::take(pending);
    if let Some(step) = safe(&step, MAX_STEP_CHARS)
        && !steps.contains(&step)
    {
        steps.push(step);
    }
}

/// Keeps the visible text of links, drops images, HTML tags and emphasis markers.
fn strip_markdown(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '*' | '`' | '[' => {}
            '!' if chars.peek() == Some(&'[') => {}
            '<' if chars
                .peek()
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == '/') =>
            {
                for skip in chars.by_ref() {
                    if skip == '>' {
                        break;
                    }
                }
            }
            ']' => {
                if chars.peek() == Some(&'(') {
                    for skip in chars.by_ref() {
                        if skip == ')' {
                            break;
                        }
                    }
                }
            }
            _ => out.push(ch),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Recommendations
// ---------------------------------------------------------------------------

struct Manifests<'a> {
    has: &'a dyn Fn(&str) -> bool,
    cargo: Option<&'a toml::Table>,
    package: Option<&'a Value>,
}

fn manifest_recommendations(m: &Manifests<'_>) -> Vec<Recommendation> {
    let mut out = Vec::new();
    let mut add = |kind: &'static str, command: &str, reason: &str| {
        if !out.iter().any(|r: &Recommendation| r.kind == kind) {
            out.push(Recommendation {
                kind,
                command: command.to_owned(),
                reason: reason.to_owned(),
            });
        }
    };
    if (m.has)("mise.toml") || (m.has)(".mise.toml") || (m.has)(".tool-versions") {
        add("setup", "mise install", "install the pinned tool versions");
    }
    if let Some(cargo) = m.cargo {
        add(
            "check",
            "cargo clippy --all-targets",
            "Rust lints (Cargo.toml)",
        );
        add("test", "cargo test", "Rust tests (Cargo.toml)");
        if cargo.contains_key("package") {
            add("dev", "cargo run", "run the Rust binary (Cargo.toml)");
        }
        add("build", "cargo build", "Rust build (Cargo.toml)");
    }
    if let Some(package) = m.package {
        let pm = node_manager(m.has, package);
        let scripts = package.get("scripts").and_then(Value::as_object);
        let script = |name: &str| scripts.is_some_and(|s| s.contains_key(name));
        let reason = format!("{pm} scripts (package.json)");
        add(
            "setup",
            &format!("{pm} install"),
            "install Node dependencies",
        );
        if script("lint") {
            add("check", &format!("{pm} run lint"), &reason);
        }
        if script("test") {
            add("test", &format!("{pm} test"), &reason);
        }
        for name in ["dev", "start"] {
            if script(name) {
                add("dev", &format!("{pm} run {name}"), &reason);
            }
        }
        if script("build") {
            add("build", &format!("{pm} run build"), &reason);
        }
    }
    if (m.has)("go.mod") {
        add("check", "go vet ./...", "Go vet (go.mod)");
        add("test", "go test ./...", "Go tests (go.mod)");
        add("build", "go build ./...", "Go build (go.mod)");
    }
    if (m.has)("pyproject.toml") || (m.has)("requirements.txt") {
        if (m.has)("uv.lock") {
            add("setup", "uv sync", "install Python dependencies (uv.lock)");
            add("test", "uv run pytest", "Python tests (uv.lock)");
        } else if (m.has)("poetry.lock") {
            add(
                "setup",
                "poetry install",
                "install Python dependencies (poetry.lock)",
            );
            add("test", "poetry run pytest", "Python tests (poetry.lock)");
        } else {
            add("test", "python3 -m pytest", "Python tests");
        }
    }
    if (m.has)("Gemfile") {
        add("setup", "bundle install", "install Ruby gems (Gemfile)");
    }
    if (m.has)("deno.json") {
        add("test", "deno test", "Deno tests (deno.json)");
    }
    if (m.has)("build.zig") {
        add("test", "zig build test", "Zig tests (build.zig)");
        add("build", "zig build", "Zig build (build.zig)");
    }
    // System packages come first and do not replace the project's own setup step.
    if (m.has)("Brewfile") {
        out.splice(0..0, brewfile_recommendations());
    }
    sort_kinds(&mut out);
    out
}

/// Setup steps for the packages listed in a `Brewfile`.
fn brewfile_recommendations() -> [Recommendation; 2] {
    let setup = |command: &str, reason: &str| Recommendation {
        kind: "setup",
        command: command.to_owned(),
        reason: reason.to_owned(),
    };
    [
        setup(
            "brew bundle check",
            "see whether the Homebrew packages are installed (Brewfile)",
        ),
        setup(
            "brew bundle install",
            "install the Homebrew packages (Brewfile)",
        ),
    ]
}

/// Package manager named by `packageManager` or a lockfile, else `npm`.
fn node_manager(has: &dyn Fn(&str) -> bool, package: &Value) -> &'static str {
    let declared = package
        .get("packageManager")
        .and_then(Value::as_str)
        .and_then(|value| value.split('@').next());
    match declared {
        Some("pnpm") => "pnpm",
        Some("yarn") => "yarn",
        Some("bun") => "bun",
        Some("npm") => "npm",
        _ if has("pnpm-lock.yaml") => "pnpm",
        _ if has("yarn.lock") => "yarn",
        _ if has("bun.lock") || has("bun.lockb") => "bun",
        _ => "npm",
    }
}

fn task_kind(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "setup" | "bootstrap" | "install" | "deps" => Some("setup"),
        "check" | "ci" | "verify" | "lint" => Some("check"),
        "test" | "tests" => Some("test"),
        "dev" | "start" | "serve" | "watch" => Some("dev"),
        "build" => Some("build"),
        _ => None,
    }
}

/// Prefers real local tasks per kind, then manifest fallbacks.
fn merge_recommendations(
    tasks: &[ProjectTask],
    fallback: &[Recommendation],
) -> Vec<Recommendation> {
    let mut out: Vec<Recommendation> = Vec::new();
    for task in tasks.iter().filter(|task| task.workspace.is_none()) {
        let (runner, name) = split_command(&task.command);
        let Some(kind) = task_kind(name.trim_matches('\'')) else {
            continue;
        };
        if out.iter().any(|r| r.kind == kind) {
            continue;
        }
        let reason = task.description.as_deref().map_or_else(
            || format!("{runner} task"),
            |d| format!("{runner} task: {}", clean(d, 60)),
        );
        out.push(Recommendation {
            kind,
            command: task.command.clone(),
            reason,
        });
    }
    // A kind can have several manifest steps; a project task replaces all of them.
    let replaced: Vec<&str> = out.iter().map(|rec| rec.kind).collect();
    out.extend(
        fallback
            .iter()
            .filter(|rec| !replaced.contains(&rec.kind))
            .cloned(),
    );
    sort_kinds(&mut out);
    out
}

fn sort_kinds(recs: &mut [Recommendation]) {
    recs.sort_by_key(|rec| KINDS.iter().position(|k| *k == rec.kind));
}

// ---------------------------------------------------------------------------
// Tasks and history
// ---------------------------------------------------------------------------

/// Splits a task command into its runner words and task arguments.
fn split_command(command: &str) -> (&str, &str) {
    let body = command
        .strip_prefix("(builtin cd -- ")
        .and_then(|rest| rest.split_once(" && "))
        .map_or(command, |(_, inner)| {
            inner.strip_suffix(')').unwrap_or(inner)
        });
    let mut cut = body.find(' ').unwrap_or(body.len());
    if let Some(rest) = body.get(cut..).map(str::trim_start)
        && let Some((second, _)) = rest.split_once(' ')
        && matches!(second, "run" | "make" | "task")
    {
        cut = body
            .len()
            .saturating_sub(rest.len())
            .saturating_add(second.len());
    }
    let runner = body.get(..cut).unwrap_or(body);
    let name = body.get(cut..).unwrap_or_default().trim();
    (runner, name)
}

fn group_tasks(tasks: &[ProjectTask]) -> Vec<TaskGroup> {
    let mut groups: Vec<TaskGroup> = Vec::new();
    for task in tasks {
        let (runner, name) = split_command(&task.command);
        let workspace = task.workspace.as_deref().map(|w| clean(w, 60));
        let row = TaskRow {
            command: task.command.clone(),
            name: clean(name, 80),
            description: task.description.as_deref().and_then(|d| safe(d, 240)),
        };
        if let Some(group) = groups
            .iter_mut()
            .find(|g| g.workspace == workspace && g.runner == runner)
        {
            group.tasks.push(row);
        } else {
            groups.push(TaskGroup {
                workspace,
                runner: clean(runner, 40),
                tasks: vec![row],
            });
        }
    }
    groups
}

/// Newest runs inside `root`, with secret-looking commands hidden.
fn recent_runs(rows: &[HistoryEntry], root: &Path, exclude: &[String]) -> Vec<RecentRun> {
    rows.iter()
        .rev()
        .filter(|entry| {
            entry
                .cwd
                .as_deref()
                .is_some_and(|cwd| Path::new(cwd).starts_with(root))
                && !exclude
                    .iter()
                    .any(|e| !e.is_empty() && entry.command.contains(e.as_str()))
        })
        .take(MAX_HISTORY)
        .map(|entry| RecentRun {
            command: safe(&entry.command, 120),
            exit_code: entry.exit_code,
            age_secs: entry.age_secs,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Text helpers
// ---------------------------------------------------------------------------

/// Collapses whitespace, drops control and invisible characters, and caps length.
fn clean(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut count = 0_usize;
    let mut space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if ch.is_control() || is_invisible(ch) {
            continue;
        }
        let need = if space { 2 } else { 1 };
        if count.saturating_add(need) > max {
            out.push('…');
            return out;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(ch);
        count = count.saturating_add(need);
    }
    out
}

/// [`clean`], or `None` when empty or secret-looking.
fn safe(text: &str, max: usize) -> Option<String> {
    let text = clean(text, max);
    (!text.is_empty() && !sensitive_script(&text)).then_some(text)
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn display_path(path: &Path, home: Option<&Path>) -> String {
    let shown = match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => String::from("~"),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    };
    clean(&shown, 200)
}

fn age(secs: Option<u64>) -> String {
    match secs {
        None => String::new(),
        Some(s) if s < 60 => String::from("just now"),
        Some(s) if s < 3600 => format!("{}m ago", s / 60),
        Some(s) if s < 86_400 => format!("{}h ago", s / 3600),
        Some(s) => format!("{}d ago", s / 86_400),
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Style {
    color: bool,
}

impl Style {
    fn paint(self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }
    fn head(self, text: &str) -> String {
        self.paint("1;36", text)
    }
    fn cmd(self, text: &str) -> String {
        self.paint("32", text)
    }
    fn dim(self, text: &str) -> String {
        self.paint("2", text)
    }
}

fn pad(text: &str, width: usize) -> String {
    let len = text.chars().count();
    let mut out = text.to_owned();
    out.push_str(&" ".repeat(width.saturating_sub(len)));
    out
}

fn render_text(report: &Report, style: Style, home: Option<&Path>) -> String {
    let facts = &report.facts;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}  {}",
        style.paint("1", &facts.name),
        style.dim(&display_path(&facts.root, home))
    );
    if let Some(summary) = facts.readme.as_ref().and_then(|r| r.summary.as_deref()) {
        let _ = writeln!(out, "{summary}");
    }
    if !facts.languages.is_empty() {
        let _ = writeln!(out, "{}", style.dim(&facts.languages.join(" · ")));
    }

    if let Some(git) = &report.git {
        render_git(&mut out, git, style);
    }

    if let Some(readme) = &facts.readme
        && !readme.steps.is_empty()
    {
        let _ = writeln!(
            out,
            "\n{} {}",
            style.head("Getting started"),
            style.dim(&format!("(from {})", readme.file))
        );
        for (index, step) in readme.steps.iter().enumerate() {
            let (command, note) = step
                .split_once(" # ")
                .map_or((step.as_str(), None), |(c, n)| (c, Some(n)));
            let _ = write!(out, "  {}. {}", index.saturating_add(1), style.cmd(command));
            if let Some(note) = note {
                let _ = write!(out, "  {}", style.dim(note));
            }
            out.push('\n');
        }
        let _ = writeln!(
            out,
            "  {}",
            style.dim(&format!("read more: {}", readme_command(readme.file)))
        );
    }

    if !facts.pins.is_empty() {
        let _ = writeln!(out, "\n{}", style.head("Toolchain"));
        let width = facts
            .pins
            .iter()
            .map(|p| p.tool.chars().count())
            .max()
            .unwrap_or(0);
        for pin in &facts.pins {
            let _ = writeln!(
                out,
                "  {}  {}  {}",
                pad(&pin.tool, width),
                pin.version,
                style.dim(pin.source)
            );
        }
    }

    if !facts.recommendations.is_empty() {
        let _ = writeln!(out, "\n{}", style.head("Recommended"));
        let width = facts
            .recommendations
            .iter()
            .map(|r| r.command.chars().count())
            .max()
            .unwrap_or(0)
            .min(36);
        for rec in &facts.recommendations {
            let _ = writeln!(
                out,
                "  {}  {}  {}",
                style.paint("33", &pad(rec.kind, 5)),
                style.cmd(&pad(&clean(&rec.command, 60), width)),
                style.dim(&rec.reason)
            );
        }
    }

    render_tasks(&mut out, report, style);

    if let Some(history) = &report.history {
        render_history(&mut out, history, style);
    }
    out
}

fn render_git(out: &mut String, git: &GitSummary, style: Style) {
    let _ = writeln!(out, "\n{}", style.head("Git"));
    let mut line = format!("  {}", style.paint("35", &git.branch));
    if git.detached {
        line.push_str(" (detached)");
    }
    if git.ahead > 0 || git.behind > 0 {
        let _ = write!(line, "  ↑{} ↓{}", git.ahead, git.behind);
    }
    let mut changes = Vec::new();
    for (count, label) in [
        (git.staged, "staged"),
        (git.unstaged, "modified"),
        (git.untracked, "untracked"),
    ] {
        if count > 0 {
            changes.push(format!("{count} {label}"));
        }
    }
    if changes.is_empty() {
        line.push_str(&style.dim("  clean"));
    } else {
        let _ = write!(
            line,
            "  {}  {} {}",
            changes.join(" · "),
            style.dim("→"),
            style.cmd("git status")
        );
    }
    let _ = writeln!(out, "{line}");
}

fn render_history(out: &mut String, history: &[RecentRun], style: Style) {
    let _ = writeln!(out, "\n{}", style.head("Recent runs here"));
    if history.is_empty() {
        let _ = writeln!(out, "  {}", style.dim("none saved for this project yet"));
    }
    for run in history {
        let mark = match run.exit_code {
            Some(0) => style.paint("32", "✓"),
            Some(_) => style.paint("31", "✗"),
            None => style.dim("·"),
        };
        let command = run.command.as_deref().map_or_else(
            || style.dim("(hidden: may contain a secret)"),
            |c| style.cmd(c),
        );
        let status = match run.exit_code {
            Some(code) if code != 0 => format!("exit {code} · "),
            _ => String::new(),
        };
        let _ = writeln!(
            out,
            "  {mark} {command}  {}",
            style.dim(&format!("{status}{}", age(run.age_secs)))
        );
    }
}

fn render_tasks(out: &mut String, report: &Report, style: Style) {
    if report.groups.is_empty() {
        let _ = writeln!(
            out,
            "\n{}\n  {}",
            style.head("Tasks"),
            style.dim("no task manifests found here")
        );
        return;
    }
    let more = if report.tasks_truncated { "+" } else { "" };
    let _ = writeln!(
        out,
        "\n{} {}",
        style.head("Tasks"),
        style.dim(&format!(
            "({}{more}; press Alt-T in zdeck to stage one)",
            report.task_count
        ))
    );
    for group in report.groups.iter().take(TEXT_GROUPS) {
        let title = group.workspace.as_deref().map_or_else(
            || group.runner.clone(),
            |ws| format!("{} · {ws}", group.runner),
        );
        let _ = writeln!(out, "  {}", style.paint("1", &title));
        let width = group
            .tasks
            .iter()
            .take(TEXT_TASKS_PER_GROUP)
            .map(|t| t.name.chars().count())
            .max()
            .unwrap_or(0)
            .min(28);
        for task in group.tasks.iter().take(TEXT_TASKS_PER_GROUP) {
            let description = task.description.as_deref().map(|d| clean(d, 64));
            let _ = writeln!(
                out,
                "    {}  {}",
                style.cmd(&pad(&task.name, width)),
                style.dim(description.as_deref().unwrap_or(""))
            );
        }
        let hidden = group.tasks.len().saturating_sub(TEXT_TASKS_PER_GROUP);
        if hidden > 0 {
            let _ = writeln!(out, "    {}", style.dim(&format!("… {hidden} more")));
        }
    }
    let hidden = report.groups.len().saturating_sub(TEXT_GROUPS);
    if hidden > 0 {
        let _ = writeln!(
            out,
            "  {}",
            style.dim(&format!("… {hidden} more groups (see --json)"))
        );
    }
}

/// JSON report shape.
#[derive(Serialize)]
struct JsonReport<'a> {
    root: String,
    name: &'a str,
    languages: &'a [&'static str],
    pins: &'a [Pin],
    readme: Option<&'a Readme>,
    git: Option<&'a GitSummary>,
    recommendations: &'a [Recommendation],
    tasks: JsonTasks<'a>,
    /// `null` when local history is off.
    history: Option<&'a [RecentRun]>,
}

#[derive(Serialize)]
struct JsonTasks<'a> {
    total: usize,
    truncated: bool,
    groups: &'a [TaskGroup],
}

fn render_json(report: &Report) -> String {
    let facts = &report.facts;
    let json = JsonReport {
        root: clean(&facts.root.display().to_string(), 4096),
        name: &facts.name,
        languages: &facts.languages,
        pins: &facts.pins,
        readme: facts.readme.as_ref(),
        git: report.git.as_ref(),
        recommendations: &facts.recommendations,
        tasks: JsonTasks {
            total: report.task_count,
            truncated: report.tasks_truncated,
            groups: &report.groups,
        },
        history: report.history.as_deref(),
    };
    serde_json::to_string(&json).unwrap_or_else(|_| String::from("{}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, text: &str) {
        std::fs::write(dir.join(name), text).unwrap();
    }

    fn task(command: &str, description: Option<&str>) -> ProjectTask {
        ProjectTask {
            workspace: None,
            command: command.to_owned(),
            preview: None,
            description: description.map(str::to_owned),
        }
    }

    const README: &str = "\
# Demo Tool

[![ci](https://x/badge.svg)](https://x)

Demo Tool makes **fast** builds for [everyone](https://example.com).<br>

## Features

```sh
not-a-start-step
```

## Getting Started

```console
$ mise install
installed
$ cargo build \\
    --release
```

```sh
# comment
export API_TOKEN=abc123
cargo test
```

```rust
fn main() {}
```

## License
";

    #[test]
    fn readme_keeps_only_safe_start_steps() {
        let readme = parse_readme("README.md", README);
        assert_eq!(readme.title.as_deref(), Some("Demo Tool"));
        assert_eq!(
            readme.summary.as_deref(),
            Some("Demo Tool makes fast builds for everyone.")
        );
        assert_eq!(
            readme.steps,
            ["mise install", "cargo build --release", "cargo test"]
        );
    }

    #[test]
    fn readme_strips_control_characters_and_caps_steps() {
        let mut text = String::from("## Install\n```sh\n");
        for i in 0..20 {
            let _ = writeln!(text, "echo \x1b[31m{i}\u{202e}");
        }
        text.push_str("```\n");
        let readme = parse_readme("README.md", &text);
        assert_eq!(readme.steps.len(), MAX_STEPS);
        assert!(
            readme
                .steps
                .iter()
                .all(|s| !s.contains('\x1b') && !s.contains('\u{202e}'))
        );
    }

    #[test]
    fn pins_parse_common_files() {
        assert_eq!(
            tool_versions("node 22.1.0 20\n# c\npython 3.12 # x\n"),
            [
                (String::from("node"), String::from("22.1.0")),
                (String::from("python"), String::from("3.12"))
            ]
        );
        let mise =
            "[tools]\nrust = \"1.85\"\nnode = [\"22\", \"20\"]\ngo = { version = \"1.23\" }\n";
        let mut tools = mise_tools(mise);
        tools.sort();
        assert_eq!(tools.len(), 3);
        assert_eq!(
            rust_toolchain_toml("[toolchain]\nchannel = \"1.85.0\"\n").as_deref(),
            Some("1.85.0")
        );
        assert_eq!(go_mod("module x\n\ngo 1.22\ntoolchain go1.22.4\n").len(), 2);
        let package = serde_json::json!({
            "packageManager": "pnpm@9.1.0+sha512.abc",
            "engines": {"node": ">=20"}
        });
        assert_eq!(
            package_json_pins(&package),
            [
                (String::from("pnpm"), String::from("9.1.0")),
                (String::from("node"), String::from(">=20"))
            ]
        );
    }

    #[test]
    fn pin_rejects_secrets_and_garbage() {
        assert!(pin("node", "22", ".nvmrc").is_some());
        assert!(pin("node", "TOKEN=abc", ".nvmrc").is_none());
        assert!(pin("node", "$(rm -rf ~)", ".nvmrc").is_none());
        assert!(pin("no\x1bde", "22", ".nvmrc").is_none());
        assert!(pin("node", &"9".repeat(100), ".nvmrc").is_none());
    }

    #[test]
    fn facts_read_project_files_without_following_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join(".git")).unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        write(
            root,
            "Cargo.toml",
            "[package]\nname = \"demo\"\nrust-version = \"1.80\"\n",
        );
        write(root, ".nvmrc", "22\n");
        write(root, "secret.txt", "TOKEN=hunter2\n");
        std::os::unix::fs::symlink(root.join("secret.txt"), root.join("README.md")).unwrap();
        let facts = facts(&root.join("sub"));
        assert_eq!(facts.root, root);
        assert_eq!(facts.name, "demo");
        assert_eq!(facts.languages, ["Rust"]);
        assert!(facts.readme.is_none(), "symlinked README must be refused");
        assert!(
            facts
                .pins
                .iter()
                .any(|p| p.tool == "node" && p.version == "22")
        );
        assert!(facts.pins.iter().any(|p| p.version == ">=1.80"));
        let kinds: Vec<_> = facts.recommendations.iter().map(|r| r.kind).collect();
        assert_eq!(kinds, ["check", "test", "dev", "build"]);
    }

    #[test]
    fn read_capped_refuses_fifos_and_caps_size() {
        let dir = tempfile::tempdir().unwrap();
        nix::unistd::mkfifo(&dir.path().join("pipe"), nix::sys::stat::Mode::S_IRWXU).unwrap();
        assert!(read_capped(dir.path(), "pipe", 10).is_none());
        write(dir.path(), "big", &"x".repeat(100));
        assert_eq!(read_capped(dir.path(), "big", 10).unwrap().len(), 10);
    }

    #[test]
    fn brewfile_adds_homebrew_setup_steps() {
        let dir = tempfile::tempdir().unwrap();
        // Mark the project root, so a `.git` above the temp dir is never used.
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        write(dir.path(), "Brewfile", "brew \"jq\"\ncask \"ghostty\"\n");
        write(dir.path(), "mise.toml", "[tools]\nnode = \"24\"\n");
        write(
            dir.path(),
            "Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        );
        let facts = facts(dir.path());
        assert!(facts.languages.contains(&"Homebrew"), "{facts:?}");
        let setup = |recs: &[Recommendation]| -> Vec<String> {
            recs.iter()
                .filter(|rec| rec.kind == "setup")
                .map(|rec| rec.command.clone())
                .collect()
        };
        let steps = ["brew bundle check", "brew bundle install", "mise install"];
        assert_eq!(setup(&facts.recommendations), steps);
        assert!(
            facts
                .recommendations
                .iter()
                .filter(|rec| rec.command.starts_with("brew "))
                .all(|rec| rec.reason.contains("Brewfile"))
        );

        let merged = merge_recommendations(&[], &facts.recommendations);
        assert_eq!(setup(&merged), steps, "every setup step is kept");
        assert!(merged.iter().any(|rec| rec.command == "cargo test"));
        let merged = merge_recommendations(&[task("just setup", None)], &facts.recommendations);
        assert_eq!(setup(&merged), ["just setup"], "a project task wins");
    }

    #[test]
    fn node_recommendations_follow_lockfile_and_scripts() {
        let package = serde_json::json!({"scripts": {"test": "vitest", "dev": "vite"}});
        let has = |f: &str| f == "pnpm-lock.yaml";
        let recs = manifest_recommendations(&Manifests {
            has: &has,
            cargo: None,
            package: Some(&package),
        });
        let commands: Vec<_> = recs.iter().map(|r| r.command.as_str()).collect();
        assert_eq!(commands, ["pnpm install", "pnpm test", "pnpm run dev"]);
    }

    #[test]
    fn real_tasks_override_manifest_fallbacks() {
        let tasks = [
            task("mise run check", Some("Run all checks")),
            task("mise run fmt", None),
            task("just test", None),
            ProjectTask {
                workspace: Some(String::from("web")),
                ..task("(builtin cd -- web && npm run dev)", None)
            },
        ];
        let fallback = [Recommendation {
            kind: "test",
            command: String::from("cargo test"),
            reason: String::from("x"),
        }];
        let recs = merge_recommendations(&tasks, &fallback);
        let pairs: Vec<_> = recs.iter().map(|r| (r.kind, r.command.as_str())).collect();
        assert_eq!(pairs, [("check", "mise run check"), ("test", "just test")]);
        assert_eq!(recs[0].reason, "mise run task: Run all checks");
    }

    #[test]
    fn tasks_group_by_workspace_and_runner() {
        assert_eq!(split_command("mise run check"), ("mise run", "check"));
        assert_eq!(split_command("just test"), ("just", "test"));
        assert_eq!(split_command("cargo make ci"), ("cargo make", "ci"));
        assert_eq!(
            split_command("(builtin cd -- web && npm run dev)"),
            ("npm run", "dev")
        );
        let groups = group_tasks(&[
            task("mise run a", None),
            task("just b", None),
            task("mise run c", Some("C\x1b[2J")),
            ProjectTask {
                workspace: Some(String::from("web")),
                ..task("(builtin cd -- web && npm run dev)", None)
            },
        ]);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].tasks.len(), 2);
        assert_eq!(groups[0].tasks[1].description.as_deref(), Some("C[2J"));
        assert_eq!(groups[2].workspace.as_deref(), Some("web"));
    }

    #[test]
    fn recent_runs_stay_in_project_and_hide_secrets() {
        let entry = |command: &str, cwd: &str| HistoryEntry {
            command: command.to_owned(),
            cwd: Some(cwd.to_owned()),
            exit_code: Some(0),
            duration_ms: None,
            age_secs: Some(90),
        };
        let rows = [
            entry("cargo test", "/p"),
            entry("ls", "/elsewhere"),
            entry("curl -H 'Authorization: Bearer abc' x", "/p/sub"),
            entry("deploy prod", "/p"),
        ];
        let runs = recent_runs(&rows, Path::new("/p"), &[String::from("deploy")]);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].command, None);
        assert_eq!(runs[1].command.as_deref(), Some("cargo test"));
    }

    #[test]
    fn overview_rows_use_static_commands() {
        let readme = parse_readme("README.md", README);
        let facts = Facts {
            root: PathBuf::from("/p"),
            name: String::from("demo"),
            languages: vec!["Rust"],
            pins: vec![pin("rust", "1.85", "rust-toolchain.toml").unwrap()],
            readme: Some(readme),
            recommendations: vec![Recommendation {
                kind: "test",
                command: String::from("cargo test"),
                reason: String::from("Rust tests (Cargo.toml)"),
            }],
        };
        let rows = overview_rows(&facts);
        let commands: Vec<_> = rows.iter().map(|r| r.command.as_str()).collect();
        assert_eq!(
            commands,
            [
                "less README.md",
                "less README.md",
                "less README.md",
                "less README.md",
                "rustup show",
                "cargo test"
            ]
        );
        assert_eq!(
            rows[2].description.as_deref(),
            Some("README step 2: cargo build --release")
        );
        assert!(
            rows.iter()
                .all(|r| r.preview.is_none() && r.workspace.is_none())
        );
    }

    #[test]
    fn text_render_is_plain_without_color() {
        let report = Report {
            facts: Facts {
                root: PathBuf::from("/home/u/p"),
                name: String::from("demo"),
                ..Facts::default()
            },
            git: Some(GitSummary {
                branch: String::from("main"),
                detached: false,
                staged: 1,
                unstaged: 0,
                untracked: 2,
                ahead: 0,
                behind: 0,
            }),
            groups: group_tasks(&[task("just test", Some("Run tests"))]),
            task_count: 1,
            history: Some(Vec::new()),
            ..Report::default()
        };
        let text = render_text(&report, Style { color: false }, Some(Path::new("/home/u")));
        assert!(!text.contains('\x1b'));
        assert!(text.starts_with("demo  ~/p\n"));
        assert!(text.contains("1 staged · 2 untracked"));
        assert!(text.contains("    test  Run tests"));
        assert!(text.contains("none saved for this project yet"));
        let json: Value = serde_json::from_str(&render_json(&report)).unwrap();
        assert_eq!(json["git"]["branch"], "main");
        assert_eq!(json["tasks"]["groups"][0]["runner"], "just");
        assert_eq!(json["history"], serde_json::json!([]));
    }
}
