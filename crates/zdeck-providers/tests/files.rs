//! Acceptance tests for the streaming `Ctrl-T` file walk provider.

// `clippy.toml` relaxes these lints inside `#[test]` functions only; the
// helpers below are test code too.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::panic,
    reason = "integration-test helpers may fail loudly"
)]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use zdeck_core::{
    FileEntry, Generation, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId,
};
use zdeck_providers::files::{BATCH_ENTRIES, FileWalkProvider, MAX_DEPTH};
use zdeck_providers::{CancelToken, Provider};

fn walk_request(root: &Path, limit: usize) -> QueryRequest {
    QueryRequest {
        generation: Generation(3),
        source: SourceId::Files,
        kind: QueryKind::FileWalk {
            root: root.display().to_string(),
            limit,
        },
    }
}

fn touch(root: &Path, relative: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, b"x").expect("write file");
}

/// Runs the walk synchronously and returns `(entries, truncated)`.
fn walk(provider: &FileWalkProvider, root: &Path, limit: usize) -> (Vec<FileEntry>, bool) {
    let reply = provider.run(&walk_request(root, limit), &CancelToken::new());
    assert_eq!(reply.source, SourceId::Files);
    assert_eq!(reply.generation, Generation(3));
    match reply.outcome {
        Ok(QueryData::Files {
            entries,
            done: true,
            truncated,
        }) => (entries, truncated),
        other => panic!("expected a finished walk, got {other:?}"),
    }
}

fn paths(entries: &[FileEntry]) -> BTreeSet<String> {
    entries.iter().map(|entry| entry.path.clone()).collect()
}

/// Collects every streamed reply, optionally cancelling after the first batch.
fn stream(
    provider: &FileWalkProvider,
    request: &QueryRequest,
    cancel_after_first: bool,
) -> Vec<QueryReply> {
    let cancel = CancelToken::new();
    let mut replies = Vec::new();
    provider.run_streaming(request, &cancel, &mut |reply| {
        if cancel_after_first {
            cancel.cancel();
        }
        replies.push(reply);
    });
    replies
}

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .status()
        .expect("run git");
    assert!(status.success(), "git {args:?} failed");
}

#[test]
fn read_dir_walk_skips_noisy_directories_and_directory_symlinks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    touch(root, "src/main.rs");
    touch(root, ".env");
    for noisy in [
        "node_modules/pkg/index.js",
        "target/debug/zdeck",
        ".git/config",
        ".cache/blob",
        ".venv/bin/python",
        "__pycache__/mod.pyc",
        "dist/app.js",
        "build/out.o",
        ".next/page.js",
    ] {
        touch(root, noisy);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(root, root.join("loop")).expect("circular symlink");
        symlink(root.join("src"), root.join("src_link")).expect("dir symlink");
        symlink(root.join("src/self"), root.join("src/self")).expect("self symlink");
        symlink(root.join("src/main.rs"), root.join("main_link.rs")).expect("file symlink");
    }

    let (entries, truncated) = walk(&FileWalkProvider::new().without_git(), root, 1_000);
    assert!(!truncated);
    let mut expected: BTreeSet<String> = ["src", "src/main.rs", ".env"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    if cfg!(unix) {
        expected.insert("main_link.rs".to_owned());
    }
    assert_eq!(paths(&entries), expected);
    let src = entries
        .iter()
        .find(|e| e.path == "src")
        .expect("src listed");
    assert!(src.is_dir);
    let main = entries
        .iter()
        .find(|e| e.path == "src/main.rs")
        .expect("file listed");
    assert!(!main.is_dir);
}

#[test]
fn read_dir_walk_is_breadth_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    touch(dir.path(), "a/b/c/deep.txt");
    touch(dir.path(), "z_top.txt");
    let (entries, _) = walk(&FileWalkProvider::new().without_git(), dir.path(), 100);
    let position = |path: &str| {
        entries
            .iter()
            .position(|e| e.path == path)
            .unwrap_or_else(|| panic!("{path} missing"))
    };
    assert!(position("z_top.txt") < position("a/b"));
    assert!(position("a/b") < position("a/b/c/deep.txt"));
}

