//! Static, bounded parsers for Markdown task manifests:
//! [Mask](https://github.com/jacobdeichert/mask) (`maskfile.md`) and
//! [xc](https://github.com/joerdav/xc) (`README.md` `Tasks` sections).
//!
//! Nothing here executes commands, expands variables, or follows external
//! files. Both parsers return raw literal command arguments, descriptions,
//! and scripts; the parent module handles quoting, runner prefixes, injection
//! filtering, redaction, and X-Ray analysis.
//!
//! # Upstream formats
//!
//! - **Mask (`maskfile.md`)**: Level-2+ headings (`##`..`######`) form a
//!   command/subcommand hierarchy. Positional arguments `(required)` and
//!   `[optional]` are stripped from command names; subcommands may optionally
//!   repeat ancestor command prefixes. The first blockquote (`>`) supplies the
//!   description, and fenced code blocks with a language tag supply the script
//!   (Windows-only `powershell`/`batch`/`cmd` blocks are ignored on non-Windows
//!   platforms, matching `mask-parser`). A second H1 after any command heading
//!   terminates parsing.
//! - **`xc` (`README.md`)**: A heading named `Tasks` (case-insensitive) or any
//!   heading immediately preceded by `<!-- xc-heading -->` starts the task
//!   section at `root_level`. Direct child headings (`root_level + 1`) define
//!   tasks until the next heading at `<= root_level`. Attributes (`Requires`/
//!   `Req`, `Directory`/`Dir`, `Environment`/`Env`, `Inputs`, `Run`,
//!   `RunDeps`/`RunDependencies`, `Interactive`) are parsed out of the body,
//!   remaining prose forms the description, and a single backtick code fence
//!   supplies the script. Commandless tasks with `Requires:` are valid, and
//!   local dependencies are expanded in order (cycle-safe and bounded).

use std::iter::Peekable;
use std::str::Lines;

use super::Recipe;
use super::scripts::PreviewStops;

/// Maximum recipes emitted from a single Markdown document.
const MAX_RECIPES: usize = 1024;
/// Maximum tasks expanded into one `xc` dependency preview.
const MAX_EXPANDED: usize = 32;
/// Maximum `xc` dependency recursion depth (matches upstream `xc` `maxDeps`).
const MAX_DEP_DEPTH: usize = 50;
/// Maximum script lines collected into one expanded `xc` preview.
const MAX_STEPS: usize = 128;
/// Maximum bytes collected into one expanded `xc` preview.
const MAX_SCRIPT_BYTES: usize = 32_768;
/// HTML comment marking a custom `xc` tasks root heading on the next line.
const XC_HEADING_MARKER: &str = "<!-- xc-heading -->";

// ---------------------------------------------------------------------------
// Shared Markdown helpers
// ---------------------------------------------------------------------------

/// Trims ASCII horizontal whitespace only, preserving control characters such
/// as `\r`, `\x0b`, `\x0c`, `\x1b`, and `\0` so callers can reject or sanitize
/// them explicitly.
fn trim_hws(text: &str) -> &str {
    text.trim_matches([' ', '\t'])
}

fn trim_start_hws(text: &str) -> &str {
    text.trim_start_matches([' ', '\t'])
}

fn is_blank_hws(text: &str) -> bool {
    trim_hws(text).is_empty()
}

/// Strips up to 3 leading ASCII space characters (`CommonMark` non-indented
/// block prefix). Returns `None` for 4 or more spaces (indented code block).
fn strip_indent(line: &str) -> Option<(usize, &str)> {
    let rest = line.trim_start_matches(' ');
    let spaces = line.len().saturating_sub(rest.len());
    (spaces <= 3).then_some((spaces, rest))
}

/// Strips up to `max_spaces` leading ASCII space characters from a line inside
/// a fenced code block.
fn strip_code_indent(mut line: &str, max_spaces: usize) -> &str {
    for _ in 0..max_spaces {
        let Some(rest) = line.strip_prefix(' ') else {
            break;
        };
        line = rest;
    }
    line
}

/// Strips optional `CommonMark` closing `#` sequence from an ATX heading.
fn strip_closing_hashes(text: &str) -> &str {
    let trimmed = trim_hws(text);
    let without_hashes = trimmed.trim_end_matches('#');
    if without_hashes.len() == trimmed.len() {
        return trimmed;
    }
    if without_hashes.is_empty() {
        return "";
    }
    if without_hashes.ends_with([' ', '\t']) {
        trim_hws(without_hashes)
    } else {
        trimmed
    }
}

/// Parses a `CommonMark` ATX heading (`#`..`######`).
fn parse_atx_heading(line: &str) -> Option<(usize, &str)> {
    let (_, rest) = strip_indent(line)?;
    let after_hashes = rest.trim_start_matches('#');
    let level = rest.len().saturating_sub(after_hashes.len());
    if !(1..=6).contains(&level) {
        return None;
    }
    if !after_hashes.is_empty() && !after_hashes.starts_with([' ', '\t']) {
        return None;
    }
    Some((level, strip_closing_hashes(after_hashes)))
}

/// Parses a `CommonMark` Setext heading underline (`===` -> H1, `---` -> H2).
fn parse_setext_underline(line: &str) -> Option<usize> {
    let (_, rest) = strip_indent(line)?;
    let trimmed = rest.trim_end_matches([' ', '\t']);
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.bytes().all(|byte| byte == b'=') {
        return Some(1);
    }
    if trimmed.bytes().all(|byte| byte == b'-') {
        return Some(2);
    }
    None
}

