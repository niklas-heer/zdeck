//! Integration tests for layered local command knowledge (`whatis`, `tldr`,
//! live `$PATH` sync, script/binary provenance, and `PathCommandsProvider` enrichment).

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use zdeck_core::{
    ByteSpan, CursorContext, CursorPositionKind, Generation, QueryData, QueryError, QueryKind,
    QueryRequest, QuoteState, SourceId,
};
use zdeck_providers::fs::PathCommandsProvider;
use zdeck_providers::knowledge::provenance::{ProvenanceCache, inspect_command};
use zdeck_providers::knowledge::shared_path::SharedPath;
use zdeck_providers::knowledge::tldr::{TldrStore, parse_tldr_markdown};
use zdeck_providers::knowledge::whatis::parse_whatis_lines;
use zdeck_providers::knowledge::{CommandKnowledgeIndex, CommandKnowledgeProvider};
use zdeck_providers::{CancelToken, Provider};

#[allow(clippy::unwrap_used)]
fn make_exec(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn parse_whatis_handles_linux_and_macos_formats_and_section_priority() {
    let sample = "\
ffmpeg (1)           - ffmpeg media converter.\n\
grep, egrep, fgrep (1) - print lines that match patterns\n\
printf (3)           - formatted output conversion\n\
printf (1)           - format and print data\n\
pacman (8)           - package manager utility\n\
git-rebase(1), git-merge(1) - Reapply commits on top of another base tip\n\
ls(1) - list directory contents\n\
foo (8) - admin foo\n\
foo (1) - user foo\n\
bad\x1b[31m (1) - bad name with control\n\
clean (1) - strip \x1b[1mctrl\x07 and   spaces.\n\
";
    let map = parse_whatis_lines(sample);
    assert_eq!(
        map.get("ffmpeg").map(String::as_str),
        Some("ffmpeg media converter")
    );
    assert_eq!(
        map.get("grep").map(String::as_str),
        Some("print lines that match patterns")
    );
    assert_eq!(
        map.get("fgrep").map(String::as_str),
        Some("print lines that match patterns")
    );
    // Section 1 wins over section 3 (ignored) and section 8.
    assert_eq!(
        map.get("printf").map(String::as_str),
        Some("format and print data")
    );
    assert_eq!(map.get("foo").map(String::as_str), Some("user foo"));
    assert_eq!(
        map.get("pacman").map(String::as_str),
        Some("package manager utility")
    );
    // macOS mandoc format.
    assert_eq!(
        map.get("ls").map(String::as_str),
        Some("list directory contents")
    );
    assert_eq!(
        map.get("git-rebase").map(String::as_str),
        Some("Reapply commits on top of another base tip")
    );
    assert_eq!(
        map.get("git-merge").map(String::as_str),
        Some("Reapply commits on top of another base tip")
    );
    assert!(!map.contains_key("bad\x1b[31m"));
    assert_eq!(
        map.get("clean").map(String::as_str),
        Some("strip [1mctrl and spaces")
    );
}

#[test]
fn parse_tldr_extracts_summary_and_two_clean_examples() {
    let md = "\
# ffmpeg

> Video conversion tool.
> More information: <https://ffmpeg.org>.

- Extract the sound from a video and save it as MP3:

`ffmpeg -i {{video.mp4}} -vn {{sound.mp3}}`

- Transcode a video to MKV:

`ffmpeg -i {{input_video.mp4}} -codec copy {{output_video.mkv}}`

- Third example should be ignored:

`ffmpeg -version`
";
    let page = parse_tldr_markdown(md).unwrap();
    assert_eq!(page.summary, "Video conversion tool");
    assert_eq!(
        page.examples,
        vec![
            "ffmpeg -i <video.mp4> -vn <sound.mp3>",
            "ffmpeg -i <input_video.mp4> -codec copy <output_video.mkv>",
        ]
    );
}

#[test]
fn tldr_store_prefers_subcommand_page_and_rejects_traversal_and_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let common = dir.path().join("common");
    fs::create_dir_all(&common).unwrap();
    fs::write(
        common.join("git.md"),
        "# git\n\n> Distributed version control.\n\n`git status`\n",
    )
    .unwrap();
    fs::write(
        common.join("git-rebase.md"),
        "# git rebase\n\n> Reapply commits on another base.\n\n`git rebase {{main}}`\n",
    )
    .unwrap();
    let outside = dir.path().join("secret.md");
    fs::write(&outside, "# secret\n\n> leaked\n").unwrap();
    symlink(&outside, common.join("evil.md")).unwrap();

    let store = TldrStore::with_roots(vec![dir.path().to_path_buf()]);
    let top = store.lookup("git", &[]).unwrap();
    assert_eq!(top.summary, "Distributed version control");

    let sub = store.lookup("git", &["rebase".to_owned()]).unwrap();
    assert_eq!(sub.summary, "Reapply commits on another base");
    assert_eq!(sub.examples, vec!["git rebase <main>"]);

    assert!(store.lookup("../secret", &[]).is_none());
    assert!(store.lookup("evil", &[]).is_none());
}

