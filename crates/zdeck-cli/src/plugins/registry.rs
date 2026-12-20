//! `zdeck plugins browse`, `install`, and `diagnose`: the offline bundled
//! plugin registry and the diagnostic parser runner.
//!
//! The registry data and static previews live in
//! [`zdeck_providers::registry`]. This module owns the file system side:
//! where each file goes, the no-clobber install plan, the consent prompt,
//! and reading command output from stdin for `diagnose`.

use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, IsTerminal as _, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::Serialize;
use zdeck_providers::diagnostics::{
    CommandOutput, Diagnostic, DiagnosticParser, MAX_SOURCE_BYTES, command_name,
};
use zdeck_providers::plugin::{Capability, PluginConfig};
use zdeck_providers::registry::{
    Component, ComponentKind, ComponentPreview, REGISTRY, RegistryEntry, find,
    find_diagnostic_parser, preview, search,
};

use crate::config::FileConfig;

use super::CHECK_FAILURE;
use zdeck_providers::plugin_editor::{self, FolderState};

/// Most bytes `diagnose` reads from stdin (8 MiB). The rest is ignored.
pub const MAX_DIAGNOSE_INPUT_BYTES: u64 = 8 * 1024 * 1024;

/// Options for `zdeck plugins browse`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BrowseOptions {
    /// Entry name for details, or a search term. `None` lists everything.
    pub query: Option<String>,
    /// Emit machine-readable JSON output.
    pub json: bool,
    /// Install everything under `<root>/{plugins,widgets,diagnostics}` instead of the config locations.
    pub root: Option<PathBuf>,
    /// Optional explicit config file path.
    pub config_path: Option<PathBuf>,
}

/// Options for `zdeck plugins install`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InstallOptions {
    /// Registry entry name.
    pub name: String,
    /// Skip the confirmation prompt (required when stdin is not a terminal).
    pub yes: bool,
    /// Install everything under `<root>/{plugins,widgets,diagnostics}` instead of the config locations.
    pub root: Option<PathBuf>,
    /// Optional explicit config file path.
    pub config_path: Option<PathBuf>,
}

/// Options for `zdeck plugins diagnose`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiagnoseOptions {
    /// Parser `.mr` path or bundled parser name. `None` runs the installed parsers.
    pub parser: Option<String>,
    /// Command line that produced the output; routes installed parsers by `COMMANDS`.
    pub command: Option<String>,
    /// Exit status of that command.
    pub exit_code: i32,
    /// Emit machine-readable JSON output.
    pub json: bool,
    /// Read installed parsers from `<root>/diagnostics` instead of the config location.
    pub root: Option<PathBuf>,
    /// Optional explicit config file path.
    pub config_path: Option<PathBuf>,
}

/// Where each component kind is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallDirs {
    /// Completer plugins (`[plugins] dir`).
    pub plugins: PathBuf,
    /// Status bar widgets (`widgets/` next to the config file).
    pub widgets: PathBuf,
    /// Diagnostic parsers (`diagnostics/` next to the config file).
    pub diagnostics: PathBuf,
}

impl InstallDirs {
    /// All three directories under `root`.
    #[must_use]
    pub fn under(root: &Path) -> Self {
        Self {
            plugins: root.join(ComponentKind::Completer.dir_name()),
            widgets: root.join(ComponentKind::Widget.dir_name()),
            diagnostics: root.join(ComponentKind::DiagnosticParser.dir_name()),
        }
    }

    /// Directories from the config: `[plugins] dir` for completers, and
    /// `widgets/` and `diagnostics/` next to the config file.
    ///
    /// # Errors
    ///
    /// Returns a message when no config directory can be found.
    pub fn from_config(config_path: Option<&Path>, cfg: &PluginConfig) -> Result<Self, String> {
        let config_file = config_path
            .map(Path::to_path_buf)
            .or_else(FileConfig::default_path)
            .ok_or("cannot find the zdeck config directory; set HOME or pass --root <dir>")?;
        let config_dir = config_file
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut dirs = Self::under(config_dir);
        if let Some(plugins) = &cfg.dir {
            dirs.plugins.clone_from(plugins);
        }
        Ok(dirs)
    }

    /// Directory for `kind`.
    #[must_use]
    pub fn for_kind(&self, kind: ComponentKind) -> &Path {
        match kind {
            ComponentKind::Completer => &self.plugins,
            ComponentKind::Widget => &self.widgets,
            ComponentKind::DiagnosticParser => &self.diagnostics,
        }
    }
}

fn resolve_dirs(
    root: Option<&Path>,
    config_path: Option<&Path>,
    cfg: &PluginConfig,
) -> Result<InstallDirs, String> {
    root.map_or_else(
        || InstallDirs::from_config(config_path, cfg),
        |root| Ok(InstallDirs::under(root)),
    )
}

