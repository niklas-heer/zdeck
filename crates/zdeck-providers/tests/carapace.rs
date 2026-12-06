use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zdeck_core::{
    CandidateKind, CursorContext, Generation, QueryData, QueryError, QueryKind, QueryRequest,
    SourceId, Suffix,
};
use zdeck_providers::CancelToken;
use zdeck_providers::Provider;
use zdeck_providers::carapace::{CarapaceProvider, parse_carapace_export, parse_carapace_list};

const EXPORT_FIXTURE: &str = r#"{
  "version": "v1.18.2",
  "messages": [],
  "noprefix": "",
  "nospace": "",
  "usage": "git [options]",
  "values": [
    {"value": "checkout", "display": "checkout", "description": "Switch branches or restore working tree files", "style": "blue", "tag": "main commands"},
    {"value": "--force", "display": "--force", "description": "force checkout", "style": "", "tag": "longhand flags"},
    {"value": "src/", "display": "src/", "description": "", "style": "", "tag": "directories"},
    {"value": "name=", "display": "name", "description": "", "style": "", "tag": ""}
  ]
}"#;

fn complete_request(words: &[&str], current: &str, command: &str) -> QueryRequest {
    let word_index = words.len().saturating_sub(1);
    let context = CursorContext {
        command: Some(command.to_owned()),
        words: words.iter().map(|word| (*word).to_owned()).collect(),
        word_index,
        current_word: current.to_owned(),
        ..CursorContext::default()
    };
    QueryRequest {
        generation: Generation(1),
        source: SourceId::Carapace,
        kind: QueryKind::Complete {
            context,
            cwd: ".".to_owned(),
            explicit: false,
        },
    }
}

/// Orders executable-script creation against process spawns in this test binary.
///
/// Writing a script while another test forks can leave a write handle open in
/// the child, and `exec` of the script then fails with `ETXTBSY`. Tests that
/// spawn hold the gate shared; tests that create scripts hold it exclusively.
static FORK_GATE: RwLock<()> = RwLock::new(());

fn spawn_shared() -> RwLockReadGuard<'static, ()> {
    FORK_GATE.read().unwrap_or_else(PoisonError::into_inner)
}

fn spawn_exclusive() -> RwLockWriteGuard<'static, ()> {
    FORK_GATE.write().unwrap_or_else(PoisonError::into_inner)
}

fn run(provider: &CarapaceProvider, request: &QueryRequest) -> Result<QueryData, QueryError> {
    provider.run(request, &CancelToken::new()).outcome
}

#[test]
fn parses_subcommand_candidates_with_description_and_tag() {
    let parsed = parse_carapace_export(EXPORT_FIXTURE, 1).unwrap();
    let checkout = parsed
        .candidates
        .iter()
        .find(|candidate| candidate.value == "checkout")
        .unwrap();

    assert_eq!(checkout.kind, CandidateKind::Subcommand);
    assert_eq!(checkout.suffix, Suffix::Space);
    assert_eq!(checkout.source, SourceId::Carapace);
    assert_eq!(checkout.display, "checkout");
    assert_eq!(
        checkout.description.as_deref(),
        Some("Switch branches or restore working tree files")
    );
    assert_eq!(checkout.tag.as_deref(), Some("main commands"));
    assert_eq!(parsed.usage, "git [options]");
}

#[test]
fn classifies_flags_directories_and_values() {
    let parsed = parse_carapace_export(EXPORT_FIXTURE, 1).unwrap();
    let kinds: Vec<(&str, CandidateKind, Suffix)> = parsed
        .candidates
        .iter()
        .map(|candidate| (candidate.value.as_str(), candidate.kind, candidate.suffix))
        .collect();

    assert!(kinds.contains(&("--force", CandidateKind::Flag, Suffix::Space)));
    assert!(kinds.contains(&("src/", CandidateKind::Directory, Suffix::None)));
    assert!(kinds.contains(&("name=", CandidateKind::Subcommand, Suffix::None)));
}

#[test]
fn deeper_argument_positions_are_values_not_subcommands() {
    let parsed = parse_carapace_export(EXPORT_FIXTURE, 2).unwrap();
    let checkout = parsed
        .candidates
        .iter()
        .find(|candidate| candidate.value == "checkout")
        .unwrap();
    assert_eq!(checkout.kind, CandidateKind::Value);
}

#[test]
fn deeper_argument_tags_classify_branches_aliases_and_files() {
    let json = r#"{"values":[
        {"value":"main","description":"Initial commit","tag":"local branches"},
        {"value":"gs","description":"git status","tag":"aliases"},
        {"value":"README.md","description":"modified","tag":"modified files"}
    ]}"#;
    let parsed = parse_carapace_export(json, 2).unwrap();
    assert_eq!(parsed.candidates[0].kind, CandidateKind::Branch);
    assert_eq!(parsed.candidates[1].kind, CandidateKind::Alias);
    assert_eq!(parsed.candidates[2].kind, CandidateKind::File);
}

