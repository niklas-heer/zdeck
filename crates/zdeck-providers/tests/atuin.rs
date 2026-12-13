use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use zdeck_core::{
    Generation, HistoryEntry, HistoryExit, QueryData, QueryError, QueryKind, QueryRequest, SourceId,
};
use zdeck_providers::CancelToken;
use zdeck_providers::Provider;
use zdeck_providers::atuin::{
    AtuinProvider, OUTPUT_CAP_BYTES, SearchMode, build_args, build_search_args, ghost_suggestion,
    parse_duration_ms, parse_records,
};

/// Serializes tests that spawn processes. Writing an executable while another
/// test thread forks can make its `exec` fail with `ETXTBSY`.
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

fn spawn_guard() -> MutexGuard<'static, ()> {
    SPAWN_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn entry(command: &str, cwd: Option<&str>) -> HistoryEntry {
    HistoryEntry {
        command: command.to_owned(),
        cwd: cwd.map(str::to_owned),
        exit_code: Some(0),
        duration_ms: Some(5),
        age_secs: None,
    }
}

fn prefix_request(prefix: &str, cwd: &str) -> QueryRequest {
    QueryRequest {
        generation: Generation(7),
        source: SourceId::Atuin,
        kind: QueryKind::HistoryPrefix {
            prefix: prefix.to_owned(),
            cwd: cwd.to_owned(),
            limit: 1,
        },
    }
}

fn search_request(query: &str, limit: usize) -> QueryRequest {
    QueryRequest {
        generation: Generation(9),
        source: SourceId::Atuin,
        kind: QueryKind::HistorySearch {
            query: query.to_owned(),
            cwd: String::new(),
            cwd_only: false,
            exit: HistoryExit::Any,
            limit,
        },
    }
}

fn missing_binary_provider() -> AtuinProvider {
    AtuinProvider::new().with_binary("/nonexistent/zdeck-test/atuin-missing")
}

// ---------------------------------------------------------------------------
// Pure parser tests
// ---------------------------------------------------------------------------

#[test]
fn parse_records_decodes_all_fields() {
    let out = b"0\t23ms\t/home/me/project\tcargo test\0";
    let entries = parse_records(out).expect("valid utf-8");
    assert_eq!(
        entries,
        vec![HistoryEntry {
            command: "cargo test".to_owned(),
            cwd: Some("/home/me/project".to_owned()),
            exit_code: Some(0),
            duration_ms: Some(23),
            age_secs: None,
        }]
    );
}

#[test]
fn parse_records_deduplicates_keeping_most_recent_occurrence() {
    // Atuin prints oldest first, so the last "git status" is the most recent run.
    let out = b"0\t1ms\t/a\tgit status\0\
                0\t2ms\t/b\tgit log\0\
                1\t3ms\t/c\tgit status\0";
    let entries = parse_records(out).expect("valid utf-8");
    let commands: Vec<&str> = entries.iter().map(|e| e.command.as_str()).collect();
    assert_eq!(commands, vec!["git status", "git log"]);
    assert_eq!(entries.first().and_then(|e| e.cwd.as_deref()), Some("/c"));
    assert_eq!(entries.first().and_then(|e| e.exit_code), Some(1));
}

#[test]
fn parse_records_keeps_multiline_commands_and_tabs_in_command() {
    let out = b"0\t1ms\t/a\techo one\n  two\0";
    let entries = parse_records(out).expect("valid utf-8");
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries.first().map(|e| e.command.as_str()),
        Some("echo one\n  two")
    );

    let tabbed = b"0\t1ms\t/a\tprintf\tx\0";
    let entries = parse_records(tabbed).expect("valid utf-8");
    assert_eq!(
        entries.first().map(|e| e.command.as_str()),
        Some("printf\tx")
    );
}

