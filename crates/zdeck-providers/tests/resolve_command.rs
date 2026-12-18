//! `QueryKind::ResolveCommand`: does a command exist on the live `PATH` right now?
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use zdeck_core::{Generation, QueryData, QueryKind, QueryRequest, SourceId};
use zdeck_providers::fs::PathCommandsProvider;
use zdeck_providers::knowledge::CommandKnowledgeIndex;
use zdeck_providers::knowledge::shared_path::SharedPath;
use zdeck_providers::{CancelToken, Provider};

fn write(dir: &Path, name: &str, mode: u32) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, "#!/bin/sh\necho ran > \"$0.ran\"\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    path
}

fn resolve(provider: &PathCommandsProvider, name: &str) -> Option<String> {
    let request = QueryRequest {
        generation: Generation(9),
        source: SourceId::PathCommands,
        kind: QueryKind::ResolveCommand {
            name: name.to_owned(),
        },
    };
    let reply = provider.run(&request, &CancelToken::new());
    assert_eq!(reply.source, SourceId::PathCommands);
    match reply.outcome {
        Ok(QueryData::CommandResolved {
            name: answered,
            path,
        }) => {
            assert_eq!(answered, name);
            path
        }
        other => panic!("expected CommandResolved, got {other:?}"),
    }
}

#[test]
fn finds_the_first_executable_in_path_order() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    write(first.path(), "plain", 0o644);
    let winner = write(second.path(), "plain", 0o755);
    write(first.path(), "both", 0o755);
    write(second.path(), "both", 0o755);
    let provider = PathCommandsProvider::with_dirs(vec![
        PathBuf::from("relative"),
        first.path().to_path_buf(),
        second.path().to_path_buf(),
    ]);
    assert_eq!(
        resolve(&provider, "plain"),
        winner.to_str().map(str::to_owned)
    );
    assert_eq!(
        resolve(&provider, "both"),
        first.path().join("both").to_str().map(str::to_owned)
    );
    assert_eq!(resolve(&provider, "missing"), None);
    // Nothing was executed.
    assert!(!first.path().join("both.ran").exists());
}

#[test]
fn follows_symlinks_and_rejects_directories_and_broken_links() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let target = write(elsewhere.path(), "agent-host", 0o755);
    symlink(&target, dir.path().join("agent")).unwrap();
    symlink(dir.path().join("nowhere"), dir.path().join("broken")).unwrap();
    fs::create_dir(dir.path().join("folder")).unwrap();
    fs::set_permissions(dir.path().join("folder"), fs::Permissions::from_mode(0o755)).unwrap();
    let provider = PathCommandsProvider::with_dirs(vec![dir.path().to_path_buf()]);
    assert_eq!(
        resolve(&provider, "agent"),
        dir.path().join("agent").to_str().map(str::to_owned)
    );
    assert_eq!(resolve(&provider, "broken"), None);
    assert_eq!(resolve(&provider, "folder"), None);
}

#[test]
fn rejects_names_that_are_not_plain_commands() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "tool", 0o755);
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    write(&sub, "inner", 0o755);
    let provider = PathCommandsProvider::with_dirs(vec![dir.path().to_path_buf()]);
    for name in ["", ".", "..", "sub/inner", "/bin/sh", "./tool", "to\0ol"] {
        assert_eq!(resolve(&provider, name), None, "{name:?}");
    }
}

#[test]
fn sees_commands_installed_after_the_last_scan_on_the_live_path() {
    let dir = tempfile::tempdir().unwrap();
    let shared = SharedPath::with_dirs(vec![dir.path().to_path_buf()]);
    let knowledge = CommandKnowledgeIndex::new(shared.clone(), None);
    let provider = PathCommandsProvider::with_live_knowledge(shared.clone(), None, knowledge);
    assert_eq!(resolve(&provider, "fresh"), None);
    let fresh = write(dir.path(), "fresh", 0o755);
    assert_eq!(
        resolve(&provider, "fresh"),
        fresh.to_str().map(str::to_owned)
    );

    let moved = tempfile::tempdir().unwrap();
    shared.update_from_env(moved.path().to_str().unwrap());
    assert_eq!(resolve(&provider, "fresh"), None);
}
