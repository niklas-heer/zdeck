//! Bounded glob preview provider: matching, caps, cancellation, and safety.

// `clippy.toml` relaxes these lints inside `#[test]` functions only; the
// helpers below are test code too.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration-test helpers may fail loudly"
)]

use std::fs;
use std::path::Path;
use std::time::Duration;

use zdeck_core::{
    Generation, GlobPreview, QueryData, QueryError, QueryKind, QueryRequest, SourceId,
};
use zdeck_providers::xray::{SAMPLE_SIZE, XRayProvider, glob_match};
use zdeck_providers::{CancelToken, Provider};

fn touch(dir: &Path, names: &[&str]) {
    for name in names {
        fs::write(dir.join(name), b"").unwrap();
    }
}

fn preview(provider: &XRayProvider, cwd: &Path, globs: &[&str]) -> Vec<GlobPreview> {
    let request = QueryRequest {
        generation: Generation(7),
        source: SourceId::XRay,
        kind: QueryKind::Preview {
            cwd: cwd.to_string_lossy().into_owned(),
            globs: globs.iter().map(|g| (*g).to_owned()).collect(),
        },
    };
    let reply = provider.run(&request, &CancelToken::new());
    assert_eq!(reply.generation, Generation(7));
    assert_eq!(reply.source, SourceId::XRay);
    match reply.outcome {
        Ok(QueryData::Preview(previews)) => previews,
        other => panic!("expected previews, got {other:?}"),
    }
}

#[test]
fn counts_and_samples_matches_sorted() {
    let dir = tempfile::tempdir().unwrap();
    touch(
        dir.path(),
        &[
            "e.log",
            "a.log",
            "c.log",
            "b.log",
            "d.log",
            "keep.txt",
            ".hidden.log",
        ],
    );
    let provider = XRayProvider::new();
    assert_eq!(provider.source_id(), SourceId::XRay);
    let [logs, txt, none] = <[GlobPreview; 3]>::try_from(preview(
        &provider,
        dir.path(),
        &["*.log", "keep.???", "*.nope"],
    ))
    .unwrap();
    assert_eq!(logs.pattern, "*.log");
    assert_eq!(logs.total, 5, "hidden files are skipped");
    assert_eq!(logs.sample, ["a.log", "b.log", "c.log", "d.log"]);
    assert_eq!(logs.sample.len(), SAMPLE_SIZE);
    assert!(!logs.truncated);
    assert_eq!(txt.total, 1);
    assert_eq!(txt.sample, ["keep.txt"]);
    assert_eq!(none.total, 0);
    assert_eq!(none.sample, Vec::<String>::new());
    assert!(!none.truncated);
}

#[test]
fn dot_patterns_match_hidden_files_and_subdirectories_are_resolved() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    touch(&dir.path().join("src"), &["main.rs", "lib.rs", "notes.md"]);
    touch(dir.path(), &[".env", ".envrc", "env"]);
    let [hidden, rs] = <[GlobPreview; 2]>::try_from(preview(
        &XRayProvider::new(),
        dir.path(),
        &[".env*", "src/*.rs"],
    ))
    .unwrap();
    assert_eq!(hidden.sample, [".env", ".envrc"]);
    assert_eq!(rs.total, 2);
    assert_eq!(rs.sample, ["src/lib.rs", "src/main.rs"]);

    // Absolute directories work too.
    let abs = format!("{}/src/*.md", dir.path().display());
    let [md] = <[GlobPreview; 1]>::try_from(preview(&XRayProvider::new(), Path::new("/"), &[&abs]))
        .unwrap();
    assert_eq!(md.total, 1);
    assert_eq!(
        md.sample,
        [format!("{}/src/notes.md", dir.path().display())]
    );
}

#[test]
fn trailing_slash_matches_directories_without_following_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("alpha")).unwrap();
    fs::create_dir(dir.path().join("beta")).unwrap();
    touch(dir.path(), &["afile"]);
    std::os::unix::fs::symlink(dir.path().join("alpha"), dir.path().join("alink")).unwrap();
    let [dirs] =
        <[GlobPreview; 1]>::try_from(preview(&XRayProvider::new(), dir.path(), &["*/"])).unwrap();
    assert_eq!(dirs.sample, ["alpha/", "beta/"]);

    // A symlinked directory is never read through.
    touch(&dir.path().join("alpha"), &["secret.txt"]);
    let [through] =
        <[GlobPreview; 1]>::try_from(preview(&XRayProvider::new(), dir.path(), &["alink/*"]))
            .unwrap();
    assert_eq!(through.total, 0);
    assert_eq!(through.sample, Vec::<String>::new());
    assert!(through.truncated);
}