#[test]
fn parse_records_skips_malformed_records() {
    // Too few fields, an empty command, and a stray separator are all dropped.
    let out = b"0\t1ms\t/a\0\
                just-one-field\0\
                0\t1ms\t/a\t\0\
                0\t1ms\t/a\tgood command\0\
                \0";
    let entries = parse_records(out).expect("valid utf-8");
    let commands: Vec<&str> = entries.iter().map(|e| e.command.as_str()).collect();
    assert_eq!(commands, vec!["good command"]);
}

#[test]
fn parse_records_maps_unparseable_optional_fields_to_none() {
    let out = b"-\tsoon\t\tls\0";
    let entries = parse_records(out).expect("valid utf-8");
    assert_eq!(
        entries,
        vec![HistoryEntry {
            command: "ls".to_owned(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
            age_secs: None,
        }]
    );
}

#[test]
fn parse_records_rejects_invalid_utf8() {
    let out = b"0\t1ms\t/a\tbad\xff\0";
    assert!(matches!(
        parse_records(out),
        Err(QueryError::InvalidOutput(_))
    ));
}

#[test]
fn parse_records_empty_output_is_empty() {
    assert_eq!(parse_records(b"").expect("empty is valid"), Vec::new());
}

#[test]
fn ghost_suggestion_requires_strict_extension() {
    let entries = vec![entry("git status", None)];
    assert_eq!(
        ghost_suggestion("git st", &entries),
        Some("git status".to_owned())
    );
    // An exact match is not a suggestion.
    assert_eq!(ghost_suggestion("git status", &entries), None);
    // A command that does not start with the prefix is ignored.
    assert_eq!(ghost_suggestion("cargo", &entries), None);
}

#[test]
fn ghost_suggestion_prefers_most_recent_matching_entry() {
    let entries = vec![
        entry("cargo build --release", None),
        entry("cargo build", None),
    ];
    assert_eq!(
        ghost_suggestion("cargo b", &entries),
        Some("cargo build --release".to_owned())
    );
}

#[test]
fn ghost_suggestion_skips_multiline_commands() {
    let entries = vec![entry("echo a\necho b", None), entry("echo a-other", None)];
    assert_eq!(
        ghost_suggestion("echo a", &entries),
        Some("echo a-other".to_owned())
    );
}

#[test]
fn ghost_suggestion_with_empty_prefix_and_no_entries_is_none() {
    assert_eq!(ghost_suggestion("", &[]), None);
}

#[test]
fn parse_duration_ms_understands_atuin_units() {
    assert_eq!(parse_duration_ms("23ms"), Some(23));
    assert_eq!(parse_duration_ms("2s"), Some(2_000));
    assert_eq!(parse_duration_ms("750us"), Some(0));
    assert_eq!(parse_duration_ms("2500µs"), Some(2));
    assert_eq!(parse_duration_ms("9000000ns"), Some(9));
    assert_eq!(parse_duration_ms("3h"), None);
    assert_eq!(parse_duration_ms("ms"), None);
    assert_eq!(parse_duration_ms(""), None);
}

#[test]
fn build_args_places_query_after_separator() {
    let args = build_args(SearchMode::Prefix, "-weird", Some("/work"), 5);
    let sep = args
        .iter()
        .position(|a| a == "--")
        .expect("separator present");
    assert_eq!(args.get(sep + 1).map(String::as_str), Some("-weird"));
    let cwd_flag = args
        .iter()
        .position(|a| a == "--cwd")
        .expect("cwd flag present");
    assert_eq!(args.get(cwd_flag + 1).map(String::as_str), Some("/work"));
    assert!(cwd_flag < sep);
    assert!(args.contains(&"--print0".to_owned()));
    assert!(args.contains(&"prefix".to_owned()));
}

#[test]
fn build_search_args_maps_exit_filters_before_the_separator() {
    let failed = build_search_args(
        SearchMode::Fuzzy,
        "make",
        Some("/w"),
        HistoryExit::Failure,
        5,
    );
    let tail: Vec<&str> = failed
        .iter()
        .skip(failed.len().saturating_sub(6))
        .map(String::as_str)
        .collect();
    assert_eq!(tail, ["--cwd", "/w", "--exclude-exit", "0", "--", "make"]);
    let ok = build_search_args(SearchMode::Fulltext, "", None, HistoryExit::Success, 5);
    let exit = ok
        .iter()
        .position(|a| a == "--exit")
        .expect("--exit present");
    assert_eq!(ok.get(exit + 1).map(String::as_str), Some("0"));
    assert!(!ok.iter().any(|a| a == "--exclude-exit" || a == "--cwd"));
    let any = build_search_args(SearchMode::Fulltext, "", None, HistoryExit::Any, 5);
    assert_eq!(any, build_args(SearchMode::Fulltext, "", None, 5));
}

#[test]
fn build_args_omits_cwd_when_unscoped() {
    let args = build_args(SearchMode::Fulltext, "ls", None, 10);
    assert!(!args.iter().any(|a| a == "--cwd"));
    assert!(args.contains(&"fulltext".to_owned()));
    assert!(args.contains(&"10".to_owned()));
}

// ---------------------------------------------------------------------------
// Provider behaviour without a real binary
// ---------------------------------------------------------------------------

#[test]
fn empty_prefix_returns_no_ghost_without_running_atuin() {
    // The binary is missing, so any spawn attempt would report Unavailable.
    let reply = missing_binary_provider().run(&prefix_request("", "/work"), &CancelToken::new());
    assert_eq!(reply.outcome, Ok(QueryData::Ghost(None)));
    assert_eq!(reply.source, SourceId::Atuin);
    assert_eq!(reply.generation, Generation(7));
}

#[test]
fn missing_binary_is_unavailable_for_ghost_and_search() {
    let _guard = spawn_guard();
    let provider = missing_binary_provider();
    let ghost = provider.run(&prefix_request("git", "/work"), &CancelToken::new());
    assert_eq!(ghost.outcome, Err(QueryError::Unavailable));
    let search = provider.run(&search_request("git", 5), &CancelToken::new());
    assert_eq!(search.outcome, Err(QueryError::Unavailable));
}

#[test]
fn zero_limit_search_returns_empty_without_running_atuin() {
    let reply = missing_binary_provider().run(&search_request("git", 0), &CancelToken::new());
    assert_eq!(reply.outcome, Ok(QueryData::History(Vec::new())));
}

#[test]
fn cancelled_query_reports_cancelled_before_spawning() {
    let cancel = CancelToken::new();
    cancel.cancel();
    let reply = missing_binary_provider().run(&prefix_request("git", "/work"), &cancel);
    assert_eq!(reply.outcome, Err(QueryError::Cancelled));
}

#[test]
fn unsupported_query_kind_is_unavailable() {
    let request = QueryRequest {
        generation: Generation(1),
        source: SourceId::Atuin,
        kind: QueryKind::GitStatus {
            cwd: "/work".to_owned(),
        },
    };
    let reply = AtuinProvider::new().run(&request, &CancelToken::new());
    assert_eq!(reply.outcome, Err(QueryError::Unavailable));
}

// ---------------------------------------------------------------------------
// Fake `atuin` executables (Unix shell scripts) for process-level behaviour
// ---------------------------------------------------------------------------

/// Writes an executable shell script. A failed write is not fatal here: the
/// missing file then fails the spawn, and the calling test reports that.
#[cfg(unix)]
fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join(name);
    let _ = std::fs::write(&path, format!("#!/bin/sh\n{body}\n"));
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
    path
}

