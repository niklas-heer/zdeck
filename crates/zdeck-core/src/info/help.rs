//! Parses a command's own `--help` output into subcommands, flags, and a summary.
//!
//! The host runs `<command> [subcommand...] --help` once per binary version (see
//! `SourceId::Discovery`) and hands the captured text to [`parse_help`]. Parsing
//! is pure and deterministic: it reads only its argument, never panics, and
//! bounds every list so hostile or enormous output cannot grow memory.
//!
//! # How the text is read
//!
//! 1. **Normalize.** ANSI/OSC escapes, backspace overstrike, carriage returns,
//!    and other control characters are removed; tabs become spaces.
//! 2. **Sections.** A column-0 line ending in `:` (`Options:`, `Basic Commands
//!    (Beginner):`, git's `These are common Git commands …:`) or written in
//!    capitals (`CORE COMMANDS`, `USAGE`) starts a section. Its words decide
//!    what the section holds: commands, flags, positionals, usage, a
//!    description, or nothing worth reading (examples, environment, see also).
//! 3. **Rows.** Inside a section, an indented line is a row: a left column of
//!    names or flag spellings, then a description after a gap of two or more
//!    spaces, or on the following, further indented lines. Only the first
//!    sentence of a description is kept.
//! 4. **Usage and summary.** The first line after `Usage:` becomes
//!    [`HelpSpec::usage`]; its placeholders seed [`HelpSpec::positionals`].
//!    The first prose sentence before the usage, or right after it, becomes
//!    [`HelpSpec::summary`]; version banners and usage-like lines are skipped.
//!
//! The heuristics prefer missing an item over inventing one: subcommand rows
//! whose left column holds ordinary words are treated as prose, and nothing in
//! example or environment sections is read.

mod normalize;
mod rows;
mod text;
mod usage;

use std::collections::{HashMap, HashSet};

use rows::{SubRow, parse_choice_set, parse_flag_row, parse_positional_row, parse_sub_row};
use text::{
    collapse, cut_wide_gap, description, first_sentence, indent_of, is_command_name,
    looks_like_banner, looks_like_usage, starts_flag, strip_prompt, truncate,
};

/// Most subcommands kept from one help text.
pub const MAX_SUBCOMMANDS: usize = 512;
/// Most flags kept from one help text.
pub const MAX_FLAGS: usize = 1024;
/// Most positional arguments kept from one help text.
pub const MAX_POSITIONALS: usize = 32;
/// Longest description kept, in bytes (cut on a character boundary).
pub const MAX_DESCRIPTION_BYTES: usize = 240;
/// Longest help text parsed, in bytes; the rest is ignored.
pub const MAX_HELP_BYTES: usize = 256 * 1024;

/// What one help text says about a command or subcommand.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HelpSpec {
    /// One-line summary of what the command does, if the text states one.
    pub summary: Option<String>,
    /// First usage line without the `Usage:` label, for example `agent [OPTIONS] [PROMPT]... [COMMAND]`.
    pub usage: Option<String>,
    /// Subcommands in the order the text lists them.
    pub subcommands: Vec<HelpSubcommand>,
    /// Flags in the order the text lists them.
    pub flags: Vec<HelpFlag>,
    /// Positional arguments in the order the text lists them.
    pub positionals: Vec<HelpPositional>,
}

impl HelpSpec {
    /// Whether the text yielded nothing useful.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.summary.is_none()
            && self.usage.is_none()
            && self.subcommands.is_empty()
            && self.flags.is_empty()
            && self.positionals.is_empty()
    }
}

/// A subcommand listed in a help text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HelpSubcommand {
    /// Name to type, for example `mcp`.
    pub name: String,
    /// Alternative names, for example `ah` for `agent-host`.
    pub aliases: Vec<String>,
    /// One-line description, if any.
    pub description: Option<String>,
}

/// A flag listed in a help text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HelpFlag {
    /// Short spelling such as `-m`.
    pub short: Option<String>,
    /// Long spelling such as `--model`.
    pub long: Option<String>,
    /// Value placeholder such as `<MODEL>`, if the flag takes one.
    pub arg: Option<String>,
    /// Whether the value is optional (`--resume [<ID>]`, `--color[=WHEN]`).
    pub arg_optional: bool,
    /// One-line description, if any.
    pub description: Option<String>,
}

