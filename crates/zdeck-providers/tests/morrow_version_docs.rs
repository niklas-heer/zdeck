//! The docs name the Morrow version zdeck embeds. This test fails when a
//! Morrow upgrade changes the pin in the workspace `Cargo.toml` but a doc
//! still names the old version.

use std::fs;
use std::path::PathBuf;

/// Files that name the embedded Morrow version as `` `vX.Y.Z` ``.
const DOCS: &[&str] = &["README.md", "docs/plugins.md", "docs/architecture.md"];

fn workspace() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The `=X.Y.Z` pin of the `morrow` workspace dependency.
#[allow(clippy::expect_used, reason = "test helper may fail loudly")]
fn pinned_version() -> String {
    let manifest = fs::read_to_string(workspace().join("Cargo.toml")).expect("read Cargo.toml");
    let line = manifest
        .lines()
        .find(|line| line.starts_with("morrow = "))
        .expect("morrow workspace dependency");
    let (_, rest) = line.split_once("version = \"=").expect("exact morrow pin");
    let (version, _) = rest.split_once('"').expect("closing quote");
    version.to_owned()
}

/// Every `` `vX.Y.Z` `` on a line that mentions Morrow.
fn named_versions(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| line.contains("Morrow"))
        .flat_map(|line| line.split("`v").skip(1))
        .filter_map(|rest| rest.split_once('`').map(|(version, _)| version.to_owned()))
        .collect()
}

#[test]
fn docs_name_the_pinned_morrow_version() {
    let pinned = pinned_version();
    let mut found = 0_usize;
    for doc in DOCS {
        let text = fs::read_to_string(workspace().join(doc)).expect("read doc");
        for version in named_versions(&text) {
            assert_eq!(
                version, pinned,
                "{doc} names Morrow v{version}, but Cargo.toml pins {pinned}"
            );
            found = found.saturating_add(1);
        }
    }
    assert!(
        found >= DOCS.len(),
        "only {found} Morrow versions found in the docs"
    );
}
