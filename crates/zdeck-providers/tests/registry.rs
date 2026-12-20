//! Bundled plugin registry: every file compiles, passes its own tests, and
//! previews the capabilities it really reaches.

use zdeck_providers::diagnostics::{CommandOutput, DiagnosticParser, Severity};
use zdeck_providers::plugin::{Capability, CapabilityPolicy, PluginLimits};
use zdeck_providers::registry::{
    ComponentKind, ComponentPreview, REGISTRY, find, find_diagnostic_parser, preview,
    run_component_tests, search,
};
use zdeck_providers::widgets::{Widget, WidgetContext};

#[test]
fn registry_is_sorted_with_unique_names_and_files() {
    let names: Vec<&str> = REGISTRY.iter().map(|e| e.name).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(names, sorted);
    let mut files: Vec<(&str, &str)> = REGISTRY
        .iter()
        .flat_map(|e| e.components.iter())
        .map(|c| (c.kind.dir_name(), c.file))
        .collect();
    let count = files.len();
    files.sort_unstable();
    files.dedup();
    assert_eq!(files.len(), count, "two entries install the same file");
    for name in ["kubernetes", "git-workflows", "docker"] {
        assert!(find(name).is_some(), "{name} missing");
    }
}

#[test]
fn every_bundled_file_passes_its_tests() {
    let limits = PluginLimits::default();
    for entry in REGISTRY {
        for component in entry.components {
            let report = run_component_tests(component, &limits)
                .unwrap_or_else(|err| panic!("{}: {err}", component.file));
            let failed: Vec<_> = report
                .results
                .iter()
                .filter(|case| !case.passed)
                .map(|case| format!("{}: {:?}", case.name, case.trap))
                .collect();
            assert!(failed.is_empty(), "{}: {failed:#?}", component.file);
            if component.kind != ComponentKind::Widget {
                assert!(report.passed > 0, "{} has no tests", component.file);
            }
        }
    }
}

#[test]
fn preview_reports_reachable_capabilities_and_opt_ins() {
    let limits = PluginLimits::default();
    let policy = CapabilityPolicy::default();

    let kube = preview(find("kubernetes").unwrap(), &policy, &limits).unwrap();
    assert!(kube.iter().all(ComponentPreview::is_pure), "{kube:#?}");

    let git = preview(find("git-workflows").unwrap(), &policy, &limits).unwrap();
    let completer = git
        .iter()
        .find(|c| c.kind == ComponentKind::Completer)
        .unwrap();
    assert_eq!(
        completer.may_call,
        vec![
            "zdeck.git_branches".to_owned(),
            "zdeck.git_remotes".to_owned()
        ]
    );
    assert_eq!(completer.needs_opt_in, []);

    let docker = preview(find("docker").unwrap(), &policy, &limits).unwrap();
    let tasks = docker
        .iter()
        .find(|c| c.kind == ComponentKind::Completer)
        .unwrap();
    assert_eq!(tasks.needs_opt_in, vec![Capability::ReadProjectFile]);
    assert_eq!(
        tasks.task_prefix.as_deref(),
        Some(["docker".to_owned(), "compose".to_owned(), "up".to_owned()].as_slice())
    );
    let mut allowed = policy;
    allowed.allowed.insert(Capability::ReadProjectFile);
    let docker = preview(find("docker").unwrap(), &allowed, &limits).unwrap();
    assert!(docker.iter().all(|c| c.needs_opt_in.is_empty()));
}

#[test]
fn search_matches_tags_and_summaries() {
    let names = |q: &str| search(q).iter().map(|e| e.name).collect::<Vec<_>>();
    assert_eq!(names("k8s"), ["kubernetes"]);
    assert_eq!(names("COMPOSE"), ["docker"]);
    assert_eq!(names("").len(), REGISTRY.len());
    assert_eq!(names("nothing-like-this"), Vec::<&str>::new());
}

#[test]
fn bundled_widgets_render_warnings() {
    let entry = find("kubernetes").unwrap();
    let widget = entry.components_of(ComponentKind::Widget).next().unwrap();
    let widget = Widget::compile(widget.source).unwrap();
    let ctx = |k: &str| WidgetContext {
        kubernetes: k.to_owned(),
        ..WidgetContext::default()
    };
    assert_eq!(widget.render(&ctx("")).unwrap().text, "");
    assert_eq!(widget.render(&ctx("kind-dev")).unwrap().style, "accent");
    assert_eq!(widget.render(&ctx("eu-PROD-1")).unwrap().style, "warn");

    let entry = find("git-workflows").unwrap();
    let widget = entry.components_of(ComponentKind::Widget).next().unwrap();
    let widget = Widget::compile(widget.source).unwrap();
    let ctx = |b: &str| WidgetContext {
        branch: b.to_owned(),
        ..WidgetContext::default()
    };
    assert_eq!(widget.render(&ctx("main")).unwrap().style, "warn");
    assert_eq!(widget.render(&ctx("release/1.2")).unwrap().style, "warn");
    assert_eq!(widget.render(&ctx("feat/x")).unwrap().style, "muted");
}