/// A positional argument listed in a help text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HelpPositional {
    /// Placeholder name such as `PROMPT`.
    pub name: String,
    /// One-line description, if any.
    pub description: Option<String>,
    /// Whether it may be omitted.
    pub optional: bool,
    /// Whether it may repeat (`...`).
    pub repeatable: bool,
}

/// Parses captured `--help` output. Returns an empty spec for text it cannot read.
///
/// Reads at most [`MAX_HELP_BYTES`] of `text` and keeps at most
/// [`MAX_SUBCOMMANDS`], [`MAX_FLAGS`], and [`MAX_POSITIONALS`] entries.
///
/// ```
/// use zdeck_core::info::parse_help;
///
/// let spec = parse_help(
///     "Start the tool\n\nUsage: tool [OPTIONS] <FILE>\n\nCommands:\n  run  Run it\n\nOptions:\n  -v, --verbose  Talk more\n",
/// );
/// assert_eq!(spec.summary.as_deref(), Some("Start the tool"));
/// assert_eq!(spec.usage.as_deref(), Some("tool [OPTIONS] <FILE>"));
/// assert_eq!(spec.subcommands[0].name, "run");
/// assert_eq!(spec.flags[0].long.as_deref(), Some("--verbose"));
/// assert_eq!(spec.positionals[0].name, "FILE");
/// ```
#[must_use]
pub fn parse_help(text: &str) -> HelpSpec {
    let bounded = text
        .get(..text.floor_char_boundary(MAX_HELP_BYTES))
        .unwrap_or(text);
    let mut parser = Parser::default();
    for line in normalize::normalize(bounded) {
        parser.feed(&line);
    }
    parser.finish()
}

/// Longest usage line kept, in bytes.
const MAX_USAGE_BYTES: usize = 512;

/// Most raw text gathered for one description or summary before it is cut.
const MAX_GATHER_BYTES: usize = 1024;

/// What the current section of the help text holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Section {
    /// Text before the first header.
    #[default]
    Preamble,
    /// A `Usage:` section.
    Usage,
    /// Subcommand rows.
    Commands,
    /// Flag rows.
    Flags,
    /// Positional-argument rows.
    Positionals,
    /// A `DESCRIPTION` section (oclif, man-style): prose only.
    Description,
    /// A header the parser does not recognize: flag rows are still read.
    Unknown,
    /// Examples, environment, see also, and similar: nothing is read.
    Ignored,
}

/// Where the description of the row being read goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    /// Nowhere: the row was a duplicate, over a cap, or already described.
    Discard,
    /// `HelpSpec::flags[index]`.
    Flag(usize),
    /// `HelpSpec::subcommands[index]`.
    Subcommand(usize),
    /// The arguments-section row at `index`.
    Positional(usize),
}

/// The row whose description may continue on following lines.
#[derive(Debug, Clone)]
struct OpenRow {
    /// Where its description goes.
    target: Target,
    /// Column of the row's first character.
    indent: usize,
    /// Column where its description text starts, once known.
    desc_col: Option<usize>,
    /// Whether a blank line followed the row; later text is a new paragraph.
    after_blank: bool,
    /// Gathered description text.
    text: String,
}

impl OpenRow {
    /// Opens a row with its same-line description, if any.
    fn new(target: Target, indent: usize, desc_col: Option<usize>, desc: Option<&str>) -> Self {
        Self {
            target,
            indent,
            desc_col,
            after_blank: false,
            text: truncate(desc.unwrap_or(""), MAX_GATHER_BYTES).to_owned(),
        }
    }

    /// Appends a continuation line unless the first paragraph has ended.
    fn append(&mut self, line: &str) {
        if self.after_blank || self.text.len() >= MAX_GATHER_BYTES {
            return;
        }
        if !self.text.is_empty() {
            self.text.push(' ');
        }
        self.text.push_str(truncate(line, MAX_GATHER_BYTES));
    }
}

/// A prose paragraph that may become the summary.
#[derive(Debug, Clone)]
struct Paragraph {
    /// Gathered text.
    text: String,
    /// Whether its first line rules it out (a banner or a usage line).
    rejected: bool,
    /// Whether it came from a `DESCRIPTION` section (fallback summary).
    from_description: bool,
}