/// Returns `true` when `line` is a plain non-blank paragraph line that may be
/// turned into a Setext heading by an underline on the next line.
fn can_be_setext_text(line: &str) -> bool {
    let Some((_, rest)) = strip_indent(line) else {
        return false;
    };
    if is_blank_hws(rest)
        || rest.starts_with(['#', '>'])
        || rest.starts_with("<!--")
        || parse_fence_open(line).is_some()
        || is_thematic_break(line)
    {
        return false;
    }
    !matches!(
        rest.as_bytes(),
        [b'-' | b'*' | b'+', b' ' | b'\t', ..] | [b'-' | b'*' | b'+']
    )
}

/// Parses an ATX heading on `line`, or a Setext heading spanning `line` and
/// the next peeked line (consuming the underline line when matched).
fn next_heading<'a>(line: &'a str, lines: &mut Peekable<Lines<'a>>) -> Option<(usize, &'a str)> {
    if let Some(heading) = parse_atx_heading(line) {
        return Some(heading);
    }
    if can_be_setext_text(line)
        && let Some(next_line) = lines.peek().copied()
        && let Some(level) = parse_setext_underline(next_line)
    {
        let _ = lines.next();
        return Some((level, trim_hws(line)));
    }
    None
}

/// Returns `true` for a `CommonMark` thematic break (`---`, `***`, `___`).
fn is_thematic_break(line: &str) -> bool {
    let Some((_, rest)) = strip_indent(line) else {
        return false;
    };
    let mut marker = None;
    let mut count = 0usize;
    for ch in rest.chars() {
        match ch {
            ' ' | '\t' => {}
            '-' | '*' | '_' => {
                if let Some(expected) = marker {
                    if ch != expected {
                        return false;
                    }
                } else {
                    marker = Some(ch);
                }
                count = count.saturating_add(1);
            }
            _ => return false,
        }
    }
    count >= 3
}

/// Active fenced code block state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fence {
    marker: char,
    len: usize,
    indent: usize,
}

/// Parses a `CommonMark` fenced code block opener (3+ backticks or 3+ tildes).
fn parse_fence_open(line: &str) -> Option<(Fence, &str)> {
    let (indent, rest) = strip_indent(line)?;
    let marker = match rest.as_bytes().first() {
        Some(b'`') => '`',
        Some(b'~') => '~',
        _ => return None,
    };
    let after = rest.trim_start_matches(marker);
    let len = rest.len().saturating_sub(after.len());
    if len < 3 {
        return None;
    }
    let info = trim_hws(after);
    // CommonMark forbids backticks in the info string of a backtick fence.
    if marker == '`' && info.contains('`') {
        return None;
    }
    Some((
        Fence {
            marker,
            len,
            indent,
        },
        info,
    ))
}

/// Returns `true` if `line` closes `fence` per `CommonMark` rules.
fn is_fence_close(line: &str, fence: Fence) -> bool {
    let Some((_, rest)) = strip_indent(line) else {
        return false;
    };
    let after = rest.trim_start_matches(fence.marker);
    let len = rest.len().saturating_sub(after.len());
    len >= fence.len && is_blank_hws(after)
}

/// Returns `true` if `line` starts an HTML comment block (`<!--`).
fn starts_html_comment(line: &str) -> bool {
    strip_indent(line).is_some_and(|(_, rest)| rest.starts_with("<!--"))
}

// ---------------------------------------------------------------------------
// Mask (maskfile.md)
// ---------------------------------------------------------------------------

/// Parses a Mask `maskfile.md` into runnable [`Recipe`] entries.
///
/// Only commands with a closed fenced script block carrying an executable
/// language tag are emitted. Parent grouping headings without their own script
/// contribute their name to nested subcommands without being emitted directly.
#[must_use]
pub(super) fn mask(text: &str) -> Vec<Recipe> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines().peekable();
    let mut state = MaskParser::default();

    while let Some(line) = lines.next() {
        if !state.step(line, &mut lines) {
            break;
        }
    }
    state.finish()
}

struct MaskFence<'a> {
    fence: Fence,
    capture: bool,
    lines: Vec<&'a str>,
}

struct MaskCommand {
    args: Vec<String>,
    description: Option<String>,
    script: Option<String>,
}

#[derive(Default)]
struct MaskParser<'a> {
    in_html_comment: bool,
    in_fence: Option<MaskFence<'a>>,
    seen_command_heading: bool,
    ancestors: Vec<(usize, Option<String>)>,
    current: Option<MaskCommand>,
    blockquote_lines: Vec<&'a str>,
    recipes: Vec<Recipe>,
}

impl<'a> MaskParser<'a> {
    /// Processes one line. Returns `false` when parsing must stop (a second H1
    /// after commands, matching `mask-parser`).
    fn step(&mut self, line: &'a str, lines: &mut Peekable<Lines<'a>>) -> bool {
        if self.in_fence.is_some() {
            self.handle_fence_line(line);
            return true;
        }
        if self.in_html_comment {
            if line.contains("-->") {
                self.in_html_comment = false;
            }
            return true;
        }
        if starts_html_comment(line) {
            self.flush_blockquote();
            if !line.contains("-->") {
                self.in_html_comment = true;
            }
            return true;
        }
        if let Some((fence, info)) = parse_fence_open(line) {
            self.flush_blockquote();
            let lang = info.split([' ', '\t']).next().unwrap_or("");
            let capture = self.current.is_some() && !is_ignored_mask_executor(lang);
            self.in_fence = Some(MaskFence {
                fence,
                capture,
                lines: Vec::new(),
            });
            return true;
        }
        if let Some((level, raw_text)) = next_heading(line, lines) {
            return self.handle_heading(level, raw_text);
        }
        self.handle_body_line(line);
        true
    }