/// State of one install target before writing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetState {
    /// Nothing exists at the path; install creates it.
    New,
    /// The path already holds exactly the bundled file; install skips it.
    Same,
    /// Something else is at the path; install refuses to touch it.
    Conflict(String),
}

impl TargetState {
    const fn label(&self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Same => "installed",
            Self::Conflict(_) => "conflict",
        }
    }
}

/// One file of an install plan.
#[derive(Debug, Clone)]
pub struct PlannedFile {
    /// Bundled file.
    pub component: &'static Component,
    /// Destination path.
    pub path: PathBuf,
    /// What is at the destination now.
    pub state: TargetState,
}

/// Inspects every destination of `entry` without writing anything.
///
/// Symlinks, directories, unreadable files, and files with other content are
/// conflicts. Only a regular file with identical bytes counts as installed.
#[must_use]
pub fn plan_install(entry: &'static RegistryEntry, dirs: &InstallDirs) -> Vec<PlannedFile> {
    entry
        .components
        .iter()
        .map(|component| {
            let path = dirs.for_kind(component.kind).join(component.file);
            let state = target_state(&path, component.source);
            PlannedFile {
                component,
                path,
                state,
            }
        })
        .collect()
}

fn target_state(path: &Path, source: &str) -> TargetState {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return TargetState::New,
        Err(err) => return TargetState::Conflict(format!("cannot inspect it: {err}")),
    };
    if meta.file_type().is_symlink() {
        return TargetState::Conflict("it is a symlink".to_owned());
    }
    if !meta.is_file() {
        return TargetState::Conflict("it is not a regular file".to_owned());
    }
    let limit = u64::try_from(source.len()).unwrap_or(u64::MAX);
    if meta.len() != limit {
        return TargetState::Conflict("a different file is already there".to_owned());
    }
    match fs::read(path) {
        Ok(bytes) if bytes == source.as_bytes() => TargetState::Same,
        Ok(_) => TargetState::Conflict("a different file is already there".to_owned()),
        Err(err) => TargetState::Conflict(format!("cannot read it: {err}")),
    }
}

/// Writes every [`TargetState::New`] file of `plan`, all or nothing.
///
/// Each file is opened with `create_new`, so a file that appeared after
/// planning is never overwritten. On any failure, files written by this call
/// are removed again.
///
/// # Errors
///
/// Returns a message naming the file that could not be written.
pub fn apply_install(plan: &[PlannedFile]) -> Result<Vec<PathBuf>, String> {
    let mut written: Vec<PathBuf> = Vec::new();
    for file in plan.iter().filter(|f| f.state == TargetState::New) {
        if let Err(message) = write_new(&file.path, file.component.source) {
            for path in &written {
                let _ = fs::remove_file(path);
            }
            return Err(message);
        }
        written.push(file.path.clone());
    }
    Ok(written)
}

fn write_new(path: &Path, source: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
    }
    let mut file = fs::File::options()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::AlreadyExists {
                format!(
                    "{} appeared while installing; nothing was overwritten",
                    path.display()
                )
            } else {
                format!("cannot create {}: {err}", path.display())
            }
        })?;
    let result = file
        .write_all(source.as_bytes())
        .and_then(|()| file.sync_all());
    if let Err(err) = result {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(format!("cannot write {}: {err}", path.display()));
    }
    Ok(())
}

/// Answer to the install confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Consent {
    /// Write the files.
    Granted,
    /// The user said no (or anything but yes).
    Declined,
    /// No terminal to ask and no `--yes`.
    Unavailable,
}

/// Decides consent: `--yes` grants it, otherwise ask on an interactive
/// terminal and accept only `y` or `yes`.
pub fn ask_consent(
    yes: bool,
    interactive: bool,
    prompt: &str,
    input: &mut dyn BufRead,
    output: &mut dyn std::io::Write,
) -> Consent {
    if yes {
        return Consent::Granted;
    }
    if !interactive {
        return Consent::Unavailable;
    }
    let _ = write!(output, "{prompt} [y/N] ");
    let _ = output.flush();
    let mut answer = String::new();
    if input.read_line(&mut answer).is_err() {
        return Consent::Declined;
    }
    match answer.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Consent::Granted,
        _ => Consent::Declined,
    }
}

/// What a capability lets a plugin do, in plain words.
const fn capability_meaning(cap: Capability) -> &'static str {
    match cap {
        Capability::GitBranches => "list local Git branch names",
        Capability::GitRemotes => "list Git remote names",
        Capability::Env => "read environment variables listed in [plugins] allow_env",
        Capability::ReadProjectFile => "read the project files it declares in READS",
        Capability::SshHosts => "read Host aliases from ~/.ssh/config",
    }
}

