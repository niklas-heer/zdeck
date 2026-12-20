//! The `morrow.toml` manifests let the stock `morrow` CLI and language server
//! check, test and run zdeck's Morrow files without `--lib` flags. Each file
//! must find a manifest that binds `zdeck` to the interface of its kind and
//! uses the limits zdeck runs that kind with.

use std::fs;
use std::path::{Path, PathBuf};

use morrow::Limits;
use zdeck_providers::diagnostics::{
    DIAGNOSTIC_CALL_DEPTH, DIAGNOSTIC_FUEL_LIMIT, DIAGNOSTIC_MEMORY_LIMIT_BYTES,
};
use zdeck_providers::plugin::PluginLimits;
use zdeck_providers::registry::ComponentKind;
use zdeck_providers::widgets::{WIDGET_CALL_DEPTH, WIDGET_FUEL_LIMIT, WIDGET_MEMORY_LIMIT_BYTES};

const MANIFEST: &str = "morrow.toml";

/// The parts of a `morrow.toml` zdeck relies on.
#[derive(Debug, PartialEq, Eq)]
struct Manifest {
    zdeck: PathBuf,
    fuel: u64,
    memory: u64,
    depth: u64,
}

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Interface file and run limits zdeck uses for `kind`.
fn expected(kind: ComponentKind) -> (&'static str, Limits) {
    match kind {
        ComponentKind::Completer => ("zdeck.mr", PluginLimits::default().vm),
        ComponentKind::Widget => (
            "status.mr",
            Limits {
                fuel: WIDGET_FUEL_LIMIT,
                memory_bytes: WIDGET_MEMORY_LIMIT_BYTES,
                call_depth: WIDGET_CALL_DEPTH,
            },
        ),
        ComponentKind::DiagnosticParser => (
            "diagnostics.mr",
            Limits {
                fuel: DIAGNOSTIC_FUEL_LIMIT,
                memory_bytes: DIAGNOSTIC_MEMORY_LIMIT_BYTES,
                call_depth: DIAGNOSTIC_CALL_DEPTH,
            },
        ),
    }
}

/// Reads `[libs] zdeck` and `[limits]` from the manifest at `path`.
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "test helper may fail loudly"
)]
fn read_manifest(path: &Path) -> Manifest {
    let text = fs::read_to_string(path).expect("read manifest");
    let dir = path.parent().expect("manifest dir");
    let mut section = "";
    let mut zdeck = None;
    let (mut fuel, mut memory, mut depth) = (None, None, None);
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name;
            continue;
        }
        let (key, value) = line.split_once('=').expect("key = value");
        let (key, value) = (key.trim(), value.trim());
        let number = || value.parse::<u64>().ok();
        match (section, key) {
            ("libs", "zdeck") => zdeck = Some(dir.join(value.trim_matches('"'))),
            ("limits", "fuel") => fuel = number(),
            ("limits", "memory") => memory = number(),
            ("limits", "depth") => depth = number(),
            _ => panic!("{}: unexpected `{line}`", path.display()),
        }
    }
    let zdeck = zdeck.expect("[libs] zdeck");
    Manifest {
        zdeck: zdeck.canonicalize().expect("zdeck lib exists"),
        fuel: fuel.expect("[limits] fuel"),
        memory: memory.expect("[limits] memory"),
        depth: depth.expect("[limits] depth"),
    }
}

/// The manifest the `morrow` CLI uses for `file`: the nearest one above it.
#[allow(clippy::expect_used, reason = "test helper may fail loudly")]
fn nearest_manifest(file: &Path) -> PathBuf {
    file.ancestors()
        .skip(1)
        .map(|dir| dir.join(MANIFEST))
        .find(|path| path.is_file())
        .expect("a morrow.toml above the file")
}

#[allow(clippy::expect_used, reason = "test helper may fail loudly")]
fn morrow_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            morrow_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "mr") {
            out.push(path);
        }
    }
}

#[test]
fn every_morrow_file_finds_the_manifest_for_its_kind() {
    let root = crate_dir();
    let mut files = Vec::new();
    morrow_files(&root, &mut files);
    let mut checked = 0_usize;
    for file in files {
        let source = fs::read_to_string(&file).expect("read .mr file");
        // Interface files and golden surfaces define no required export.
        let Some(kind) = ComponentKind::detect(&source) else {
            continue;
        };
        let manifest_path = nearest_manifest(&file);
        let (iface, limits) = expected(kind);
        let want = Manifest {
            zdeck: root.join(iface).canonicalize().expect("interface exists"),
            fuel: limits.fuel,
            memory: limits.memory_bytes,
            depth: u64::from(limits.call_depth),
        };
        assert_eq!(
            read_manifest(&manifest_path),
            want,
            "{} ({} kind) needs {} to match",
            file.display(),
            kind.label(),
            manifest_path.display()
        );
        checked = checked.saturating_add(1);
    }
    assert!(checked >= 20, "only {checked} Morrow files checked");
}
