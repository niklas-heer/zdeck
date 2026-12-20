//! Morrow editor support for plugin folders.
//!
//! A folder gets a copy of the `zdeck` interface for its kind in
//! `interface/zdeck.mr` and a `morrow.toml` that binds `import zdeck` to it.
//! With both, the Morrow language server and `morrow check|test|run` treat
//! the folder's files like zdeck does. zdeck itself reads neither file, and
//! it never loads plugins from `interface/`.
//!
//! Writes go through a temporary file in the same folder, so an interrupted
//! run never leaves a half-written interface or manifest behind. Nothing is
//! written through a symbolic link.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crate::diagnostics::{
    DIAGNOSTIC_CALL_DEPTH, DIAGNOSTIC_FUEL_LIMIT, DIAGNOSTIC_INTERFACE,
    DIAGNOSTIC_MEMORY_LIMIT_BYTES,
};
use crate::plugin::{PluginLimits, ZDECK_INTERFACE};
use crate::registry::ComponentKind;
use crate::widgets::{
    WIDGET_CALL_DEPTH, WIDGET_FUEL_LIMIT, WIDGET_INTERFACE, WIDGET_MEMORY_LIMIT_BYTES,
};

/// Folder in a plugin folder that holds the interface copy.
pub const INTERFACE_DIR: &str = "interface";

/// Path of the interface copy, relative to the plugin folder.
pub const INTERFACE_LIB: &str = "interface/zdeck.mr";

/// File name of a Morrow project manifest.
pub const MANIFEST: &str = "morrow.toml";

/// Interface source zdeck compiles `kind` against.
#[must_use]
pub const fn interface_source(kind: ComponentKind) -> &'static str {
    match kind {
        ComponentKind::Completer => ZDECK_INTERFACE,
        ComponentKind::Widget => WIDGET_INTERFACE,
        ComponentKind::DiagnosticParser => DIAGNOSTIC_INTERFACE,
    }
}

/// Plural name of `kind` for messages: `completers`, `widgets`, `diagnostic parsers`.
#[must_use]
pub const fn plural(kind: ComponentKind) -> &'static str {
    match kind {
        ComponentKind::Completer => "completers",
        ComponentKind::Widget => "widgets",
        ComponentKind::DiagnosticParser => "diagnostic parsers",
    }
}

/// Fuel, memory, and call depth zdeck runs `kind` with. Completers use the
/// configured plugin limits; widgets and parsers have fixed limits.
#[must_use]
pub const fn run_limits(kind: ComponentKind, plugin: &PluginLimits) -> (u64, u64, u32) {
    match kind {
        ComponentKind::Completer => (plugin.vm.fuel, plugin.vm.memory_bytes, plugin.vm.call_depth),
        ComponentKind::Widget => (
            WIDGET_FUEL_LIMIT,
            WIDGET_MEMORY_LIMIT_BYTES,
            WIDGET_CALL_DEPTH,
        ),
        ComponentKind::DiagnosticParser => (
            DIAGNOSTIC_FUEL_LIMIT,
            DIAGNOSTIC_MEMORY_LIMIT_BYTES,
            DIAGNOSTIC_CALL_DEPTH,
        ),
    }
}

/// The `morrow.toml` zdeck writes into a folder of `kind`.
#[must_use]
pub fn manifest_text(kind: ComponentKind, plugin: &PluginLimits) -> String {
    let (fuel, memory, depth) = run_limits(kind, plugin);
    format!(
        "# Lets the morrow CLI and language server check, test and run the\n\
         # {} in this folder without --lib flags. zdeck itself does not read\n\
         # this file. {INTERFACE_LIB} is zdeck's interface for them; run\n\
         # `zdeck plugins editor` after upgrading zdeck to refresh it.\n\
         \n\
         [libs]\n\
         zdeck = \"{INTERFACE_LIB}\"\n\
         \n\
         [limits]\n\
         fuel = {fuel}\n\
         memory = {memory}\n\
         depth = {depth}\n",
        plural(kind)
    )
}