#[test]
fn recursive_and_multi_level_patterns_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("a")).unwrap();
    touch(&dir.path().join("a"), &["x.rs"]);
    for pattern in ["**/*.rs", "*/x.rs", "a/**"] {
        let [refused] =
            <[GlobPreview; 1]>::try_from(preview(&XRayProvider::new(), dir.path(), &[pattern]))
                .unwrap();
        assert_eq!(refused.total, 0, "{pattern}");
        assert!(refused.truncated, "{pattern}");
    }
}

#[test]
fn missing_directories_report_no_matches() {
    let dir = tempfile::tempdir().unwrap();
    let [missing] =
        <[GlobPreview; 1]>::try_from(preview(&XRayProvider::new(), dir.path(), &["nope/*.rs"]))
            .unwrap();
    assert_eq!(missing.total, 0);
    assert!(!missing.truncated);
}

#[test]
fn entry_cap_truncates_the_scan() {
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<String> = (0..40).map(|i| format!("f{i:02}.txt")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    touch(dir.path(), &names);
    let provider = XRayProvider::new().with_limits(10, Duration::from_secs(5));
    let [capped] =
        <[GlobPreview; 1]>::try_from(preview(&provider, dir.path(), &["*.txt"])).unwrap();
    assert!(capped.truncated);
    assert!(capped.total <= 10, "{capped:?}");
    assert!(capped.sample.len() <= SAMPLE_SIZE);

    let full = XRayProvider::new();
    let [all] = <[GlobPreview; 1]>::try_from(preview(&full, dir.path(), &["*.txt"])).unwrap();
    assert_eq!(all.total, 40);
    assert!(!all.truncated);
}

#[test]
fn time_budget_truncates_the_scan() {
    let dir = tempfile::tempdir().unwrap();
    touch(dir.path(), &["a.txt", "b.txt"]);
    let provider = XRayProvider::new().with_limits(500, Duration::ZERO);
    let [late] = <[GlobPreview; 1]>::try_from(preview(&provider, dir.path(), &["*.txt"])).unwrap();
    assert!(late.truncated);
}

#[test]
fn cancellation_is_honored() {
    let dir = tempfile::tempdir().unwrap();
    touch(dir.path(), &["a.txt"]);
    let cancel = CancelToken::new();
    cancel.cancel();
    let result = XRayProvider::new().preview(
        &dir.path().to_string_lossy(),
        &["*.txt".to_owned()],
        &cancel,
    );
    assert_eq!(result, Err(QueryError::Cancelled));
}

#[test]
fn at_most_three_patterns_are_previewed() {
    let dir = tempfile::tempdir().unwrap();
    let previews = preview(
        &XRayProvider::new(),
        dir.path(),
        &["a*", "b*", "c*", "d*", "e*"],
    );
    assert_eq!(previews.len(), 3);
}

#[test]
fn other_query_kinds_are_unavailable() {
    let request = QueryRequest {
        generation: Generation(1),
        source: SourceId::XRay,
        kind: QueryKind::GitStatus {
            cwd: "/".to_owned(),
        },
    };
    let reply = XRayProvider::new().run(&request, &CancelToken::new());
    assert_eq!(reply.outcome, Err(QueryError::Unavailable));
}

#[test]
fn glob_matching_rules() {
    let yes = [
        ("*", "anything"),
        ("*", ""),
        ("", ""),
        ("café", "café"),
        ("*.rs", "main.rs"),
        ("*.rs", ".rs"),
        ("a*b*c", "aXbYc"),
        ("a*b*c", "abc"),
        ("?", "x"),
        ("file?.txt", "file1.txt"),
        ("[abc]x", "bx"),
        ("[a-c]x", "cx"),
        ("[!a-c]x", "dx"),
        ("[^a-c]x", "dx"),
        ("[]]", "]"),
        ("[a-]", "-"),
        ("[", "["),
        ("a[", "a["),
        ("ü*", "über"),
        ("**", "x"),
    ];
    for (pattern, name) in yes {
        assert!(glob_match(pattern, name), "{pattern} should match {name}");
    }
    let no = [
        ("*.rs", "main.rsx"),
        ("packages", "packages-old"),
        ("café", "cafe"),
        ("a*b*c", "aXbY"),
        ("?", ""),
        ("?", "ab"),
        ("[abc]x", "dx"),
        ("[!a-c]x", "bx"),
        ("file?.txt", "file.txt"),
        ("", "x"),
        ("x", ""),
    ];
    for (pattern, name) in no {
        assert!(
            !glob_match(pattern, name),
            "{pattern} should not match {name}"
        );
    }
    assert!(glob_match("", ""));
    assert!(glob_match("*", ""));
}
