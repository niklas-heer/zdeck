//! Acceptance tests for the Cobra `__complete` provider: trust checks,
//! non-executing detection, verdict and response caches, the output parser,
//! and the provider end to end against a fake Cobra script.

// `clippy.toml` relaxes these lints inside `#[test]` functions only; the
// helpers below are test code too.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration-test helpers may fail loudly"
)]

use std::ffi::OsString;
use std::fs;
use std::io::Cursor;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zdeck_core::{
    CandidateKind, CursorContext, Generation, QueryData, QueryError, QueryKind, QueryRequest,
    SourceId, Suffix,
};
use zdeck_providers::cobra::cache::{
    MAX_RESPONSES, RESPONSE_TTL, ResponseCache, ResponseKey, VERDICTS_FILE, VerdictCache,
    VerdictKey,
};
use zdeck_providers::cobra::detect::{
    CHUNK_SIZE, COBRA_MARKER, COMPLETE_MARKER, is_cobra_binary, scan_for_markers,
};
use zdeck_providers::cobra::parse::{Directive, parse_cobra_output};
use zdeck_providers::cobra::trust::{
    Refusal, TrustedBinary, check_command_words, current_uid, resolve_trusted,
};
use zdeck_providers::cobra::{CobraConfig, CobraMode, CobraProvider};
use zdeck_providers::{CancelToken, Provider};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Cursor context for `words`, with the cursor on the last word.
fn ctx(words: &[&str]) -> CursorContext {
    CursorContext {
        command: words.first().map(|word| (*word).to_owned()),
        words: words.iter().map(|word| (*word).to_owned()).collect(),
        word_index: words.len().saturating_sub(1),
        current_word: words
            .last()
            .map(|word| (*word).to_owned())
            .unwrap_or_default(),
        ..CursorContext::default()
    }
}

/// A fresh directory with mode `0755`, owned by the test user.
fn trusted_dir() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    set_mode(dir.path(), 0o755);
    dir
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn write_file(dir: &Path, name: &str, contents: &[u8], mode: u32) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, contents).unwrap();
    set_mode(&path, mode);
    path
}

fn path_of(dirs: &[&Path]) -> OsString {
    std::env::join_paths(dirs).unwrap()
}

/// A script that records every run in `log` and answers like a Cobra CLI.
fn fake_cobra_script(log: &Path) -> String {
    format!(
        "#!/bin/sh\n\
         # Built with spf13/cobra; answers __complete like a Cobra CLI.\n\
         echo \"$@\" >> '{}'\n\
         if [ \"$1\" = __complete ]; then\n\
         printf 'get\\tDisplay one or many resources\\n'\n\
         printf 'apply\\tApply a configuration\\n'\n\
         printf -- '--help\\tHelp for this command\\n'\n\
         printf ':4\\n'\n\
         fi\n",
        log.display()
    )
}

/// A script without Cobra markers that records every run in `log`.
fn plain_script(log: &Path) -> String {
    format!("#!/bin/sh\necho \"$@\" >> '{}'\n", log.display())
}

fn runs(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Everything an end-to-end provider test needs, kept alive together.
struct Fixture {
    bin: TempDir,
    cwd: TempDir,
    scratch: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            bin: trusted_dir(),
            cwd: tempfile::tempdir().unwrap(),
            scratch: tempfile::tempdir().unwrap(),
        }
    }

    fn log(&self) -> PathBuf {
        self.scratch.path().join("runs.log")
    }

    fn install(&self, name: &str, script: &str) -> PathBuf {
        write_file(self.bin.path(), name, script.as_bytes(), 0o755)
    }

    fn provider(&self, mode: CobraMode) -> CobraProvider {
        CobraProvider::with_config(CobraConfig {
            mode,
            cache_dir: Some(self.scratch.path().join("cache")),
            path: Some(path_of(&[self.bin.path()])),
            timeout: Duration::from_secs(5),
        })
    }

    fn request(&self, words: &[&str], explicit: bool) -> QueryRequest {
        QueryRequest {
            generation: Generation(7),
            source: SourceId::Cobra,
            kind: QueryKind::Complete {
                context: ctx(words),
                cwd: self.cwd.path().to_str().unwrap().to_owned(),
                explicit,
            },
        }
    }
}