fn component_kinds(entry: &RegistryEntry) -> Vec<&'static str> {
    let mut out = Vec::new();
    if entry
        .components_of(ComponentKind::Completer)
        .next()
        .is_some()
    {
        out.push("help");
    }
    if entry
        .components
        .iter()
        .any(|c| c.kind == ComponentKind::Completer && c.source.contains("pub const TASK_PREFIX"))
    {
        out.push("tasks");
    }
    if entry.components_of(ComponentKind::Widget).next().is_some() {
        out.push("widgets");
    }
    if entry
        .components_of(ComponentKind::DiagnosticParser)
        .next()
        .is_some()
    {
        out.push("diagnostics");
    }
    out
}

fn install_status(plan: &[PlannedFile]) -> &'static str {
    let same = plan.iter().filter(|f| f.state == TargetState::Same).count();
    if same == plan.len() {
        "installed"
    } else if same > 0 {
        "partly installed"
    } else if plan
        .iter()
        .any(|f| matches!(f.state, TargetState::Conflict(_)))
    {
        "conflict"
    } else {
        "not installed"
    }
}

/// Renders the per-file preview shared by `browse <name>` and `install`.
fn render_files(previews: &[ComponentPreview], plan: &[PlannedFile]) -> String {
    let mut out = String::new();
    for (item, file) in previews.iter().zip(plan) {
        let _ = writeln!(
            out,
            "  {:<12} {}  ({})",
            item.kind.label(),
            file.path.display(),
            file.state.label()
        );
        let _ = writeln!(out, "               {}", item.summary);
        if let Some(commands) = &item.commands {
            let _ = writeln!(out, "               runs for: {}", commands.join(", "));
        }
        if let Some(prefix) = &item.task_prefix {
            let _ = writeln!(
                out,
                "               adds Alt-T tasks: {} <name>",
                prefix.join(" ")
            );
        }
        if !item.reads.is_empty() {
            let _ = writeln!(out, "               reads: {}", item.reads.join(", "));
        }
        match item.kind {
            ComponentKind::Completer if item.is_pure() => {
                let _ = writeln!(out, "               can: nothing outside zdeck (pure)");
            }
            ComponentKind::Completer => {
                for name in &item.may_call {
                    let meaning = Capability::from_name(name).map_or("", capability_meaning);
                    let _ = writeln!(out, "               can: {name}  {meaning}");
                }
            }
            ComponentKind::Widget | ComponentKind::DiagnosticParser => {
                let _ = writeln!(
                    out,
                    "               can: nothing outside zdeck (this interface has no host functions)"
                );
            }
        }
        if let TargetState::Conflict(reason) = &file.state {
            let _ = writeln!(out, "               conflict: {reason}");
        }
    }
    out
}

/// Config hint for capabilities the user's policy does not allow yet.
fn opt_in_hint(previews: &[ComponentPreview], cfg: &PluginConfig) -> Option<String> {
    let needed: std::collections::BTreeSet<Capability> = previews
        .iter()
        .flat_map(|p| p.needs_opt_in.iter().copied())
        .collect();
    if needed.is_empty() {
        return None;
    }
    let mut example = cfg.policy.allowed.clone();
    example.extend(needed.iter().copied());
    let quoted = |caps: &std::collections::BTreeSet<Capability>| {
        caps.iter()
            .map(|cap| format!("\"{}\"", cap.short_name()))
            .collect::<Vec<_>>()
            .join(", ")
    };
    Some(format!(
        "Your config does not allow {} yet, so zdeck will not load that plugin until you add it:\n  [plugins]\n  allow_capabilities = [{}]",
        quoted(&needed),
        quoted(&example),
    ))
}

fn widget_hint(entry: &RegistryEntry) -> Option<String> {
    let names: Vec<String> = entry
        .components_of(ComponentKind::Widget)
        .map(|c| format!("\"{}\"", c.stem()))
        .collect();
    (!names.is_empty()).then(|| {
        format!(
            "Widgets show once you add them to a [statusbar] lane, for example:\n  [statusbar]\n  right = [{}]",
            names.join(", ")
        )
    })
}

#[derive(Serialize)]
struct BrowseEntryJson {
    name: &'static str,
    version: &'static str,
    summary: &'static str,
    tags: &'static [&'static str],
    adds: Vec<&'static str>,
    status: &'static str,
    files: Vec<BrowseFileJson>,
}

#[derive(Serialize)]
struct BrowseFileJson {
    kind: &'static str,
    file: &'static str,
    summary: &'static str,
    path: String,
    state: &'static str,
    may_call: Vec<String>,
    needs_opt_in: Vec<&'static str>,
    commands: Option<Vec<String>>,
    reads: Vec<String>,
    task_prefix: Option<Vec<String>>,
}

