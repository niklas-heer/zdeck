//! Pure, sandboxed Morrow diagnostic parsers.
//!
//! A diagnostic parser turns the text a finished command printed into
//! structured problems: severity, message, and an optional file, line,
//! column, and tool code. It imports the `zdeck` diagnostic interface
//! ([`DIAGNOSTIC_INTERFACE`]) and exports
//! `diagnose(out: zdeck.Output) -> List<zdeck.Diagnostic>`:
//!
//! ```morrow
//! import zdeck
//!
//! pub const COMMANDS: List<String> = ["git"]
//!
//! pub fn diagnose(out: zdeck.Output) -> List<zdeck.Diagnostic> {
//!     out.lines
//!         .filter(|line| line.starts_with("fatal: "))
//!         .map(|line| zdeck.Diagnostic(severity: zdeck.Severity::Error, message: line))
//! }
//! ```
//!
//! Like status widgets, parsers declare no externs: compilation rejects any
//! program that does, so a parser can never read files, the environment, or
//! the network, or start processes. Every call runs on a fresh VM under fixed
//! fuel, memory, and call-depth budgets. Input lines are sanitized and capped
//! before the parser sees them, and every returned field is validated and
//! capped before the host sees it.
//!
//! This module performs no I/O. Callers pass source text and output lines
//! and decide where those come from.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use morrow::{
    CallError, CompileLimits, CompileOptions, FuzzOptions, HostValue, Instance, Limits, Linker,
    Program, PublicConstValue, RenderOptions, SourceSet, TestReport, Vm, check_signature,
    compile_with_sources, run_tests_with,
};

use crate::plugin::PluginTestRun;
use crate::plugin::iface::{has_unsafe_chars, sanitize_display};

/// Module name parsers import.
pub const DIAGNOSTIC_INTERFACE_MODULE: &str = "zdeck";

/// Module name a parser's source compiles as.
pub const DIAGNOSTIC_MODULE: &str = "diagnostics";

/// Export every parser must define.
pub const DIAGNOSE_EXPORT: &str = "diagnose";

/// Embedded Morrow source of the diagnostic interface.
pub const DIAGNOSTIC_INTERFACE: &str = include_str!("../diagnostics.mr");

/// Largest parser source accepted by [`DiagnosticParser::compile`], in bytes.
pub const MAX_SOURCE_BYTES: usize = 64 * 1024;

/// Most output lines passed to a parser. Earlier lines are dropped first,
/// because tools usually print the summary and the last error at the end.
pub const MAX_INPUT_LINES: usize = 2_000;

/// Longest output line passed to a parser, in characters.
pub const MAX_LINE_CHARS: usize = 512;

/// Longest command line passed to a parser, in characters.
pub const MAX_COMMAND_CHARS: usize = 1_024;

/// Most diagnostics kept from one call. Later ones are dropped.
pub const MAX_DIAGNOSTICS: usize = 200;

/// Longest diagnostic message, in characters. Longer text ends in `…`.
pub const MAX_MESSAGE_CHARS: usize = 240;

/// Longest diagnostic file path, in characters.
pub const MAX_FILE_CHARS: usize = 512;

/// Longest diagnostic code, in characters.
pub const MAX_CODE_CHARS: usize = 32;

/// Instruction fuel for one call.
pub const DIAGNOSTIC_FUEL_LIMIT: u64 = 5_000_000;

/// Peak VM heap for one call (8 MiB).
pub const DIAGNOSTIC_MEMORY_LIMIT_BYTES: u64 = 8 * 1024 * 1024;

/// Maximum VM call depth for one call.
pub const DIAGNOSTIC_CALL_DEPTH: u32 = 64;

const OUTPUT_TYPE: &str = "zdeck.Output";
const SEVERITY_TYPE: &str = "zdeck.Severity";
const DIAGNOSE_SIGNATURE: &str = "(zdeck.Output) -> List<zdeck.Diagnostic>";
const DIAGNOSE_TYPES: &[(&str, &str)] = &[
    (
        "zdeck.Diagnostic",
        "record { severity: zdeck.Severity, message: String, file: String, line: Int, column: Int, code: String }",
    ),
    (
        "zdeck.Output",
        "record { command: String, lines: List<String>, exit_code: Int }",
    ),
    ("zdeck.Severity", "enum { Error, Warning, Note }"),
];

/// How serious one diagnostic is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// The command failed because of this problem.
    Error,
    /// A problem that did not stop the command.
    Warning,
    /// Extra context, such as a hint or a related location.
    Note,
}