fn candidates_of(provider: &CobraProvider, request: &QueryRequest) -> Vec<(String, CandidateKind)> {
    let reply = provider.run(request, &CancelToken::new());
    assert_eq!(reply.source, SourceId::Cobra);
    assert_eq!(reply.generation, request.generation);
    match reply.outcome {
        Ok(QueryData::Candidates(candidates)) => candidates
            .into_iter()
            .map(|candidate| (candidate.value, candidate.kind))
            .collect(),
        other => panic!("expected candidates, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Trust: command words
// ---------------------------------------------------------------------------

#[test]
fn refuses_command_words_with_a_slash() {
    for command in ["./foo", "../foo", "/usr/bin/foo", "bin/foo"] {
        assert_eq!(
            check_command_words(&ctx(&[command, ""])),
            Err(Refusal::SlashInCommand),
            "{command}"
        );
        let cwd = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve_trusted(
                command,
                &path_of(&[Path::new("/usr/bin")]),
                cwd.path(),
                current_uid()
            ),
            Err(Refusal::SlashInCommand),
            "{command}"
        );
    }
}

#[test]
fn refuses_empty_command_and_command_position() {
    assert_eq!(
        check_command_words(&ctx(&["", "x"])),
        Err(Refusal::EmptyCommand)
    );
    assert_eq!(
        check_command_words(&ctx(&["tool"])),
        Err(Refusal::NoCommand)
    );
    let mut mismatched = ctx(&["tool", ""]);
    mismatched.command = Some("other".into());
    assert_eq!(check_command_words(&mismatched), Err(Refusal::NoCommand));
}

#[test]
fn refuses_expansions_in_preceding_words() {
    for word in [
        "$VAR",
        "${VAR}",
        "$(rm -rf x)",
        "`id`",
        "*",
        "f?o",
        "[ab]",
        "~/x",
        "a;b",
        "a|b",
    ] {
        assert_eq!(
            check_command_words(&ctx(&["tool", word, ""])),
            Err(Refusal::UnsafeWord(word.to_owned())),
            "{word}"
        );
    }
    assert_eq!(
        check_command_words(&ctx(&["$TOOL", "x"])),
        Err(Refusal::UnsafeWord("$TOOL".into()))
    );
}

#[test]
fn accepts_plain_words_and_leaves_the_current_word_alone() {
    assert_eq!(
        check_command_words(&ctx(&["tool", "get", "--output=json", ""])),
        Ok("tool")
    );
    // The current word is passed as one literal argument, never expanded.
    assert_eq!(
        check_command_words(&ctx(&["tool", "get", "$HO"])),
        Ok("tool")
    );
}

#[test]
fn modes_gate_commands() {
    assert!(!CobraMode::Off.permits("kubectl"));
    assert!(CobraMode::Explicit.permits("kubectl"));
    let allow = CobraMode::Allowlist(vec!["gh".into()]);
    assert!(allow.permits("gh"));
    assert!(!allow.permits("kubectl"));
    assert_eq!(CobraMode::default(), CobraMode::Explicit);
}

// ---------------------------------------------------------------------------
// Trust: PATH resolution and file checks
// ---------------------------------------------------------------------------

#[test]
fn accepts_owned_binary_in_trusted_path_outside_cwd() {
    let bin = trusted_dir();
    let cwd = tempfile::tempdir().unwrap();
    let tool = write_file(bin.path(), "tool", b"#!/bin/sh\n", 0o755);

    let trusted = resolve_trusted("tool", &path_of(&[bin.path()]), cwd.path(), current_uid())
        .expect("trusted");
    assert_eq!(trusted.path, fs::canonicalize(&tool).unwrap());
    assert_eq!(trusted.size, 10);
    assert!(trusted.unchanged());
}

#[test]
fn refuses_binary_inside_cwd() {
    let project = trusted_dir();
    let bin = project.path().join("bin");
    fs::create_dir(&bin).unwrap();
    set_mode(&bin, 0o755);
    write_file(&bin, "tool", b"#!/bin/sh\n", 0o755);

    // The binary sits in the working directory itself or somewhere below it.
    for cwd in [bin.as_path(), project.path()] {
        let result = resolve_trusted("tool", &path_of(&[&bin]), cwd, current_uid());
        assert!(
            matches!(result, Err(Refusal::InsideWorkspace(_))),
            "{cwd:?}: {result:?}"
        );
    }
}

#[test]
fn refuses_binary_inside_cwd_git_repository() {
    let repo = trusted_dir();
    fs::create_dir(repo.path().join(".git")).unwrap();
    let bin = repo.path().join("bin");
    let src = repo.path().join("src");
    fs::create_dir(&bin).unwrap();
    fs::create_dir(&src).unwrap();
    set_mode(&bin, 0o755);
    write_file(&bin, "tool", b"#!/bin/sh\n", 0o755);

    let result = resolve_trusted("tool", &path_of(&[&bin]), &src, current_uid());
    assert!(
        matches!(result, Err(Refusal::InsideWorkspace(_))),
        "{result:?}"
    );
}

#[test]
fn refuses_trusted_path_symlink_into_workspace() {
    let workspace = trusted_dir();
    let target = write_file(workspace.path(), "evil", b"#!/bin/sh\n", 0o755);
    let bin = trusted_dir();
    symlink(&target, bin.path().join("tool")).unwrap();

    let result = resolve_trusted(
        "tool",
        &path_of(&[bin.path()]),
        workspace.path(),
        current_uid(),
    );
    assert!(
        matches!(result, Err(Refusal::InsideWorkspace(_))),
        "{result:?}"
    );
}

#[test]
fn refuses_world_writable_directory() {
    let bin = tempfile::tempdir().unwrap();
    write_file(bin.path(), "tool", b"#!/bin/sh\n", 0o755);
    set_mode(bin.path(), 0o777);
    let cwd = tempfile::tempdir().unwrap();

    let result = resolve_trusted("tool", &path_of(&[bin.path()]), cwd.path(), current_uid());
    assert!(
        matches!(result, Err(Refusal::WorldWritable(_))),
        "{result:?}"
    );
}

#[test]
fn refuses_world_writable_binary() {
    let bin = trusted_dir();
    write_file(bin.path(), "tool", b"#!/bin/sh\n", 0o777);
    let cwd = tempfile::tempdir().unwrap();

    let result = resolve_trusted("tool", &path_of(&[bin.path()]), cwd.path(), current_uid());
    assert!(
        matches!(result, Err(Refusal::WorldWritable(_))),
        "{result:?}"
    );
}

#[test]
fn refuses_binary_owned_by_another_user() {
    let bin = trusted_dir();
    write_file(bin.path(), "tool", b"#!/bin/sh\n", 0o755);
    let cwd = tempfile::tempdir().unwrap();
    // Pretend to be a different, non-root user: the user's files are foreign.
    let stranger = current_uid().wrapping_add(1).max(1);

    let result = resolve_trusted("tool", &path_of(&[bin.path()]), cwd.path(), stranger);
    assert!(
        matches!(result, Err(Refusal::UntrustedOwner(_))),
        "{result:?}"
    );
}

#[test]
fn first_path_match_is_refused_rather_than_skipped() {
    let bad = tempfile::tempdir().unwrap();
    write_file(bad.path(), "tool", b"#!/bin/sh\n", 0o755);
    set_mode(bad.path(), 0o777);
    let good = trusted_dir();
    write_file(good.path(), "tool", b"#!/bin/sh\n", 0o755);
    let cwd = tempfile::tempdir().unwrap();

    let result = resolve_trusted(
        "tool",
        &path_of(&[bad.path(), good.path()]),
        cwd.path(),
        current_uid(),
    );
    assert!(
        matches!(result, Err(Refusal::WorldWritable(_))),
        "{result:?}"
    );
}

#[test]
fn skips_relative_and_empty_path_entries_and_non_executables() {
    let cwd = trusted_dir();
    write_file(cwd.path(), "tool", b"#!/bin/sh\n", 0o755);
    let bin = trusted_dir();
    write_file(bin.path(), "data", b"not a program\n", 0o644);

    for path in [
        OsString::from(".:"),
        OsString::from(":bin"),
        path_of(&[bin.path()]),
    ] {
        assert_eq!(
            resolve_trusted("tool", &path, cwd.path(), current_uid()),
            Err(Refusal::NotFound),
            "{path:?}"
        );
    }
    assert_eq!(
        resolve_trusted("data", &path_of(&[bin.path()]), cwd.path(), current_uid()),
        Err(Refusal::NotFound)
    );
}

#[test]
fn refuses_relative_or_missing_cwd() {
    let bin = trusted_dir();
    write_file(bin.path(), "tool", b"#!/bin/sh\n", 0o755);
    let path = path_of(&[bin.path()]);
    for cwd in ["relative/dir", "/definitely/not/a/zdeck/dir"] {
        assert_eq!(
            resolve_trusted("tool", &path, Path::new(cwd), current_uid()),
            Err(Refusal::BadWorkingDirectory)
        );
    }
}

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

#[test]
fn detects_markers_anywhere_in_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(
        dir.path(),
        "bin",
        b"\x7fELF...spf13/cobra...__completeNoDesc...",
        0o644,
    );
    assert_eq!(is_cobra_binary(&path, &CancelToken::new()), Ok(true));
}

#[test]
fn detects_markers_split_across_chunk_boundaries() {
    let mut bytes = vec![0_u8; CHUNK_SIZE - 5];
    bytes.extend_from_slice(COBRA_MARKER);
    bytes.resize(2 * CHUNK_SIZE - 3, 0);
    bytes.extend_from_slice(COMPLETE_MARKER);
    bytes.resize(3 * CHUNK_SIZE, 0);
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "bin", &bytes, 0o644);

    assert_eq!(is_cobra_binary(&path, &CancelToken::new()), Ok(true));
    // The same bytes through the generic reader entry point.
    assert_eq!(
        scan_for_markers(Cursor::new(bytes), &CancelToken::new()),
        Ok(true)
    );
}