#[test]
fn entry_limit_truncates_the_walk() {
    let dir = tempfile::tempdir().expect("tempdir");
    for index in 0..50 {
        touch(dir.path(), &format!("file{index}.txt"));
    }
    let provider = FileWalkProvider::new().without_git();

    let (entries, truncated) = walk(&provider, dir.path(), 10);
    assert_eq!(entries.len(), 10);
    assert!(truncated);

    let (entries, truncated) = walk(&provider, dir.path(), 50);
    assert_eq!(entries.len(), 50);
    assert!(!truncated, "an exact fit is not truncated");

    // Zero means "no caller limit": the provider's own cap applies.
    let (entries, truncated) = walk(&provider, dir.path(), 0);
    assert_eq!(entries.len(), 50);
    assert!(!truncated);
}

#[test]
fn depth_is_capped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let deep: Vec<String> = (0..MAX_DEPTH + 3)
        .map(|level| format!("d{level}"))
        .collect();
    touch(dir.path(), &format!("{}/leaf.txt", deep.join("/")));
    let (entries, _) = walk(&FileWalkProvider::new().without_git(), dir.path(), 1_000);
    let deepest = entries
        .iter()
        .map(|e| e.path.split('/').count())
        .max()
        .expect("entries listed");
    assert_eq!(deepest, MAX_DEPTH);
}

#[cfg(unix)]
#[test]
fn non_utf8_names_are_skipped() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = tempfile::tempdir().expect("tempdir");
    touch(dir.path(), "good.txt");
    let bad = dir.path().join(OsStr::from_bytes(b"bad\xff.txt"));
    if fs::write(bad, b"x").is_err() {
        eprintln!("skipping: filesystem rejects non-UTF-8 names");
        return;
    }
    let (entries, _) = walk(&FileWalkProvider::new().without_git(), dir.path(), 100);
    assert_eq!(paths(&entries), BTreeSet::from(["good.txt".to_owned()]));
}

#[test]
fn large_walk_streams_several_batches_and_ends_done() {
    let dir = tempfile::tempdir().expect("tempdir");
    let total = BATCH_ENTRIES * 2 + 500;
    for index in 0..total {
        touch(dir.path(), &format!("f{index:05}"));
    }
    let request = walk_request(dir.path(), 20_000);
    let replies = stream(&FileWalkProvider::new().without_git(), &request, false);

    assert!(
        replies.len() >= 3,
        "expected several batches, got {}",
        replies.len()
    );
    let mut seen = 0;
    for (index, reply) in replies.iter().enumerate() {
        let Ok(QueryData::Files {
            entries,
            done,
            truncated,
        }) = &reply.outcome
        else {
            panic!("unexpected reply {reply:?}");
        };
        assert!(entries.len() <= BATCH_ENTRIES);
        assert_eq!(
            *done,
            index + 1 == replies.len(),
            "only the last batch is done"
        );
        assert!(!truncated);
        seen += entries.len();
    }
    assert_eq!(seen, total);
}

#[test]
fn pre_cancelled_walk_emits_no_entries() {
    let dir = tempfile::tempdir().expect("tempdir");
    touch(dir.path(), "a.txt");
    let cancel = CancelToken::new();
    cancel.cancel();
    let reply = FileWalkProvider::new().run(&walk_request(dir.path(), 100), &cancel);
    assert_eq!(reply.outcome, Err(QueryError::Cancelled));
}