#[cfg(unix)]
#[test]
fn cwd_scoped_match_wins_over_global_match() {
    let _guard = spawn_guard();
    let dir = tempfile::tempdir().expect("tempdir");
    // With `--cwd` the fake returns a directory-local match; otherwise a global one.
    let script = write_script(
        dir.path(),
        "atuin",
        r#"case "$*" in
  *--cwd*) printf '0\t1ms\t/work\tgit status --short\000' ;;
  *) printf '0\t1ms\t/elsewhere\tgit switch main\000' ;;
esac"#,
    );
    let provider = AtuinProvider::new().with_binary(script);
    let reply = provider.run(&prefix_request("git ", "/work"), &CancelToken::new());
    assert_eq!(
        reply.outcome,
        Ok(QueryData::Ghost(Some("git status --short".to_owned())))
    );
}

#[cfg(unix)]
#[test]
fn ghost_falls_back_to_global_when_cwd_has_no_match() {
    let _guard = spawn_guard();
    let dir = tempfile::tempdir().expect("tempdir");
    let script = write_script(
        dir.path(),
        "atuin",
        r#"case "$*" in
  *--cwd*) printf '0\t1ms\t/work\tgit \000' ;;
  *) printf '0\t1ms\t/elsewhere\tgit switch main\000' ;;