impl Severity {
    /// Lowercase label: `error`, `warning`, or `note`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Note => "note",
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// One validated problem returned by a parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// How serious the problem is.
    pub severity: Severity,
    /// One-line summary, at most [`MAX_MESSAGE_CHARS`] characters.
    pub message: String,
    /// Path as printed by the command. Never opened by this module.
    pub file: Option<String>,
    /// 1-based line number.
    pub line: Option<u32>,
    /// 1-based column number. Only set when `line` is set.
    pub column: Option<u32>,
    /// Tool-specific code such as `E0308`.
    pub code: Option<String>,
}

impl Diagnostic {
    /// `file:line:column` when known, for example `src/main.rs:3:7`.
    #[must_use]
    pub fn location(&self) -> Option<String> {
        let file = self.file.as_deref()?;
        Some(match (self.line, self.column) {
            (Some(line), Some(column)) => format!("{file}:{line}:{column}"),
            (Some(line), None) => format!("{file}:{line}"),
            _ => file.to_owned(),
        })
    }
}

/// Output of one finished command, as passed to [`DiagnosticParser::diagnose`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    /// The command line that produced the output.
    pub command: String,
    /// Output lines without trailing newlines.
    pub lines: Vec<String>,
    /// Exit status of the command.
    pub exit_code: i32,
}

impl CommandOutput {
    /// Splits `text` into lines (accepting `\n` and `\r\n`) for `command`.
    #[must_use]
    pub fn from_text(command: &str, text: &str, exit_code: i32) -> Self {
        Self {
            command: command.to_owned(),
            lines: text.lines().map(str::to_owned).collect(),
            exit_code,
        }
    }

    /// First word of the command line, skipping `NAME=value` assignments.
    #[must_use]
    pub fn command_name(&self) -> Option<&str> {
        command_name(&self.command)
    }
}

/// First word of `command`, skipping leading `NAME=value` assignments and
/// any directory part, so `FOO=1 /usr/bin/git push` gives `git`.
#[must_use]
pub fn command_name(command: &str) -> Option<&str> {
    command
        .split_whitespace()
        .find(|word| !is_assignment(word))
        .map(|word| word.rsplit('/').next().unwrap_or(word))
        .filter(|word| !word.is_empty())
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            && !name.starts_with(|ch: char| ch.is_ascii_digit())
    })
}

/// Result of one [`DiagnosticParser::diagnose`] call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiagnosticReport {
    /// Validated diagnostics in the order the parser returned them.
    pub diagnostics: Vec<Diagnostic>,
    /// Rows the host dropped: invalid rows and rows past [`MAX_DIAGNOSTICS`].
    pub dropped: usize,
    /// Whether input lines were dropped to fit [`MAX_INPUT_LINES`].
    pub input_truncated: bool,
    /// Instruction fuel the call used.
    pub fuel_used: u64,
}

/// Host state for parser instances. The interface has no externs.
#[derive(Debug, Default)]
struct NoHost;

/// A compiled, contract-checked diagnostic parser.
pub struct DiagnosticParser {
    name: String,
    commands: Option<Vec<String>>,
    instance: Instance<NoHost>,
    sources: SourceSet,
}

impl fmt::Debug for DiagnosticParser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiagnosticParser")
            .field("name", &self.name)
            .field("commands", &self.commands)
            .finish_non_exhaustive()
    }
}

impl DiagnosticParser {
    /// Compiles parser `source` against the diagnostic interface.
    ///
    /// `name` labels the parser in reports; it does not affect compilation.
    ///
    /// # Errors
    ///
    /// Returns a plain human-readable message when the source is too large,
    /// fails to compile, does not export `diagnose` with the expected
    /// signature, declares `COMMANDS` with the wrong type, or declares any
    /// extern.
    pub fn compile(name: &str, source: &str) -> Result<Self, String> {
        Self::compile_from(name, source, None)
    }

    /// Same as [`Self::compile`], naming `origin` as the file in compile errors.
    ///
    /// # Errors
    ///
    /// The same as [`Self::compile`].
    pub fn compile_from(name: &str, source: &str, origin: Option<&Path>) -> Result<Self, String> {
        let (program, compiled) = compile_source(source, false, origin)?;
        verify(&program)?;
        let commands = commands(&program)?;
        let instance = Linker::<NoHost>::new()
            .instantiate(&program)
            .map_err(|err| format!("cannot link diagnostic parser: {err}"))?;
        Ok(Self {
            name: name.to_owned(),
            commands,
            instance,
            sources: compiled,
        })
    }

    /// Name given to [`Self::compile`].
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Declared `pub const COMMANDS`, or `None` when the parser runs for every command.
    #[must_use]
    pub fn commands(&self) -> Option<&[String]> {
        self.commands.as_deref()
    }

