//! Pure Morrow status widget loading, rendering, budgets, and output checks.

use zdeck_providers::widgets::{
    MAX_ICON_CHARS, MAX_SOURCE_BYTES, MAX_TEXT_CHARS, Widget, WidgetContext, WidgetSegment,
};

const SHELL_WIDGET: &str = r#"
import zdeck

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    zdeck.Segment(text: ctx.shell, style: "accent", priority: 100)
}
"#;

fn ctx() -> WidgetContext {
    WidgetContext {
        shell: "zsh".into(),
        cwd: "/home/me/src/zdeck".into(),
        branch: "main".into(),
        exit_code: 1,
        duration_ms: 2_500,
        jobs: 2,
        venv: ".venv".into(),
        is_ssh: true,
        clock: "12:34".into(),
        project: "zdeck".into(),
        languages: "rust".into(),
        kubernetes: "kind-dev".into(),
        cpu: "12%".into(),
        memory: "3.1G".into(),
        starship: "prompt".into(),
    }
}

fn render(source: &str) -> Result<WidgetSegment, String> {
    Widget::compile(source)?.render(&ctx())
}

fn segment_returning(text_expr: &str) -> String {
    format!(
        "import zdeck\n\npub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {{\n    zdeck.Segment(text: {text_expr}, style: \"muted\", priority: 1)\n}}\n"
    )
}

#[test]
fn documented_example_renders_shell() {
    let segment = render(SHELL_WIDGET).unwrap();
    assert_eq!(
        segment,
        WidgetSegment {
            text: "zsh".into(),
            style: "accent".into(),
            priority: 100,
            icon: String::new(),
        }
    );
}

#[test]
fn every_context_field_reaches_the_widget() {
    let source = r#"
import zdeck

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    let parts = [
        ctx.shell, ctx.cwd, ctx.branch, ctx.exit_code.to_string(),
        ctx.duration_ms.to_string(), ctx.jobs.to_string(), ctx.venv,
        ctx.is_ssh.to_string(), ctx.clock, ctx.project, ctx.languages,
        ctx.kubernetes, ctx.cpu, ctx.memory, ctx.starship,
    ]
    zdeck.Segment(text: parts.join("|"), style: "info", priority: 5, icon: "")
}
"#;
    let segment = render(source).unwrap();
    assert_eq!(
        segment.text,
        "zsh|/home/me/src/zdeck|main|1|2500|2|.venv|true|12:34|zdeck|rust|kind-dev|12%|3.1G|prompt"
    );
}

#[test]
fn icon_and_branching_logic_work() {
    let source = r#"
import zdeck

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    if ctx.exit_code == 0 {
        zdeck.Segment(text: "ok", style: "ok", priority: 10, icon: "✓")
    } else {
        zdeck.Segment(text: ctx.exit_code.to_string(), style: "error", priority: 200, icon: "✗")
    }
}
"#;
    let widget = Widget::compile(source).unwrap();
    let failed = widget.render(&ctx()).unwrap();
    assert_eq!(
        (
            failed.text.as_str(),
            failed.style.as_str(),
            failed.priority,
            failed.icon.as_str()
        ),
        ("1", "error", 200, "✗")
    );
    let ok = widget
        .render(&WidgetContext {
            exit_code: 0,
            ..ctx()
        })
        .unwrap();
    assert_eq!((ok.text.as_str(), ok.icon.as_str()), ("ok", "✓"));
}

#[test]
fn widget_can_use_pure_std_modules() {
    let source = r#"
import zdeck
import std.text

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    zdeck.Segment(text: text.truncate(ctx.cwd, 8, "…"), style: "path", priority: 50)
}
"#;
    let segment = render(source).unwrap();
    assert!(segment.text.chars().count() <= 8, "{}", segment.text);
}