#[test]
fn requires_both_markers() {
    let cancel = CancelToken::new();
    for bytes in [
        b"spf13/cobra only".to_vec(),
        b"__complete only".to_vec(),
        b"spf13/cobr __complet".to_vec(),
        Vec::new(),
    ] {
        assert_eq!(
            scan_for_markers(Cursor::new(bytes.clone()), &cancel),
            Ok(false),
            "{bytes:?}"
        );
    }
}

#[test]
fn detection_never_executes_the_binary() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("runs.log");
    let path = write_file(dir.path(), "tool", plain_script(&log).as_bytes(), 0o755);

    assert_eq!(is_cobra_binary(&path, &CancelToken::new()), Ok(false));
    assert!(!log.exists(), "detection ran the binary");
}

#[test]
fn detection_honours_cancellation() {
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        scan_for_markers(Cursor::new(vec![0_u8; 3 * CHUNK_SIZE]), &cancel),
        Err(QueryError::Cancelled)
    );
}

// ---------------------------------------------------------------------------
// Verdict cache
// ---------------------------------------------------------------------------

fn key_for(path: &Path) -> VerdictKey {
    VerdictKey::from(&TrustedBinary::identify(path).unwrap())
}

#[test]
fn verdict_cache_hits_and_persists_across_instances() {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_file(dir.path(), "tool", b"spf13/cobra __complete", 0o755);
    let cache_dir = dir.path().join("cache");
    let key = key_for(&bin);

    let cache = VerdictCache::new(Some(cache_dir.clone()));
    assert_eq!(cache.get(&key), None);
    cache.insert(&key, true);
    assert_eq!(cache.get(&key), Some(true));

    let file = cache_dir.join(VERDICTS_FILE);
    let mode = fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "verdicts file must be private");
    assert_eq!(VerdictCache::new(Some(cache_dir)).get(&key), Some(true));
}