#[test]
fn nospace_with_star_suppresses_trailing_space() {
    let json = r#"{"nospace":"*","values":[{"value":"branch","description":"b"}]}"#;
    let parsed = parse_carapace_export(json, 1).unwrap();
    assert_eq!(parsed.nospace, "*");
    assert_eq!(parsed.candidates[0].suffix, Suffix::None);
}

#[test]
fn every_nospace_character_suppresses_space_after_matching_values() {
    let json = r#"{"nospace":"/=,","values":[
        {"value":"name="},
        {"value":"arg,"},
        {"value":"plain"},
        {"value":"nested/"}
    ]}"#;
    let parsed = parse_carapace_export(json, 1).unwrap();
    assert_eq!(parsed.candidates[0].suffix, Suffix::None);
    assert_eq!(parsed.candidates[1].suffix, Suffix::None);
    assert_eq!(parsed.candidates[2].suffix, Suffix::Space);
    assert_eq!(parsed.candidates[3].suffix, Suffix::None);
}

#[test]
fn nospace_character_only_suppresses_values_ending_with_it() {
    let json = r#"{"nospace":"=","values":[{"value":"a=b"},{"value":"c="}]}"#;
    let parsed = parse_carapace_export(json, 1).unwrap();
    assert_eq!(parsed.candidates[0].suffix, Suffix::Space);
    assert_eq!(parsed.candidates[1].suffix, Suffix::None);
}

#[test]
fn empty_nospace_keeps_space_after_plain_values() {
    let json = r#"{"nospace":"","values":[{"value":"plain"}]}"#;
    let parsed = parse_carapace_export(json, 1).unwrap();
    assert_eq!(parsed.candidates[0].suffix, Suffix::Space);
}

#[test]
fn missing_display_falls_back_to_value_and_empty_fields_are_none() {
    let json = r#"{"values":[{"value":"plain"}]}"#;
    let parsed = parse_carapace_export(json, 1).unwrap();
    let candidate = &parsed.candidates[0];
    assert_eq!(candidate.display, "plain");
    assert_eq!(candidate.description, None);
    assert_eq!(candidate.tag, None);
    assert_eq!(candidate.weight, None);
}

#[test]
fn malformed_export_json_is_invalid_output() {
    let error = parse_carapace_export("{not json", 1).unwrap_err();
    assert!(matches!(error, QueryError::InvalidOutput(_)));
}