/// Kind for a folder without `--kind`: `widgets/` and `diagnostics/` hold
/// those kinds, anything else holds completers.
#[must_use]
pub fn kind_of_folder(dir: &Path) -> ComponentKind {
    let name = dir.file_name().and_then(|name| name.to_str());
    ComponentKind::ALL
        .into_iter()
        .find(|kind| *kind != ComponentKind::Completer && name == Some(kind.dir_name()))
        .unwrap_or(ComponentKind::Completer)
}

/// Editor support found in a folder, read without writing anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderState {
    /// Neither file exists.
    NotSetUp,
    /// The interface copy matches this zdeck and the manifest binds it.
    Current,
    /// The interface copy is missing or from another zdeck version.
    Stale,
    /// A `morrow.toml` exists but does not bind `zdeck` to the interface copy.
    Unbound,
}

/// Reads the editor support state of `dir` for `kind`.
#[must_use]
pub fn folder_state(dir: &Path, kind: ComponentKind) -> FolderState {
    let manifest = dir.join(MANIFEST);
    let interface = fs::read_to_string(dir.join(INTERFACE_LIB)).ok();
    if !manifest.exists() {
        return if interface.is_some() {
            FolderState::Stale
        } else {
            FolderState::NotSetUp
        };
    }
    if !binds_interface(&manifest) {
        FolderState::Unbound
    } else if interface.as_deref() == Some(interface_source(kind)) {
        FolderState::Current
    } else {
        FolderState::Stale
    }
}

/// What setting up one file did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// The file did not exist and was written.
    Created,
    /// The file was out of date and was replaced.
    Updated,
    /// The file was already right.
    Current,
    /// A user's `morrow.toml` was left alone; it does not bind the interface.
    KeptUnbound,
    /// The file could not be written.
    Failed(String),
}

/// What [`set_up`] did in one folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderReport {
    /// The folder.
    pub dir: PathBuf,
    /// Kind of plugin the folder holds.
    pub kind: ComponentKind,
    /// The interface copy.
    pub interface: Step,
    /// The `morrow.toml`.
    pub manifest: Step,
}

impl FolderReport {
    /// Whether a step failed.
    #[must_use]
    pub const fn failed(&self) -> bool {
        matches!(self.interface, Step::Failed(_)) || matches!(self.manifest, Step::Failed(_))
    }

    /// One line per step that changed something or needs attention, with
    /// file names relative to the folder. Empty when everything was current.
    #[must_use]
    pub fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        for (name, step) in [(INTERFACE_LIB, &self.interface), (MANIFEST, &self.manifest)] {
            match step {
                Step::Created => notes.push(format!("created {name}")),
                Step::Updated => notes.push(format!("updated {name} to this zdeck version")),
                Step::Current => {}
                Step::KeptUnbound => notes.push(format!(
                    "kept your {MANIFEST}; add `zdeck = \"{INTERFACE_LIB}\"` under [libs] so editors find the interface"
                )),
                Step::Failed(message) => notes.push(message.clone()),
            }
        }
        notes
    }
}

/// Creates `dir` if needed and sets up editor support for `kind` in it.
///
/// The interface copy is always brought up to date. A missing `morrow.toml`
/// is created; an existing one is never changed.
#[must_use]
pub fn set_up(dir: &Path, kind: ComponentKind, plugin: &PluginLimits) -> FolderReport {
    let mut report = FolderReport {
        dir: dir.to_path_buf(),
        kind,
        interface: Step::Current,
        manifest: Step::Current,
    };
    if let Err(err) = fs::create_dir_all(dir) {
        report.interface = Step::Failed(format!("cannot create {}: {err}", dir.display()));
        return report;
    }
    report.interface = write_interface(dir, kind);
    report.manifest = write_manifest(dir, kind, plugin);
    report
}

fn write_interface(dir: &Path, kind: ComponentKind) -> Step {
    let interface_dir = dir.join(INTERFACE_DIR);
    let path = dir.join(INTERFACE_LIB);
    if let Some(link) = [&interface_dir, &path].into_iter().find(|p| is_symlink(p)) {
        return Step::Failed(format!(
            "left {} alone: it is a symbolic link",
            link.display()
        ));
    }
    let wanted = interface_source(kind);
    let previous = fs::read_to_string(&path).ok();
    if previous.as_deref() == Some(wanted) {
        return Step::Current;
    }
    let written = fs::create_dir_all(&interface_dir).and_then(|()| replace(&path, wanted));
    match (written, previous) {
        (Ok(()), None) => Step::Created,
        (Ok(()), Some(_)) => Step::Updated,
        (Err(err), _) => Step::Failed(format!("cannot write {}: {err}", path.display())),
    }
}

