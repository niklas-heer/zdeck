//! Integration tests for the in-process filesystem and `PATH` completion providers.

// `clippy.toml` allows unwrap/panic only inside `#[test]` bodies; these helpers
// build fixtures and must fail loudly, so the allowance is scoped to this file.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zdeck_core::{
    Candidate, CandidateKind, CursorContext, CursorPositionKind, Generation, QueryData, QueryError,
    QueryKind, QueryReply, QueryRequest, QuoteState, SourceId, Suffix,
};
use zdeck_providers::fs::{FilesystemProvider, PathCommandsProvider};
use zdeck_providers::{CancelToken, Provider};

fn context(word: &str, position: CursorPositionKind, quotes: QuoteState) -> CursorContext {
    CursorContext {
        current_word: word.to_owned(),
        position_kind: position,
        in_quotes: quotes,
        ..CursorContext::default()
    }
}

fn complete_request(context: CursorContext, cwd: &Path) -> QueryRequest {
    QueryRequest {
        generation: Generation(7),
        source: SourceId::Filesystem,
        kind: QueryKind::Complete {
            context,
            cwd: cwd.to_string_lossy().into_owned(),
            explicit: false,
        },
    }
}

fn candidates(reply: QueryReply) -> Vec<Candidate> {
    match reply.outcome {
        Ok(QueryData::Candidates(list)) => list,
        other => panic!("expected candidates, got {other:?}"),
    }
}

fn fs_complete(
    provider: &FilesystemProvider,
    cwd: &Path,
    word: &str,
    position: CursorPositionKind,
    quotes: QuoteState,
) -> Vec<Candidate> {
    let request = complete_request(context(word, position, quotes), cwd);
    candidates(provider.run(&request, &CancelToken::new()))
}

fn values(list: &[Candidate]) -> Vec<String> {
    list.iter().map(|c| c.value.clone()).collect()
}

fn find<'a>(list: &'a [Candidate], value: &str) -> &'a Candidate {
    list.iter()
        .find(|c| c.value == value)
        .unwrap_or_else(|| panic!("no candidate with value {value:?} in {list:?}"))
}

fn touch(path: &Path) {
    fs::write(path, b"").unwrap();
}

fn make_executable(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn lists_files_and_directories_with_kinds_and_suffixes() {
    let dir = TempDir::new().unwrap();
    touch(&dir.path().join("alpha.txt"));
    fs::create_dir(dir.path().join("beta")).unwrap();

    let list = fs_complete(
        &FilesystemProvider::new(),
        dir.path(),
        "",
        CursorPositionKind::SubcommandOrArg,
        QuoteState::None,
    );

    let file = find(&list, "alpha.txt");
    assert_eq!(file.kind, CandidateKind::File);
    assert_eq!(file.suffix, Suffix::Space);
    assert_eq!(file.source, SourceId::Filesystem);

    let directory = find(&list, "beta");
    assert_eq!(directory.kind, CandidateKind::Directory);
    assert_eq!(directory.suffix, Suffix::Slash);
    assert_eq!(directory.display, "beta/");
}

#[test]
fn hides_dotfiles_unless_prefix_starts_with_dot() {
    let dir = TempDir::new().unwrap();
    touch(&dir.path().join(".secret"));
    touch(&dir.path().join("visible"));
    let provider = FilesystemProvider::new();

    let plain = fs_complete(
        &provider,
        dir.path(),
        "",
        CursorPositionKind::SubcommandOrArg,
        QuoteState::None,
    );
    assert_eq!(values(&plain), vec!["visible".to_owned()]);

    let dotted = fs_complete(
        &provider,
        dir.path(),
        ".",
        CursorPositionKind::SubcommandOrArg,
        QuoteState::None,
    );
    assert_eq!(values(&dotted), vec![".secret".to_owned()]);
}

#[test]
fn escapes_spaces_when_unquoted_and_not_when_quoted() {
    let dir = TempDir::new().unwrap();
    touch(&dir.path().join("my file.txt"));
    let provider = FilesystemProvider::new();

    let unquoted = fs_complete(
        &provider,
        dir.path(),
        "my",
        CursorPositionKind::SubcommandOrArg,
        QuoteState::None,
    );
    let escaped = find(&unquoted, "my\\ file.txt");
    assert_eq!(escaped.display, "my file.txt");

    let double = fs_complete(
        &provider,
        dir.path(),
        "my",
        CursorPositionKind::SubcommandOrArg,
        QuoteState::Double,
    );
    let raw = find(&double, "my file.txt");
    assert_eq!(raw.display, "my file.txt");
}

#[test]
fn unescapes_typed_directory_prefix_when_unquoted() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("my dir")).unwrap();
    touch(&dir.path().join("my dir").join("inner.rs"));

    let list = fs_complete(
        &FilesystemProvider::new(),
        dir.path(),
        "my\\ dir/in",
        CursorPositionKind::SubcommandOrArg,
        QuoteState::None,
    );

    assert_eq!(values(&list), vec!["my\\ dir/inner.rs".to_owned()]);
}