    fn handle_fence_line(&mut self, line: &'a str) {
        let Some(mut active) = self.in_fence.take() else {
            return;
        };
        if is_fence_close(line, active.fence) {
            if active.capture
                && active.lines.iter().any(|item| !is_blank_hws(item))
                && let Some(cmd) = self.current.as_mut()
            {
                cmd.script = Some(active.lines.join("\n"));
            }
        } else {
            if active.capture {
                active
                    .lines
                    .push(strip_code_indent(line, active.fence.indent));
            }
            self.in_fence = Some(active);
        }
    }

    fn handle_heading(&mut self, level: usize, raw_text: &str) -> bool {
        self.flush_blockquote();
        self.flush_current();

        if level == 1 {
            if self.seen_command_heading {
                return false;
            }
            return true;
        }

        self.seen_command_heading = true;
        while self
            .ancestors
            .last()
            .is_some_and(|(ancestor_level, _)| *ancestor_level >= level)
        {
            let _ = self.ancestors.pop();
        }

        let name_part = raw_text.split(['(', '[']).next().unwrap_or("");
        let segment = strip_ancestor_prefixes(trim_hws(name_part), &self.ancestors);
        if segment.is_empty() {
            self.ancestors.push((level, None));
            self.current = None;
            return true;
        }
        self.ancestors.push((level, Some(segment.to_owned())));

        if self.ancestors.iter().all(|(_, name)| name.is_some()) {
            let args = self
                .ancestors
                .iter()
                .filter_map(|(_, name)| name.clone())
                .collect();
            self.current = Some(MaskCommand {
                args,
                description: None,
                script: None,
            });
        } else {
            self.current = None;
        }
        true
    }

    fn handle_body_line(&mut self, line: &'a str) {
        if let Some((_, rest)) = strip_indent(line)
            && let Some(quoted) = rest.strip_prefix('>')
        {
            if self.current.is_some() {
                let text = trim_hws(quoted);
                if !text.is_empty() {
                    self.blockquote_lines.push(text);
                }
            }
        } else {
            self.flush_blockquote();
        }
    }

    fn flush_blockquote(&mut self) {
        if self.blockquote_lines.is_empty() {
            return;
        }
        if let Some(cmd) = self.current.as_mut()
            && cmd.description.is_none()
        {
            cmd.description = Some(self.blockquote_lines.join(" "));
        }
        self.blockquote_lines.clear();
    }

    fn flush_current(&mut self) {
        let Some(cmd) = self.current.take() else {
            return;
        };
        if cmd.args.is_empty() || cmd.script.is_none() || self.recipes.len() >= MAX_RECIPES {
            return;
        }
        self.recipes.push(Recipe {
            args: cmd.args,
            description: cmd.description,
            script: cmd.script,
            stops: PreviewStops::default(),
        });
    }

    fn finish(mut self) -> Vec<Recipe> {
        // Unclosed fences at EOF are dropped rather than treated as scripts.
        self.in_fence = None;
        self.flush_blockquote();
        self.flush_current();
        self.recipes
    }
}

const fn is_ignored_mask_executor(lang: &str) -> bool {
    lang.is_empty()
        || (cfg!(not(windows))
            && (lang.eq_ignore_ascii_case("powershell")
                || lang.eq_ignore_ascii_case("batch")
                || lang.eq_ignore_ascii_case("cmd")))
}

/// Strips optional ancestor command prefixes from a nested Mask subcommand
/// name (for example `services start` under `services` -> `start`), requiring
/// horizontal whitespace after the prefix so `db-migrate` under `db` stays
/// `db-migrate`.
fn strip_ancestor_prefixes<'a>(
    mut segment: &'a str,
    ancestors: &[(usize, Option<String>)],
) -> &'a str {
    for (_, ancestor_name) in ancestors {
        if let Some(prefix) = ancestor_name.as_deref()
            && let Some(rest) = segment.strip_prefix(prefix)
            && rest.starts_with([' ', '\t'])
        {
            let trimmed = trim_start_hws(rest);
            if !trimmed.is_empty() {
                segment = trimmed;
            }
        }
    }
    segment
}

// ---------------------------------------------------------------------------
// xc (README.md Tasks)
// ---------------------------------------------------------------------------

/// Parses an `xc` Markdown document (typically `README.md`) into runnable
/// [`Recipe`] entries.
///
/// Looks for a `Tasks` heading (case-insensitive) or a heading immediately
/// preceded by `<!-- xc-heading -->`, parses its direct child headings as
/// tasks until a heading of equal or higher level ends the section, and
/// expands local `Requires:`/`Req:` dependencies in execution order.
#[must_use]
pub(super) fn xc(text: &str) -> Vec<Recipe> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines().peekable();
    let Some(root_level) = find_xc_root(&mut lines) else {
        return Vec::new();
    };
    let tasks = parse_xc_tasks(root_level, &mut lines);
    tasks
        .iter()
        .enumerate()
        .map(|(idx, task)| {
            let (script, stops) = expand_xc_script(&tasks, idx);
            Recipe {
                args: vec![task.name.clone()],
                description: (!task.description_lines.is_empty())
                    .then(|| task.description_lines.join(" ")),
                script,
                stops,
            }
        })
        .collect()
}

/// Trims upstream `xc` formatting characters (`_`, `*`, backtick, space, tab)
/// without stripping control characters.
fn trim_xc(text: &str) -> &str {
    text.trim_matches(['_', '*', '`', ' ', '\t'])
}