#[test]
fn provenance_inspects_symlinks_script_comments_and_tracks_live_path() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let bin_a = home.join(".local/bin");
    let bin_b = home.join("extra/bin");
    let scripts = home.join("scripts");
    fs::create_dir_all(&bin_a).unwrap();
    fs::create_dir_all(&bin_b).unwrap();
    fs::create_dir_all(&scripts).unwrap();

    let real_script = scripts.join("deploy.sh");
    make_exec(
        &real_script,
        "#!/bin/sh\n# shellcheck disable=SC2086\n# Deploy rocket build to staging.\necho ok\n",
    );
    let link = bin_a.join("deploy");
    symlink(&real_script, &link).unwrap();

    let prov = inspect_command("deploy", std::slice::from_ref(&bin_a), Some(home)).unwrap();
    assert!(prov.display_path.starts_with("~/.local/bin/deploy -> "));
    assert!(prov.display_path.ends_with("~/scripts/deploy.sh"));
    assert_eq!(
        prov.script_comment.as_deref(),
        Some("Deploy rocket build to staging")
    );

    // Binary without `#!` yields path only, no fake comment.
    let bin_tool = bin_b.join("newtool");
    make_exec(&bin_tool, "\x7fELF\x02\x01\x01\x00not a script");

    let shared = SharedPath::with_dirs(vec![bin_a.clone()]);
    let cache = ProvenanceCache::new();
    assert!(cache.lookup("newtool", &shared, Some(home)).is_none());

    // Live PATH update invalidates provenance cache and reveals `newtool`.
    let joined = format!("{}:{}", bin_a.display(), bin_b.display());
    shared.update_from_env(&joined);
    let resolved = cache.lookup("newtool", &shared, Some(home)).unwrap();
    assert_eq!(resolved.display_path, "~/extra/bin/newtool");
    assert_eq!(resolved.script_comment, None);
}

#[test]
fn path_commands_provider_uses_live_path_and_enriches_descriptions() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let bin_a = home.join(".local/bin");
    let bin_b = home.join("nix-bin");
    fs::create_dir_all(&bin_a).unwrap();
    fs::create_dir_all(&bin_b).unwrap();
    make_exec(&bin_a.join("rocket"), "#!/bin/sh\n");
    make_exec(&bin_b.join("rocket-extra"), "#!/bin/sh\n");

    let shared = SharedPath::with_dirs(vec![bin_a.clone()]);
    let summaries = BTreeMap::from([
        ("rocket".to_owned(), "Launch rocket telemetry".to_owned()),
        ("rocket-extra".to_owned(), "Extra rocket helper".to_owned()),
    ]);
    let index = CommandKnowledgeIndex::for_tests(
        shared.clone(),
        Some(home.to_path_buf()),
        summaries,
        Vec::new(),
    );
    let provider =
        PathCommandsProvider::with_live_knowledge(shared.clone(), Some(home.to_path_buf()), index);

    let req = QueryRequest {
        generation: Generation(1),
        source: SourceId::PathCommands,
        kind: QueryKind::Complete {
            context: CursorContext {
                command: Some("rock".to_owned()),
                words: vec!["rock".to_owned()],
                word_index: 0,
                current_word: "rock".to_owned(),
                replace_span: ByteSpan { start: 0, end: 4 },
                position_kind: CursorPositionKind::CommandPosition,
                in_quotes: QuoteState::None,
            },
            cwd: home.display().to_string(),
            explicit: false,
        },
    };

    let reply = provider.run(&req, &CancelToken::new());
    let Ok(QueryData::Candidates(items)) = reply.outcome else {
        panic!("expected candidates");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].value, "rocket");
    assert_eq!(
        items[0].description.as_deref(),
        Some("Launch rocket telemetry")
    );

    // Mutate live PATH as if `direnv` or `mise` ran; `rocket-extra` appears immediately.
    shared.update_from_env(&format!("{}:{}", bin_a.display(), bin_b.display()));
    let reply2 = provider.run(&req, &CancelToken::new());
    let Ok(QueryData::Candidates(items2)) = reply2.outcome else {
        panic!("expected candidates");
    };
    let names: Vec<&str> = items2.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(names, vec!["rocket", "rocket-extra"]);
    assert_eq!(
        items2[1].description.as_deref(),
        Some("Extra rocket helper")
    );
}