/// Usage-line state.
#[derive(Debug, Clone, Default)]
struct UsageState {
    /// First line after a `Usage:` label, and whether it was a two-column
    /// table row (npm's `Usage:` list) rather than a synopsis.
    explicit: Option<(String, bool)>,
    /// The first line of the text when it reads like a synopsis (systemctl, npm).
    implicit: Option<String>,
    /// The explicit synopsis with its wrapped continuation lines, for positionals.
    full: String,
    /// Whether the usage label has been consumed (a line taken or given up).
    taken: bool,
    /// Whether the lines right after the usage line are still being read.
    in_lines: bool,
    /// Whether an alternative form (`or: …`, another `prog …` line) was seen.
    alternate: bool,
}

/// Line-by-line help parser.
#[derive(Debug, Default)]
struct Parser {
    /// Subcommands and flags found so far.
    spec: HelpSpec,
    /// Subcommand name → index in `spec.subcommands`.
    subcommand_index: HashMap<String, usize>,
    /// Aliases declared by subcommand rows.
    alias_names: HashSet<String>,
    /// `(short, long)` spellings already recorded.
    flag_keys: HashSet<(Option<String>, Option<String>)>,
    /// Rows of arguments sections.
    argument_rows: Vec<HelpPositional>,
    /// Current section.
    section: Section,
    /// Description column of the current section's rows.
    section_col: Option<usize>,
    /// Row whose description may continue.
    open: Option<OpenRow>,
    /// Indent of an argparse choice-set row whose deeper rows are subcommands.
    choice_indent: Option<usize>,
    /// Names from that choice set not yet described by a deeper row.
    pending_choices: Vec<String>,
    /// Usage state.
    usage: UsageState,
    /// Whether any non-blank line has been seen.
    seen_content: bool,
    /// Prose paragraph being gathered.
    paragraph: Option<Paragraph>,
    /// Summary from the preamble or the usage section.
    summary: Option<String>,
    /// Summary from a `DESCRIPTION` section, used when nothing else is found.
    description_summary: Option<String>,
}

impl Parser {
    /// Reads one normalized line.
    fn feed(&mut self, raw: &str) {
        let (indent, text) = indent_of(raw);
        // Lines without letters or digits (rules, ASCII art) separate paragraphs.
        if !text.chars().any(char::is_alphanumeric) {
            self.blank();
            return;
        }
        let first_line = !self.seen_content;
        self.seen_content = true;
        if indent == 0
            && let Some((section, inline)) = header(text)
        {
            self.enter(section, inline);
            return;
        }
        if first_line && looks_like_usage(text) {
            self.usage.implicit = Some(clean_usage(text));
        }
        match self.section {
            Section::Ignored => {
                self.close_row();
                self.end_paragraph();
            }
            _ => self.content(indent, text),
        }
    }

    /// Handles a blank line.
    fn blank(&mut self) {
        if self.usage.taken {
            self.usage.in_lines = false;
        }
        if let Some(open) = &mut self.open {
            open.after_blank = true;
        }
        self.end_paragraph();
    }

    /// Starts a new section.
    fn enter(&mut self, section: Section, inline: &str) {
        self.close_row();
        self.end_paragraph();
        self.flush_choices();
        self.section = section;
        self.section_col = None;
        if section == Section::Usage {
            self.usage.in_lines = false;
            if !self.usage.taken && !inline.is_empty() {
                self.take_usage(inline);
            }
        }
    }

    /// Handles a non-blank line inside a readable section.
    fn content(&mut self, indent: usize, text: &str) {
        if self.section == Section::Usage && self.usage_line(indent, text) {
            return;
        }
        if let Some(open) = &mut self.open
            && indent > open.indent
            && open.desc_col.is_some_and(|col| indent >= col)
        {
            open.append(text);
            return;
        }
        if let Some(choice_indent) = self.choice_indent {
            if indent > choice_indent {
                self.close_row();
                if let Some(row) = parse_sub_row(text, indent, self.section_col) {
                    self.add_subcommands(row, indent);
                }
                return;
            }
            self.flush_choices();
        }
        if let Some(open) = &mut self.open
            && indent > open.indent
            && !starts_flag(text)
        {
            open.desc_col.get_or_insert(indent);
            open.append(text);
            return;
        }
        if self.row(indent, text) {
            return;
        }
        self.close_row();
        if matches!(
            self.section,
            Section::Preamble | Section::Usage | Section::Description
        ) {
            self.prose(text);
        }
    }