#[test]
fn cancelling_mid_walk_stops_before_the_final_batch() {
    let dir = tempfile::tempdir().expect("tempdir");
    for index in 0..BATCH_ENTRIES * 3 {
        touch(dir.path(), &format!("f{index:05}"));
    }
    let request = walk_request(dir.path(), 20_000);
    let replies = stream(&FileWalkProvider::new().without_git(), &request, true);

    let done = replies
        .iter()
        .any(|r| matches!(r.outcome, Ok(QueryData::Files { done: true, .. })));
    assert!(
        !done,
        "a cancelled walk must not finish: {} replies",
        replies.len()
    );
    assert_eq!(
        replies.last().map(|r| r.outcome.clone()),
        Some(Err(QueryError::Cancelled))
    );
    // Cancellation is honoured within one check interval of the first batch.
    let delivered: usize = replies
        .iter()
        .map(|r| match &r.outcome {
            Ok(QueryData::Files { entries, .. }) => entries.len(),
            _ => 0,
        })
        .sum();
    assert!(
        delivered <= BATCH_ENTRIES + 64,
        "delivered {delivered} entries"
    );
}

#[test]
fn git_worktree_walk_honours_gitignore() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    git(root, &["init", "--quiet"]);
    fs::write(root.join(".gitignore"), "ignored.txt\nout/\n").expect("gitignore");
    touch(root, "kept.txt");
    touch(root, "ignored.txt");
    touch(root, "out/artifact.bin");
    touch(root, "sub/dir/file.rs");
    // A `build` directory the read_dir walk would skip; Git lists it.
    touch(root, "build/script.sh");

    let (entries, truncated) = walk(&FileWalkProvider::new(), root, 1_000);
    assert!(!truncated);
    let expected: BTreeSet<String> = [
        ".gitignore",
        "kept.txt",
        "sub",
        "sub/dir",
        "sub/dir/file.rs",
        "build",
        "build/script.sh",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(paths(&entries), expected);
    assert!(
        entries
            .iter()
            .find(|e| e.path == "sub/dir")
            .expect("dir")
            .is_dir
    );
    assert!(
        !entries
            .iter()
            .find(|e| e.path == "kept.txt")
            .expect("file")
            .is_dir
    );

    // A walk rooted in a subdirectory lists paths relative to that root.
    let (entries, _) = walk(&FileWalkProvider::new(), &root.join("sub"), 1_000);
    assert_eq!(
        paths(&entries),
        BTreeSet::from(["dir".to_owned(), "dir/file.rs".to_owned()])
    );
}

#[test]
fn missing_git_binary_falls_back_to_read_dir() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    git(root, &["init", "--quiet"]);
    fs::write(root.join(".gitignore"), "ignored.txt\n").expect("gitignore");
    touch(root, "ignored.txt");
    let provider = FileWalkProvider::new().with_git_binary("/nonexistent/zdeck-test-git");
    let (entries, _) = walk(&provider, root, 1_000);
    // The read_dir walk does not read `.gitignore` but still skips `.git`.
    assert_eq!(
        paths(&entries),
        BTreeSet::from([".gitignore".to_owned(), "ignored.txt".to_owned()])
    );
}

#[test]
fn bad_roots_and_kinds_are_reported() {
    let provider = FileWalkProvider::new();
    let missing = provider.run(
        &walk_request(Path::new("/nonexistent/zdeck-walk-root"), 10),
        &CancelToken::new(),
    );
    assert!(matches!(missing.outcome, Err(QueryError::Io(_))));

    let empty = QueryRequest {
        generation: Generation(1),
        source: SourceId::Files,
        kind: QueryKind::FileWalk {
            root: String::new(),
            limit: 10,
        },
    };
    assert_eq!(
        provider.run(&empty, &CancelToken::new()).outcome,
        Ok(QueryData::Files {
            entries: Vec::new(),
            done: true,
            truncated: false,
        })
    );

    let wrong = QueryRequest {
        generation: Generation(1),
        source: SourceId::Files,
        kind: QueryKind::GitStatus { cwd: "/".into() },
    };
    assert_eq!(
        provider.run(&wrong, &CancelToken::new()).outcome,
        Err(QueryError::Unavailable)
    );
}