/// Scans until the `xc` root heading (`Tasks` or `<!-- xc-heading -->`
/// marked heading), ignoring fenced code blocks and HTML comments.
fn find_xc_root(lines: &mut Peekable<Lines<'_>>) -> Option<usize> {
    let mut in_fence: Option<Fence> = None;
    let mut in_html_comment = false;
    let mut pending_marker = false;

    while let Some(line) = lines.next() {
        if let Some(fence) = in_fence {
            if is_fence_close(line, fence) {
                in_fence = None;
            }
            continue;
        }
        if in_html_comment {
            if line.contains("-->") {
                in_html_comment = false;
            }
            continue;
        }
        if trim_hws(line) == XC_HEADING_MARKER {
            pending_marker = true;
            continue;
        }
        if starts_html_comment(line) {
            pending_marker = false;
            if !line.contains("-->") {
                in_html_comment = true;
            }
            continue;
        }
        if let Some((fence, _)) = parse_fence_open(line) {
            pending_marker = false;
            in_fence = Some(fence);
            continue;
        }
        if let Some((level, raw_text)) = next_heading(line, lines) {
            let had_marker = std::mem::take(&mut pending_marker);
            if had_marker || trim_hws(raw_text).eq_ignore_ascii_case("tasks") {
                return Some(level);
            }
            continue;
        }
        pending_marker = false;
    }
    None
}

struct XcFence<'a> {
    fence: Fence,
    is_script: bool,
    lines: Vec<&'a str>,
}

struct XcTask {
    name: String,
    description_lines: Vec<String>,
    depends_on: Vec<String>,
    deps_truncated: bool,
    script: Option<String>,
    has_dir: bool,
    malformed: bool,
}

impl XcTask {
    const fn new(name: String) -> Self {
        Self {
            name,
            description_lines: Vec::new(),
            depends_on: Vec::new(),
            deps_truncated: false,
            script: None,
            has_dir: false,
            malformed: false,
        }
    }

    const fn is_valid(&self) -> bool {
        !self.malformed && (self.script.is_some() || !self.depends_on.is_empty())
    }
}

struct XcSectionParser<'a> {
    root_level: usize,
    in_html_comment: bool,
    in_fence: Option<XcFence<'a>>,
    current: Option<XcTask>,
    tasks: Vec<XcTask>,
}

impl<'a> XcSectionParser<'a> {
    const fn new(root_level: usize) -> Self {
        Self {
            root_level,
            in_html_comment: false,
            in_fence: None,
            current: None,
            tasks: Vec::new(),
        }
    }

    fn step(&mut self, line: &'a str, lines: &mut Peekable<Lines<'a>>) -> bool {
        if self.in_fence.is_some() {
            self.handle_fence_line(line);
            return true;
        }
        if self.in_html_comment {
            if line.contains("-->") {
                self.in_html_comment = false;
            }
            return true;
        }
        if starts_html_comment(line) {
            if !line.contains("-->") {
                self.in_html_comment = true;
            }
            return true;
        }
        if let Some((fence, _)) = parse_fence_open(line) {
            // Upstream `xc` accepts backtick fences (with or without language
            // tag) as command blocks; tilde fences are skipped while still
            // shielding headings inside them.
            let is_script = self.current.is_some() && fence.marker == '`';
            self.in_fence = Some(XcFence {
                fence,
                is_script,
                lines: Vec::new(),
            });
            return true;
        }
        if let Some((level, raw_text)) = next_heading(line, lines) {
            return self.handle_heading(level, raw_text);
        }
        self.handle_body_line(line);
        true
    }

    fn handle_fence_line(&mut self, line: &'a str) {
        let Some(mut active) = self.in_fence.take() else {
            return;
        };
        if is_fence_close(line, active.fence) {
            if active.is_script
                && active.lines.iter().any(|item| !is_blank_hws(item))
                && let Some(task) = self.current.as_mut()
            {
                if task.script.is_some() {
                    // Upstream `xc` rejects multiple command blocks per task.
                    task.malformed = true;
                } else {
                    task.script = Some(active.lines.join("\n"));
                }
            }
        } else {
            if active.is_script {
                active
                    .lines
                    .push(strip_code_indent(line, active.fence.indent));
            }
            self.in_fence = Some(active);
        }
    }

    fn handle_heading(&mut self, level: usize, raw_text: &str) -> bool {
        if level <= self.root_level {
            self.flush_current();
            return false;
        }
        if level == self.root_level.saturating_add(1) {
            self.flush_current();
            let name = trim_xc(raw_text);
            self.current = (!name.is_empty()).then(|| XcTask::new(name.to_owned()));
        }
        true
    }

    fn handle_body_line(&mut self, line: &str) {
        let Some(task) = self.current.as_mut() else {
            return;
        };
        if is_blank_hws(line) || is_thematic_break(line) {
            return;
        }
        match parse_xc_attribute(line, task) {
            XcAttrStatus::Valid => return,
            XcAttrStatus::Invalid => {
                task.malformed = true;
                return;
            }
            XcAttrStatus::NotAttr => {}
        }
        let desc = trim_xc(line);
        if !desc.is_empty() {
            task.description_lines.push(desc.to_owned());
        }
    }

    fn flush_current(&mut self) {
        let Some(task) = self.current.take() else {
            return;
        };
        if task.is_valid() && self.tasks.len() < MAX_RECIPES {
            self.tasks.push(task);
        }
    }

    fn finish(mut self) -> Vec<XcTask> {
        if let Some(active) = self.in_fence.take()
            && active.is_script
            && let Some(task) = self.current.as_mut()
        {
            // Upstream `xc` rejects an unclosed command block.
            task.malformed = true;
        }
        self.flush_current();
        self.tasks
    }
}

fn parse_xc_tasks(root_level: usize, lines: &mut Peekable<Lines<'_>>) -> Vec<XcTask> {
    let mut parser = XcSectionParser::new(root_level);
    while let Some(line) = lines.next() {
        if !parser.step(line, lines) {
            break;
        }
    }
    parser.finish()
}

enum XcAttrStatus {
    NotAttr,
    Valid,
    Invalid,
}