    /// Reads the usage line and its wrapped continuation lines. Returns whether
    /// the line was consumed.
    fn usage_line(&mut self, indent: usize, text: &str) -> bool {
        if !self.usage.taken {
            if starts_flag(text) {
                // Go's `Usage of prog:` is followed directly by flag rows.
                self.usage.taken = true;
                return false;
            }
            self.take_usage(text);
            return true;
        }
        if !self.usage.in_lines {
            return false;
        }
        if starts_flag(text) {
            self.usage.in_lines = false;
            return false;
        }
        if indent > 0 || text.starts_with("or:") {
            let program = self.usage.full.split_whitespace().next().unwrap_or("");
            let first = strip_prompt(text).split_whitespace().next().unwrap_or("");
            if text.starts_with("or:") || first == program {
                self.usage.alternate = true;
            }
            if !self.usage.alternate && self.usage.full.len() < MAX_GATHER_BYTES {
                self.usage.full.push(' ');
                self.usage.full.push_str(&collapse(text));
            }
            return true;
        }
        self.usage.in_lines = false;
        false
    }

    /// Records `text` as the explicit usage line.
    fn take_usage(&mut self, text: &str) {
        let (line, table) = text
            .find("  ")
            .and_then(|gap| text.get(..gap))
            .map_or((text, false), |left| (left, true));
        let usage = clean_usage(line);
        self.usage.taken = true;
        self.usage.in_lines = true;
        if usage.is_empty() {
            return;
        }
        self.usage.full.clone_from(&usage);
        self.usage.explicit = Some((usage, table));
    }

    /// Tries to read `text` as a row of the current section.
    fn row(&mut self, indent: usize, text: &str) -> bool {
        if text.starts_with('{')
            && let Some(names) = parse_choice_set(text)
        {
            self.close_row();
            self.flush_choices();
            self.pending_choices = names.into_iter().map(str::to_owned).collect();
            self.choice_indent = Some(indent);
            return true;
        }
        if (indent > 0 || self.section == Section::Flags)
            && let Some(row) = parse_flag_row(text, indent)
        {
            self.close_row();
            let target = self.add_flag(row.flag);
            self.open_row(target, indent, row.desc_col, row.desc);
            return true;
        }
        if indent == 0 {
            return false;
        }
        match self.section {
            Section::Commands => {
                let Some(row) = parse_sub_row(text, indent, self.section_col) else {
                    return false;
                };
                self.close_row();
                self.add_subcommands(row, indent);
                true
            }
            Section::Positionals => {
                let Some(row) = parse_positional_row(text, indent) else {
                    return false;
                };
                self.close_row();
                let target = self.add_argument_row(row.name, row.optional, row.repeatable);
                self.open_row(target, indent, row.desc_col, row.desc);
                true
            }
            _ => false,
        }
    }

    /// Opens a row and remembers the section's description column.
    fn open_row(
        &mut self,
        target: Target,
        indent: usize,
        desc_col: Option<usize>,
        desc: Option<&str>,
    ) {
        if desc_col.is_some() {
            self.section_col = desc_col;
        }
        self.open = Some(OpenRow::new(
            target,
            indent,
            desc_col.or(self.section_col),
            desc,
        ));
    }

    /// Records a flag unless it repeats one already seen.
    fn add_flag(&mut self, flag: HelpFlag) -> Target {
        if self.spec.flags.len() >= MAX_FLAGS
            || !self
                .flag_keys
                .insert((flag.short.clone(), flag.long.clone()))
        {
            return Target::Discard;
        }
        self.spec.flags.push(flag);
        Target::Flag(self.spec.flags.len().saturating_sub(1))
    }

    /// Records the subcommands of one commands row.
    fn add_subcommands(&mut self, row: SubRow<'_>, indent: usize) {
        match row {
            SubRow::Many(names) => {
                for name in names {
                    self.add_subcommand(name, &[]);
                }
            }
            SubRow::One {
                name,
                aliases,
                desc,
                desc_col,
            } => {
                let target = self.add_subcommand(name, &aliases);
                self.open_row(target, indent, desc_col, desc);
            }
        }
    }

