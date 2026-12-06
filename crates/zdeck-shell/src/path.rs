//! In-process `$PATH` command indexing.
//!
//! Bash has no cheap equivalent of Zsh's `${(ko)commands}`: `compgen -c` takes
//! about 100 ms. The Bash bridge instead reports `$PATH` in the last field of
//! its `names` frame, prefixed with [`PATH_COMMANDS_PREFIX`], and the host
//! lists those directories here.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Prefix marking a `names` `commands` field that carries `$PATH` instead of
/// a NUL-joined command list.
pub const PATH_COMMANDS_PREFIX: &[u8] = b"@PATH@";

/// Lists the entries of every absolute directory in `path_env`, sorted,
/// deduplicated, and capped at `max` names.
///
/// Empty and relative `PATH` entries are skipped, as are unreadable
/// directories and subdirectories. Like Zsh's command hash table, files are
/// not checked for the executable bit.
#[must_use]
pub fn scan_path_commands(path_env: &str, max: usize) -> Vec<String> {
    let mut names = BTreeSet::new();
    for dir in path_env.split(':').map(Path::new) {
        if !dir.is_absolute() {
            continue;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            if let Ok(name) = entry.file_name().into_string() {
                names.insert(name);
            }
        }
    }
    names.into_iter().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_sorted_unique_capped_names() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        for name in ["zz", "git", "ls"] {
            fs::write(a.path().join(name), b"").unwrap();
        }
        fs::write(b.path().join("git"), b"").unwrap();
        fs::write(b.path().join("awk"), b"").unwrap();
        fs::create_dir(b.path().join("subdir")).unwrap();
        let path_env = format!(
            ":relative:{}:/no/such/zdeck/dir:{}",
            a.path().display(),
            b.path().display()
        );
        assert_eq!(
            scan_path_commands(&path_env, 100),
            ["awk", "git", "ls", "zz"]
        );
        assert_eq!(scan_path_commands(&path_env, 2), ["awk", "git"]);
        assert_eq!(scan_path_commands("", 100), Vec::<String>::new());
    }
}