#[test]
fn classifies_symlinked_directories_as_directories() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("realdir")).unwrap();
    touch(&dir.path().join("realfile"));
    symlink(dir.path().join("realdir"), dir.path().join("linkdir")).unwrap();
    symlink(dir.path().join("realfile"), dir.path().join("linkfile")).unwrap();

    let list = fs_complete(
        &FilesystemProvider::new(),
        dir.path(),
        "link",
        CursorPositionKind::SubcommandOrArg,
        QuoteState::None,
    );

    let linked_dir = find(&list, "linkdir");
    assert_eq!(linked_dir.kind, CandidateKind::Directory);
    assert_eq!(linked_dir.suffix, Suffix::Slash);

    let linked_file = find(&list, "linkfile");
    assert_eq!(linked_file.kind, CandidateKind::File);
    assert_eq!(linked_file.suffix, Suffix::Space);
}

#[test]
fn broken_symlink_is_listed_as_file_without_error() {
    let dir = TempDir::new().unwrap();
    symlink(dir.path().join("missing"), dir.path().join("dangling")).unwrap();

    let list = fs_complete(
        &FilesystemProvider::new(),
        dir.path(),
        "",
        CursorPositionKind::SubcommandOrArg,
        QuoteState::None,
    );

    assert_eq!(find(&list, "dangling").kind, CandidateKind::File);
}

#[test]
fn directory_arg_position_returns_only_directories() {
    let dir = TempDir::new().unwrap();
    touch(&dir.path().join("notes.md"));
    fs::create_dir(dir.path().join("src")).unwrap();

    let list = fs_complete(
        &FilesystemProvider::new(),
        dir.path(),
        "",
        CursorPositionKind::DirectoryArg,
        QuoteState::None,
    );

    assert_eq!(values(&list), vec!["src".to_owned()]);
    assert!(list.iter().all(|c| c.kind == CandidateKind::Directory));
}

#[test]
fn expands_leading_tilde_and_keeps_typed_prefix() {
    let home = TempDir::new().unwrap();
    touch(&home.path().join("note.md"));
    let cwd = TempDir::new().unwrap();
    let provider = FilesystemProvider::with_home(home.path());

    let list = fs_complete(
        &provider,
        cwd.path(),
        "~/no",
        CursorPositionKind::SubcommandOrArg,
        QuoteState::None,
    );

    assert_eq!(values(&list), vec!["~/note.md".to_owned()]);
}

#[test]
fn relative_prefix_resolves_against_cwd() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    touch(&dir.path().join("sub").join("inner.txt"));

    let list = fs_complete(
        &FilesystemProvider::new(),
        dir.path(),
        "sub/i",
        CursorPositionKind::SubcommandOrArg,
        QuoteState::None,
    );

    assert_eq!(values(&list), vec!["sub/inner.txt".to_owned()]);
}

#[test]
fn missing_directory_yields_no_candidates() {
    let dir = TempDir::new().unwrap();

    let list = fs_complete(
        &FilesystemProvider::new(),
        dir.path(),
        "nope/x",
        CursorPositionKind::SubcommandOrArg,
        QuoteState::None,
    );

    assert_eq!(values(&list), Vec::<String>::new());
}

#[test]
fn flag_and_variable_positions_yield_no_paths() {
    let dir = TempDir::new().unwrap();
    touch(&dir.path().join("file"));
    let provider = FilesystemProvider::new();

    for position in [
        CursorPositionKind::FlagName,
        CursorPositionKind::VariableName,
    ] {
        let list = fs_complete(&provider, dir.path(), "", position, QuoteState::None);
        assert_eq!(values(&list), Vec::<String>::new());
    }
}

#[test]
fn cancelled_token_stops_directory_scan() {
    let dir = TempDir::new().unwrap();
    touch(&dir.path().join("file"));
    let cancel = CancelToken::new();
    cancel.cancel();

    let request = complete_request(
        context("", CursorPositionKind::SubcommandOrArg, QuoteState::None),
        dir.path(),
    );
    let reply = FilesystemProvider::new().run(&request, &cancel);

    assert_eq!(reply.outcome, Err(QueryError::Cancelled));
}

#[test]
fn non_complete_request_is_unavailable() {
    let request = QueryRequest {
        generation: Generation(3),
        source: SourceId::Filesystem,
        kind: QueryKind::Directories {
            query: String::new(),
            limit: 10,
        },
    };

    let reply = FilesystemProvider::new().run(&request, &CancelToken::new());

    assert_eq!(reply.outcome, Err(QueryError::Unavailable));
    assert_eq!(reply.generation, Generation(3));
    assert_eq!(reply.source, SourceId::Filesystem);
}