    /// Records one subcommand, or merges aliases into an earlier row of the same name.
    fn add_subcommand(&mut self, name: &str, aliases: &[&str]) -> Target {
        for alias in aliases {
            self.alias_names.insert((*alias).to_owned());
        }
        if let Some(&index) = self.subcommand_index.get(name) {
            let Some(existing) = self.spec.subcommands.get_mut(index) else {
                return Target::Discard;
            };
            merge_aliases(&mut existing.aliases, aliases.iter().copied());
            return if existing.description.is_none() {
                Target::Subcommand(index)
            } else {
                Target::Discard
            };
        }
        if self.spec.subcommands.len() >= MAX_SUBCOMMANDS {
            return Target::Discard;
        }
        let index = self.spec.subcommands.len();
        let mut subcommand = HelpSubcommand {
            name: name.to_owned(),
            ..HelpSubcommand::default()
        };
        merge_aliases(&mut subcommand.aliases, aliases.iter().copied());
        self.spec.subcommands.push(subcommand);
        self.subcommand_index.insert(name.to_owned(), index);
        Target::Subcommand(index)
    }

    /// Records an arguments-section row.
    fn add_argument_row(&mut self, name: &str, optional: bool, repeatable: bool) -> Target {
        if let Some(index) = self
            .argument_rows
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(name))
        {
            return Target::Positional(index);
        }
        if self.argument_rows.len() >= MAX_POSITIONALS {
            return Target::Discard;
        }
        self.argument_rows.push(HelpPositional {
            name: name.to_owned(),
            description: None,
            optional,
            repeatable,
        });
        Target::Positional(self.argument_rows.len().saturating_sub(1))
    }

    /// Adds choice-set names that no deeper row described.
    fn flush_choices(&mut self) {
        self.choice_indent = None;
        for name in std::mem::take(&mut self.pending_choices) {
            if !self.subcommand_index.contains_key(&name) && !self.alias_names.contains(&name) {
                self.add_subcommand(&name, &[]);
            }
        }
    }

    /// Finishes the open row and stores its description.
    fn close_row(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        match open.target {
            Target::Discard => {}
            Target::Flag(index) => {
                if let Some(flag) = self.spec.flags.get_mut(index)
                    && flag.description.is_none()
                {
                    flag.description = description(&strip_flag_notes(&open.text));
                }
            }
            Target::Subcommand(index) => {
                let (text, aliases) = split_alias_note(&open.text);
                if let Some(subcommand) = self.spec.subcommands.get_mut(index) {
                    merge_aliases(&mut subcommand.aliases, aliases.iter().copied());
                    if subcommand.description.is_none() {
                        subcommand.description = description(&text);
                    }
                }
                for alias in aliases {
                    self.alias_names.insert(alias.to_owned());
                }
            }
            Target::Positional(index) => {
                if let Some(row) = self.argument_rows.get_mut(index)
                    && row.description.is_none()
                {
                    row.description = description(&open.text);
                }
            }
        }
    }

    /// Adds a prose line to the current paragraph.
    fn prose(&mut self, text: &str) {
        let line = cut_wide_gap(text);
        if let Some(paragraph) = &mut self.paragraph {
            if !paragraph.rejected && paragraph.text.len() < MAX_GATHER_BYTES {
                paragraph.text.push(' ');
                paragraph.text.push_str(truncate(line, MAX_GATHER_BYTES));
            }
            return;
        }
        self.paragraph = Some(Paragraph {
            text: truncate(line, MAX_GATHER_BYTES).to_owned(),
            rejected: looks_like_banner(line) || looks_like_usage(line) || starts_flag(line),
            from_description: self.section == Section::Description,
        });
    }

    /// Ends the current paragraph and keeps it as the summary if it qualifies.
    fn end_paragraph(&mut self) {
        let Some(paragraph) = self.paragraph.take() else {
            return;
        };
        let slot = if paragraph.from_description {
            &mut self.description_summary
        } else {
            &mut self.summary
        };
        if paragraph.rejected || slot.is_some() {
            return;
        }
        *slot = summary_sentence(&paragraph.text);
    }

    /// Assembles the final spec.
    fn finish(mut self) -> HelpSpec {
        self.close_row();
        self.end_paragraph();
        self.flush_choices();
        let explicit = self.usage.explicit.take();
        let (usage, synopsis) = match explicit {
            Some((line, false)) => {
                let full = std::mem::take(&mut self.usage.full);
                (Some(line), full)
            }
            other => {
                let usage = self
                    .usage
                    .implicit
                    .take()
                    .or_else(|| other.map(|(line, _)| line));
                let synopsis = usage.clone().unwrap_or_default();
                (usage, synopsis)
            }
        };
        let mut positionals = usage::usage_positionals(&synopsis);
        for row in self.argument_rows {
            if let Some(known) = positionals
                .iter_mut()
                .find(|p| p.name.eq_ignore_ascii_case(&row.name))
            {
                if known.description.is_none() {
                    known.description = row.description;
                }
            } else if positionals.len() < MAX_POSITIONALS {
                positionals.push(row);
            }
        }
        HelpSpec {
            summary: self.summary.or(self.description_summary),
            usage,
            subcommands: self.spec.subcommands,
            flags: self.spec.flags,
            positionals,
        }
    }
}