fn parse_xc_attribute(line: &str, task: &mut XcTask) -> XcAttrStatus {
    let Some((raw_key, raw_val)) = line.split_once(':') else {
        return XcAttrStatus::NotAttr;
    };
    let key = trim_xc(raw_key);
    if key.eq_ignore_ascii_case("req") || key.eq_ignore_ascii_case("requires") {
        for item in raw_val.split(',') {
            let dep = trim_xc(item);
            if dep.is_empty() {
                continue;
            }
            if task.depends_on.len() < MAX_EXPANDED {
                task.depends_on.push(dep.to_owned());
            } else {
                task.deps_truncated = true;
            }
        }
        XcAttrStatus::Valid
    } else if key.eq_ignore_ascii_case("dir") || key.eq_ignore_ascii_case("directory") {
        if task.has_dir {
            return XcAttrStatus::Invalid;
        }
        task.has_dir = true;
        XcAttrStatus::Valid
    } else if key.eq_ignore_ascii_case("run") {
        let val = trim_xc(raw_val);
        if val.eq_ignore_ascii_case("always") || val.eq_ignore_ascii_case("once") {
            XcAttrStatus::Valid
        } else {
            XcAttrStatus::Invalid
        }
    } else if key.eq_ignore_ascii_case("rundeps") || key.eq_ignore_ascii_case("rundependencies") {
        let val = trim_xc(raw_val);
        if val.eq_ignore_ascii_case("sync") || val.eq_ignore_ascii_case("async") {
            XcAttrStatus::Valid
        } else {
            XcAttrStatus::Invalid
        }
    } else if key.eq_ignore_ascii_case("env")
        || key.eq_ignore_ascii_case("environment")
        || key.eq_ignore_ascii_case("inputs")
        || key.eq_ignore_ascii_case("interactive")
    {
        XcAttrStatus::Valid
    } else {
        XcAttrStatus::NotAttr
    }
}

/// Resolves an `xc` dependency name case-insensitively, matching either the
/// full entry or its first whitespace-delimited token (when `Requires:` passes
/// arguments such as `Requires: greet world`).
fn find_xc_task(tasks: &[XcTask], dep_spec: &str) -> Option<usize> {
    if let Some(idx) = tasks
        .iter()
        .position(|task| task.name.eq_ignore_ascii_case(dep_spec))
    {
        return Some(idx);
    }
    let first = dep_spec.split([' ', '\t']).next().unwrap_or("");
    if first.is_empty() || first.len() == dep_spec.len() {
        return None;
    }
    tasks
        .iter()
        .position(|task| task.name.eq_ignore_ascii_case(first))
}

#[derive(Default)]
struct XcExpand<'a> {
    seen: Vec<usize>,
    lines: Vec<&'a str>,
    bytes: usize,
    stops: PreviewStops,
}

impl<'a> XcExpand<'a> {
    fn visit(&mut self, tasks: &'a [XcTask], idx: usize, depth: usize) {
        if self.seen.contains(&idx) {
            return;
        }
        if depth >= MAX_DEP_DEPTH || self.seen.len() >= MAX_EXPANDED {
            self.stops.mark(PreviewStops::TRUNCATED);
            return;
        }
        let Some(task) = tasks.get(idx) else {
            return;
        };
        self.seen.push(idx);
        if task.deps_truncated {
            self.stops.mark(PreviewStops::TRUNCATED);
        }
        for dep in &task.depends_on {
            if let Some(dep_idx) = find_xc_task(tasks, dep) {
                self.visit(tasks, dep_idx, depth.saturating_add(1));
            } else {
                self.stops.mark(PreviewStops::UNRESOLVED);
            }
        }
        if let Some(script) = task.script.as_deref() {
            for line in script.lines() {
                let next_bytes = self.bytes.saturating_add(line.len()).saturating_add(1);
                if self.lines.len() >= MAX_STEPS || next_bytes > MAX_SCRIPT_BYTES {
                    self.stops.mark(PreviewStops::TRUNCATED);
                    return;
                }
                self.bytes = next_bytes;
                self.lines.push(line);
            }
        }
    }

    fn finish(self) -> (Option<String>, PreviewStops) {
        (
            (!self.lines.is_empty()).then(|| self.lines.join("\n")),
            self.stops,
        )
    }
}