#[test]
fn knowledge_provider_merges_tldr_whatis_and_provenance_and_honors_cancel() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let bin = home.join(".local/bin");
    let tldr_common = tmp.path().join("tldr/common");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&tldr_common).unwrap();

    make_exec(&bin.join("ffmpeg"), "#!/bin/sh\n");
    make_exec(&bin.join("my-deploy"), "#!/bin/sh\n# Ship staging build\n");
    fs::write(
        tldr_common.join("ffmpeg.md"),
        "# ffmpeg\n\n> Video conversion tool.\n\n`ffmpeg -i {{in.mp4}} {{out.mkv}}`\n",
    )
    .unwrap();

    let shared = SharedPath::with_dirs(vec![bin]);
    let summaries = BTreeMap::from([("ffmpeg".to_owned(), "ffmpeg media converter".to_owned())]);
    let index = CommandKnowledgeIndex::for_tests(
        shared,
        Some(home.to_path_buf()),
        summaries,
        vec![tmp.path().join("tldr")],
    );
    let provider = CommandKnowledgeProvider::new(index);

    // 1. tldr summary + examples + resolved path synopsis for ffmpeg
    let req = QueryRequest {
        generation: Generation(1),
        source: SourceId::CommandKnowledge,
        kind: QueryKind::CommandInfo {
            command: "ffmpeg".to_owned(),
            subcommands: Vec::new(),
            flag: None,
        },
    };
    let reply = provider.run(&req, &CancelToken::new());
    let Ok(QueryData::CommandInfo(Some(info))) = reply.outcome else {
        panic!("expected ffmpeg info");
    };
    assert_eq!(info.summary, "Video conversion tool");
    assert_eq!(info.examples, vec!["ffmpeg -i <in.mp4> <out.mkv>"]);
    assert_eq!(info.synopsis, "ffmpeg (~/.local/bin/ffmpeg)");

    // 2. Script comment fallback for custom tool without whatis/tldr
    let req_script = QueryRequest {
        generation: Generation(2),
        source: SourceId::CommandKnowledge,
        kind: QueryKind::CommandInfo {
            command: "my-deploy".to_owned(),
            subcommands: Vec::new(),
            flag: None,
        },
    };
    let reply_script = provider.run(&req_script, &CancelToken::new());
    let Ok(QueryData::CommandInfo(Some(info_script))) = reply_script.outcome else {
        panic!("expected my-deploy info");
    };
    assert_eq!(info_script.summary, "Ship staging build");
    assert_eq!(info_script.synopsis, "my-deploy (~/.local/bin/my-deploy)");

    // 3. Cancellation returns Cancelled cleanly
    let cancel = CancelToken::new();
    cancel.cancel();
    let cancelled = provider.run(&req, &cancel);
    assert_eq!(cancelled.outcome, Err(QueryError::Cancelled));
}

#[test]
fn tldr_ranks_examples_beyond_first_two_by_subcommand_and_flag_choice_syntax() {
    let dir = tempfile::tempdir().unwrap();
    let common = dir.path().join("common");
    fs::create_dir_all(&common).unwrap();
    fs::write(
        common.join("npm.md"),
        "\
# npm

> JavaScript package manager.

- Create a new package.json:

`npm init`

- Install all dependencies:

`npm install`

- Run a package script:

`npm run {{script_name}}`

- Install a dev dependency:

`npm install {{[-D|--save-dev]}} {{package_name}}`
",
    )
    .unwrap();

    // `TldrStore::lookup` ranks the 3rd example (`npm run`) first when
    // subcommand `run` is active and still respects the 2-example cap on `TldrPage`.
    let store = TldrStore::with_roots(vec![dir.path().to_path_buf()]);
    let page = store.lookup("npm", &["run".to_owned()]).unwrap();
    assert_eq!(page.examples.len(), 2);
    assert_eq!(page.examples[0], "npm run <script_name>");

    // `CommandKnowledgeIndex::lookup_info_with_flag` matches `--save-dev` from
    // `{{[-D|--save-dev]}}` and renders the compact `-D` spelling cleanly.
    let shared = SharedPath::with_dirs(Vec::new());
    let index = CommandKnowledgeIndex::for_tests(
        shared,
        None,
        BTreeMap::new(),
        vec![dir.path().to_path_buf()],
    );
    let info = index
        .lookup_info_with_flag("npm", &[], Some("--save-dev"))
        .unwrap();
    assert_eq!(
        info.examples.first().map(String::as_str),
        Some("npm install -D <package_name>")
    );
}