fn write_manifest(dir: &Path, kind: ComponentKind, plugin: &PluginLimits) -> Step {
    let path = dir.join(MANIFEST);
    if fs::symlink_metadata(&path).is_ok() {
        return if binds_interface(&path) {
            Step::Current
        } else {
            Step::KeptUnbound
        };
    }
    match create(&path, &manifest_text(kind, plugin)) {
        Ok(true) => Step::Created,
        Ok(false) if binds_interface(&path) => Step::Current,
        Ok(false) => Step::KeptUnbound,
        Err(err) => Step::Failed(format!("cannot write {}: {err}", path.display())),
    }
}

/// Whether the manifest at `path` binds `zdeck` to the interface copy.
fn binds_interface(path: &Path) -> bool {
    let Some(table) = fs::read_to_string(path)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
    else {
        return false;
    };
    table
        .get("libs")
        .and_then(|libs| libs.get("zdeck"))
        .and_then(toml::Value::as_str)
        .is_some_and(|lib| lib.trim_start_matches("./") == INTERFACE_LIB)
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// Writes `text` to a new temporary file next to `target`.
fn write_temp(target: &Path, text: &str) -> io::Result<PathBuf> {
    let name = target
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let temp = target.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    // A leftover from an interrupted run; `remove_file` never follows links.
    let _ = fs::remove_file(&temp);
    let mut file = fs::File::options()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all());
    if let Err(err) = written {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
    Ok(temp)
}

/// Replaces `target` with `text` in one step.
fn replace(target: &Path, text: &str) -> io::Result<()> {
    let temp = write_temp(target, text)?;
    fs::rename(&temp, target).inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

/// Creates `target` with `text` unless it exists. Returns `false` when it
/// already existed. The file appears complete or not at all.
fn create(target: &Path, text: &str) -> io::Result<bool> {
    let temp = write_temp(target, text)?;
    let linked = fs::hard_link(&temp, target);
    let _ = fs::remove_file(&temp);
    match linked {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        // Some file systems have no hard links; fall back to a plain write.
        Err(_) => match fs::File::options()
            .write(true)
            .create_new(true)
            .open(target)
        {
            Ok(mut file) => file.write_all(text.as_bytes()).map(|()| true),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(err) => Err(err),
        },
    }
}

/// Editor support across `folders`, for `zdeck doctor`: whether something
/// needs attention, and a one-line summary.
#[must_use]
pub fn summary(folders: &[(ComponentKind, PathBuf)]) -> (bool, String) {
    let states: Vec<(ComponentKind, &Path, FolderState)> = folders
        .iter()
        .map(|(kind, dir)| (*kind, dir.as_path(), folder_state(dir, *kind)))
        .collect();
    let dirs_with = |wanted: FolderState| -> Vec<String> {
        states
            .iter()
            .filter(|(_, _, state)| *state == wanted)
            .map(|(_, dir, _)| dir.display().to_string())
            .collect()
    };
    let stale = dirs_with(FolderState::Stale);
    if !stale.is_empty() {
        return (
            true,
            format!(
                "interface copy is from another zdeck version in {}; run `zdeck plugins editor`",
                stale.join(", ")
            ),
        );
    }
    let unbound = dirs_with(FolderState::Unbound);
    if !unbound.is_empty() {
        return (
            true,
            format!(
                "{MANIFEST} in {} does not bind `zdeck` to {INTERFACE_LIB}",
                unbound.join(", ")
            ),
        );
    }
    let current: Vec<&str> = states
        .iter()
        .filter(|(_, _, state)| *state == FolderState::Current)
        .map(|(kind, _, _)| plural(*kind))
        .collect();
    if current.is_empty() {
        (
            false,
            "not set up (run `zdeck plugins editor` to edit plugins with Morrow tooling)"
                .to_owned(),
        )
    } else {
        (false, format!("set up for {}", current.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> PluginLimits {
        PluginLimits::default()
    }

    #[test]
    fn set_up_writes_both_files_then_reports_nothing() {
        let dir = tempfile::TempDir::new().unwrap();
        let widgets = dir.path().join("widgets");
        let first = set_up(&widgets, ComponentKind::Widget, &limits());
        assert_eq!(
            first.notes(),
            ["created interface/zdeck.mr", "created morrow.toml"]
        );
        assert_eq!(
            fs::read_to_string(widgets.join(INTERFACE_LIB)).unwrap(),
            WIDGET_INTERFACE
        );
        let manifest = fs::read_to_string(widgets.join(MANIFEST)).unwrap();
        assert!(manifest.contains("fuel = 50000\n"), "{manifest}");
        assert_eq!(
            folder_state(&widgets, ComponentKind::Widget),
            FolderState::Current
        );
        assert_eq!(
            set_up(&widgets, ComponentKind::Widget, &limits()).notes(),
            Vec::<String>::new()
        );
        // No temporary files are left behind.
        let names: Vec<_> = fs::read_dir(&widgets)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
    }

    #[test]
    fn stale_interfaces_are_refreshed_and_custom_manifests_kept() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join(INTERFACE_DIR)).unwrap();
        fs::write(root.join(INTERFACE_LIB), "// old\n").unwrap();
        fs::write(
            root.join(MANIFEST),
            "[libs]\nzdeck = \"./interface/zdeck.mr\"\n",
        )
        .unwrap();
        assert_eq!(
            folder_state(root, ComponentKind::Completer),
            FolderState::Stale
        );
        let report = set_up(root, ComponentKind::Completer, &limits());
        assert_eq!(report.interface, Step::Updated);
        assert_eq!(report.manifest, Step::Current);

        // A path in another key is not a binding.
        fs::write(
            root.join(MANIFEST),
            "[libs]\nother = \"interface/zdeck.mr\"\n",
        )
        .unwrap();
        assert_eq!(
            folder_state(root, ComponentKind::Completer),
            FolderState::Unbound
        );
        let report = set_up(root, ComponentKind::Completer, &limits());
        assert_eq!(report.manifest, Step::KeptUnbound);
        assert_eq!(
            fs::read_to_string(root.join(MANIFEST)).unwrap(),
            "[libs]\nother = \"interface/zdeck.mr\"\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_are_never_written_through() {
        let dir = tempfile::TempDir::new().unwrap();
        let outside = dir.path().join("outside.txt");
        fs::write(&outside, "keep me\n").unwrap();
        let folder = dir.path().join("plugins");
        fs::create_dir_all(folder.join(INTERFACE_DIR)).unwrap();
        std::os::unix::fs::symlink(&outside, folder.join(INTERFACE_LIB)).unwrap();
        let report = set_up(&folder, ComponentKind::Completer, &limits());
        assert!(report.failed(), "{report:?}");
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep me\n");

        let linked_dir = dir.path().join("linked");
        fs::create_dir_all(&linked_dir).unwrap();
        let other = dir.path().join("other");
        fs::create_dir_all(&other).unwrap();
        std::os::unix::fs::symlink(&other, linked_dir.join(INTERFACE_DIR)).unwrap();
        let report = set_up(&linked_dir, ComponentKind::Completer, &limits());
        assert!(matches!(report.interface, Step::Failed(_)), "{report:?}");
        assert!(fs::read_dir(&other).unwrap().next().is_none());
    }

    #[test]
    fn folder_names_pick_the_kind() {
        assert_eq!(
            kind_of_folder(Path::new("/x/widgets")),
            ComponentKind::Widget
        );
        assert_eq!(
            kind_of_folder(Path::new("diagnostics")),
            ComponentKind::DiagnosticParser
        );
        assert_eq!(
            kind_of_folder(Path::new("/x/plugins")),
            ComponentKind::Completer
        );
        assert_eq!(kind_of_folder(Path::new(".")), ComponentKind::Completer);
    }
}
