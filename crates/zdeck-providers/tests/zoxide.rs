use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zdeck_core::{
    Candidate, CandidateKind, CursorContext, CursorPositionKind, DirectoryEntry, Generation,
    QueryData, QueryError, QueryKind, QueryRequest, SourceId, Suffix,
};
use zdeck_providers::zoxide::{ZoxideProvider, parse_zoxide_scores};
use zdeck_providers::{CancelToken, Provider};

fn entry(path: &str, score_millis: u64) -> DirectoryEntry {
    DirectoryEntry {
        path: path.to_owned(),
        score_millis,
    }
}

fn directories_request(query: &str, limit: usize) -> QueryRequest {
    QueryRequest {
        generation: Generation(1),
        source: SourceId::Zoxide,
        kind: QueryKind::Directories {
            query: query.to_owned(),
            limit,
        },
    }
}

fn directory_arg_request(current_word: &str) -> QueryRequest {
    let context = CursorContext {
        current_word: current_word.to_owned(),
        position_kind: CursorPositionKind::DirectoryArg,
        ..CursorContext::default()
    };
    QueryRequest {
        generation: Generation(2),
        source: SourceId::Zoxide,
        kind: QueryKind::Complete {
            context,
            cwd: "/".to_owned(),
            explicit: false,
        },
    }
}

/// Writes an executable shell script that `exec`s `body`, so the script is
/// replaced by the target process and killing it leaves no orphaned pipe holder.
/// Writes to a sibling temporary path and atomically renames it so parallel
/// test threads cannot race with `ETXTBSY`.
fn write_fake_zoxide(dir: &Path, body: &str) -> io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    let tmp = dir.join("fake-zoxide.tmp");
    let path = dir.join("fake-zoxide");
    fs::write(&tmp, format!("#!/bin/sh\nexec {body}\n"))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))?;
    fs::rename(&tmp, &path)?;
    Ok(path)
}

fn zoxide_available() -> bool {
    Command::new("zoxide")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

fn zoxide_add(data_dir: &Path, dir: &Path) -> io::Result<()> {
    let status = Command::new("zoxide")
        .arg("add")
        .arg(dir)
        .env("_ZO_DATA_DIR", data_dir)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "zoxide add failed for {}",
            dir.display()
        )))
    }
}

#[test]
fn parser_reads_integer_and_fractional_scores_in_millis() {
    let entries = parse_zoxide_scores("  123.4 /a\n 7 /b\n 0.5 /c\n .25 /d\n");
    assert_eq!(
        entries,
        vec![
            entry("/a", 123_400),
            entry("/b", 7_000),
            entry("/c", 500),
            entry("/d", 250),
        ]
    );
}

#[test]
fn parser_truncates_fraction_beyond_three_digits() {
    assert_eq!(parse_zoxide_scores("1.23456 /x"), vec![entry("/x", 1_234)]);
}

#[test]
fn parser_keeps_paths_with_spaces_intact() {
    let entries = parse_zoxide_scores("  2.0 /Users/me/My Projects/app\n");
    assert_eq!(entries, vec![entry("/Users/me/My Projects/app", 2_000)]);
}

#[test]
fn parser_drops_blank_malformed_and_control_character_lines() {
    let output = "\n   \n\
        abc /not-a-score\n\
        1.2.3 /two-dots\n\
        -4 /negative\n\
        5\n\
        6.0 \n\
        7.0 /tab\tinside\n\
        8.0 /bell\u{7}\n\
        9.0 /del\u{7f}\n\
        10.0 /kept\n";
    assert_eq!(parse_zoxide_scores(output), vec![entry("/kept", 10_000)]);
}

#[test]
fn parser_drops_scores_that_overflow_u64() {
    let output = "99999999999999999999999 /huge\n3 /ok\n";
    assert_eq!(parse_zoxide_scores(output), vec![entry("/ok", 3_000)]);
}

#[test]
fn parser_preserves_input_order() {
    let entries = parse_zoxide_scores("9 /first\n1 /second\n5 /third\n");
    let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, vec!["/first", "/second", "/third"]);
}

#[test]
fn missing_binary_reports_unavailable() {
    let provider = ZoxideProvider::new().with_binary("/nonexistent/zdeck-no-zoxide");
    let reply = provider.run(&directories_request("", 10), &CancelToken::new());
    assert_eq!(reply.outcome, Err(QueryError::Unavailable));
    assert_eq!(reply.generation, Generation(1));
    assert_eq!(reply.source, SourceId::Zoxide);
}