/// Adds aliases not already present, up to a small bound.
fn merge_aliases<'a>(into: &mut Vec<String>, aliases: impl Iterator<Item = &'a str>) {
    for alias in aliases {
        if into.len() >= 16 {
            return;
        }
        if !into.iter().any(|a| a == alias) {
            into.push(alias.to_owned());
        }
    }
}

/// Clap-style notes removed from flag descriptions; `[default: …]` is kept.
const FLAG_NOTES: [(&str, char); 4] = [
    ("[aliases:", ']'),
    ("[alias:", ']'),
    ("[env:", ']'),
    ("[possible values:", ']'),
];

/// Alias notes read from subcommand descriptions.
const ALIAS_NOTES: [(&str, char); 4] = [
    ("[aliases:", ']'),
    ("[alias:", ']'),
    ("(aliases:", ')'),
    ("(alias:", ')'),
];

/// Removes the first `marker … close` note from `text`, returning the rest of
/// the text and the note's contents.
fn take_note<'a>(text: &'a str, marker: &str, close: char) -> Option<(String, &'a str)> {
    let start = text.find(marker)?;
    let (before, rest) = text.split_at_checked(start)?;
    let inside = rest.get(marker.len()..)?;
    let end = inside.find(close)?;
    let (list, after) = inside.split_at_checked(end)?;
    let after = after.get(close.len_utf8()..).unwrap_or("");
    Some((
        format!("{} {}", before.trim_end(), after.trim_start()),
        list,
    ))
}

/// Removes a clap-style `[aliases: a, b]` or `(aliases: a)` note from a
/// subcommand description and returns the remaining text and the aliases.
fn split_alias_note(text: &str) -> (String, Vec<&str>) {
    for (marker, close) in ALIAS_NOTES {
        if let Some((rest, list)) = take_note(text, marker, close) {
            let aliases = list
                .split(',')
                .map(str::trim)
                .filter(|a| is_command_name(a))
                .collect();
            return (rest, aliases);
        }
    }
    (text.to_owned(), Vec::new())
}

/// Removes clap's `[env: …]`, `[possible values: …]`, and alias notes from a
/// flag description.
fn strip_flag_notes(text: &str) -> String {
    let mut out = text.to_owned();
    for (marker, close) in FLAG_NOTES {
        if let Some((rest, _)) = take_note(&out, marker, close) {
            out = rest;
        }
    }
    out
}

/// Cleans a usage line: drops a prompt marker and collapses whitespace.
fn clean_usage(text: &str) -> String {
    let collapsed = collapse(strip_prompt(text));
    truncate(&collapsed, MAX_USAGE_BYTES).trim_end().to_owned()
}

/// Turns a prose paragraph into a summary sentence, or `None` if it does not
/// read like one (too short, a pointer to more help, a link, a heading).
fn summary_sentence(text: &str) -> Option<String> {
    let collapsed = collapse(text);
    let sentence = truncate(first_sentence(&collapsed), MAX_DESCRIPTION_BYTES).trim();
    let lower = sentence.to_ascii_lowercase();
    let readable = sentence.chars().next().is_some_and(char::is_alphanumeric)
        && sentence.split_whitespace().nth(1).is_some()
        && !sentence.ends_with(':')
        && !lower.contains("for more information")
        && !lower.contains("--help")
        && !lower.contains("://");
    readable.then(|| sentence.to_owned())
}