#[test]
fn bundled_parsers_diagnose_real_output() {
    let source = find_diagnostic_parser("git_conflicts").unwrap().source;
    let parser = DiagnosticParser::compile("git_conflicts", source).unwrap();
    assert!(parser.matches_command(Some("git")));
    let out = CommandOutput::from_text(
        "git rebase main",
        "Auto-merging src/app.rs\r\nCONFLICT (content): Merge conflict in src/app.rs\r\nerror: could not apply 1a2b3c4... feat\r\n",
        1,
    );
    let report = parser.diagnose(&out).unwrap();
    assert_eq!(report.diagnostics.len(), 2);
    assert_eq!(report.diagnostics[0].file.as_deref(), Some("src/app.rs"));
    assert_eq!(report.diagnostics[0].code.as_deref(), Some("conflict"));
    assert_eq!(report.diagnostics[1].severity, Severity::Error);

    let source = find_diagnostic_parser("docker_build.mr").unwrap().source;
    let parser = DiagnosticParser::compile("docker_build", source).unwrap();
    let out = CommandOutput::from_text(
        "docker build -t app .",
        "Dockerfile:7\n--------------------\n>>> RUN make\n--------------------\nERROR: failed to solve: process \"/bin/sh -c make\" did not complete successfully: exit code: 2\n",
        1,
    );
    let report = parser.diagnose(&out).unwrap();
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].location().as_deref(),
        Some("Dockerfile:7")
    );
}

#[test]
fn every_bundled_file_detects_as_its_own_kind() {
    for component in REGISTRY.iter().flat_map(|entry| entry.components) {
        assert_eq!(
            ComponentKind::detect(component.source),
            Some(component.kind),
            "{}",
            component.file
        );
    }
}

#[test]
fn detect_reads_the_one_required_export() {
    let cases = [
        (
            "pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {",
            Some(ComponentKind::Completer),
        ),
        (
            "pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {",
            Some(ComponentKind::Widget),
        ),
        (
            "  pub pure fn diagnose(out: zdeck.Output) -> List<zdeck.Diagnostic> {",
            Some(ComponentKind::DiagnosticParser),
        ),
        (
            "pub fn complete\n(ctx: zdeck.Context)",
            Some(ComponentKind::Completer),
        ),
        // Private, commented, interface, and lookalike names are not exports.
        (
            "fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {",
            None,
        ),
        (
            "// pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {",
            None,
        ),
        (
            "expect pub fn complete(ctx: Context) -> List<Candidate>",
            None,
        ),
        ("pub fn completed(ctx: zdeck.Context) -> Int {", None),
        // Strings, comments, and methods inside blocks are not exports.
        (
            "pub fn status(c: zdeck.StatusContext) -> zdeck.Segment {}\nconst FIXTURE: String = r#\"\npub fn complete(ctx: zdeck.Context) {}\n\"#",
            Some(ComponentKind::Widget),
        ),
        (
            "pub fn diagnose(out: zdeck.Output) -> List<zdeck.Diagnostic> { [] } // pub fn status()",
            Some(ComponentKind::DiagnosticParser),
        ),
        (
            "record R { n: Int }\nimpl R {\n    pub fn status(self) -> Int { 1 }\n}\npub fn complete(ctx: zdeck.Context) {}",
            Some(ComponentKind::Completer),
        ),
        // Two required exports are ambiguous.
        (
            "pub fn status(c: zdeck.StatusContext) -> zdeck.Segment {}\npub fn complete(c: zdeck.Context) {}",
            None,
        ),
        ("", None),
    ];
    for (source, expected) in cases {
        assert_eq!(ComponentKind::detect(source), expected, "{source:?}");
    }
}

#[test]
fn kinds_round_trip_through_their_labels() {
    for kind in ComponentKind::ALL {
        assert_eq!(ComponentKind::from_label(kind.label()), Some(kind));
    }
    assert_eq!(ComponentKind::from_label("diagnostic"), None);
}