#[test]
fn curated_offline_examples_cover_common_commands_when_tldr_pages_absent() {
    let shared = SharedPath::with_dirs(Vec::new());
    let summaries = BTreeMap::from([(
        "npm".to_owned(),
        "Node package manager from whatis".to_owned(),
    )]);
    let index = CommandKnowledgeIndex::for_tests(shared, None, summaries, Vec::new());

    // Top-level keeps whatis summary while supplying curated offline examples.
    let npm_top = index.lookup_info("npm", &[]).unwrap();
    assert_eq!(npm_top.summary, "Node package manager from whatis");
    assert_eq!(
        npm_top.examples.first().map(String::as_str),
        Some("npm install")
    );

    // Subcommand lookup uses curated subcommand summary and examples.
    let npm_run = index.lookup_info("npm", &["run".to_owned()]).unwrap();
    assert_eq!(npm_run.summary, "Run a script defined in package.json");
    assert!(npm_run.examples.iter().all(|ex| ex.starts_with("npm run")));

    // Flag ranking promotes the matching curated example (`go test -race`).
    let go_race = index
        .lookup_info_with_flag("go", &["test".to_owned()], Some("-race"))
        .unwrap();
    assert_eq!(
        go_race.examples.first().map(String::as_str),
        Some("go test -race ./...")
    );

    // Command aliases (`python3` -> `python`) and subcommand aliases (`jj st` -> `jj status`).
    let py_c = index
        .lookup_info_with_flag("python3", &[], Some("-c"))
        .unwrap();
    assert_eq!(
        py_c.examples.first().map(String::as_str),
        Some("python -c 'print(1 + 1)'")
    );
    let jj_st = index.lookup_info("jj", &["st".to_owned()]).unwrap();
    assert_eq!(jj_st.examples, vec!["jj status"]);

    // Unknown commands still return None.
    assert!(index.lookup_info("zork-nonexistent", &[]).is_none());
}

#[test]
fn local_tldr_page_wins_at_exact_scope_while_curated_fills_missing_subcommands() {
    let dir = tempfile::tempdir().unwrap();
    let common = dir.path().join("common");
    fs::create_dir_all(&common).unwrap();
    fs::write(
        common.join("npm.md"),
        "# npm\n\n> Local tldr npm summary.\n\n`npm init`\n",
    )
    .unwrap();

    let shared = SharedPath::with_dirs(Vec::new());
    let index = CommandKnowledgeIndex::for_tests(
        shared,
        None,
        BTreeMap::new(),
        vec![dir.path().to_path_buf()],
    );

    // Exact scope (`npm` with no subcommands): local tldr page is authoritative.
    let top = index.lookup_info("npm", &[]).unwrap();
    assert_eq!(top.summary, "Local tldr npm summary");
    assert_eq!(top.examples, vec!["npm init"]);

    // Missing `npm-run.md` and `npm.md` has no `npm run` example: curated
    // subcommand examples lead instead of unrelated `npm init`.
    let sub = index.lookup_info("npm", &["run".to_owned()]).unwrap();
    assert_eq!(sub.summary, "Run a script defined in package.json");
    assert_eq!(
        sub.examples.first().map(String::as_str),
        Some("npm run dev")
    );
}

#[test]
fn knowledge_provider_forwards_active_flag_for_contextual_ranking() {
    let shared = SharedPath::with_dirs(Vec::new());
    let index = CommandKnowledgeIndex::for_tests(shared, None, BTreeMap::new(), Vec::new());
    let provider = CommandKnowledgeProvider::new(index);

    let req = QueryRequest {
        generation: Generation(7),
        source: SourceId::CommandKnowledge,
        kind: QueryKind::CommandInfo {
            command: "grep".to_owned(),
            subcommands: Vec::new(),
            flag: Some("-v".to_owned()),
        },
    };
    let reply = provider.run(&req, &CancelToken::new());
    let Ok(QueryData::CommandInfo(Some(info))) = reply.outcome else {
        panic!("expected grep info");
    };
    assert_eq!(
        info.examples.first().map(String::as_str),
        Some("grep -v '<pattern>' <file>")
    );
}