/// Recognizes a section header line and returns its section and any inline
/// text after a usage label.
fn header(text: &str) -> Option<(Section, &str)> {
    if let Some(inline) = usage_label(text) {
        return Some((Section::Usage, inline));
    }
    let colon = text.ends_with(':')
        && text.chars().count() <= 80
        && !text.starts_with(['-', '$', '>', '[', '<', '\'', '"']);
    if !colon && !is_caps_header(text) {
        return None;
    }
    let label = text.trim_end_matches(':').to_lowercase();
    Some((classify(&label), ""))
}

/// Matches `Usage:`, `USAGE`, `usage: prog …`, `Usage of prog:`, and
/// `SYNOPSIS`, returning the text after the label (possibly empty).
fn usage_label(text: &str) -> Option<&str> {
    let label_len = ["usage", "synopsis"].into_iter().find_map(|label| {
        text.get(..label.len())
            .filter(|prefix| prefix.eq_ignore_ascii_case(label))
            .map(|_| label.len())
    })?;
    let rest = text.get(label_len..)?;
    if rest.is_empty() {
        return Some("");
    }
    if let Some(inline) = rest.strip_prefix(':') {
        return Some(inline.trim());
    }
    (rest.starts_with(" of ") && rest.ends_with(':')).then_some("")
}

/// Whether `text` is an all-capitals header such as `CORE COMMANDS`.
fn is_caps_header(text: &str) -> bool {
    let label = text.trim_end_matches(':');
    label.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && label.chars().count() <= 60
        && label.split_whitespace().count() <= 6
        && label
            .chars()
            .filter(char::is_ascii_uppercase)
            .nth(1)
            .is_some()
        && label
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || " _-&/()".contains(c))
}

/// Decides what a section holds from its lowercased header.
fn classify(label: &str) -> Section {
    let has = |words: &[&str]| words.iter().any(|w| label.contains(w));
    if has(&["positional"]) {
        Section::Positionals
    } else if has(&["command", "functions", "topics"]) && !has(&["help topic", "example"]) {
        Section::Commands
    } else if has(&[
        "example",
        "environment",
        "see also",
        "learn more",
        "exit status",
        "help topic",
        "feedback",
        "bug",
        "author",
        "copyright",
        "license",
    ]) {
        Section::Ignored
    } else if has(&["option", "flag", "switch"]) {
        Section::Flags
    } else if has(&["argument", "args", "parameter", "operand"]) {
        Section::Positionals
    } else if has(&["description", "summary"]) {
        Section::Description
    } else if has(&["alias", "version", "note", "discussion", "info"]) {
        Section::Ignored
    } else {
        Section::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_headers() {
        assert_eq!(header("Options:"), Some((Section::Flags, "")));
        assert_eq!(header("CORE COMMANDS"), Some((Section::Commands, "")));
        assert_eq!(
            header("Basic Commands (Beginner):"),
            Some((Section::Commands, ""))
        );
        assert_eq!(
            header("Usage:  docker [OPTIONS]"),
            Some((Section::Usage, "docker [OPTIONS]"))
        );
        assert_eq!(header("Usage of prog:"), Some((Section::Usage, "")));
        assert_eq!(header("EXAMPLES"), Some((Section::Ignored, "")));
        assert_eq!(
            header("Environment Commands:"),
            Some((Section::Commands, ""))
        );
        assert_eq!(
            header("positional arguments:"),
            Some((Section::Positionals, ""))
        );
        assert_eq!(
            header("Additional help topics:"),
            Some((Section::Ignored, ""))
        );
        assert_eq!(header("Grok Build TUI"), None);
        assert_eq!(header("Mandatory arguments are mandatory."), None);
    }

    #[test]
    fn alias_notes_are_split_from_descriptions() {
        let (text, aliases) = split_alias_note("Run the daemon [aliases: ah, d]");
        assert_eq!(text.trim(), "Run the daemon");
        assert_eq!(aliases, ["ah", "d"]);
    }
}