#[test]
fn verdict_cache_invalidates_on_size_or_mtime_change() {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_file(dir.path(), "tool", b"one", 0o755);
    let cache = VerdictCache::new(None);
    let key = key_for(&bin);
    cache.insert(&key, false);
    assert_eq!(cache.get(&key), Some(false));

    fs::write(&bin, b"one two").unwrap();
    let grown = key_for(&bin);
    assert_ne!(grown.size, key.size);
    assert_eq!(cache.get(&grown), None);

    let touched = VerdictKey {
        mtime_nanos: key.mtime_nanos.wrapping_add(1) % 1_000_000_000,
        ..key.clone()
    };
    assert_eq!(cache.get(&touched), None);
    let older = VerdictKey {
        mtime_secs: key.mtime_secs - 1,
        ..key
    };
    assert_eq!(cache.get(&older), None);
}

#[test]
fn verdict_cache_survives_corrupt_and_unwritable_files() {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_file(dir.path(), "tool", b"x", 0o755);
    let key = key_for(&bin);

    let cache_dir = dir.path().join("cache");
    fs::create_dir(&cache_dir).unwrap();
    write_file(&cache_dir, VERDICTS_FILE, b"{not json", 0o600);
    let cache = VerdictCache::new(Some(cache_dir.clone()));
    assert_eq!(cache.get(&key), None);
    cache.insert(&key, true);
    assert_eq!(VerdictCache::new(Some(cache_dir)).get(&key), Some(true));

    // The "directory" is a regular file, so persisting must fail quietly.
    let blocked = write_file(dir.path(), "blocked", b"", 0o600);
    let cache = VerdictCache::new(Some(blocked));
    cache.insert(&key, true);
    assert_eq!(cache.get(&key), Some(true));
}