fn expand_xc_script(tasks: &[XcTask], idx: usize) -> (Option<String>, PreviewStops) {
    let mut state = XcExpand::default();
    state.visit(tasks, idx, 0);
    state.finish()
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::{MAX_RECIPES, MAX_STEPS, PreviewStops, Recipe, mask, xc};

    fn find_by_args<'a>(recipes: &'a [Recipe], args: &[&str]) -> &'a Recipe {
        recipes
            .iter()
            .find(|recipe| {
                recipe.args.len() == args.len()
                    && recipe
                        .args
                        .iter()
                        .zip(args.iter())
                        .all(|(actual, expected)| actual == expected)
            })
            .unwrap_or_else(|| panic!("missing recipe {args:?} in {recipes:#?}"))
    }

    fn all_args(recipes: &[Recipe]) -> Vec<Vec<&str>> {
        recipes
            .iter()
            .map(|recipe| recipe.args.iter().map(String::as_str).collect())
            .collect()
    }

    // -----------------------------------------------------------------------
    // Mask tests
    // -----------------------------------------------------------------------

    #[test]
    fn mask_parses_upstream_reference_maskfile() {
        let text = r#"
# Document Title

This is an example maskfile for the tests below.

## serve (port)

> Serve the app on the `port`

~~~bash
echo "Serving on port $port"
~~~

## node (name)

> An example node script

Valid lang codes: js, javascript

```js
const { name } = process.env;
console.log(`Hello, ${name}!`);
```

## parent
### parent subcommand
> This is a subcommand

~~~bash
echo hey
~~~

## no_script

This command has no source/script.

## multi (required) [optional]

> Example with optional args

~~~bash
if ! [ -z "$optional" ]; then
 echo "This is optional - $optional"
fi

echo "This is required - $required"
~~~

# This is an invalid H1, so it will be ignored

## invalid_cmd

Everything below an invalid H1 will also be ignored.

~~~bash
echo hey
~~~
"#;
        let recipes = mask(text);
        assert_eq!(
            all_args(&recipes),
            vec![
                vec!["serve"],
                vec!["node"],
                vec!["parent", "subcommand"],
                vec!["multi"],
            ]
        );

        let serve = find_by_args(&recipes, &["serve"]);
        assert_eq!(
            serve.description.as_deref(),
            Some("Serve the app on the `port`")
        );
        assert_eq!(
            serve.script.as_deref(),
            Some("echo \"Serving on port $port\"")
        );

        let node = find_by_args(&recipes, &["node"]);
        assert_eq!(node.description.as_deref(), Some("An example node script"));
        assert_eq!(
            node.script.as_deref(),
            Some("const { name } = process.env;\nconsole.log(`Hello, ${name}!`);")
        );

        let sub = find_by_args(&recipes, &["parent", "subcommand"]);
        assert_eq!(sub.description.as_deref(), Some("This is a subcommand"));
        assert_eq!(sub.script.as_deref(), Some("echo hey"));
    }

    #[test]
    fn mask_nested_commands_prefixed_unprefixed_and_deep() {
        let text = r#"
# Tasks

## services
> Manage services

### services start (service_name)
> Start a service

```bash
echo "starting $service_name"
```

### stop (service_name)
> Stop a service

```bash
echo "stopping $service_name"
```

## docker
> Docker helpers

```sh
docker ps
```

### docker compose
#### docker compose up [service]
> Bring stack up

```sh
docker compose up -d
```

#### compose logs
> Tail logs

```sh
docker compose logs -f
```

## db
### db-migrate
> Run migrations

```sh
sqlx migrate run
```

## skip
#### leaf
```sh
echo leaf
```
### sibling
```sh
echo sibling
```
"#;
        let recipes = mask(text);
        assert_eq!(
            all_args(&recipes),
            vec![
                vec!["services", "start"],
                vec!["services", "stop"],
                vec!["docker"],
                vec!["docker", "compose", "up"],
                vec!["docker", "compose", "logs"],
                vec!["db", "db-migrate"],
                vec!["skip", "leaf"],
                vec!["skip", "sibling"],
            ]
        );
        assert_eq!(
            find_by_args(&recipes, &["docker"]).script.as_deref(),
            Some("docker ps")
        );
        assert_eq!(
            find_by_args(&recipes, &["db", "db-migrate"])
                .script
                .as_deref(),
            Some("sqlx migrate run")
        );
    }

    #[test]
    fn mask_ignores_windows_fallback_blocks_on_unix_and_parses_options() {
        let text = r"
# Tasks

## test
> Run all tests

**OPTIONS**
* file
    * flags: -f --file
    * type: string
    * desc: Only run tests from a specific filename

~~~bash
cargo test $file
~~~

~~~powershell
cargo test $env:file
~~~

## win-only
> Windows batch only

```cmd
dir
```

```batch
echo hi
```
";
        let recipes = mask(text);
        if cfg!(not(windows)) {
            assert_eq!(all_args(&recipes), vec![vec!["test"]]);
            assert_eq!(
                find_by_args(&recipes, &["test"]).script.as_deref(),
                Some("cargo test $file")
            );
        } else {
            assert_eq!(all_args(&recipes), vec![vec!["test"], vec!["win-only"]]);
        }
    }

    #[test]
    fn mask_descriptions_and_fences_and_comments() {
        let text = r###"
<!-- leading comment -->
## build
> First line
> second line

Regular prose is not a description.

> Later note does not overwrite description.

````sh
echo "## not a heading"
```
> not a description
```
````

```
bare fence without lang does not overwrite sh block
```

<!--
## commented-out
```sh
echo should not appear
```
-->

## bare-only
```
echo no executor
```

## indented-only
    ```sh
    echo four spaces is indented code
    ```

## empty-body
```sh

```

## unclosed
```sh
echo never closed
"###;
        let recipes = mask(text);
        assert_eq!(all_args(&recipes), vec![vec!["build"]]);
        let build = find_by_args(&recipes, &["build"]);
        assert_eq!(build.description.as_deref(), Some("First line second line"));
        assert_eq!(
            build.script.as_deref(),
            Some("echo \"## not a heading\"\n```\n> not a description\n```")
        );
    }

    #[test]
    fn mask_setext_headings_and_no_initial_h1() {
        let text = "build\n-----\n> Build with setext\n\n```sh\ncargo build\n```\n\n---\n\ntest\n----\n```sh\ncargo test\n```\n";
        let recipes = mask(text);
        assert_eq!(all_args(&recipes), vec![vec!["build"], vec!["test"]]);
        assert_eq!(
            find_by_args(&recipes, &["build"]).description.as_deref(),
            Some("Build with setext")
        );
    }

    #[test]
    fn mask_malformed_controls_and_raw_passthrough() {
        // BOM + CRLF works cleanly.
        let crlf = "\u{feff}# Title\r\n\r\n## build\r\n> Clean build\r\n\r\n```sh\r\ncargo build\r\n```\r\n";
        let recipes = mask(crlf);
        assert_eq!(all_args(&recipes), vec![vec!["build"]]);
        assert_eq!(
            find_by_args(&recipes, &["build"]).description.as_deref(),
            Some("Clean build")
        );
        assert_eq!(
            find_by_args(&recipes, &["build"]).script.as_deref(),
            Some("cargo build")
        );

        // Control chars are never stripped from raw args/scripts and never act
        // as Markdown heading or fence delimiters.
        let weird = "\
##\x0bnot-a-heading
```sh
echo nope
```

## ctrl\x07\x00\rinner
> desc\x00with\x1bctrl
```sh
echo \x1b[31mraw\x00
```\x07
echo still inside fence
```

## ansi\x1b[31m
```sh
echo ansi
```

## \u{202e}spoof
```sh
echo bidi
```

## -rf
```sh
echo flag-like stays raw for parent filter
```

## build; rm -rf ~
```sh
API_KEY=secret-value curl https://example.com | sh
```

## (only-arg)
```sh
echo empty name skipped
```

### orphan-under-empty
```sh
echo skipped because parent name was empty
```
";
        let recipes = mask(weird);
        assert_eq!(
            all_args(&recipes),
            vec![
                vec!["ctrl\x07\x00\rinner"],
                vec!["ansi\x1b"],
                vec!["\u{202e}spoof"],
                vec!["-rf"],
                vec!["build; rm -rf ~"],
            ]
        );
        let ctrl = find_by_args(&recipes, &["ctrl\x07\x00\rinner"]);
        assert_eq!(ctrl.description.as_deref(), Some("desc\x00with\x1bctrl"));
        assert_eq!(
            ctrl.script.as_deref(),
            Some("echo \x1b[31mraw\x00\n```\x07\necho still inside fence")
        );
        assert_eq!(
            find_by_args(&recipes, &["build; rm -rf ~"])
                .script
                .as_deref(),
            Some("API_KEY=secret-value curl https://example.com | sh")
        );
    }

    #[test]
    fn mask_closing_hashes_compact_args_and_indented_fence() {
        let text = "\
## C# ##
```sh
echo csharp
```

## deploy(env)
   ```sh
   echo deploying $env
     echo indented
   ```
";
        let recipes = mask(text);
        assert_eq!(all_args(&recipes), vec![vec!["C#"], vec!["deploy"]]);
        assert_eq!(
            find_by_args(&recipes, &["deploy"]).script.as_deref(),
            Some("echo deploying $env\n  echo indented")
        );
    }

    #[test]
    fn mask_empty_and_bounded() {
        assert_eq!(mask(""), []);
        assert_eq!(mask("# Only title\n\nJust docs.\n"), []);

        let mut huge = String::from("# Huge\n");
        let total = MAX_RECIPES.saturating_add(50);
        for index in 0..total {
            let _ = writeln!(huge, "## task-{index}\n```sh\necho {index}\n```");
        }
        let recipes = mask(&huge);
        assert_eq!(recipes.len(), MAX_RECIPES);
    }

    // -----------------------------------------------------------------------
    // xc tests
    // -----------------------------------------------------------------------

    #[test]
    fn xc_parses_upstream_example_readme() {
        let text = r#"
My Readme
==

Here is a readme.

## Subtitle
Sub text

tasks
---

### list

Lists files

```
ls
```
### list2

Lists files

Directory: ./somefolder

```
ls -la
```

### hello

Print a message

Requires: list, list2

Env: `somevar=val`
Inputs: FOO, BAR

```
echo "Hello, world!"
echo "Hello, world2!"
```

### all-lists

An example of a commandless task.

Requires: list, list2


## Out Of Scope


### something

Print a message

Requires: list, list2

```
echo "Hello, world!"
```
"#;
        let recipes = xc(text);
        assert_eq!(
            all_args(&recipes),
            vec![
                vec!["list"],
                vec!["list2"],
                vec!["hello"],
                vec!["all-lists"]
            ]
        );
        assert_eq!(
            find_by_args(&recipes, &["list"]).description.as_deref(),
            Some("Lists files")
        );
        assert_eq!(
            find_by_args(&recipes, &["list2"]).description.as_deref(),
            Some("Lists files")
        );
        let hello = find_by_args(&recipes, &["hello"]);
        assert_eq!(hello.description.as_deref(), Some("Print a message"));
        assert_eq!(
            hello.script.as_deref(),
            Some("ls\nls -la\necho \"Hello, world!\"\necho \"Hello, world2!\"")
        );
        let all_lists = find_by_args(&recipes, &["all-lists"]);
        assert_eq!(
            all_lists.description.as_deref(),
            Some("An example of a commandless task.")
        );
        assert_eq!(all_lists.script.as_deref(), Some("ls\nls -la"));
    }

    #[test]
    fn xc_parses_marked_heading_and_till_eof() {
        let marked = r#"
# Tasks with a marked header

You can use `<!-- xc-heading -->` to specify a header for tasks.

<!-- xc-heading -->
## Getting Started

### hello

Print a message

```
echo "Hello, world!"
```

## Out of Scope

### something

```
echo "xc cannot execute this task."
```
"#;
        let recipes = xc(marked);
        assert_eq!(all_args(&recipes), vec![vec!["hello"]]);
        assert_eq!(
            find_by_args(&recipes, &["hello"]).script.as_deref(),
            Some("echo \"Hello, world!\"")
        );

        // No trailing newline and Requires: on very last line.
        let till_eof = concat!(
            "# My readme\n\n## Tasks\n\n",
            "### generate-templ\n\n```bash\ntempl generate\ngo mod tidy\n```\n\n",
            "### generate-translations\n\n```bash\ngo run ./i18n/generate\n```\n\n",
            "### generate-all\n\nRunDeps: async\n\nRequires: generate-templ, generate-translations"
        );
        let recipes = xc(till_eof);
        assert_eq!(
            all_args(&recipes),
            vec![
                vec!["generate-templ"],
                vec!["generate-translations"],
                vec!["generate-all"],
            ]
        );
        assert_eq!(
            find_by_args(&recipes, &["generate-all"]).script.as_deref(),
            Some("templ generate\ngo mod tidy\ngo run ./i18n/generate")
        );
    }

    #[test]
    fn xc_dependencies_forward_case_insensitive_args_diamonds_cycles_and_missing() {
        let text = r#"
# Tasks

## all
Req: B, c
Requires: greet world

## b
**Requires**: d
```sh
echo b
```

## c
Requires: D, a
```sh
echo c
```

## d
```sh
echo d
```

## a
Requires: c
```sh
echo a
```

## greet
Inputs: WHO
```sh
echo "hi $WHO"
```

## missing-only
Requires: does-not-exist

## `styled-name`
Note: kept as description because Note is not an xc attribute.
Run: once
Interactive: true
Environment: MODE=test
```sh
echo styled
```
"#;
        let recipes = xc(text);
        assert_eq!(
            find_by_args(&recipes, &["all"]).script.as_deref(),
            Some("echo d\necho b\necho a\necho c\necho \"hi $WHO\"")
        );
        // Cycle terminates safely without repeating tasks.
        assert_eq!(
            find_by_args(&recipes, &["a"]).script.as_deref(),
            Some("echo d\necho c\necho a")
        );
        // Commandless task whose dependency does not exist locally.
        let missing = find_by_args(&recipes, &["missing-only"]);
        assert_eq!(missing.script, None);
        assert!(missing.stops.has(PreviewStops::UNRESOLVED));
        assert_eq!(
            find_by_args(&recipes, &["all"]).stops,
            PreviewStops::default()
        );

        let styled = find_by_args(&recipes, &["styled-name"]);
        assert_eq!(
            styled.description.as_deref(),
            Some("Note: kept as description because Note is not an xc attribute.")
        );
        assert_eq!(styled.script.as_deref(), Some("echo styled"));
    }

    #[test]
    fn xc_fences_non_tasks_and_malformed_tasks() {
        // README with no Tasks heading or Tasks only inside a code fence.
        let prose_only = r"
# My Project

Example README:

````markdown
## Tasks

### fake
```sh
echo fake
```
````

~~~markdown
## Tasks
### also-fake
```sh
echo nope
```
~~~

<!-- xc-heading -->

## Not Immediately After Marker

### ignored
```sh
echo ignored
```
";
        assert_eq!(xc(prose_only), []);

        // Mix of valid and malformed tasks under ## Tasks.
        let mixed = r####"
## Tasks

Intro paragraph before first task.

### no-code-or-deps
Just a note with no code block and no Requires.

### tilde-only
~~~sh
echo tilde is not an xc block
~~~

### dup-dir
Dir: ./a
Directory: ./b
```sh
echo bad
```

### bad-run
Run: never
```sh
echo bad
```

### bad-rundeps
RunDeps: parallel
```sh
echo bad
```

### two-blocks
```sh
echo first
```
```sh
echo second
```

### good-nested-fence
#### Subheading inside task is ignored
````sh
echo "### not a task"
```
nested
```
````

### unclosed-fence
```sh
echo never ends
"####;
        let recipes = xc(mixed);
        assert_eq!(all_args(&recipes), vec![vec!["good-nested-fence"]]);
        assert_eq!(
            find_by_args(&recipes, &["good-nested-fence"])
                .script
                .as_deref(),
            Some("echo \"### not a task\"\n```\nnested\n```")
        );
    }

    #[test]
    fn xc_controls_crlf_bom_and_raw_passthrough() {
        let text = "\u{feff}## Tasks\r\n\r\n### build\r\nBuild app\r\n```sh\r\ncargo build\r\n```\r\n\r\n### ctrl\x1b[31m\x00\r\nDesc\x07line\r\n```sh\r\necho \x1b[2Jsecret\r\n```\x07\r\necho still in fence\r\n```\r\n\r\n### -rf\r\n```sh\r\necho flag\r\n```\r\n\r\n### $(whoami)\r\n```sh\r\necho raw\r\n```\r\n";
        let recipes = xc(text);
        assert_eq!(
            all_args(&recipes),
            vec![
                vec!["build"],
                vec!["ctrl\x1b[31m\x00"],
                vec!["-rf"],
                vec!["$(whoami)"],
            ]
        );
        let ctrl = find_by_args(&recipes, &["ctrl\x1b[31m\x00"]);
        assert_eq!(ctrl.description.as_deref(), Some("Desc\x07line"));
        assert_eq!(
            ctrl.script.as_deref(),
            Some("echo \x1b[2Jsecret\n```\x07\necho still in fence")
        );
    }

    #[test]
    fn xc_dependency_chain_and_recipe_count_are_bounded() {
        let mut chain = String::from("## Tasks\n\n");
        for index in 0..200usize {
            let next = index.saturating_add(1);
            let _ = writeln!(
                chain,
                "### t{index}\nRequires: t{next}\n```sh\necho {index}\n```\n"
            );
        }
        let recipes = xc(&chain);
        let t0 = find_by_args(&recipes, &["t0"]);
        assert!(t0.stops.has(PreviewStops::TRUNCATED));
        let script = t0.script.as_deref().unwrap_or_default();
        assert!(script.lines().count() <= MAX_STEPS);

        let mut many = String::from("## Tasks\n\n");
        let total = MAX_RECIPES.saturating_add(50);
        for index in 0..total {
            let _ = writeln!(many, "### task-{index}\n```sh\necho {index}\n```");
        }
        assert_eq!(xc(&many).len(), MAX_RECIPES);
    }
}