#[test]
fn pre_cancelled_query_reports_cancelled_without_spawning() {
    let provider = ZoxideProvider::new().with_binary("/nonexistent/zdeck-no-zoxide");
    let cancel = CancelToken::new();
    cancel.cancel();
    let reply = provider.run(&directories_request("", 10), &cancel);
    assert_eq!(reply.outcome, Err(QueryError::Cancelled));
}

#[test]
fn slow_binary_is_killed_at_deadline() {
    let dir = TempDir::new().expect("tempdir");
    let binary = write_fake_zoxide(dir.path(), "sleep 30").expect("fake zoxide binary");
    let provider = ZoxideProvider::new()
        .with_binary(binary)
        .with_timeout(Duration::from_millis(100));

    let started = Instant::now();
    let reply = provider.run(&directories_request("", 10), &CancelToken::new());

    assert_eq!(reply.outcome, Err(QueryError::Timeout));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "timeout took {:?}",
        started.elapsed()
    );
}

#[test]
fn cancellation_during_run_stops_promptly() {
    let dir = TempDir::new().expect("tempdir");
    let binary = write_fake_zoxide(dir.path(), "sleep 30").expect("fake zoxide binary");
    let provider = ZoxideProvider::new()
        .with_binary(binary)
        .with_timeout(Duration::from_secs(10));
    let cancel = CancelToken::new();

    let canceller = cancel.clone();
    let handle = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        canceller.cancel();
    });
    let started = Instant::now();
    let reply = provider.run(&directories_request("", 10), &cancel);
    handle.join().expect("canceller thread");

    assert_eq!(reply.outcome, Err(QueryError::Cancelled));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn oversized_output_reports_output_limit() {
    let dir = TempDir::new().expect("tempdir");
    let binary =
        write_fake_zoxide(dir.path(), "head -c 2000000 /dev/zero").expect("fake zoxide binary");
    let provider = ZoxideProvider::new().with_binary(binary);
    let reply = provider.run(&directories_request("", 10), &CancelToken::new());
    assert_eq!(reply.outcome, Err(QueryError::OutputLimit));
}

#[test]
fn non_utf8_output_reports_invalid_output() {
    let dir = TempDir::new().expect("tempdir");
    let binary =
        write_fake_zoxide(dir.path(), "printf '\\377\\376 1.0 /x\\n'").expect("fake zoxide binary");
    let provider = ZoxideProvider::new().with_binary(binary);
    let reply = provider.run(&directories_request("", 10), &CancelToken::new());
    assert!(
        matches!(reply.outcome, Err(QueryError::InvalidOutput(_))),
        "got {:?}",
        reply.outcome
    );
}

#[test]
fn non_zero_exit_reports_io_error() {
    let dir = TempDir::new().expect("tempdir");
    let binary = write_fake_zoxide(dir.path(), "false").expect("fake zoxide binary");
    let provider = ZoxideProvider::new().with_binary(binary);
    let reply = provider.run(&directories_request("", 10), &CancelToken::new());
    assert!(
        matches!(reply.outcome, Err(QueryError::Io(_))),
        "got {:?}",
        reply.outcome
    );
}

#[test]
fn unsupported_query_kind_reports_unavailable() {
    let provider = ZoxideProvider::new().with_binary("/nonexistent/zdeck-no-zoxide");
    let request = QueryRequest {
        generation: Generation(3),
        source: SourceId::Zoxide,
        kind: QueryKind::GitStatus {
            cwd: "/".to_owned(),
        },
    };
    let reply = provider.run(&request, &CancelToken::new());
    assert_eq!(reply.outcome, Err(QueryError::Unavailable));
}

#[test]
fn complete_outside_directory_argument_returns_no_candidates() {
    let provider = ZoxideProvider::new().with_binary("/nonexistent/zdeck-no-zoxide");
    let request = QueryRequest {
        generation: Generation(4),
        source: SourceId::Zoxide,
        kind: QueryKind::Complete {
            context: CursorContext::default(),
            cwd: "/".to_owned(),
            explicit: false,
        },
    };
    let reply = provider.run(&request, &CancelToken::new());
    assert_eq!(reply.outcome, Ok(QueryData::Candidates(Vec::new())));
}