fn path_complete(
    provider: &PathCommandsProvider,
    word: &str,
    position: CursorPositionKind,
) -> Vec<Candidate> {
    let request = QueryRequest {
        generation: Generation(9),
        source: SourceId::PathCommands,
        kind: QueryKind::Complete {
            context: context(word, position, QuoteState::None),
            cwd: String::new(),
            explicit: false,
        },
    };
    candidates(provider.run(&request, &CancelToken::new()))
}

fn path_fixture() -> (TempDir, PathBuf) {
    let root = TempDir::new().unwrap();
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();

    let tool = bin.join("tool");
    touch(&tool);
    make_executable(&tool, 0o755);

    let plain = bin.join("plain");
    touch(&plain);
    make_executable(&plain, 0o644);

    fs::create_dir(bin.join("adir")).unwrap();
    make_executable(&bin.join("adir"), 0o755);

    symlink(&tool, bin.join("toollink")).unwrap();
    (root, bin)
}

#[test]
fn path_commands_filter_by_executable_bit_and_type() {
    let (_root, bin) = path_fixture();
    let provider = PathCommandsProvider::with_dirs(vec![bin]);

    let list = path_complete(&provider, "", CursorPositionKind::CommandPosition);

    assert_eq!(
        values(&list),
        vec!["tool".to_owned(), "toollink".to_owned()]
    );
    for candidate in &list {
        assert_eq!(candidate.kind, CandidateKind::Command);
        assert_eq!(candidate.suffix, Suffix::Space);
        assert_eq!(candidate.source, SourceId::PathCommands);
    }
}

#[test]
fn path_commands_deduplicate_across_path_directories() {
    let (_root, first) = path_fixture();
    let second_root = TempDir::new().unwrap();
    let second = second_root.path().join("bin2");
    fs::create_dir(&second).unwrap();
    let dup = second.join("tool");
    touch(&dup);
    make_executable(&dup, 0o700);

    let provider = PathCommandsProvider::with_dirs(vec![first, second]);
    let list = path_complete(&provider, "tool", CursorPositionKind::CommandPosition);

    assert_eq!(
        values(&list),
        vec!["tool".to_owned(), "toollink".to_owned()]
    );
}

#[test]
fn path_commands_only_answer_command_positions_without_slash() {
    let (_root, bin) = path_fixture();
    let provider = PathCommandsProvider::with_dirs(vec![bin]);

    let argument = path_complete(&provider, "", CursorPositionKind::SubcommandOrArg);
    assert_eq!(values(&argument), Vec::<String>::new());

    let with_slash = path_complete(&provider, "./to", CursorPositionKind::CommandPosition);
    assert_eq!(values(&with_slash), Vec::<String>::new());
}

#[test]
fn path_commands_prefix_filters_names() {
    let (_root, bin) = path_fixture();
    let provider = PathCommandsProvider::with_dirs(vec![bin]);

    let list = path_complete(&provider, "tool", CursorPositionKind::CommandPosition);
    assert_eq!(
        values(&list),
        vec!["tool".to_owned(), "toollink".to_owned()]
    );

    let none = path_complete(&provider, "zzz", CursorPositionKind::CommandPosition);
    assert_eq!(values(&none), Vec::<String>::new());
}

#[test]
fn quoted_candidates_are_raw_while_unquoted_ones_are_escaped() {
    let dir = TempDir::new().unwrap();
    touch(&dir.path().join("cost$5 & more.txt"));
    fs::create_dir(dir.path().join("my dir")).unwrap();
    touch(&dir.path().join("my dir").join("a (b).txt"));
    let provider = FilesystemProvider::new();

    // Inside quotes the value is the literal text, so accepting it can re-wrap
    // the quotes without escaping anything twice.
    for quotes in [QuoteState::Single, QuoteState::Double] {
        let file = fs_complete(
            &provider,
            dir.path(),
            "cost$5 ",
            CursorPositionKind::SubcommandOrArg,
            quotes,
        );
        assert_eq!(values(&file), ["cost$5 & more.txt"]);

        let nested = fs_complete(
            &provider,
            dir.path(),
            "my dir/a (",
            CursorPositionKind::SubcommandOrArg,
            quotes,
        );
        assert_eq!(values(&nested), ["my dir/a (b).txt"]);
    }

    // Outside quotes the same names are backslash-escaped exactly once,
    // including the typed directory prefix.
    let file = fs_complete(
        &provider,
        dir.path(),
        "cost\\$5",
        CursorPositionKind::SubcommandOrArg,
        QuoteState::None,
    );
    assert_eq!(values(&file), ["cost\\$5\\ \\&\\ more.txt"]);

    let nested = fs_complete(
        &provider,
        dir.path(),
        "my\\ dir/a\\ (",
        CursorPositionKind::SubcommandOrArg,
        QuoteState::None,
    );
    assert_eq!(values(&nested), ["my\\ dir/a\\ \\(b\\).txt"]);
}