esac"#,
    );
    let provider = AtuinProvider::new().with_binary(script);
    let reply = provider.run(&prefix_request("git ", "/work"), &CancelToken::new());
    assert_eq!(
        reply.outcome,
        Ok(QueryData::Ghost(Some("git switch main".to_owned())))
    );
}

#[cfg(unix)]
#[test]
fn search_returns_deduplicated_entries_and_respects_limit() {
    let _guard = spawn_guard();
    let dir = tempfile::tempdir().expect("tempdir");
    let script = write_script(
        dir.path(),
        "atuin",
        r"printf '0\t1ms\t/a\tcargo test\000'
printf '0\t1ms\t/b\tcargo test\000'
printf '1\t2ms\t/c\tcargo clippy\000'
printf '0\t3ms\t/d\tcargo fmt\000'",
    );
    let provider = AtuinProvider::new().with_binary(script);
    let reply = provider.run(&search_request("cargo", 2), &CancelToken::new());
    let Ok(QueryData::History(entries)) = reply.outcome else {
        panic!("expected history reply, got {:?}", reply.outcome);
    };
    // The fake prints oldest first; the newest two distinct commands win.
    let commands: Vec<&str> = entries.iter().map(|e| e.command.as_str()).collect();
    assert_eq!(commands, vec!["cargo fmt", "cargo clippy"]);
}

#[cfg(unix)]
#[test]
fn filtered_search_passes_cwd_and_exit_flags_but_only_plain_text() {
    let _guard = spawn_guard();
    let dir = tempfile::tempdir().expect("tempdir");
    // The fake echoes its arguments back as the command of one record.
    let script = write_script(dir.path(), "atuin", r#"printf '1\t1ms\t/w\t%s\000' "$*""#);
    let provider = AtuinProvider::new().with_binary(script);
    let mut request = search_request("make", 5);
    if let QueryKind::HistorySearch {
        cwd,
        cwd_only,
        exit,
        ..
    } = &mut request.kind
    {
        "/w".clone_into(cwd);
        *cwd_only = true;
        *exit = HistoryExit::Failure;
    }
    let reply = provider.run(&request, &CancelToken::new());
    let Ok(QueryData::History(entries)) = reply.outcome else {
        panic!("expected history reply, got {:?}", reply.outcome);
    };
    let args = &entries[0].command;
    assert!(
        args.ends_with("--cwd /w --exclude-exit 0 -- make"),
        "{args}"
    );

    // Without `cwd_only` the directory is not sent, even when known.
    if let QueryKind::HistorySearch { cwd_only, exit, .. } = &mut request.kind {
        *cwd_only = false;
        *exit = HistoryExit::Success;
    }
    let reply = provider.run(&request, &CancelToken::new());
    let Ok(QueryData::History(entries)) = reply.outcome else {
        panic!("expected history reply, got {:?}", reply.outcome);
    };
    let args = &entries[0].command;
    assert!(
        args.ends_with("--exit 0 -- make") && !args.contains("--cwd"),
        "{args}"
    );
}

#[cfg(unix)]
#[test]
fn hung_process_times_out_promptly() {
    let _guard = spawn_guard();
    let dir = tempfile::tempdir().expect("tempdir");
    let script = write_script(dir.path(), "atuin", "exec sleep 5");
    let provider = AtuinProvider::new().with_binary(script);

    let started = Instant::now();
    let reply = provider.run(&prefix_request("git", "/work"), &CancelToken::new());
    assert_eq!(reply.outcome, Err(QueryError::Timeout));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "timeout took too long"
    );
}