    /// Whether the parser wants output from `command_name` (see [`command_name`]).
    ///
    /// Parsers without `COMMANDS` match every command, including a missing one.
    #[must_use]
    pub fn matches_command(&self, command_name: Option<&str>) -> bool {
        match (&self.commands, command_name) {
            (None, _) => true,
            (Some(list), Some(name)) => list.iter().any(|cmd| cmd == name),
            (Some(_), None) => false,
        }
    }

    /// Runs `diagnose` for `output` on a fresh VM.
    ///
    /// The call is deterministic: the same parser and output always give the
    /// same report.
    ///
    /// # Errors
    ///
    /// Returns a plain human-readable message when the parser traps (for
    /// example by running out of fuel or memory) or returns a value that does
    /// not decode.
    pub fn diagnose(&self, output: &CommandOutput) -> Result<DiagnosticReport, String> {
        let (input, input_truncated) = to_morrow(output);
        let mut vm = Vm::new();
        let limits = parser_limits();
        let outcome = self
            .instance
            .call(&mut vm, &mut NoHost, DIAGNOSE_EXPORT, &[input], limits)
            .map_err(|err| self.render_call_error(err))?;
        let HostValue::List(rows) = outcome.value else {
            return Err("diagnose did not return a list".to_owned());
        };
        let mut report = DiagnosticReport {
            input_truncated,
            fuel_used: outcome.stats.fuel_used,
            ..DiagnosticReport::default()
        };
        for row in &rows {
            if report.diagnostics.len() >= MAX_DIAGNOSTICS {
                report.dropped = report.dropped.saturating_add(1);
                continue;
            }
            match decode_diagnostic(row) {
                Some(diagnostic) => report.diagnostics.push(diagnostic),
                None => report.dropped = report.dropped.saturating_add(1),
            }
        }
        Ok(report)
    }

    fn render_call_error(&self, err: CallError) -> String {
        match err {
            CallError::Trap(trap) => trap
                .render(Some(&self.sources), RenderOptions::plain())
                .trim_end()
                .to_owned(),
            other @ CallError::ExportNotFound(_) => {
                format!("diagnostic parser failed: {other}")
            }
        }
    }
}

fn compile_source(
    source: &str,
    include_tests: bool,
    origin: Option<&Path>,
) -> Result<(Arc<Program>, SourceSet), String> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "diagnostic parser source is {} bytes; the limit is {MAX_SOURCE_BYTES}",
            source.len()
        ));
    }
    let mut sources = SourceSet::new();
    sources
        .add(DIAGNOSTIC_INTERFACE_MODULE, DIAGNOSTIC_INTERFACE)
        .map_err(|err| err.to_string())?;
    match origin {
        Some(path) => {
            sources.add_with_origin(DIAGNOSTIC_MODULE, source, path.display().to_string())
        }
        None => sources.add(DIAGNOSTIC_MODULE, source),
    }
    .map_err(|err| err.to_string())?;
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests,
    };
    compile_with_sources(&sources, DIAGNOSTIC_MODULE, &options)
        .map_err(|err| err.render(RenderOptions::plain()).trim_end().to_owned())
}

/// Compiles parser `source` with its `test` blocks and runs them under the
/// parser fuel and memory limits.
///
/// # Errors
///
/// Returns a plain human-readable message when the source fails to compile
/// or breaks the parser contract.
pub fn test_parser_source(source: &str) -> Result<TestReport, String> {
    test_parser_run(source, None, &FuzzOptions::sample()).map(|run| run.report)
}

/// Same as [`test_parser_source`] with `fuzz` options for property tests,
/// naming `origin` as the file in errors and keeping the sources so a
/// failing case's trap renders with snippets.
///
/// # Errors
///
/// Returns a plain human-readable message when the source fails to compile
/// or breaks the parser contract.
pub fn test_parser_run(
    source: &str,
    origin: Option<&Path>,
    fuzz: &FuzzOptions,
) -> Result<PluginTestRun, String> {
    let (program, sources) = compile_source(source, true, origin)?;
    verify(&program)?;
    commands(&program)?;
    let report = run_tests_with(&program, parser_limits(), fuzz);
    Ok(PluginTestRun { report, sources })
}

const fn parser_limits() -> Limits {
    Limits {
        fuel: DIAGNOSTIC_FUEL_LIMIT,
        memory_bytes: DIAGNOSTIC_MEMORY_LIMIT_BYTES,
        call_depth: DIAGNOSTIC_CALL_DEPTH,
    }
}