#[test]
fn path_commands_distinguish_user_commands_from_system_commands() {
    let root = TempDir::new().unwrap();
    let home = root.path().join("home");
    let user_bin = home.join(".local/bin");
    let sys_bin = root.path().join("usr/bin");
    fs::create_dir_all(&user_bin).unwrap();
    fs::create_dir_all(&sys_bin).unwrap();

    let user_tool = user_bin.join("zdeck");
    let sys_tool = sys_bin.join("git");
    let shadowed_user = user_bin.join("shared");
    let shadowed_sys = sys_bin.join("shared");
    for path in [&user_tool, &sys_tool, &shadowed_user, &shadowed_sys] {
        touch(path);
        make_executable(path, 0o755);
    }

    let provider =
        PathCommandsProvider::with_dirs_and_home(vec![user_bin.clone(), sys_bin.clone()], &home);
    let list = path_complete(&provider, "", CursorPositionKind::CommandPosition);

    let zdeck = find(&list, "zdeck");
    assert_eq!(zdeck.kind, CandidateKind::UserCommand);
    assert_eq!(zdeck.tag.as_deref(), Some("user commands"));

    let git = find(&list, "git");
    assert_eq!(git.kind, CandidateKind::Command);
    assert_eq!(git.tag.as_deref(), Some("system"));

    // First PATH entry wins when the same executable exists in user and system dirs.
    let shared = find(&list, "shared");
    assert_eq!(shared.kind, CandidateKind::UserCommand);

    // Reversing PATH flips precedence to system.
    let reversed = PathCommandsProvider::with_dirs_and_home(vec![sys_bin, user_bin], &home);
    let reversed_list = path_complete(&reversed, "", CursorPositionKind::CommandPosition);
    assert_eq!(find(&reversed_list, "shared").kind, CandidateKind::Command);
}

#[test]
fn path_commands_discover_executables_beyond_2000_entries_in_one_dir() {
    let root = TempDir::new().unwrap();
    let bin = root.path().join("usr_bin");
    fs::create_dir(&bin).unwrap();

    // Populate >2,000 executables (like /usr/bin on Linux) plus a late-added command.
    for i in 0..2_500_u32 {
        let path = bin.join(format!("cmd-{i:04}"));
        touch(&path);
        make_executable(&path, 0o755);
    }
    let agy = bin.join("agy");
    touch(&agy);
    make_executable(&agy, 0o755);

    let provider = PathCommandsProvider::with_dirs(vec![bin.clone()]);

    // Empty query returns every executable (2,501 total, never truncated at 2,000).
    let all = path_complete(&provider, "", CursorPositionKind::CommandPosition);
    assert_eq!(all.len(), 2_501);
    assert!(all.iter().any(|c| c.value == "agy"));

    // Warm-cache query for `agy` and uppercase `AGY` both discover `agy`.
    let exact = path_complete(&provider, "agy", CursorPositionKind::CommandPosition);
    assert_eq!(values(&exact), vec!["agy".to_owned()]);

    let upper = path_complete(&provider, "AGY", CursorPositionKind::CommandPosition);
    assert_eq!(values(&upper), vec!["agy".to_owned()]);

    // FilesystemProvider also finds files past entry #2,000 before capping matches.
    let fs_list = fs_complete(
        &FilesystemProvider::new(),
        &bin,
        "agy",
        CursorPositionKind::SubcommandOrArg,
        QuoteState::None,
    );
    assert_eq!(values(&fs_list), vec!["agy".to_owned()]);
}

#[test]
fn path_commands_support_case_insensitive_and_fuzzy_subsequence_queries() {
    let root = TempDir::new().unwrap();
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    for name in ["agy", "zdeck", "git-status", "rg"] {
        let path = bin.join(name);
        touch(&path);
        make_executable(&path, 0o755);
    }

    let provider = PathCommandsProvider::with_dirs(vec![bin]);

    assert_eq!(
        values(&path_complete(
            &provider,
            "AGY",
            CursorPositionKind::CommandPosition
        )),
        vec!["agy".to_owned()]
    );
    assert_eq!(
        values(&path_complete(
            &provider,
            "zdk",
            CursorPositionKind::CommandPosition
        )),
        vec!["zdeck".to_owned()]
    );
    assert_eq!(
        values(&path_complete(
            &provider,
            "gstat",
            CursorPositionKind::CommandPosition
        )),
        vec!["git-status".to_owned()]
    );
}