#[test]
fn priority_is_clamped_to_u8() {
    let high = segment_returning("\"x\"").replace("priority: 1", "priority: 9000");
    assert_eq!(render(&high).unwrap().priority, 255);
    let low = segment_returning("\"x\"").replace("priority: 1", "priority: -4");
    assert_eq!(render(&low).unwrap().priority, 0);
}

#[test]
fn rejects_externs() {
    let source = r#"
import zdeck

extern fn read_secret(path: String) -> String

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    zdeck.Segment(text: read_secret("/etc/shadow"), style: "accent", priority: 1)
}
"#;
    let err = Widget::compile(source).unwrap_err();
    assert!(err.contains("extern"), "{err}");
}

#[test]
fn completion_plugin_externs_are_not_available() {
    let source = r#"
import zdeck

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    zdeck.Segment(text: zdeck.env("HOME").unwrap_or(""), style: "accent", priority: 1)
}
"#;
    assert!(Widget::compile(source).is_err());
}

#[test]
fn rejects_missing_or_mistyped_export() {
    let missing = "import zdeck\n\npub fn other() -> Int { 1 }\n";
    let err = Widget::compile(missing).unwrap_err();
    assert!(err.contains("status"), "{err}");

    let wrong = "import zdeck\n\npub fn status(ctx: zdeck.StatusContext) -> String { ctx.shell }\n";
    assert!(Widget::compile(wrong).is_err());
}

#[test]
fn reports_compile_errors_with_source() {
    let err = Widget::compile(
        "import zdeck\n\npub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {\n    nope\n}\n",
    )
    .unwrap_err();
    assert!(err.contains("nope"), "{err}");
}

#[test]
fn rejects_oversized_source() {
    let source = format!("{SHELL_WIDGET}\n// {}", "x".repeat(MAX_SOURCE_BYTES));
    let err = Widget::compile(&source).unwrap_err();
    assert!(err.contains("limit"), "{err}");
}

#[test]
fn infinite_loop_runs_out_of_fuel() {
    let source = r#"
import zdeck

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    let mut n = 0
    while true {
        n = n + 1
    }
    zdeck.Segment(text: n.to_string(), style: "accent", priority: 1)
}
"#;
    let err = render(source).unwrap_err();
    assert!(err.to_lowercase().contains("fuel"), "{err}");
}

#[test]
fn unbounded_recursion_hits_call_depth() {
    let source = r#"
import zdeck

fn deep(n: Int) -> Int {
    deep(n + 1) + 1
}

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    zdeck.Segment(text: deep(0).to_string(), style: "accent", priority: 1)
}
"#;
    let err = render(source).unwrap_err();
    assert!(err.to_lowercase().contains("depth"), "{err}");
}

#[test]
fn memory_blowup_traps() {
    let source = r#"
import zdeck

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    let mut s = "xxxxxxxxxxxxxxxx"
    for i in 0..40 {
        s = s + s
    }
    zdeck.Segment(text: s, style: "accent", priority: 1)
}
"#;
    let err = render(source).unwrap_err();
    assert!(
        !err.starts_with("error["),
        "expected a trap, got a compile error: {err}"
    );
    let lower = err.to_lowercase();
    assert!(lower.contains("memory") || lower.contains("fuel"), "{err}");
}

#[test]
fn runtime_panic_traps_cleanly() {
    let source = segment_returning("[ctx.shell][3]");
    let err = render(&source).unwrap_err();
    assert!(
        !err.starts_with("error["),
        "expected a trap, got a compile error: {err}"
    );
}

#[test]
fn rejects_control_and_bidi_text() {
    for bad in ["\"a\\u{1b}[31m\"", "\"a\\u{202e}b\"", "\"a\\nb\""] {
        let err = render(&segment_returning(bad)).unwrap_err();
        assert!(err.contains("characters"), "{bad}: {err}");
    }
}