#[test]
fn real_zoxide_lists_directories_by_frecency_in_isolated_database() {
    if !zoxide_available() {
        eprintln!("skipping: zoxide is not installed");
        return;
    }
    let root = TempDir::new().expect("tempdir");
    let data_dir = root.path().join("db");
    let frequent = root.path().join("frequent");
    let rare = root.path().join("rare dir");
    fs::create_dir_all(&frequent).expect("create frequent");
    fs::create_dir_all(&rare).expect("create rare");

    zoxide_add(&data_dir, &frequent).expect("zoxide add");
    zoxide_add(&data_dir, &frequent).expect("zoxide add");
    zoxide_add(&data_dir, &rare).expect("zoxide add");

    let provider = ZoxideProvider::new().with_data_dir(&data_dir);
    let reply = provider.run(&directories_request("", 10), &CancelToken::new());
    let Ok(QueryData::Directories(entries)) = reply.outcome else {
        panic!("expected directory entries, got {:?}", reply.outcome);
    };

    let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
    let frequent_path = frequent.display().to_string();
    let rare_path = rare.display().to_string();
    assert_eq!(paths, vec![frequent_path.as_str(), rare_path.as_str()]);
    assert!(entries[0].score_millis > entries[1].score_millis);
}

#[test]
fn real_zoxide_limit_truncates_results() {
    if !zoxide_available() {
        eprintln!("skipping: zoxide is not installed");
        return;
    }
    let root = TempDir::new().expect("tempdir");
    let data_dir = root.path().join("db");
    for name in ["one", "two", "three"] {
        let dir = root.path().join(name);
        fs::create_dir_all(&dir).expect("create dir");
        zoxide_add(&data_dir, &dir).expect("zoxide add");
    }

    let provider = ZoxideProvider::new().with_data_dir(&data_dir);
    let reply = provider.run(&directories_request("", 2), &CancelToken::new());
    let Ok(QueryData::Directories(entries)) = reply.outcome else {
        panic!("expected directory entries, got {:?}", reply.outcome);
    };
    assert_eq!(entries.len(), 2);
}

#[test]
fn real_zoxide_completion_yields_directory_candidates() {
    if !zoxide_available() {
        eprintln!("skipping: zoxide is not installed");
        return;
    }
    let root = TempDir::new().expect("tempdir");
    let data_dir = root.path().join("db");
    let spaced = root.path().join("My Projects");
    let plain = root.path().join("plain");
    fs::create_dir_all(&spaced).expect("create spaced");
    fs::create_dir_all(&plain).expect("create plain");
    zoxide_add(&data_dir, &spaced).expect("zoxide add");
    zoxide_add(&data_dir, &spaced).expect("zoxide add");
    zoxide_add(&data_dir, &plain).expect("zoxide add");

    let provider = ZoxideProvider::new().with_data_dir(&data_dir);
    let reply = provider.run(&directory_arg_request(""), &CancelToken::new());
    let Ok(QueryData::Candidates(candidates)) = reply.outcome else {
        panic!("expected candidates, got {:?}", reply.outcome);
    };

    assert_eq!(candidates.len(), 2);
    let first: &Candidate = &candidates[0];
    assert_eq!(first.display, spaced.display().to_string());
    assert_eq!(first.value, shell_quoted(&spaced.display().to_string()));
    assert_eq!(first.kind, CandidateKind::Directory);
    assert_eq!(first.suffix, Suffix::Slash);
    assert_eq!(first.source, SourceId::Zoxide);
    assert!(first.weight.is_some_and(|w| w > 0));
    assert!(first.weight > candidates[1].weight);
}

#[test]
fn completion_values_are_plain_for_safe_paths() {
    let dir = TempDir::new().expect("tempdir");
    let binary = write_fake_zoxide(dir.path(), "printf '  4.5 /usr/src/linux\\n'")
        .expect("fake zoxide binary");
    let provider = ZoxideProvider::new().with_binary(binary);
    let reply = provider.run(&directory_arg_request("lin"), &CancelToken::new());
    let Ok(QueryData::Candidates(candidates)) = reply.outcome else {
        panic!("expected candidates, got {:?}", reply.outcome);
    };
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].value, "/usr/src/linux");
    assert_eq!(candidates[0].weight, Some(4_500));
}

/// Mirrors the provider's quoting for the one path shape the test creates.
fn shell_quoted(path: &str) -> String {
    format!("'{path}'")
}

#[test]
fn quoted_path_with_single_quote_is_escaped() {
    let dir = TempDir::new().expect("tempdir");
    let binary = write_fake_zoxide(dir.path(), "printf \"  1.0 /tmp/it's here\\n\"")
        .expect("fake zoxide binary");
    let provider = ZoxideProvider::new().with_binary(binary);
    let reply = provider.run(&directory_arg_request(""), &CancelToken::new());
    let Ok(QueryData::Candidates(candidates)) = reply.outcome else {
        panic!("expected candidates, got {:?}", reply.outcome);
    };
    assert_eq!(candidates[0].display, "/tmp/it's here");
    assert_eq!(candidates[0].value, "'/tmp/it'\\''s here'");
}
