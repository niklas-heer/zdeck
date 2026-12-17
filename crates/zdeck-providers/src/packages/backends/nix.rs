//! Packages installed with `nix profile`.

use std::fs;
use std::path::{Path, PathBuf};

use zdeck_core::QueryError;

use super::{LoadContext, Loaded};
use crate::packages::env::PackagesEnv;
use crate::packages::files::read_confined;
use crate::packages::index::{CatalogBuilder, PackageRecord};

const STORE: &str = "nix/store";

/// Largest accepted profile manifest.
const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;

fn profile_dirs(env: &PackagesEnv) -> impl Iterator<Item = PathBuf> {
    env.state_dirs()
        .into_iter()
        .map(|dir| dir.join("nix/profiles"))
}

/// Every profile change points the `profile` symlink at a new generation.
pub(super) fn installed_sources(env: &PackagesEnv) -> Vec<PathBuf> {
    profile_dirs(env)
        .flat_map(|dir| [dir.join("profile"), dir.join("profile/manifest.json")])
        .collect()
}

pub(super) fn load_installed(context: &LoadContext<'_>) -> Loaded {
    let store = context.env().system(STORE);
    profile_dirs(context.env())
        .find_map(|dir| read_manifest(&dir, &store))
        .map_or_else(Loaded::default, |text| parse_manifest(&text))
}

/// Reads `<profiles>/profile/manifest.json`.
///
/// `profile` is a chain of symlinks that normally ends in the Nix store. The
/// resolved file must lie in the store or in the profile directory itself, and
/// is then opened from there without following another symlink.
fn read_manifest(profiles: &Path, store: &Path) -> Option<String> {
    let manifest = fs::canonicalize(profiles.join("profile/manifest.json")).ok()?;
    [store, profiles].into_iter().find_map(|allowed| {
        let base = fs::canonicalize(allowed).ok()?;
        let components: Vec<&str> = manifest
            .strip_prefix(&base)
            .ok()?
            .iter()
            .map(|part| part.to_str())
            .collect::<Option<_>>()?;
        read_confined(&base, &components, MAX_MANIFEST_BYTES)
    })
}

/// Reads the keys of `elements`, which `nix profile remove` and `upgrade`
/// accept. Manifests from before Nix 2.20 hold an unnamed list instead.
fn parse_manifest(text: &str) -> Loaded {
    let manifest: serde_json::Value = match serde_json::from_str(text) {
        Ok(manifest) => manifest,
        Err(error) => return Loaded::failed(QueryError::InvalidOutput(error.to_string())),
    };
    let mut builder = CatalogBuilder::new();
    let elements = manifest
        .get("elements")
        .and_then(serde_json::Value::as_object);
    for name in elements.into_iter().flat_map(serde_json::Map::keys) {
        builder.push(PackageRecord {
            name,
            repo: "nix",
            installed: true,
            ..PackageRecord::default()
        });
    }
    Loaded::new(builder, None)
}
