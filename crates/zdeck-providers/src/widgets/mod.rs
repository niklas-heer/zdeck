//! Pure Morrow status bar widgets.
//!
//! A widget is a standalone Morrow file that imports the `zdeck` status
//! interface (`status.mr`, embedded through the generated [`bindings`]) and
//! exports `status(ctx: zdeck.StatusContext) -> zdeck.Segment`:
//!
//! ```morrow
//! import zdeck
//!
//! pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
//!     zdeck.Segment(text: ctx.shell, style: "accent", priority: 100)
//! }
//! ```
//!
//! This interface is separate from completion plugins: it declares no
//! externs, so a widget cannot read files, the environment, or the network,
//! and cannot start processes. The host supplies every value through
//! [`WidgetContext`]. Compilation rejects any program that declares an
//! extern, and each render runs on a fresh VM under fixed fuel, memory, and
//! call-depth budgets. Rendered segments are validated: control and
//! bidirectional characters are rejected and lengths are capped.

pub mod bindings;

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use morrow::{
    CallError, CompileLimits, CompileOptions, FuzzOptions, Instance, Limits, Program,
    RenderOptions, SourceSet, Vm, compile_with_sources, run_tests_with,
};

use crate::plugin::PluginTestRun;
use crate::plugin::iface::{has_unsafe_chars, sanitize_display};

/// Module name widgets import.
pub const WIDGET_INTERFACE_MODULE: &str = "zdeck";

/// Module name the widget source compiles as.
pub const WIDGET_MODULE: &str = "widget";

/// Export every widget must define.
pub const STATUS_EXPORT: &str = "status";

/// Embedded Morrow source of the status widget interface.
pub const WIDGET_INTERFACE: &str = bindings::INTERFACE_SOURCE;

/// Largest widget source accepted by [`Widget::compile`], in bytes.
pub const MAX_SOURCE_BYTES: usize = 64 * 1024;

/// Instruction fuel for one render.
pub const WIDGET_FUEL_LIMIT: u64 = 50_000;

/// Peak VM heap for one render (1 MiB).
pub const WIDGET_MEMORY_LIMIT_BYTES: u64 = 1024 * 1024;

/// Maximum VM call depth for one render.
pub const WIDGET_CALL_DEPTH: u32 = 32;

/// Longest context string passed to a widget, in characters. Longer values
/// are cut so a huge host value cannot exhaust the widget's memory budget.
pub const MAX_CONTEXT_CHARS: usize = 1024;

/// Longest segment text, in characters. Longer text is cut and ends in `…`.
pub const MAX_TEXT_CHARS: usize = 120;

/// Longest style name, in characters.
pub const MAX_STYLE_CHARS: usize = 32;

/// Longest icon, in characters.
pub const MAX_ICON_CHARS: usize = 8;

/// Status values the host passes to a widget. Nothing else is visible to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WidgetContext {
    /// Name of the running shell, such as `zsh`.
    pub shell: String,
    /// Current working directory.
    pub cwd: String,
    /// Current Git branch, or empty.
    pub branch: String,
    /// Exit status of the last command.
    pub exit_code: i32,
    /// Duration of the last command in milliseconds.
    pub duration_ms: u64,
    /// Number of background jobs.
    pub jobs: u32,
    /// Active virtual environment name, or empty.
    pub venv: String,
    /// Whether the shell runs over SSH.
    pub is_ssh: bool,
    /// Formatted local time.
    pub clock: String,
    /// Detected project tools and runners, or empty.
    pub project: String,
    /// Declared language versions, as display text.
    pub languages: String,
    /// Active Kubernetes context, or empty.
    pub kubernetes: String,
    /// First visible Starship line, only when enabled and requested.
    pub starship: String,
    /// CPU usage, as display text.
    pub cpu: String,
    /// Memory usage, as display text.
    pub memory: String,
}

/// Validated segment returned by a widget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetSegment {
    /// Display text, at most [`MAX_TEXT_CHARS`] characters.
    pub text: String,
    /// Theme style name: ASCII letters, digits, `-`, or `_`.
    pub style: String,
    /// Priority, clamped to `0..=255`. Higher survives narrow terminals longer.
    pub priority: u8,
    /// Optional icon, at most [`MAX_ICON_CHARS`] characters; empty when unset.
    pub icon: String,
}

/// Host state for widget instances. The interface has no externs.
#[derive(Debug, Default)]
struct NoHost;

impl bindings::Externs for NoHost {}

/// A compiled, contract-checked status widget.
pub struct Widget {
    instance: Instance<NoHost>,
    sources: SourceSet,
}

impl fmt::Debug for Widget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Widget").finish_non_exhaustive()
    }
}

impl Widget {
    /// Compiles widget `source` against the `zdeck` status interface.
    ///
    /// # Errors
    ///
    /// Returns a plain human-readable message when the source is too large,
    /// fails to compile, does not export `status` with the expected
    /// signature, or declares any extern.
    pub fn compile(source: &str) -> Result<Self, String> {
        Self::compile_from(source, None)
    }

    /// Same as [`Self::compile`], naming `origin` as the file in compile errors.
    ///
    /// # Errors
    ///
    /// The same as [`Self::compile`].
    pub fn compile_from(source: &str, origin: Option<&Path>) -> Result<Self, String> {
        let (program, compiled) = compile_source(source, false, origin)?;
        reject_externs(&program)?;
        let instance = bindings::instantiate::<NoHost>(&program).map_err(|err| err.to_string())?;
        Ok(Self {
            instance,
            sources: compiled,
        })
    }