/// Checks the `diagnose` export and rejects every extern.
fn verify(program: &Arc<Program>) -> Result<(), String> {
    if let Some(ext) = program.externs.first() {
        return Err(format!(
            "diagnostic parsers must be pure, but this one declares extern `{}`",
            ext.qualified_name
        ));
    }
    let Some((_, func)) = program.find_export(DIAGNOSE_EXPORT) else {
        return Err(format!(
            "diagnostic parser does not export `{DIAGNOSE_EXPORT}`"
        ));
    };
    check_signature(
        "export",
        DIAGNOSE_EXPORT,
        DIAGNOSE_SIGNATURE,
        DIAGNOSE_TYPES,
        &program.types,
        &func.sig,
    )
}

/// Reads the optional `pub const COMMANDS: List<String>`.
fn commands(program: &Program) -> Result<Option<Vec<String>>, String> {
    let Some(found) = program.find_pub_const("COMMANDS") else {
        return Ok(None);
    };
    let PublicConstValue::StringList(indices) = &found.value else {
        return Err("`pub const COMMANDS` must be a List<String>".to_owned());
    };
    indices
        .iter()
        .map(|&index| program.string(index).map(str::to_owned))
        .collect::<Option<Vec<_>>>()
        .map(Some)
        .ok_or_else(|| "`pub const COMMANDS` is malformed".to_owned())
}

/// Builds the `zdeck.Output` argument and reports whether lines were dropped.
fn to_morrow(output: &CommandOutput) -> (HostValue, bool) {
    let skip = output.lines.len().saturating_sub(MAX_INPUT_LINES);
    let lines = output
        .lines
        .iter()
        .skip(skip)
        .map(|line| HostValue::String(clean_input(line, MAX_LINE_CHARS)))
        .collect();
    let value = HostValue::Record {
        type_name: OUTPUT_TYPE.to_owned(),
        fields: vec![
            HostValue::String(clean_input(&output.command, MAX_COMMAND_CHARS)),
            HostValue::List(lines),
            HostValue::Int(i64::from(output.exit_code)),
        ],
    };
    (value, skip > 0)
}

/// Removes ANSI escape sequences and unsafe characters and caps the length.
///
/// Tools often color their output; without this a parser would see `ESC[31m`
/// fragments in front of `error:`.
fn clean_input(value: &str, max_chars: usize) -> String {
    strip_ansi(value)
        .chars()
        .map(|ch| if ch == '\t' { ' ' } else { ch })
        .filter(|&ch| !ch.is_control() && !zdeck_core::output::is_invisible(ch))
        .take(max_chars)
        .collect()
}

/// Removes CSI (`ESC [ … final`), OSC (`ESC ] … BEL` or `ESC ] … ESC \\`),
/// and two-character `ESC x` sequences.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for next in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(next) = chars.next() {
                    if next == '\u{7}' {
                        break;
                    }
                    if next == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Decodes one returned row, or `None` when it is unusable.
fn decode_diagnostic(value: &HostValue) -> Option<Diagnostic> {
    let HostValue::Record { fields, .. } = value else {
        return None;
    };
    let [severity, message, file, line, column, code] = fields.as_slice() else {
        return None;
    };
    let severity = match severity {
        HostValue::Variant {
            type_name,
            variant_name,
            ..
        } if type_name == SEVERITY_TYPE => match variant_name.as_str() {
            "Error" => Severity::Error,
            "Warning" => Severity::Warning,
            "Note" => Severity::Note,
            _ => return None,
        },
        _ => return None,
    };
    let message = cap(&clean_text(string(message)?), MAX_MESSAGE_CHARS);
    if message.is_empty() {
        return None;
    }
    let file = clean_text(string(file)?);
    let file = (!file.is_empty() && file.chars().count() <= MAX_FILE_CHARS).then_some(file);
    let line = positive(line).filter(|_| file.is_some());
    let column = positive(column).filter(|_| line.is_some());
    let code = clean_text(string(code)?);
    let code = (!code.is_empty()
        && code.chars().count() <= MAX_CODE_CHARS
        && !code.contains(char::is_whitespace))
    .then_some(code);
    Some(Diagnostic {
        severity,
        message,
        file,
        line,
        column,
        code,
    })
}

fn string(value: &HostValue) -> Option<&str> {
    match value {
        HostValue::String(text) => Some(text),
        _ => None,
    }
}

/// A positive `Int` that fits `u32`; 0, negatives, and overflow are `None`.
fn positive(value: &HostValue) -> Option<u32> {
    match value {
        HostValue::Int(n) if *n > 0 => u32::try_from(*n).ok(),
        _ => None,
    }
}

