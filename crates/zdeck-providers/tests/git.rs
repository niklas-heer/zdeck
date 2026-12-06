use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use tempfile::TempDir;
use zdeck_core::{
    Generation, GitStatusInfo, QueryData, QueryError, QueryKind, QueryRequest, SourceId,
};
use zdeck_providers::CancelToken;
use zdeck_providers::Provider;
use zdeck_providers::git::{GitProvider, parse_porcelain_v2};

const OID: &str = "1234567890abcdef1234567890abcdef12345678";

fn status_request(cwd: &Path) -> QueryRequest {
    QueryRequest {
        generation: Generation(7),
        source: SourceId::Git,
        kind: QueryKind::GitStatus {
            cwd: cwd.display().to_string(),
        },
    }
}

fn run_git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .status();
    assert!(
        status.is_ok_and(|status| status.success()),
        "git {args:?} failed"
    );
}

fn info(
    branch: &str,
    staged: u32,
    unstaged: u32,
    untracked: u32,
    ahead: u32,
    behind: u32,
) -> GitStatusInfo {
    GitStatusInfo {
        branch: branch.to_owned(),
        detached: false,
        staged,
        unstaged,
        untracked,
        ahead,
        behind,
    }
}

#[test]
fn clean_branch_with_upstream_in_sync() {
    let output = format!(
        "# branch.oid {OID}\n# branch.head main\n# branch.upstream origin/main\n# branch.ab +0 -0\n"
    );
    assert_eq!(parse_porcelain_v2(&output), info("main", 0, 0, 0, 0, 0));
}

#[test]
fn detached_head_uses_short_oid() {
    let output = format!("# branch.oid {OID}\n# branch.head (detached)\n");
    let parsed = parse_porcelain_v2(&output);
    assert!(parsed.detached);
    assert_eq!(parsed.branch, "1234567");
    assert!(parsed.is_clean());
}

#[test]
fn ahead_and_behind_counts() {
    let output = format!(
        "# branch.oid {OID}\n# branch.head feature/x\n# branch.upstream origin/feature/x\n# branch.ab +3 -2\n"
    );
    assert_eq!(
        parse_porcelain_v2(&output),
        info("feature/x", 0, 0, 0, 3, 2)
    );
}

#[test]
fn mixed_staged_unstaged_untracked_renamed_and_unmerged() {
    let output = format!(
        "# branch.oid {OID}\n\
         # branch.head main\n\
         # branch.ab +0 -0\n\
         1 .M N... 100644 100644 100644 aaaa bbbb modified.txt\n\
         1 M. N... 100644 100644 100644 aaaa bbbb staged.txt\n\
         1 MM N... 100644 100644 100644 aaaa bbbb both.txt\n\
         2 R. N... 100644 100644 100644 aaaa bbbb R100 new.txt\told.txt\n\
         u UU N... 100644 100644 100644 100644 aaaa bbbb cccc conflict.txt\n\
         ? untracked.txt\n\
         ? another.txt\n"
    );
    // Staged: M., MM, R. = 3. Unstaged: .M, MM, unmerged = 3. Untracked = 2.
    assert_eq!(parse_porcelain_v2(&output), info("main", 3, 3, 2, 0, 0));
}

#[test]
fn unborn_initial_branch_counts_staged_new_file() {
    let output = "# branch.oid (initial)\n# branch.head main\n1 A. N... 000000 100644 100644 0000 aaaa new.txt\n";
    let parsed = parse_porcelain_v2(output);
    assert_eq!(parsed, info("main", 1, 0, 0, 0, 0));
    assert!(!parsed.detached);
}

#[test]
fn non_repository_directory_reports_none() {
    let dir = TempDir::new().unwrap();
    let reply = GitProvider::new().run(&status_request(dir.path()), &CancelToken::new());

    assert_eq!(reply.generation, Generation(7));
    assert_eq!(reply.source, SourceId::Git);
    assert_eq!(reply.outcome, Ok(QueryData::GitStatus(None)));
}

#[test]
fn initialized_repo_reports_exact_counts() {
    let dir = TempDir::new().unwrap();
    let path = dir.path();
    run_git(path, &["init", "-q", "-b", "main"]);
    fs::write(path.join("a.txt"), "a\n").unwrap();
    run_git(path, &["add", "a.txt"]);
    run_git(path, &["commit", "-q", "-m", "initial"]);

    fs::write(path.join("b.txt"), "b\n").unwrap();
    run_git(path, &["add", "b.txt"]);
    fs::write(path.join("a.txt"), "changed\n").unwrap();
    fs::write(path.join("c.txt"), "c\n").unwrap();

    let reply = GitProvider::new().run(&status_request(path), &CancelToken::new());
    assert_eq!(
        reply.outcome,
        Ok(QueryData::GitStatus(Some(info("main", 1, 1, 1, 0, 0))))
    );
}

#[test]
fn cancelled_token_stops_before_spawning() {
    let dir = TempDir::new().unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();

    let reply = GitProvider::new().run(&status_request(dir.path()), &cancel);
    assert_eq!(reply.outcome, Err(QueryError::Cancelled));
}

#[test]
fn zero_timeout_reports_timeout() {
    let dir = TempDir::new().unwrap();
    let provider = GitProvider::new().with_timeout(Duration::ZERO);

    let reply = provider.run(&status_request(dir.path()), &CancelToken::new());
    assert_eq!(reply.outcome, Err(QueryError::Timeout));
}

#[test]
fn default_timeout_is_1500_ms() {
    assert_eq!(
        zdeck_providers::git::DEFAULT_TIMEOUT,
        Duration::from_millis(1500)
    );
}

#[test]
fn repository_config_cannot_run_fsmonitor_program() {
    let dir = TempDir::new().unwrap();
    let path = dir.path();
    let marker = path.join("fsmonitor-ran");
    run_git(path, &["init", "-q", "-b", "main"]);
    fs::write(path.join("a.txt"), "a\n").unwrap();
    run_git(path, &["add", "a.txt"]);
    run_git(path, &["commit", "-q", "-m", "initial"]);
    // Stands in for a hostile checkout's `.git/config`.
    let hook = format!("touch '{}'", marker.display());
    run_git(path, &["config", "core.fsmonitor", hook.as_str()]);

    let reply = GitProvider::new().run(&status_request(path), &CancelToken::new());

    assert!(
        matches!(reply.outcome, Ok(QueryData::GitStatus(Some(_)))),
        "got {:?}",
        reply.outcome
    );
    assert!(
        !marker.exists(),
        "repository fsmonitor program was executed"
    );
}