fn entry_json(
    entry: &'static RegistryEntry,
    previews: Vec<ComponentPreview>,
    plan: &[PlannedFile],
) -> BrowseEntryJson {
    BrowseEntryJson {
        name: entry.name,
        version: entry.version,
        summary: entry.summary,
        tags: entry.tags,
        adds: component_kinds(entry),
        status: install_status(plan),
        files: previews
            .into_iter()
            .zip(plan)
            .map(|(item, file)| BrowseFileJson {
                kind: item.kind.label(),
                file: item.file,
                summary: item.summary,
                path: file.path.display().to_string(),
                state: file.state.label(),
                needs_opt_in: item.needs_opt_in.iter().map(|c| c.short_name()).collect(),
                may_call: item.may_call,
                commands: item.commands,
                reads: item.reads,
                task_prefix: item.task_prefix,
            })
            .collect(),
    }
}

/// Runs `zdeck plugins browse`.
pub fn run_browse(options: &BrowseOptions, cfg: &PluginConfig) -> ExitCode {
    let dirs = match resolve_dirs(options.root.as_deref(), options.config_path.as_deref(), cfg) {
        Ok(dirs) => dirs,
        Err(message) => return fail("browse", &message),
    };
    let query = options.query.as_deref().unwrap_or("");
    let exact = find(query);
    let entries: Vec<&'static RegistryEntry> = exact.map_or_else(|| search(query), |e| vec![e]);
    if entries.is_empty() {
        return fail(
            "browse",
            &format!(
                "no registry entry matches '{query}'. Available: {}",
                REGISTRY
                    .iter()
                    .map(|e| e.name)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
    }
    let mut rows = Vec::with_capacity(entries.len());
    for entry in &entries {
        let previews = match preview(entry, &cfg.policy, &cfg.limits) {
            Ok(previews) => previews,
            Err(message) => return fail("browse", &message),
        };
        let plan = plan_install(entry, &dirs);
        rows.push((*entry, previews, plan));
    }
    if options.json {
        let json: Vec<BrowseEntryJson> = rows
            .into_iter()
            .map(|(entry, previews, plan)| entry_json(entry, previews, &plan))
            .collect();
        return match serde_json::to_string_pretty(&json) {
            Ok(text) => crate::report::write(&format!("{text}\n")),
            Err(err) => fail("browse", &err.to_string()),
        };
    }
    let mut out = String::new();
    if let (Some(_), [(entry, previews, plan)]) = (exact, rows.as_slice()) {
        let _ = writeln!(
            out,
            "{} {}  [{}]",
            entry.name,
            entry.version,
            install_status(plan)
        );
        let _ = writeln!(out, "  {}", entry.summary);
        let _ = writeln!(out);
        out.push_str(&render_files(previews, plan));
        if let Some(hint) = opt_in_hint(previews, cfg) {
            let _ = writeln!(out);
            let _ = writeln!(out, "{hint}");
        }
        let _ = writeln!(out);
        let _ = writeln!(out, "Install: zdeck plugins install {}", entry.name);
    } else {
        let _ = writeln!(
            out,
            "Bundled plugin registry (offline, {} of {} entries)",
            rows.len(),
            REGISTRY.len()
        );
        let _ = writeln!(out);
        for (entry, _, plan) in &rows {
            let _ = writeln!(
                out,
                "  {:<14} {:<6} {}",
                entry.name, entry.version, entry.summary
            );
            let _ = writeln!(
                out,
                "  {:<14} {:<6} adds {} · {}",
                "",
                "",
                component_kinds(entry).join(", "),
                install_status(plan)
            );
        }
        let _ = writeln!(out);
        let _ = writeln!(out, "Details and capabilities: zdeck plugins browse <name>");
        let _ = writeln!(
            out,
            "Install:                  zdeck plugins install <name>"
        );
    }
    crate::report::write(&clean_terminal(&out))
}

/// Runs `zdeck plugins install`.
pub fn run_install(options: &InstallOptions, cfg: &PluginConfig) -> ExitCode {
    let Some(entry) = find(&options.name) else {
        let similar = search(&options.name);
        let suggestion = if similar.is_empty() {
            REGISTRY.iter().map(|e| e.name).collect::<Vec<_>>()
        } else {
            similar.iter().map(|e| e.name).collect()
        };
        return fail(
            "install",
            &format!(
                "no registry entry named '{}'. Try: {}",
                options.name,
                suggestion.join(", ")
            ),
        );
    };
    let dirs = match resolve_dirs(options.root.as_deref(), options.config_path.as_deref(), cfg) {
        Ok(dirs) => dirs,
        Err(message) => return fail("install", &message),
    };
    let previews = match preview(entry, &cfg.policy, &cfg.limits) {
        Ok(previews) => previews,
        Err(message) => return fail("install", &message),
    };
    let plan = plan_install(entry, &dirs);

    let mut out = String::new();
    let _ = writeln!(out, "{} {}: {}", entry.name, entry.version, entry.summary);
    let _ = writeln!(out);
    out.push_str(&render_files(&previews, &plan));
    let opt_in = opt_in_hint(&previews, cfg);
    if let Some(hint) = &opt_in {
        let _ = writeln!(out);
        let _ = writeln!(out, "{hint}");
    }
    eprint!("{}", clean_terminal(&out));

    let conflicts: Vec<&PlannedFile> = plan
        .iter()
        .filter(|f| matches!(f.state, TargetState::Conflict(_)))
        .collect();
    if !conflicts.is_empty() {
        let mut message = String::from("nothing was written because these paths are taken:");
        for file in conflicts {
            if let TargetState::Conflict(reason) = &file.state {
                let _ = write!(message, "\n  {} ({reason})", file.path.display());
            }
        }
        message.push_str("\nMove or delete them, then run the install again.");
        return fail("install", &message);
    }
    let new_count = plan.iter().filter(|f| f.state == TargetState::New).count();
    if new_count == 0 {
        eprintln!();
        return crate::report::write(&format!("{} is already installed.\n", entry.name));
    }

    if let Err(code) = confirm_install(entry, options.yes, new_count) {
        return code;
    }

    match apply_install(&plan) {
        Ok(written) => {
            let mut out = String::from("\n");
            for path in &written {
                let _ = writeln!(out, "created {}", path.display());
            }
            for file in plan.iter().filter(|f| f.state == TargetState::Same) {
                let _ = writeln!(out, "kept    {} (already installed)", file.path.display());
            }
            next_steps(&mut out, entry, cfg, opt_in.is_some());
            editor_hint(&mut out, entry, &dirs, options.root.is_some());
            crate::report::write(&clean_terminal(&out))
        }
        Err(message) => fail(
            "install",
            &format!("{message}. Files written by this install were removed."),
        ),
    }
}

/// Asks before writing `new_count` files, or requires `--yes` without a terminal.
fn confirm_install(entry: &RegistryEntry, yes: bool, new_count: usize) -> Result<(), ExitCode> {
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let prompt = format!(
        "\nWrite {new_count} new file{}?",
        if new_count == 1 { "" } else { "s" }
    );
    let consent = ask_consent(
        yes,
        interactive,
        &prompt,
        &mut std::io::stdin().lock(),
        &mut std::io::stderr(),
    );
    match consent {
        Consent::Granted => Ok(()),
        Consent::Declined => {
            eprintln!("Cancelled; nothing was written.");
            Err(ExitCode::from(CHECK_FAILURE))
        }
        Consent::Unavailable => Err(fail(
            "install",
            &format!(
                "stdin is not a terminal, so zdeck cannot ask before writing. Review the files above, then pass --yes: zdeck plugins install {} --yes",
                entry.name
            ),
        )),
    }
}

fn next_steps(out: &mut String, entry: &RegistryEntry, cfg: &PluginConfig, needs_opt_in: bool) {
    out.push('\n');
    let _ = writeln!(out, "Next steps:");
    if !cfg.enabled {
        let _ = writeln!(
            out,
            "  Plugins are disabled. Set [plugins] enabled = true to use them."
        );
    }
    if needs_opt_in {
        let _ = writeln!(out, "  Allow the capabilities shown above in your config.");
    }
    if entry
        .components_of(ComponentKind::Completer)
        .next()
        .is_some()
    {
        let _ = writeln!(
            out,
            "  Confirm zdeck loads the completer: zdeck plugins list"
        );
    }
    if let Some(hint) = widget_hint(entry) {
        for line in hint.lines() {
            let _ = writeln!(out, "  {line}");
        }
    }
    for parser in entry.components_of(ComponentKind::DiagnosticParser) {
        let _ = writeln!(
            out,
            "  Try the {} parser: <command> 2>&1 | zdeck plugins diagnose --command '<command>'",
            parser.stem()
        );
    }
    let _ = writeln!(
        out,
        "  A running zdeck shell picks up new completers at the next prompt."
    );
}

/// Suggests `zdeck plugins editor` when a folder the entry installed into
/// has no current Morrow editor support.
fn editor_hint(out: &mut String, entry: &RegistryEntry, dirs: &InstallDirs, custom_root: bool) {
    let mut kinds: Vec<ComponentKind> = entry.components.iter().map(|c| c.kind).collect();
    kinds.sort_unstable();
    kinds.dedup();
    let missing: Vec<&Path> = kinds
        .into_iter()
        .map(|kind| (dirs.for_kind(kind), kind))
        .filter(|(dir, kind)| plugin_editor::folder_state(dir, *kind) != FolderState::Current)
        .map(|(dir, _)| dir)
        .collect();
    if missing.is_empty() {
        return;
    }
    let _ = writeln!(out, "  For Morrow editor support in these folders, run:");
    if custom_root {
        for dir in missing {
            let _ = writeln!(out, "    zdeck plugins editor --dir {}", dir.display());
        }
    } else {
        let _ = writeln!(out, "    zdeck plugins editor");
    }
}

#[derive(Serialize)]
struct DiagnoseJson {
    ok: bool,
    command: String,
    exit_code: i32,
    input_truncated: bool,
    diagnostics: Vec<DiagnosticJson>,
    dropped: usize,
    errors: Vec<ParserErrorJson>,
}

#[derive(Serialize)]
struct DiagnosticJson {
    parser: String,
    severity: &'static str,
    message: String,
    file: Option<String>,
    line: Option<u32>,
    column: Option<u32>,
    code: Option<String>,
}

#[derive(Serialize)]
struct ParserErrorJson {
    parser: String,
    error: String,
}

/// Runs `zdeck plugins diagnose`, reading command output from stdin.
pub fn run_diagnose(options: &DiagnoseOptions, cfg: &PluginConfig) -> ExitCode {
    let json = options.json;
    let fail_diag = |message: &str| {
        if json {
            print_json_error(message);
            ExitCode::from(CHECK_FAILURE)
        } else {
            fail("diagnose", message)
        }
    };
    let mut errors: Vec<ParserErrorJson> = Vec::new();
    let parsers = if let Some(spec) = &options.parser {
        match load_named_parser(spec) {
            Ok(parser) => vec![parser],
            Err(message) => return fail_diag(&message),
        }
    } else {
        match installed_parsers(options, cfg, &mut errors) {
            Ok(parsers) => parsers,
            Err(message) => return fail_diag(&message),
        }
    };

    if std::io::stdin().is_terminal() {
        return fail_diag(
            "pipe command output into stdin, for example: git merge feature 2>&1 | zdeck plugins diagnose git_conflicts --command 'git merge feature'",
        );
    }
    let mut bytes = Vec::new();
    if let Err(err) = std::io::stdin()
        .take(MAX_DIAGNOSE_INPUT_BYTES)
        .read_to_end(&mut bytes)
    {
        return fail_diag(&format!("cannot read stdin: {err}"));
    }
    let text = String::from_utf8_lossy(&bytes);
    let command = options.command.clone().unwrap_or_default();
    let output = CommandOutput::from_text(&command, &text, options.exit_code);

    let mut report = DiagnoseJson {
        ok: true,
        command,
        exit_code: options.exit_code,
        input_truncated: u64::try_from(bytes.len()).unwrap_or(u64::MAX) >= MAX_DIAGNOSE_INPUT_BYTES,
        diagnostics: Vec::new(),
        dropped: 0,
        errors,
    };
    for parser in &parsers {
        match parser.diagnose(&output) {
            Ok(result) => {
                report.input_truncated |= result.input_truncated;
                report.dropped = report.dropped.saturating_add(result.dropped);
                report.diagnostics.extend(
                    result
                        .diagnostics
                        .into_iter()
                        .map(|d| diagnostic_json(parser.name(), d)),
                );
            }
            Err(error) => report.errors.push(ParserErrorJson {
                parser: parser.name().to_owned(),
                error,
            }),
        }
    }
    report.ok = report.errors.is_empty();

    let text = if json {
        match serde_json::to_string_pretty(&report) {
            Ok(text) => format!("{text}\n"),
            Err(err) => return fail_diag(&err.to_string()),
        }
    } else {
        for error in &report.errors {
            eprintln!("zdeck plugins diagnose: {}: {}", error.parser, error.error);
        }
        clean_terminal(&render_diagnose(&report, parsers.len()))
    };
    let status = crate::report::write(&text);
    if report.ok {
        status
    } else {
        ExitCode::from(CHECK_FAILURE)
    }
}

/// Installed parsers that want output from `--command`; load failures go to `errors`.
fn installed_parsers(
    options: &DiagnoseOptions,
    cfg: &PluginConfig,
    errors: &mut Vec<ParserErrorJson>,
) -> Result<Vec<DiagnosticParser>, String> {
    let dirs = resolve_dirs(options.root.as_deref(), options.config_path.as_deref(), cfg)?;
    let (loaded, failed) = load_parser_dir(&dirs.diagnostics);
    errors.extend(failed);
    if loaded.is_empty() && errors.is_empty() {
        return Err(format!(
            "no diagnostic parsers in {}. Name one to run it directly, for example `zdeck plugins diagnose git_conflicts`, or install one with `zdeck plugins install git-workflows`",
            dirs.diagnostics.display()
        ));
    }
    let name = options.command.as_deref().and_then(command_name);
    Ok(loaded
        .into_iter()
        .filter(|parser| parser.matches_command(name))
        .collect())
}

fn diagnostic_json(parser: &str, d: Diagnostic) -> DiagnosticJson {
    DiagnosticJson {
        parser: parser.to_owned(),
        severity: d.severity.label(),
        message: d.message,
        file: d.file,
        line: d.line,
        column: d.column,
        code: d.code,
    }
}

fn render_diagnose(report: &DiagnoseJson, parser_count: usize) -> String {
    let mut out = String::new();
    if report.diagnostics.is_empty() {
        let _ = writeln!(
            out,
            "no diagnostics ({parser_count} parser{} ran)",
            if parser_count == 1 { "" } else { "s" }
        );
        return out;
    }
    for d in &report.diagnostics {
        let location = match (&d.file, d.line, d.column) {
            (Some(file), Some(line), Some(column)) => format!("{file}:{line}:{column}: "),
            (Some(file), Some(line), None) => format!("{file}:{line}: "),
            (Some(file), None, _) => format!("{file}: "),
            _ => String::new(),
        };
        let code = d
            .code
            .as_deref()
            .map_or_else(String::new, |code| format!(" [{code}]"));
        let _ = writeln!(
            out,
            "{:<7} {location}{}{code}  ({})",
            d.severity, d.message, d.parser
        );
    }
    let errors = report
        .diagnostics
        .iter()
        .filter(|d| d.severity == "error")
        .count();
    let _ = writeln!(
        out,
        "\n{} diagnostic{} ({errors} error{})",
        report.diagnostics.len(),
        if report.diagnostics.len() == 1 {
            ""
        } else {
            "s"
        },
        if errors == 1 { "" } else { "s" },
    );
    if report.dropped > 0 {
        let _ = writeln!(
            out,
            "note: dropped {} invalid or excess rows",
            report.dropped
        );
    }
    if report.input_truncated {
        let _ = writeln!(out, "note: only the end of a very long output was read");
    }
    out
}

/// Loads a parser from a `.mr` path, or a bundled parser by name.
fn load_named_parser(spec: &str) -> Result<DiagnosticParser, String> {
    let path = Path::new(spec);
    let looks_like_path = spec.contains('/')
        || path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mr"))
            && path.exists();
    if !looks_like_path {
        let Some(component) = find_diagnostic_parser(spec) else {
            let bundled: Vec<&str> = REGISTRY
                .iter()
                .flat_map(|e| e.components_of(ComponentKind::DiagnosticParser))
                .map(Component::stem)
                .collect();
            return Err(format!(
                "no file or bundled parser named '{spec}'. Bundled parsers: {}",
                bundled.join(", ")
            ));
        };
        return DiagnosticParser::compile(component.stem(), component.source);
    }
    let source = read_parser_file(path)?;
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("parser");
    DiagnosticParser::compile(name, &source).map_err(|err| format!("{}: {err}", path.display()))
}

fn read_parser_file(path: &Path) -> Result<String, String> {
    let meta =
        fs::metadata(path).map_err(|err| format!("cannot read {}: {err}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.len() > u64::try_from(MAX_SOURCE_BYTES).unwrap_or(u64::MAX) {
        return Err(format!(
            "{} is larger than {MAX_SOURCE_BYTES} bytes",
            path.display()
        ));
    }
    fs::read_to_string(path).map_err(|err| format!("cannot read {}: {err}", path.display()))
}

/// Compiles every `*.mr` file in `dir`, sorted by name. A missing directory is empty.
fn load_parser_dir(dir: &Path) -> (Vec<DiagnosticParser>, Vec<ParserErrorJson>) {
    let Ok(read) = fs::read_dir(dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut paths: Vec<PathBuf> = read
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "mr"))
        .collect();
    paths.sort();
    let mut loaded = Vec::new();
    let mut failed = Vec::new();
    for path in paths {
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("parser")
            .to_owned();
        match read_parser_file(&path).and_then(|src| DiagnosticParser::compile(&name, &src)) {
            Ok(parser) => loaded.push(parser),
            Err(error) => failed.push(ParserErrorJson {
                parser: name,
                error,
            }),
        }
    }
    (loaded, failed)
}

fn print_json_error(message: &str) {
    #[derive(Serialize)]
    struct Envelope<'a> {
        ok: bool,
        error: &'a str,
    }
    if let Ok(text) = serde_json::to_string(&Envelope {
        ok: false,
        error: message,
    }) {
        let _ = crate::report::write(&format!("{text}\n"));
    }
}

fn fail(sub: &str, message: &str) -> ExitCode {
    eprintln!("zdeck plugins {sub}: {}", clean_terminal(message));
    ExitCode::from(CHECK_FAILURE)
}

/// Drops control and invisible characters except newlines. Paths and parser
/// output can contain terminal escapes.
fn clean_terminal(text: &str) -> String {
    text.chars()
        .filter(|&c| c == '\n' || (!c.is_control() && !zdeck_core::output::is_invisible(c)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> &'static RegistryEntry {
        find(name).unwrap()
    }

    #[test]
    fn plan_detects_new_same_and_conflicting_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = InstallDirs::under(tmp.path());
        let kube = entry("kubernetes");
        let plan = plan_install(kube, &dirs);
        assert!(plan.iter().all(|f| f.state == TargetState::New));
        assert_eq!(plan[0].path, tmp.path().join("plugins/kubernetes.mr"));
        assert_eq!(plan[1].path, tmp.path().join("widgets/kube_context.mr"));

        let written = apply_install(&plan).unwrap();
        assert_eq!(written.len(), 2);
        let again = plan_install(kube, &dirs);
        assert!(again.iter().all(|f| f.state == TargetState::Same));

        fs::write(&again[1].path, "// mine").unwrap();
        let edited = plan_install(kube, &dirs);
        assert!(matches!(edited[1].state, TargetState::Conflict(_)));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_conflicts_and_never_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = InstallDirs::under(tmp.path());
        fs::create_dir_all(&dirs.plugins).unwrap();
        let outside = tmp.path().join("outside.mr");
        std::os::unix::fs::symlink(&outside, dirs.plugins.join("kubernetes.mr")).unwrap();
        let plan = plan_install(entry("kubernetes"), &dirs);
        assert_eq!(
            plan[0].state,
            TargetState::Conflict("it is a symlink".to_owned())
        );
        assert!(!outside.exists());
    }

    #[test]
    fn apply_never_overwrites_and_rolls_back() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = InstallDirs::under(tmp.path());
        let plan = plan_install(entry("git-workflows"), &dirs);
        // A file appears after planning: the install stops and removes what it wrote.
        fs::create_dir_all(&dirs.diagnostics).unwrap();
        fs::write(dirs.diagnostics.join("git_conflicts.mr"), "// mine").unwrap();
        let err = apply_install(&plan).unwrap_err();
        assert!(err.contains("nothing was overwritten"), "{err}");
        assert!(!dirs.plugins.join("git_workflows.mr").exists());
        assert!(!dirs.widgets.join("git_branch_guard.mr").exists());
        assert_eq!(
            fs::read_to_string(dirs.diagnostics.join("git_conflicts.mr")).unwrap(),
            "// mine"
        );
    }

    #[test]
    fn consent_requires_yes_or_an_explicit_answer() {
        let ask = |yes: bool, interactive: bool, answer: &str| {
            let mut input = std::io::Cursor::new(answer.as_bytes().to_vec());
            let mut out = Vec::new();
            ask_consent(yes, interactive, "Write?", &mut input, &mut out)
        };
        assert_eq!(ask(true, false, ""), Consent::Granted);
        assert_eq!(ask(false, false, "y\n"), Consent::Unavailable);
        assert_eq!(ask(false, true, "y\n"), Consent::Granted);
        assert_eq!(ask(false, true, " YES \n"), Consent::Granted);
        assert_eq!(ask(false, true, "\n"), Consent::Declined);
        assert_eq!(ask(false, true, "sure\n"), Consent::Declined);
        assert_eq!(ask(false, true, ""), Consent::Declined);
    }

    #[test]
    fn hints_name_missing_capabilities_and_widget_lanes() {
        let cfg = PluginConfig::default();
        let previews = preview(entry("docker"), &cfg.policy, &cfg.limits).unwrap();
        let hint = opt_in_hint(&previews, &cfg).unwrap();
        assert!(hint.contains("\"read_project_file\""), "{hint}");
        assert!(hint.contains("\"git_branches\""), "{hint}");
        let previews = preview(entry("kubernetes"), &cfg.policy, &cfg.limits).unwrap();
        assert_eq!(opt_in_hint(&previews, &cfg), None);
        assert!(
            widget_hint(entry("kubernetes"))
                .unwrap()
                .contains("\"kube_context\"")
        );
        assert_eq!(widget_hint(entry("docker")), None);
        assert_eq!(
            component_kinds(entry("docker")),
            ["help", "tasks", "diagnostics"]
        );
    }

    #[test]
    fn named_parsers_resolve_bundled_names_and_paths() {
        assert_eq!(
            load_named_parser("git_conflicts").unwrap().name(),
            "git_conflicts"
        );
        assert!(
            load_named_parser("nope")
                .unwrap_err()
                .contains("docker_build")
        );
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("mine.mr");
        fs::write(
            &path,
            "import zdeck\npub fn diagnose(out: zdeck.Output) -> List<zdeck.Diagnostic> { [] }\n",
        )
        .unwrap();
        let parser = load_named_parser(path.to_str().unwrap()).unwrap();
        assert_eq!(parser.name(), "mine");
        assert_eq!(parser.commands(), None);
    }
}