#[cfg(unix)]
#[test]
fn oversized_output_is_rejected_with_output_limit() {
    let _guard = spawn_guard();
    let dir = tempfile::tempdir().expect("tempdir");
    let over = OUTPUT_CAP_BYTES.saturating_add(4_096);
    let script = write_script(
        dir.path(),
        "atuin",
        &format!("exec head -c {over} /dev/zero"),
    );
    let provider = AtuinProvider::new().with_binary(script);
    let reply = provider.run(&search_request("x", 5), &CancelToken::new());
    assert_eq!(reply.outcome, Err(QueryError::OutputLimit));
}

#[cfg(unix)]
#[test]
fn non_zero_exit_is_reported_as_io_error() {
    let _guard = spawn_guard();
    let dir = tempfile::tempdir().expect("tempdir");
    let script = write_script(dir.path(), "atuin", "echo 'boom' >&2; exit 3");
    let provider = AtuinProvider::new().with_binary(script);
    let reply = provider.run(&search_request("x", 5), &CancelToken::new());
    let Err(QueryError::Io(message)) = reply.outcome else {
        panic!("expected Io error");
    };
    assert!(
        message.contains("boom"),
        "diagnostic should be surfaced: {message}"
    );
}

#[cfg(unix)]
#[test]
fn silent_exit_one_means_no_matches() {
    let _guard = spawn_guard();
    // Atuin exits 1 with no output and no diagnostics when a query matches nothing.
    let dir = tempfile::tempdir().expect("tempdir");
    let script = write_script(dir.path(), "atuin", "exit 1");
    let provider = AtuinProvider::new().with_binary(script);
    let search = provider.run(&search_request("nothing", 5), &CancelToken::new());
    assert_eq!(search.outcome, Ok(QueryData::History(Vec::new())));
    let ghost = provider.run(&prefix_request("nothing", "/work"), &CancelToken::new());
    assert_eq!(ghost.outcome, Ok(QueryData::Ghost(None)));
}

#[cfg(unix)]
#[test]
fn configured_env_reaches_the_child_process() {
    let _guard = spawn_guard();
    let dir = tempfile::tempdir().expect("tempdir");
    let script = write_script(
        dir.path(),
        "atuin",
        r#"if [ "$ZDECK_TEST_MARK" = "yes" ]; then printf '0\t1ms\t/a\tmarked\000'; fi"#,
    );
    let provider = AtuinProvider::new()
        .with_binary(script)
        .with_env("ZDECK_TEST_MARK", "yes");
    let reply = provider.run(&search_request("marked", 5), &CancelToken::new());
    assert_eq!(
        reply.outcome,
        Ok(QueryData::History(vec![HistoryEntry {
            command: "marked".to_owned(),
            cwd: Some("/a".to_owned()),
            exit_code: Some(0),
            duration_ms: Some(1),
            age_secs: None,
        }]))
    );
}

// ---------------------------------------------------------------------------
// Isolated real `atuin` round trip (skipped when atuin is not installed)
// ---------------------------------------------------------------------------