    /// Runs the widget's `status` export for `ctx` on a fresh VM.
    ///
    /// # Errors
    ///
    /// Returns a plain human-readable message when the widget traps (for
    /// example by running out of fuel or memory), returns a value that does
    /// not decode, or returns a segment with unsafe characters, an invalid
    /// style, or an over-long icon.
    pub fn render(&self, ctx: &WidgetContext) -> Result<WidgetSegment, String> {
        let mut vm = Vm::new();
        let (segment, _stats) = bindings::status(
            &self.instance,
            &mut vm,
            &mut NoHost,
            to_morrow(ctx),
            widget_limits(),
        )
        .map_err(|err| self.render_invoke_error(err))?;
        validate_segment(segment)
    }

    fn render_invoke_error(&self, err: bindings::InvokeError) -> String {
        match err {
            bindings::InvokeError::Call(CallError::Trap(trap)) => trap
                .render(Some(&self.sources), RenderOptions::plain())
                .trim_end()
                .to_owned(),
            other => format!("widget failed: {other}"),
        }
    }
}

/// Compiles widget `source` with its `test` blocks and runs them under the
/// widget fuel and memory limits, with `fuzz` options for property tests.
/// Compile errors name `origin` as the file.
///
/// # Errors
///
/// Returns a plain human-readable message when the source fails to compile,
/// declares an extern, or does not export `status` with the expected signature.
pub fn test_widget_run(
    source: &str,
    origin: Option<&Path>,
    fuzz: &FuzzOptions,
) -> Result<PluginTestRun, String> {
    let (program, sources) = compile_source(source, true, origin)?;
    reject_externs(&program)?;
    bindings::verify(&program).map_err(|err| err.to_string())?;
    let report = run_tests_with(&program, widget_limits(), fuzz);
    Ok(PluginTestRun { report, sources })
}

const fn widget_limits() -> Limits {
    Limits {
        fuel: WIDGET_FUEL_LIMIT,
        memory_bytes: WIDGET_MEMORY_LIMIT_BYTES,
        call_depth: WIDGET_CALL_DEPTH,
    }
}

fn compile_source(
    source: &str,
    include_tests: bool,
    origin: Option<&Path>,
) -> Result<(Arc<Program>, SourceSet), String> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "widget source is {} bytes; the limit is {MAX_SOURCE_BYTES}",
            source.len()
        ));
    }
    let mut sources = SourceSet::new();
    sources
        .add(WIDGET_INTERFACE_MODULE, WIDGET_INTERFACE)
        .map_err(|err| err.to_string())?;
    match origin {
        Some(path) => sources.add_with_origin(WIDGET_MODULE, source, path.display().to_string()),
        None => sources.add(WIDGET_MODULE, source),
    }
    .map_err(|err| err.to_string())?;
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests,
    };
    compile_with_sources(&sources, WIDGET_MODULE, &options)
        .map_err(|err| err.render(RenderOptions::plain()).trim_end().to_owned())
}

fn reject_externs(program: &Arc<Program>) -> Result<(), String> {
    program.externs.first().map_or(Ok(()), |ext| {
        Err(format!(
            "widgets must be pure, but this one declares extern `{}`",
            ext.qualified_name
        ))
    })
}

fn to_morrow(ctx: &WidgetContext) -> bindings::StatusContext {
    bindings::StatusContext {
        shell: clean_input(&ctx.shell),
        cwd: clean_input(&ctx.cwd),
        branch: clean_input(&ctx.branch),
        exit_code: i64::from(ctx.exit_code),
        duration_ms: i64::try_from(ctx.duration_ms).unwrap_or(i64::MAX),
        jobs: i64::from(ctx.jobs),
        venv: clean_input(&ctx.venv),
        is_ssh: ctx.is_ssh,
        clock: clean_input(&ctx.clock),
        project: clean_input(&ctx.project),
        languages: clean_input(&ctx.languages),
        kubernetes: clean_input(&ctx.kubernetes),
        cpu: clean_input(&ctx.cpu),
        memory: clean_input(&ctx.memory),
        starship: clean_input(&ctx.starship),
    }
}

/// Strips unsafe characters from a host value and caps its length.
fn clean_input(value: &str) -> String {
    sanitize_display(value)
        .chars()
        .take(MAX_CONTEXT_CHARS)
        .collect()
}

fn validate_segment(segment: bindings::Segment) -> Result<WidgetSegment, String> {
    if has_unsafe_chars(&segment.text) {
        return Err(String::from(
            "widget text contains control or bidirectional characters",
        ));
    }
    if has_unsafe_chars(&segment.icon) {
        return Err(String::from(
            "widget icon contains control or bidirectional characters",
        ));
    }
    let style_len = segment.style.chars().count();
    if style_len == 0
        || style_len > MAX_STYLE_CHARS
        || !segment
            .style
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
    {
        return Err(format!(
            "widget style {:?} must be 1 to {MAX_STYLE_CHARS} ASCII letters, digits, `-`, or `_`",
            segment.style
        ));
    }
    if segment.icon.chars().count() > MAX_ICON_CHARS {
        return Err(format!(
            "widget icon is longer than {MAX_ICON_CHARS} characters"
        ));
    }
    let priority = u8::try_from(segment.priority.clamp(0, i64::from(u8::MAX))).unwrap_or(u8::MAX);
    Ok(WidgetSegment {
        text: cap_text(&segment.text),
        style: segment.style,
        priority,
        icon: segment.icon,
    })
}

fn cap_text(text: &str) -> String {
    if text.chars().count() <= MAX_TEXT_CHARS {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(MAX_TEXT_CHARS - 1).collect();
    out.push('…');
    out
}