/// Strips unsafe characters a parser may have produced.
fn clean_text(text: &str) -> String {
    if has_unsafe_chars(text) {
        sanitize_display(text)
    } else {
        text.trim().to_owned()
    }
}

fn cap(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FATAL: &str = r#"
import zdeck

pub const COMMANDS: List<String> = ["git"]

pub fn diagnose(out: zdeck.Output) -> List<zdeck.Diagnostic> {
    out.lines
        .filter(|line| line.starts_with("fatal: "))
        .map(|line| zdeck.Diagnostic(severity: zdeck.Severity::Error, message: line, file: "a.txt", line: 3, column: -1))
}
"#;

    fn parser(source: &str) -> DiagnosticParser {
        match DiagnosticParser::compile("test", source) {
            Ok(parser) => parser,
            Err(err) => panic!("compile failed: {err}"),
        }
    }

    #[test]
    fn ansi_sequences_are_removed() {
        assert_eq!(strip_ansi("\u{1b}[1;31merror\u{1b}[0m: x"), "error: x");
        assert_eq!(
            strip_ansi("\u{1b}]8;;http://x\u{7}link\u{1b}]8;;\u{1b}\\"),
            "link"
        );
        assert_eq!(clean_input("a\tb\u{7}c", 10), "a bc");
    }

    #[test]
    fn command_name_skips_assignments_and_directories() {
        assert_eq!(command_name("FOO=1 /usr/bin/git push"), Some("git"));
        assert_eq!(command_name("  kubectl apply"), Some("kubectl"));
        assert_eq!(command_name("a=b"), None);
        assert_eq!(command_name("1x=b run"), Some("1x=b"));
    }

    #[test]
    fn returns_validated_rows_and_routes_by_commands() {
        let parser = parser(FATAL);
        assert_eq!(parser.commands(), Some(["git".to_owned()].as_slice()));
        assert!(parser.matches_command(Some("git")));
        assert!(!parser.matches_command(Some("make")));
        assert!(!parser.matches_command(None));
        let out =
            CommandOutput::from_text("git push", "\u{1b}[31mfatal: no upstream\u{1b}[0m\nok", 128);
        let report = parser.diagnose(&out).unwrap();
        assert_eq!(report.dropped, 0);
        assert_eq!(
            report.diagnostics,
            vec![Diagnostic {
                severity: Severity::Error,
                message: "fatal: no upstream".to_owned(),
                file: Some("a.txt".to_owned()),
                line: Some(3),
                column: None,
                code: None,
            }]
        );
        assert_eq!(report.diagnostics[0].location().as_deref(), Some("a.txt:3"));
    }

    #[test]
    fn rejects_externs_and_wrong_signatures() {
        let ext = "import zdeck\npub extern fn leak(x: String) -> String\npub fn diagnose(out: zdeck.Output) -> List<zdeck.Diagnostic> { [] }\n";
        let err = DiagnosticParser::compile("x", ext).unwrap_err();
        assert!(err.contains("pure"), "{err}");
        let wrong = "import zdeck\npub fn diagnose(out: zdeck.Output) -> List<String> { [] }\n";
        let err = DiagnosticParser::compile("x", wrong).unwrap_err();
        assert!(err.contains("diagnose"), "{err}");
        let missing = "import zdeck\npub fn other() -> Int { 1 }\n";
        assert!(DiagnosticParser::compile("x", missing).is_err());
    }

    #[test]
    fn runaway_parsers_trap_instead_of_hanging() {
        let spin = "import zdeck\npub fn diagnose(out: zdeck.Output) -> List<zdeck.Diagnostic> {\n    let mut n = 0\n    while true { n += 1 }\n    []\n}\n";
        let parser = parser(spin);
        let err = parser.diagnose(&CommandOutput::default()).unwrap_err();
        assert!(err.to_lowercase().contains("fuel"), "{err}");
    }

    #[test]
    fn input_is_capped_to_the_last_lines() {
        let count = "import zdeck\npub fn diagnose(out: zdeck.Output) -> List<zdeck.Diagnostic> {\n    [zdeck.Diagnostic(severity: zdeck.Severity::Note, message: out.lines[0])]\n}\n";
        let parser = parser(count);
        let lines: Vec<String> = (0..MAX_INPUT_LINES + 5).map(|n| n.to_string()).collect();
        let out = CommandOutput {
            command: "x".to_owned(),
            lines,
            exit_code: 0,
        };
        let report = parser.diagnose(&out).unwrap();
        assert!(report.input_truncated);
        assert_eq!(report.diagnostics[0].message, "5");
    }
}