#[test]
fn parses_command_list_keys_and_rejects_non_objects() {
    let names = parse_carapace_list(r#"{"git":[{"name":"git"}],"7z":[]}"#).unwrap();
    assert!(names.contains("git"));
    assert!(names.contains("7z"));
    assert_eq!(names.len(), 2);

    let error = parse_carapace_list("[1,2]").unwrap_err();
    assert!(matches!(error, QueryError::InvalidOutput(_)));
}

#[test]
fn missing_binary_is_unavailable_for_completion_and_info() {
    let _gate = spawn_shared();
    let provider = CarapaceProvider::with_binary("/nonexistent/zdeck-test/carapace");

    let complete = complete_request(&["git", "chec"], "chec", "git");
    assert_eq!(run(&provider, &complete), Err(QueryError::Unavailable));

    let info = QueryRequest {
        generation: Generation(2),
        source: SourceId::Carapace,
        kind: QueryKind::CommandInfo {
            command: "git".to_owned(),
            subcommands: Vec::new(),
            flag: None,
        },
    };
    assert_eq!(run(&provider, &info), Err(QueryError::Unavailable));
}

#[test]
fn unsupported_query_kinds_are_unavailable() {
    let provider = CarapaceProvider::new();
    let request = QueryRequest {
        generation: Generation(3),
        source: SourceId::Carapace,
        kind: QueryKind::GitStatus {
            cwd: ".".to_owned(),
        },
    };
    assert_eq!(run(&provider, &request), Err(QueryError::Unavailable));
}

#[test]
fn cancelled_query_reports_cancelled_without_spawning() {
    let provider = CarapaceProvider::with_binary("/nonexistent/zdeck-test/carapace");
    let cancel = CancelToken::new();
    cancel.cancel();
    let request = complete_request(&["git", "chec"], "chec", "git");
    let reply = provider.run(&request, &cancel);
    assert_eq!(reply.outcome, Err(QueryError::Cancelled));
}

/// Real-binary acceptance: `git chec` should complete to `checkout` with a description.
#[test]
fn real_carapace_completes_git_subcommand_with_description() {
    let _gate = spawn_shared();
    let available = Command::new("carapace")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    if !available {
        eprintln!("skipping: carapace is not on PATH");
        return;
    }

    let provider = CarapaceProvider::new();
    let request = complete_request(&["git", "chec"], "chec", "git");
    let Ok(QueryData::Candidates(candidates)) = run(&provider, &request) else {
        panic!("expected completion candidates from real carapace");
    };
    let checkout = candidates
        .iter()
        .find(|candidate| candidate.value == "checkout")
        .expect("carapace should offer `checkout` for `git chec`");
    assert!(
        checkout
            .description
            .as_deref()
            .is_some_and(|text| !text.is_empty())
    );
}

#[cfg(unix)]
mod fake_binary {
    use std::fs;
    use std::io;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// Writes an executable `sh` script. `--list` prints `{"git":[]}` and each
    /// other invocation runs `export_body`.
    fn fake_carapace(
        dir: &Path,
        export_body: &str,
        list_log: Option<&Path>,
    ) -> io::Result<PathBuf> {
        let log_line = list_log.map_or_else(String::new, |log| {
            format!("echo listed >> '{}'\n", log.display())
        });
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--list\" ]; then\n{log_line}echo '{{\"git\":[]}}'\nexit 0\nfi\n{export_body}\n"
        );
        let path = dir.join("carapace");
        fs::write(&path, script)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        Ok(path)
    }

    #[test]
    fn discovery_runs_once_and_unknown_commands_skip_export() {
        let _gate = spawn_exclusive();
        let dir = TempDir::new().unwrap();
        let log = dir.path().join("list.log");
        let export_marker = dir.path().join("export.log");
        let export_body = format!(
            "echo exported >> '{}'\necho '{EXPORT_FIXTURE}'",
            export_marker.display()
        );
        let binary = fake_carapace(dir.path(), &export_body, Some(&log)).unwrap();
        let provider = CarapaceProvider::with_binary(binary);

        let known = complete_request(&["git", "chec"], "chec", "git");
        assert!(
            matches!(run(&provider, &known), Ok(QueryData::Candidates(ref c)) if !c.is_empty())
        );
        assert!(matches!(
            run(&provider, &known),
            Ok(QueryData::Candidates(_))
        ));

        let unknown = complete_request(&["nosuch", "x"], "x", "nosuch");
        assert_eq!(
            run(&provider, &unknown),
            Ok(QueryData::Candidates(Vec::new()))
        );

        let list_calls = fs::read_to_string(&log).unwrap().lines().count();
        assert_eq!(list_calls, 1, "carapace --list must run once");
        let export_calls = fs::read_to_string(&export_marker).unwrap().lines().count();
        assert_eq!(export_calls, 2, "only the two known-command queries export");
    }

    #[test]
    fn slow_export_times_out_and_kills_child() {
        let _gate = spawn_exclusive();
        let dir = TempDir::new().unwrap();
        let binary = fake_carapace(dir.path(), "sleep 5", None).unwrap();
        let provider =
            CarapaceProvider::with_binary_and_timeout(binary, Duration::from_millis(100));

        let started = Instant::now();
        let request = complete_request(&["git", "chec"], "chec", "git");
        assert_eq!(run(&provider, &request), Err(QueryError::Timeout));
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "timeout must be prompt"
        );
    }

    #[test]
    fn timeout_kills_the_whole_carapace_process_group() {
        let _gate = spawn_exclusive();
        let dir = TempDir::new().unwrap();
        let pid_file = dir.path().join("grandchild.pid");
        let body = format!(
            "sleep 30 >/dev/null 2>&1 &\necho $! > '{}'\nwait",
            pid_file.display()
        );
        let binary = fake_carapace(dir.path(), &body, None).unwrap();
        let provider = CarapaceProvider::with_binary_and_timeout(binary, Duration::from_secs(2));

        let request = complete_request(&["git", "chec"], "chec", "git");
        assert_eq!(run(&provider, &request), Err(QueryError::Timeout));

        let raw: i32 = fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let grandchild = rustix::process::Pid::from_raw(raw).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while rustix::process::test_kill_process(grandchild).is_ok() {
            assert!(
                Instant::now() < deadline,
                "carapace's background child survived the timeout"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn oversized_export_reports_output_limit() {
        let _gate = spawn_exclusive();
        let dir = TempDir::new().unwrap();
        let binary = fake_carapace(dir.path(), "head -c 3145728 /dev/zero", None).unwrap();
        let provider = CarapaceProvider::with_binary_and_timeout(binary, Duration::from_secs(5));

        let request = complete_request(&["git", "chec"], "chec", "git");
        assert_eq!(run(&provider, &request), Err(QueryError::OutputLimit));
    }

    #[test]
    fn command_info_reports_usage_summary_and_active_flag() {
        let _gate = spawn_exclusive();
        let dir = TempDir::new().unwrap();
        let body = r#"echo '{"usage":"git checkout [<branch>]","values":[{"value":"checkout","description":"Switch branches"},{"value":"--force","description":"force checkout"}]}'"#;
        let binary = fake_carapace(dir.path(), body, None).unwrap();
        let provider = CarapaceProvider::with_binary(binary);

        let request = QueryRequest {
            generation: Generation(4),
            source: SourceId::Carapace,
            kind: QueryKind::CommandInfo {
                command: "git".to_owned(),
                subcommands: vec!["checkout".to_owned()],
                flag: Some("--force".to_owned()),
            },
        };
        let Ok(QueryData::CommandInfo(Some(info))) = run(&provider, &request) else {
            panic!("expected command info");
        };
        assert_eq!(info.synopsis, "git checkout [<branch>]");
        assert_eq!(info.summary, "Switch branches");
        assert_eq!(info.active_flag.as_deref(), Some("force checkout"));
        assert_eq!(info.expected_arg, None);
        assert_eq!(info.examples, Vec::<String>::new());
    }
}