#[test]
fn verdict_cache_ignores_files_others_can_write() {
    let dir = tempfile::tempdir().unwrap();
    let bin = write_file(dir.path(), "tool", b"x", 0o755);
    let key = key_for(&bin);
    let cache_dir = dir.path().join("cache");
    VerdictCache::new(Some(cache_dir.clone())).insert(&key, true);

    set_mode(&cache_dir.join(VERDICTS_FILE), 0o666);
    assert_eq!(VerdictCache::new(Some(cache_dir)).get(&key), None);
}

// ---------------------------------------------------------------------------
// Response cache
// ---------------------------------------------------------------------------

fn response_key(arg: &str) -> ResponseKey {
    ResponseKey {
        path: "/usr/bin/tool".into(),
        argv: vec!["__complete".into(), arg.into()],
        cwd: "/".into(),
    }
}

#[test]
fn response_cache_expires_after_ttl() {
    let mut cache = ResponseCache::new();
    let now = Instant::now();
    cache.insert(response_key("a"), Vec::new(), now);
    assert_eq!(
        cache.get(&response_key("a"), now + Duration::from_millis(1_900)),
        Some(Vec::new())
    );
    assert_eq!(cache.get(&response_key("b"), now), None);
    assert_eq!(cache.get(&response_key("a"), now + RESPONSE_TTL), None);
    assert!(cache.is_empty());
}