#[test]
fn rejects_bad_style_and_long_icon() {
    let bad_style = SHELL_WIDGET.replace("\"accent\"", "\"acc ent\"");
    assert!(render(&bad_style).unwrap_err().contains("style"));
    let empty_style = SHELL_WIDGET.replace("\"accent\"", "\"\"");
    assert!(render(&empty_style).is_err());

    let icon = "i".repeat(MAX_ICON_CHARS + 1);
    let long_icon =
        SHELL_WIDGET.replace("priority: 100", &format!("priority: 100, icon: \"{icon}\""));
    assert!(render(&long_icon).unwrap_err().contains("icon"));
}

#[test]
fn long_text_is_capped() {
    let source = r#"
import zdeck

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    let mut s = ""
    for i in 0..500 {
        s = s + "y"
    }
    zdeck.Segment(text: s, style: "muted", priority: 1)
}
"#;
    let segment = render(source).unwrap();
    assert_eq!(segment.text.chars().count(), MAX_TEXT_CHARS);
    assert!(segment.text.ends_with('…'));
}

#[test]
fn host_values_are_sanitized_before_the_widget_sees_them() {
    let widget = Widget::compile(SHELL_WIDGET).unwrap();
    let segment = widget
        .render(&WidgetContext {
            shell: "z\u{1b}[2Jsh\u{202e}".into(),
            ..ctx()
        })
        .unwrap();
    assert!(!segment.text.contains('\u{1b}'));
    assert!(!segment.text.contains('\u{202e}'));
}

#[test]
fn renders_are_independent_and_deterministic() {
    let widget = Widget::compile(SHELL_WIDGET).unwrap();
    let first = widget.render(&ctx()).unwrap();
    for _ in 0..50 {
        assert_eq!(widget.render(&ctx()).unwrap(), first);
    }
    let fish = widget
        .render(&WidgetContext {
            shell: "fish".into(),
            ..ctx()
        })
        .unwrap();
    assert_eq!(fish.text, "fish");
}

#[test]
fn default_context_renders() {
    let segment = Widget::compile(SHELL_WIDGET)
        .unwrap()
        .render(&WidgetContext::default())
        .unwrap();
    assert_eq!(segment.text, "");
}

#[test]
fn widget_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Widget>();
}

#[test]
fn embedded_interface_matches_status_mr() {
    assert_eq!(
        zdeck_providers::widgets::WIDGET_INTERFACE,
        include_str!("../status.mr"),
        "regenerate src/widgets/bindings.rs with `morrow bindgen --interface zdeck=status.mr --mode blocking`"
    );
}

/// Standalone widgets a user could drop into their config as-is.
const EXAMPLES: &[(&str, &str)] = &[
    (
        "git branch",
        r#"
import zdeck

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    if ctx.branch.is_empty() {
        zdeck.Segment(text: "", style: "muted", priority: 0)
    } else {
        zdeck.Segment(text: ctx.branch, style: "accent", priority: 80, icon: "")
    }
}
"#,
    ),
    (
        "last command",
        r#"
import zdeck

fn seconds(ms: Int) -> String {
    if ms < 1000 { ms.to_string() + "ms" } else { (ms / 1000).to_string() + "s" }
}

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    let style = if ctx.exit_code == 0 { "ok" } else { "error" }
    zdeck.Segment(
        text: ctx.exit_code.to_string() + " " + seconds(ctx.duration_ms),
        style: style,
        priority: 120,
    )
}
"#,
    ),
    (
        "remote host",
        r#"
import zdeck

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    let where = if ctx.is_ssh { "ssh" } else { "local" }
    let jobs = if ctx.jobs > 0 { " +" + ctx.jobs.to_string() } else { "" }
    zdeck.Segment(text: where + jobs, style: "warn", priority: 60)
}
"#,
    ),
];

#[test]
fn standalone_examples_render() {
    let expected = ["main", "1 2s", "ssh +2"];
    for ((name, source), want) in EXAMPLES.iter().zip(expected) {
        let segment = Widget::compile(source)
            .unwrap_or_else(|err| panic!("{name}: {err}"))
            .render(&ctx())
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        assert_eq!(segment.text, want, "{name}");
    }
}