/// Environment that points Atuin at a private database inside `home`.
fn isolated_env(home: &Path) -> Vec<(String, String)> {
    vec![
        ("HOME".to_owned(), home.display().to_string()),
        (
            "XDG_DATA_HOME".to_owned(),
            home.join("data").display().to_string(),
        ),
        (
            "XDG_CONFIG_HOME".to_owned(),
            home.join("config").display().to_string(),
        ),
        (
            "XDG_CACHE_HOME".to_owned(),
            home.join("cache").display().to_string(),
        ),
        (
            "ATUIN_SESSION".to_owned(),
            "00000000000000000000000000000001".to_owned(),
        ),
    ]
}

fn atuin_available() -> bool {
    Command::new("atuin")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

/// Records one command in the isolated history database.
fn seed(
    env: &[(String, String)],
    cwd: &Path,
    command: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    // Atuin records the inherited `PWD` as the directory, so drop it to record `cwd`.
    let start = Command::new("atuin")
        .args(["history", "start", "--", command])
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .env_remove("PWD")
        .current_dir(cwd)
        .output()?;
    let id = String::from_utf8_lossy(&start.stdout).trim().to_owned();
    if id.is_empty() {
        return Err("atuin history start returned no id".into());
    }
    let end = Command::new("atuin")
        .args(["history", "end", "--exit", "0", "--", &id])
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .env_remove("PWD")
        .output()?;
    if !end.status.success() {
        return Err("atuin history end failed".into());
    }
    Ok(())
}

#[test]
fn real_atuin_ghost_and_search_round_trip() {
    let _guard = spawn_guard();
    if !atuin_available() {
        eprintln!("skipping: atuin is not installed");
        return;
    }

    let home = tempfile::tempdir().expect("tempdir");
    let workdir = home.path().join("workdir");
    std::fs::create_dir_all(&workdir).expect("workdir");
    let env = isolated_env(home.path());

    seed(&env, &workdir, "git stash").expect("seed git stash");
    seed(&env, &workdir, "git status").expect("seed git status");
    seed(&env, &workdir, "echo hello").expect("seed echo hello");
    seed(&env, &workdir, "echo hello").expect("seed echo hello again");

    let mut provider = AtuinProvider::new();
    for (key, val) in &env {
        provider = provider.with_env(key.clone(), val.clone());
    }
    let cwd = workdir.display().to_string();

    let ghost = provider.run(&prefix_request("git st", &cwd), &CancelToken::new());
    assert_eq!(
        ghost.outcome,
        Ok(QueryData::Ghost(Some("git status".to_owned())))
    );

    let none = provider.run(&prefix_request("git status", &cwd), &CancelToken::new());
    assert_eq!(none.outcome, Ok(QueryData::Ghost(None)));

    let search = provider.run(&search_request("echo", 10), &CancelToken::new());
    let Ok(QueryData::History(entries)) = search.outcome else {
        panic!("expected history reply, got {:?}", search.outcome);
    };
    let echoes: Vec<&str> = entries
        .iter()
        .map(|e| e.command.as_str())
        .filter(|c| c.starts_with("echo"))
        .collect();
    assert_eq!(echoes, vec!["echo hello"], "duplicates must collapse");
}

#[cfg(unix)]
#[test]
fn supplies_non_empty_atuin_session_to_child() {
    let _guard = spawn_guard();
    let dir = tempfile::tempdir().expect("tempdir");
    let script = write_script(
        dir.path(),
        "atuin",
        r#"if [ -z "${ATUIN_SESSION:-}" ]; then
  echo "missing ATUIN_SESSION" >&2
  exit 1
fi
printf '0\t1ms\t/work\techo session_ok\000'"#,
    );
    let provider = AtuinProvider::new().with_binary(script);
    let reply = provider.run(&search_request("session", 5), &CancelToken::new());
    let Ok(QueryData::History(entries)) = reply.outcome else {
        panic!("expected history reply, got {:?}", reply.outcome);
    };
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].command, "echo session_ok");
}