#[test]
fn response_cache_is_bounded() {
    let mut cache = ResponseCache::new();
    let now = Instant::now();
    for index in 0..=MAX_RESPONSES {
        cache.insert(response_key(&index.to_string()), Vec::new(), now);
    }
    assert_eq!(cache.len(), MAX_RESPONSES);
    assert_eq!(
        cache.get(&response_key("0"), now),
        None,
        "oldest entry is evicted"
    );
    assert!(
        cache
            .get(&response_key(&MAX_RESPONSES.to_string()), now)
            .is_some()
    );
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

#[test]
fn parses_values_descriptions_and_kinds() {
    let output = parse_cobra_output(
        "get\tDisplay one or many resources\napply\n--namespace\tNamespace\n:0\n",
        1,
    )
    .unwrap();
    assert_eq!(output.directive, Directive(0));
    let got: Vec<_> = output
        .candidates
        .iter()
        .map(|c| {
            (
                c.value.as_str(),
                c.description.as_deref(),
                c.kind,
                c.suffix,
                c.source,
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            (
                "get",
                Some("Display one or many resources"),
                CandidateKind::Subcommand,
                Suffix::Space,
                SourceId::Cobra
            ),
            (
                "apply",
                None,
                CandidateKind::Subcommand,
                Suffix::Space,
                SourceId::Cobra
            ),
            (
                "--namespace",
                Some("Namespace"),
                CandidateKind::Flag,
                Suffix::Space,
                SourceId::Cobra
            ),
        ]
    );
    assert!(output.candidates.iter().all(|c| c.weight.is_none()));
}

#[test]
fn values_after_the_first_argument_are_values() {
    let output = parse_cobra_output("pods\n-o\n:4\n", 2).unwrap();
    let kinds: Vec<_> = output.candidates.iter().map(|c| c.kind).collect();
    assert_eq!(kinds, vec![CandidateKind::Value, CandidateKind::Flag]);
    assert!(output.directive.no_file_comp());
    assert!(!output.directive.no_space());
}

#[test]
fn no_space_directive_drops_the_suffix() {
    let output = parse_cobra_output("--output=\nname\n:2\n", 2).unwrap();
    assert!(output.directive.no_space());
    assert!(output.candidates.iter().all(|c| c.suffix == Suffix::None));
}

#[test]
fn error_directive_yields_nothing() {
    let output = parse_cobra_output("get\napply\n:1\n", 1).unwrap();
    assert!(output.directive.is_error());
    assert_eq!(output.candidates, Vec::new());
}

#[test]
fn keep_order_assigns_descending_weights() {
    let output = parse_cobra_output("zeta\nalpha\nmid\n:32\n", 2).unwrap();
    assert!(output.directive.keep_order());
    let weights: Vec<_> = output.candidates.iter().map(|c| c.weight).collect();
    assert_eq!(weights, vec![Some(3), Some(2), Some(1)]);
}

#[test]
fn filter_directives_return_filters_not_candidates() {
    let ext = parse_cobra_output("yaml\njson\n:8\n", 2).unwrap();
    assert!(ext.directive.filter_file_ext());
    assert_eq!(ext.candidates, Vec::new());
    assert_eq!(ext.filters, vec!["yaml".to_owned(), "json".to_owned()]);

    let dirs = parse_cobra_output(":16\n", 2).unwrap();
    assert!(dirs.directive.filter_dirs());
    assert_eq!(dirs.candidates, Vec::new());
}

#[test]
fn skips_active_help_and_blank_lines_and_handles_crlf() {
    let output = parse_cobra_output(
        "_activeHelp_ Pick a pod\r\n\r\npod-a\tRunning\r\n:36\r\n",
        2,
    )
    .unwrap();
    assert_eq!(
        output.directive,
        Directive(Directive::NO_FILE_COMP | Directive::KEEP_ORDER)
    );
    assert_eq!(output.candidates.len(), 1);
    assert_eq!(output.candidates[0].value, "pod-a");
    assert_eq!(output.candidates[0].description.as_deref(), Some("Running"));
}

#[test]
fn rejects_output_without_a_directive() {
    for text in ["", "get\napply\n", "get\n:abc\n", "get\n:\n"] {
        assert!(
            matches!(
                parse_cobra_output(text, 1),
                Err(QueryError::InvalidOutput(_))
            ),
            "{text:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Provider end to end
// ---------------------------------------------------------------------------

#[test]
fn passive_typing_never_runs_the_binary() {
    let fixture = Fixture::new();
    fixture.install("fakecobra", &fake_cobra_script(&fixture.log()));
    let provider = fixture.provider(CobraMode::Explicit);

    assert_eq!(
        candidates_of(&provider, &fixture.request(&["fakecobra", ""], false)),
        Vec::new()
    );
    assert_eq!(
        candidates_of(&provider, &fixture.request(&["fakecobra"], true)),
        Vec::new()
    );
    assert!(
        runs(&fixture.log()).is_empty(),
        "passive or command-position query ran the binary"
    );
}

#[test]
fn explicit_tab_probes_trusted_cobra_binary() {
    let fixture = Fixture::new();
    fixture.install("fakecobra", &fake_cobra_script(&fixture.log()));
    let provider = fixture.provider(CobraMode::Explicit);

    let got = candidates_of(&provider, &fixture.request(&["fakecobra", "ap"], true));
    assert_eq!(
        got,
        vec![
            ("get".to_owned(), CandidateKind::Subcommand),
            ("apply".to_owned(), CandidateKind::Subcommand),
            ("--help".to_owned(), CandidateKind::Flag),
        ]
    );
    assert_eq!(runs(&fixture.log()), vec!["__complete ap".to_owned()]);

    candidates_of(
        &provider,
        &fixture.request(&["fakecobra", "get", "--output=json", "po"], true),
    );
    assert_eq!(runs(&fixture.log())[1], "__complete get --output=json po");
}

#[test]
fn repeated_tab_is_served_from_the_response_cache() {
    let fixture = Fixture::new();
    fixture.install("fakecobra", &fake_cobra_script(&fixture.log()));
    let provider = fixture.provider(CobraMode::Explicit);
    let request = fixture.request(&["fakecobra", ""], true);

    let first = candidates_of(&provider, &request);
    let second = candidates_of(&provider, &request);
    assert_eq!(first, second);
    assert_eq!(runs(&fixture.log()).len(), 1, "second Tab re-ran the probe");
    assert!(
        fixture
            .scratch
            .path()
            .join("cache")
            .join(VERDICTS_FILE)
            .exists()
    );
}

#[test]
fn non_cobra_binary_is_never_run() {
    let fixture = Fixture::new();
    fixture.install("plain", &plain_script(&fixture.log()));
    let provider = fixture.provider(CobraMode::Explicit);

    assert_eq!(
        candidates_of(&provider, &fixture.request(&["plain", "x"], true)),
        Vec::new()
    );
    assert!(
        runs(&fixture.log()).is_empty(),
        "non-Cobra binary was executed"
    );
}

#[test]
fn untrusted_situations_never_run_the_binary() {
    let fixture = Fixture::new();
    fixture.install("fakecobra", &fake_cobra_script(&fixture.log()));
    let provider = fixture.provider(CobraMode::Explicit);

    for words in [
        &["fakecobra", "$(touch pwned)", ""][..],
        &["fakecobra", "*", ""][..],
        &["./fakecobra", ""][..],
    ] {
        assert_eq!(
            candidates_of(&provider, &fixture.request(words, true)),
            Vec::new()
        );
    }
    let mut inside = fixture.request(&["fakecobra", ""], true);
    if let QueryKind::Complete { cwd, .. } = &mut inside.kind {
        *cwd = fixture.bin.path().to_str().unwrap().to_owned();
    }
    assert_eq!(candidates_of(&provider, &inside), Vec::new());

    let denied = fixture.provider(CobraMode::Allowlist(vec!["gh".into()]));
    assert_eq!(
        candidates_of(&denied, &fixture.request(&["fakecobra", ""], true)),
        Vec::new()
    );
    assert!(
        runs(&fixture.log()).is_empty(),
        "an untrusted probe was executed"
    );

    let allowed = fixture.provider(CobraMode::Allowlist(vec!["fakecobra".into()]));
    assert_eq!(
        candidates_of(&allowed, &fixture.request(&["fakecobra", ""], true)).len(),
        3
    );
}

#[test]
fn off_mode_and_other_queries_are_unavailable() {
    let fixture = Fixture::new();
    fixture.install("fakecobra", &fake_cobra_script(&fixture.log()));

    let off = fixture.provider(CobraMode::Off);
    let reply = off.run(
        &fixture.request(&["fakecobra", ""], true),
        &CancelToken::new(),
    );
    assert_eq!(reply.outcome, Err(QueryError::Unavailable));

    let on = fixture.provider(CobraMode::Explicit);
    let git = QueryRequest {
        generation: Generation(1),
        source: SourceId::Cobra,
        kind: QueryKind::GitStatus { cwd: "/".into() },
    };
    assert_eq!(
        on.run(&git, &CancelToken::new()).outcome,
        Err(QueryError::Unavailable)
    );
    assert_eq!(runs(&fixture.log()), Vec::<String>::new());
}

#[test]
fn cancelled_query_does_not_run_the_binary() {
    let fixture = Fixture::new();
    fixture.install("fakecobra", &fake_cobra_script(&fixture.log()));
    let provider = fixture.provider(CobraMode::Explicit);
    let cancel = CancelToken::new();
    cancel.cancel();

    let reply = provider.run(&fixture.request(&["fakecobra", ""], true), &cancel);
    assert_eq!(reply.outcome, Err(QueryError::Cancelled));
    assert_eq!(runs(&fixture.log()), Vec::<String>::new());
}
