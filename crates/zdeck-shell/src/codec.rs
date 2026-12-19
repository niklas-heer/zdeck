//! Length-prefixed FIFO frame codec for [`zdeck_core::ShellRequest`] and [`zdeck_core::ShellFrame`].
//!
//! # Wire format
//!
//! Every frame is binary-safe and easy to produce or consume from pure Zsh:
//!
//! ```text
//! <kind> <id> <nfields>\n
//! <bytelen>\n<raw bytes>\n      (repeated nfields times)
//! ```
//!
//! `kind` is a lowercase ASCII word, `id` and every length are unsigned
//! decimal integers. Field bytes are opaque: they may hold newlines, NULs, or
//! any UTF-8.
//!
//! | direction | kind         | id         | fields                                                    |
//! |-----------|--------------|------------|-----------------------------------------------------------|
//! | request   | `sync`       | 0          | (none)                                                    |
//! | request   | `submit`     | 0          | `text`                                                    |
//! | request   | `complete`   | generation | `buffer`, `cursor` (decimal byte offset)                  |
//! | request   | `names`      | 0          | (none)                                                    |
//! | request   | `abort`      | 0          | (none)                                                    |
//! | response  | `state`      | seq        | `cwd`, `exit`, `pipestatus` (space-separated), `jobs`, `venv` (empty = none), `names_stamp` |
//! | response  | `sync`       | 0          | `typeahead`                                               |
//! | response  | `candidates` | generation | 4 per candidate: `word`, `display`, `tag`, `suffix`        |
//! | response  | `names`      | 0          | NUL-joined `aliases`, `functions`, `builtins`, `named_dirs`, `alias_values` (`name=body`), `commands`; then plain `path`, `visual`, `editor`, `manpath` |
//!
//! Older `names` frames with only the first 4 to 9 fields still decode; the
//! missing fields default to empty. `visual`, `editor`, and `manpath` carry the
//! shell's live `$VISUAL`, `$EDITOR`, and `$MANPATH`; an empty value or one
//! longer than [`MAX_ENV_VALUE_BYTES`] decodes as absent. A `commands` field
//! starting with [`PATH_COMMANDS_PREFIX`] carries `$PATH` instead of names, and
//! the decoder lists those directories with [`scan_path_commands`] (the Bash
//! bridge uses this instead of the slow `compgen -c`).
//!
//! # Bash request format
//!
//! Bash 3.2 cannot read an exact byte count portably, so requests to the Bash
//! bridge use NUL-terminated fields instead (see [`encode_bash_request`]):
//!
//! ```text
//! <kind> <id> <nfields>\n
//! <field>\0                     (repeated nfields times)
//! ```
//!
//! Responses from Bash use the length-prefixed format above.
//!
//! ```
//! use zdeck_core::ShellRequest;
//! use zdeck_shell::codec::{decode_request, encode_request};
//!
//! let request = ShellRequest::Submit { text: "echo hi\n".to_owned() };
//! let bytes = encode_request(&request);
//! assert_eq!(bytes, b"submit 0 1\n8\necho hi\n\n");
//! assert_eq!(decode_request(&bytes), Ok((request, bytes.len())));
//! ```

use std::fmt;

use zdeck_core::{
    Candidate, CandidateKind, Generation, Seq, ShellFrame, ShellMeta, ShellNames, ShellRequest,
    SourceId, Suffix, VarPreview, VarStatus,
};

use crate::path::{PATH_COMMANDS_PREFIX, scan_path_commands};
use crate::script::MAX_COMMANDS;

/// Maximum encoded size of a single frame in bytes (4 MiB).
pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Maximum number of fields in a single frame.
pub const MAX_FIELDS: usize = 4096;

/// Optional `names` fields after `aliases`, `functions`, `builtins`, and `named_dirs`.
const OPTIONAL_NAMES_FIELDS: usize = 6;

/// Number of fields describing one completion candidate in a `candidates` frame.
pub const CANDIDATE_FIELDS: usize = 4;

/// Longest accepted `visual`, `editor`, or `manpath` value in a `names` frame.
///
/// Longer values are dropped rather than cut, since a shortened command or
/// search path would mean something else.
pub const MAX_ENV_VALUE_BYTES: usize = 32 * 1024;

/// Longest accepted header line, excluding the newline.
const MAX_HEADER_LINE: usize = 64;

/// Longest accepted field length line (`u64::MAX` has 20 digits), excluding the newline.
const MAX_LEN_LINE: usize = 20;

/// Separator between a candidate word and its description in Zsh `-d` display strings.
const DESCRIPTION_SEPARATOR: &str = " -- ";

/// Errors encountered while decoding a control frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// Incomplete frame header or payload; retry once more bytes arrive.
    UnexpectedEof,
    /// Invalid frame header, field length, or field contents.
    InvalidHeader(String),
    /// Frame exceeded [`MAX_FRAME_BYTES`] or [`MAX_FIELDS`].
    FrameTooLarge,
    /// Well-formed frame of a kind this decoder does not handle.
    ///
    /// `consumed` bytes can be skipped to resynchronize with the next frame.
    UnknownKind {
        /// Frame kind from the header.
        kind: String,
        /// Encoded length of the skipped frame.
        consumed: usize,
    },
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEof => f.write_str("incomplete frame"),
            Self::InvalidHeader(reason) => write!(f, "invalid frame: {reason}"),
            Self::FrameTooLarge => f.write_str("frame exceeds size limits"),
            Self::UnknownKind { kind, .. } => write!(f, "unknown frame kind {kind:?}"),
        }
    }
}

impl std::error::Error for CodecError {}

/// A decoded frame before typed interpretation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFrame {
    /// Lowercase ASCII frame kind.
    pub kind: String,
    /// Frame identifier (sequence number, generation, or 0).
    pub id: u64,
    /// Opaque field payloads.
    pub fields: Vec<Vec<u8>>,
}

/// Encodes a frame from its parts.
#[must_use]
pub fn encode_raw<F: AsRef<[u8]>>(kind: &str, id: u64, fields: &[F]) -> Vec<u8> {
    let payload: usize = fields
        .iter()
        .map(|f| {
            f.as_ref()
                .len()
                .saturating_add(MAX_LEN_LINE)
                .saturating_add(2)
        })
        .fold(0, usize::saturating_add);
    let mut out = Vec::with_capacity(payload.saturating_add(MAX_HEADER_LINE));
    out.extend_from_slice(format!("{kind} {id} {}\n", fields.len()).as_bytes());
    for field in fields {
        let field = field.as_ref();
        out.extend_from_slice(field.len().to_string().as_bytes());
        out.push(b'\n');
        out.extend_from_slice(field);
        out.push(b'\n');
    }
    out
}

/// Cursor over an input buffer that tracks the frame size limit.
struct Reader<'a> {
    rest: &'a [u8],
    consumed: usize,
}

impl<'a> Reader<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self {
            rest: bytes,
            consumed: 0,
        }
    }

    /// Advances past `n` bytes, enforcing the frame size limit.
    fn advance(&mut self, n: usize) -> Result<&'a [u8], CodecError> {
        let total = self
            .consumed
            .checked_add(n)
            .filter(|t| *t <= MAX_FRAME_BYTES)
            .ok_or(CodecError::FrameTooLarge)?;
        let (head, tail) = self
            .rest
            .split_at_checked(n)
            .ok_or(CodecError::UnexpectedEof)?;
        self.rest = tail;
        self.consumed = total;
        Ok(head)
    }

    /// Reads a line of at most `max` bytes, consuming its trailing newline.
    fn line(&mut self, max: usize, what: &str) -> Result<&'a [u8], CodecError> {
        let window = self.rest.get(..max.saturating_add(1)).unwrap_or(self.rest);
        match window.iter().position(|b| *b == b'\n') {
            Some(at) => {
                let with_newline = self.advance(at.saturating_add(1))?;
                Ok(with_newline.get(..at).unwrap_or_default())
            }
            None if window.len() > max => {
                Err(CodecError::InvalidHeader(format!("{what} line too long")))
            }
            None => Err(CodecError::UnexpectedEof),
        }
    }
}

/// Parses a canonical unsigned decimal integer.
fn parse_decimal(bytes: &[u8], what: &str) -> Result<u64, CodecError> {
    let invalid = || CodecError::InvalidHeader(format!("invalid {what}"));
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return Err(invalid());
    }
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(invalid)
}

/// Decodes one raw frame from the front of `bytes`, returning `(frame, bytes_consumed)`.
///
/// # Errors
/// Returns [`CodecError::UnexpectedEof`] when `bytes` holds only a frame prefix,
/// [`CodecError::FrameTooLarge`] when limits are exceeded, and
/// [`CodecError::InvalidHeader`] for malformed framing.
pub fn decode_raw(bytes: &[u8]) -> Result<(RawFrame, usize), CodecError> {
    let mut reader = Reader::new(bytes);
    let header = reader.line(MAX_HEADER_LINE, "header")?;
    let mut parts = header.split(|b| *b == b' ');
    let (Some(kind), Some(id), Some(count), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(CodecError::InvalidHeader(
            "header must be `<kind> <id> <nfields>`".to_owned(),
        ));
    };
    if kind.is_empty() || !kind.iter().all(|b| b.is_ascii_lowercase() || *b == b'_') {
        return Err(CodecError::InvalidHeader("invalid kind".to_owned()));
    }
    let id = parse_decimal(id, "id")?;
    let count = usize::try_from(parse_decimal(count, "field count")?)
        .ok()
        .filter(|n| *n <= MAX_FIELDS)
        .ok_or(CodecError::FrameTooLarge)?;
    let mut fields = Vec::with_capacity(count);
    for _ in 0..count {
        let len = parse_decimal(reader.line(MAX_LEN_LINE, "field length")?, "field length")?;
        let len = usize::try_from(len)
            .ok()
            .filter(|n| *n <= MAX_FRAME_BYTES)
            .ok_or(CodecError::FrameTooLarge)?;
        let field = reader.advance(len)?;
        if reader.advance(1)? != b"\n" {
            return Err(CodecError::InvalidHeader(
                "field not terminated by newline".to_owned(),
            ));
        }
        fields.push(field.to_vec());
    }
    let kind = String::from_utf8_lossy(kind).into_owned();
    Ok((RawFrame { kind, id, fields }, reader.consumed))
}

/// Encodes a [`ShellRequest`] into a length-prefixed wire frame.
#[must_use]
pub fn encode_request(request: &ShellRequest) -> Vec<u8> {
    const NONE: [&[u8]; 0] = [];
    match request {
        ShellRequest::Sync => encode_raw("sync", 0, &NONE),
        ShellRequest::Submit { text } => encode_raw("submit", 0, &[text.as_bytes()]),
        ShellRequest::Complete {
            generation,
            buffer,
            cursor,
        } => encode_raw(
            "complete",
            generation.0,
            &[buffer.as_bytes(), cursor.to_string().as_bytes()],
        ),
        ShellRequest::Names => encode_raw("names", 0, &NONE),
        ShellRequest::History { limit } => {
            encode_raw("history", 0, &[limit.to_string().as_bytes()])
        }
        ShellRequest::Abort => encode_raw("abort", 0, &NONE),
        ShellRequest::Vars { generation, names } => {
            encode_raw("vars", generation.0, &[names.join(" ").as_bytes()])
        }
    }
}

/// Encodes a [`ShellRequest`] for the Bash bridge.
///
/// The header is `<kind> <id> <nfields>\n`, followed by each field and a
/// terminating NUL, so Bash can read every field with `IFS= read -r -d ''`.
/// NUL bytes inside a field are dropped, since they would end the field
/// early and desynchronize the reader. Kinds and field order match
/// [`encode_request`]. The header carries `id`, except for
/// [`ShellRequest::Complete`], which always carries its generation so the
/// `candidates` reply can be matched.
///
/// ```
/// use zdeck_core::ShellRequest;
/// use zdeck_shell::codec::encode_bash_request;
///
/// let request = ShellRequest::Submit { text: "echo hi".to_owned() };
/// assert_eq!(encode_bash_request(7, &request), b"submit 7 1\necho hi\0");
/// ```
#[must_use]
pub fn encode_bash_request(id: u64, request: &ShellRequest) -> Vec<u8> {
    match request {
        ShellRequest::Sync => encode_nul_fields("sync", id, &[]),
        ShellRequest::Submit { text } => encode_nul_fields("submit", id, &[text.as_bytes()]),
        ShellRequest::Complete {
            generation,
            buffer,
            cursor,
        } => encode_nul_fields(
            "complete",
            generation.0,
            &[buffer.as_bytes(), cursor.to_string().as_bytes()],
        ),
        ShellRequest::Names => encode_nul_fields("names", id, &[]),
        ShellRequest::History { limit } => {
            encode_nul_fields("history", id, &[limit.to_string().as_bytes()])
        }
        ShellRequest::Abort => encode_nul_fields("abort", id, &[]),
        ShellRequest::Vars { generation, names } => {
            encode_nul_fields("vars", generation.0, &[names.join(" ").as_bytes()])
        }
    }
}

/// Encodes a header and NUL-terminated fields, dropping embedded NULs.
fn encode_nul_fields(kind: &str, id: u64, fields: &[&[u8]]) -> Vec<u8> {
    let payload = fields
        .iter()
        .map(|field| field.len().saturating_add(1))
        .fold(0, usize::saturating_add);
    let mut out = Vec::with_capacity(payload.saturating_add(MAX_HEADER_LINE));
    out.extend_from_slice(format!("{kind} {id} {}\n", fields.len()).as_bytes());
    for field in fields {
        out.extend(field.iter().copied().filter(|byte| *byte != 0));
        out.push(0);
    }
    out
}

/// Decodes one [`ShellRequest`] from the front of `bytes`, returning `(request, bytes_consumed)`.
///
/// Used by simulated shells; the real decoder lives in the Zsh bridge.
///
/// # Errors
/// Returns [`CodecError`] when the frame is malformed, incomplete, or unknown.
pub fn decode_request(bytes: &[u8]) -> Result<(ShellRequest, usize), CodecError> {
    let (raw, consumed) = decode_raw(bytes)?;
    let request = match raw.kind.as_str() {
        "sync" => {
            expect_fields::<0>(&raw)?;
            ShellRequest::Sync
        }
        "submit" => {
            let [text] = expect_fields::<1>(&raw)?;
            ShellRequest::Submit { text: utf8(text) }
        }
        "complete" => {
            let [buffer, cursor] = expect_fields::<2>(&raw)?;
            let cursor = usize::try_from(parse_decimal(cursor, "cursor")?)
                .map_err(|_| CodecError::InvalidHeader("cursor out of range".to_owned()))?;
            ShellRequest::Complete {
                generation: Generation(raw.id),
                buffer: utf8(buffer),
                cursor,
            }
        }
        "names" => {
            expect_fields::<0>(&raw)?;
            ShellRequest::Names
        }
        "history" => {
            let [limit] = expect_fields::<1>(&raw)?;
            let limit = usize::try_from(parse_decimal(limit, "history limit")?)
                .map_err(|_| CodecError::InvalidHeader("history limit out of range".to_owned()))?;
            ShellRequest::History { limit }
        }
        "abort" => {
            expect_fields::<0>(&raw)?;
            ShellRequest::Abort
        }
        "vars" => {
            let [names] = expect_fields::<1>(&raw)?;
            let names = utf8(names).split_whitespace().map(str::to_owned).collect();
            ShellRequest::Vars {
                generation: Generation(raw.id),
                names,
            }
        }
        _ => return Err(unknown(raw, consumed)),
    };
    Ok((request, consumed))
}

/// Encodes a [`ShellFrame`] the way the Zsh bridge writes it.
///
/// Used by simulated shells and tests. Candidate kinds are not transmitted;
/// [`decode_frame`] derives them from the tag and suffix.
#[must_use]
pub fn encode_frame(frame: &ShellFrame) -> Vec<u8> {
    match frame {
        ShellFrame::State(meta) => {
            let pipestatus = meta
                .pipestatus
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            encode_raw(
                "state",
                meta.seq.0,
                &[
                    meta.cwd.clone(),
                    meta.exit_code.to_string(),
                    pipestatus,
                    meta.jobs.to_string(),
                    meta.venv.clone().unwrap_or_default(),
                    meta.names_stamp.to_string(),
                ],
            )
        }
        ShellFrame::Sync { typeahead } => encode_raw("sync", 0, &[typeahead]),
        ShellFrame::Candidates { generation, items } => {
            let mut fields = Vec::with_capacity(items.len().saturating_mul(CANDIDATE_FIELDS));
            for item in items {
                let display = match &item.description {
                    Some(desc) => format!("{}{DESCRIPTION_SEPARATOR}{desc}", item.display),
                    None if item.display == item.value => String::new(),
                    None => item.display.clone(),
                };
                fields.push(item.value.clone());
                fields.push(display);
                fields.push(item.tag.clone().unwrap_or_default());
                fields.push(suffix_text(item.suffix).to_owned());
            }
            encode_raw("candidates", generation.0, &fields)
        }
        ShellFrame::Names(names) => {
            let alias_values = names
                .alias_values
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("\0");
            let mut fields = vec![
                names.aliases.join("\0"),
                names.functions.join("\0"),
                names.builtins.join("\0"),
                names.named_dirs.join("\0"),
                alias_values,
                names.commands.join("\0"),
            ];
            // Optional fields are positional, so only trailing ones can be left out.
            let optional = [&names.path, &names.visual, &names.editor, &names.manpath];
            let used = optional
                .iter()
                .rposition(|value| value.is_some())
                .map_or(0, |last| last.saturating_add(1));
            fields.extend(
                optional
                    .into_iter()
                    .take(used)
                    .map(|value| value.clone().unwrap_or_default()),
            );
            encode_raw("names", 0, &fields)
        }
        ShellFrame::History(entries) => encode_raw("history", 0, &[entries.join("\0")]),
        ShellFrame::Vars { generation, states } => {
            let payload = states
                .iter()
                .map(|var| format!("{}={}", var.name, var.status.label()))
                .collect::<Vec<_>>()
                .join("\n");
            encode_raw("vars", generation.0, &[payload])
        }
    }
}

/// Decodes one [`ShellFrame`] from the front of `bytes`, returning `(frame, bytes_consumed)`.
///
/// # Errors
/// Returns [`CodecError`] when the frame is malformed or incomplete.
pub fn decode_frame(bytes: &[u8]) -> Result<(ShellFrame, usize), CodecError> {
    let (raw, consumed) = decode_raw(bytes)?;
    let frame = match raw.kind.as_str() {
        "state" => {
            let [cwd, exit, pipestatus, jobs, venv, stamp] = expect_fields::<6>(&raw)?;
            ShellFrame::State(ShellMeta {
                seq: Seq(raw.id),
                cwd: utf8(cwd),
                exit_code: parse_int(exit, "exit code")?,
                pipestatus: pipestatus
                    .split(|b| *b == b' ')
                    .filter(|s| !s.is_empty())
                    .map(|s| parse_int(s, "pipestatus"))
                    .collect::<Result<_, _>>()?,
                jobs: u32::try_from(parse_decimal(jobs, "job count")?)
                    .map_err(|_| CodecError::InvalidHeader("job count out of range".to_owned()))?,
                venv: (!venv.is_empty()).then(|| utf8(venv)),
                names_stamp: parse_decimal(stamp, "names stamp")?,
            })
        }
        "sync" => {
            let [typeahead] = expect_fields::<1>(&raw)?;
            ShellFrame::Sync {
                typeahead: typeahead.clone(),
            }
        }
        "candidates" => {
            if raw.fields.len() % CANDIDATE_FIELDS != 0 {
                return Err(CodecError::InvalidHeader(format!(
                    "candidates need {CANDIDATE_FIELDS} fields each"
                )));
            }
            ShellFrame::Candidates {
                generation: Generation(raw.id),
                items: raw
                    .fields
                    .as_chunks::<CANDIDATE_FIELDS>()
                    .0
                    .iter()
                    .filter_map(candidate)
                    .collect(),
            }
        }
        "names" => ShellFrame::Names(decode_names(&raw.fields)?),
        "history" => {
            let [entries] = expect_fields::<1>(&raw)?;
            ShellFrame::History(split_names(entries))
        }
        "vars" => {
            let [payload] = expect_fields::<1>(&raw)?;
            let states = utf8(payload)
                .lines()
                .filter_map(|line| {
                    let (name, state) = line.split_once('=')?;
                    let status = match state {
                        "set" => VarStatus::Set,
                        "empty" => VarStatus::Empty,
                        "unset" => VarStatus::Unset,
                        _ => return None,
                    };
                    Some(VarPreview {
                        name: name.to_owned(),
                        status,
                    })
                })
                .collect();
            ShellFrame::Vars {
                generation: Generation(raw.id),
                states,
            }
        }
        _ => return Err(unknown(raw, consumed)),
    };
    Ok((frame, consumed))
}

/// Decodes the 4 to 10 `names` fields; missing later fields default to empty.
fn decode_names(fields: &[Vec<u8>]) -> Result<ShellNames, CodecError> {
    let [aliases, functions, builtins, named_dirs, rest @ ..] = fields else {
        return Err(names_field_count());
    };
    if rest.len() > OPTIONAL_NAMES_FIELDS {
        return Err(names_field_count());
    }
    let mut rest = rest.iter();
    let alias_values = rest.next();
    let (commands, bash_path) = rest.next().map_or_else(
        || (Vec::new(), None),
        |field| decode_commands_and_path(field),
    );
    let explicit_path = rest.next().map(|bytes| utf8(bytes));
    let visual = env_value(rest.next());
    let editor = env_value(rest.next());
    let manpath = env_value(rest.next());
    Ok(ShellNames {
        aliases: split_names(aliases),
        functions: split_names(functions),
        builtins: split_names(builtins),
        named_dirs: split_names(named_dirs),
        alias_values: alias_values.map_or_else(Default::default, |v| split_alias_values(v)),
        commands,
        path: bash_path.or(explicit_path),
        visual,
        editor,
        manpath,
    })
}

/// Decodes an optional environment value, dropping empty and oversized ones.
fn env_value(field: Option<&Vec<u8>>) -> Option<String> {
    field
        .filter(|bytes| !bytes.is_empty() && bytes.len() <= MAX_ENV_VALUE_BYTES)
        .map(|bytes| utf8(bytes))
}

/// Decodes the `commands` field: NUL-joined names, or `@PATH@` to scan and extract `$PATH`.
fn decode_commands_and_path(field: &[u8]) -> (Vec<String>, Option<String>) {
    field.strip_prefix(PATH_COMMANDS_PREFIX).map_or_else(
        || (split_names(field), None),
        |path_bytes| {
            let raw = String::from_utf8_lossy(path_bytes);
            let cleaned = raw.strip_prefix(':').unwrap_or(&raw);
            let commands = scan_path_commands(cleaned, MAX_COMMANDS);
            (commands, Some(cleaned.to_owned()))
        },
    )
}

fn names_field_count() -> CodecError {
    CodecError::InvalidHeader("`names` frame needs 4 to 10 fields".to_owned())
}

fn unknown(raw: RawFrame, consumed: usize) -> CodecError {
    CodecError::UnknownKind {
        kind: raw.kind,
        consumed,
    }
}

/// Returns the frame's fields as a fixed-size array, or an error when the count differs.
fn expect_fields<const N: usize>(raw: &RawFrame) -> Result<[&Vec<u8>; N], CodecError> {
    let refs: Vec<&Vec<u8>> = raw.fields.iter().collect();
    refs.try_into()
        .map_err(|_| CodecError::InvalidHeader(format!("`{}` frame needs {N} fields", raw.kind)))
}

fn utf8(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Parses an optionally negative decimal `i32`.
fn parse_int(bytes: &[u8], what: &str) -> Result<i32, CodecError> {
    let (negative, digits) = match bytes.split_first() {
        Some((b'-', rest)) => (true, rest),
        _ => (false, bytes),
    };
    let magnitude = i64::try_from(parse_decimal(digits, what)?)
        .map_err(|_| CodecError::InvalidHeader(format!("{what} out of range")))?;
    let value = if negative {
        magnitude.checked_neg()
    } else {
        Some(magnitude)
    };
    value
        .and_then(|v| i32::try_from(v).ok())
        .ok_or_else(|| CodecError::InvalidHeader(format!("{what} out of range")))
}

fn split_names(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(utf8)
        .collect()
}

fn split_alias_values(bytes: &[u8]) -> std::collections::BTreeMap<String, String> {
    let mut map = std::collections::BTreeMap::new();
    for entry in bytes.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        if let Some(eq) = entry.iter().position(|b| *b == b'=') {
            let key = utf8(entry.get(..eq).unwrap_or_default());
            let val = utf8(entry.get(eq.saturating_add(1)..).unwrap_or_default());
            if !key.is_empty() {
                map.insert(key, val);
            }
        }
    }
    map
}

const fn suffix_text(suffix: Suffix) -> &'static str {
    match suffix {
        Suffix::None => "",
        Suffix::Space => " ",
        Suffix::Slash => "/",
        Suffix::Equals => "=",
    }
}

const fn parse_suffix(bytes: &[u8]) -> Suffix {
    match bytes {
        b" " => Suffix::Space,
        b"/" => Suffix::Slash,
        b"=" => Suffix::Equals,
        _ => Suffix::None,
    }
}

/// Classifies a Zsh completion tag (`$curtag`) into a candidate kind.
fn kind_for(tag: &str, suffix: Suffix) -> CandidateKind {
    let has = |needle: &str| tag.contains(needle);
    if suffix == Suffix::Slash || has("director") {
        CandidateKind::Directory
    } else if matches!(tag, "builtins" | "reserved-words" | "precommands") {
        CandidateKind::Builtin
    } else if matches!(tag, "commands" | "external-commands") {
        CandidateKind::Command
    } else if has("command") {
        CandidateKind::Subcommand
    } else if has("option") {
        CandidateKind::Flag
    } else if has("file") || has("path") {
        CandidateKind::File
    } else if has("branch") || has("head") || has("tag") || has("ref") || has("commit") {
        CandidateKind::Branch
    } else if has("alias") {
        CandidateKind::Alias
    } else if has("function") {
        CandidateKind::Function
    } else if has("parameter") || has("variable") {
        CandidateKind::Variable
    } else {
        CandidateKind::Value
    }
}

/// Removes the backslash escapes Zsh adds to a match so it can be inserted.
///
/// The value keeps them for insertion; the menu label shows the plain name,
/// so `\[` reads as `[` and `my\ file` as `my file`.
fn unescape(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let mut chars = word.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(next) = chars.next()
        {
            out.push(next);
            continue;
        }
        out.push(ch);
    }
    out
}

/// Builds a candidate from `[word, display, tag, suffix]`, skipping empty words.
fn candidate([word, display, tag, suffix]: &[Vec<u8>; CANDIDATE_FIELDS]) -> Option<Candidate> {
    if word.is_empty() {
        return None;
    }
    let value = utf8(word);
    let display = utf8(display);
    let (display, description) = match display.split_once(DESCRIPTION_SEPARATOR) {
        Some((label, desc)) => {
            let label = label.trim_end();
            let desc = desc.trim();
            (
                if label.is_empty() {
                    unescape(&value)
                } else {
                    label.to_owned()
                },
                (!desc.is_empty()).then(|| desc.to_owned()),
            )
        }
        None if display.is_empty() => (unescape(&value), None),
        None => (display, None),
    };
    let tag = utf8(tag);
    let suffix = parse_suffix(suffix);
    Some(Candidate {
        kind: kind_for(&tag, suffix),
        value,
        display,
        description,
        tag: (!tag.is_empty()).then_some(tag),
        source: SourceId::Zsh,
        weight: None,
        suffix,
    })
}

#[cfg(test)]
// Test fixtures compute offsets and sizes directly; overflow there is a test bug.
#[allow(clippy::arithmetic_side_effects, clippy::as_conversions)]
mod tests {
    use super::*;

    fn requests() -> Vec<ShellRequest> {
        vec![
            ShellRequest::Sync,
            ShellRequest::Submit {
                text: String::new(),
            },
            ShellRequest::Submit {
                text: "for x in a b; do\n  echo \"$x\" \u{00fc}\u{1f600}\0done\n".to_owned(),
            },
            ShellRequest::Complete {
                generation: Generation(u64::MAX),
                buffer: "git chec\nkout".to_owned(),
                cursor: 8,
            },
            ShellRequest::Names,
            ShellRequest::Abort,
        ]
    }

    fn cand(value: &str, description: Option<&str>, tag: &str, suffix: Suffix) -> Candidate {
        Candidate {
            value: value.to_owned(),
            display: value.to_owned(),
            description: description.map(str::to_owned),
            tag: (!tag.is_empty()).then(|| tag.to_owned()),
            kind: kind_for(tag, suffix),
            source: SourceId::Zsh,
            weight: None,
            suffix,
        }
    }

    fn frames() -> Vec<ShellFrame> {
        vec![
            ShellFrame::State(ShellMeta {
                seq: Seq(7),
                cwd: "/tmp/new\nline dir/\u{00e4}".to_owned(),
                exit_code: -1,
                pipestatus: vec![0, 1, 141],
                jobs: 2,
                venv: Some(".venv".to_owned()),
                names_stamp: 42,
            }),
            ShellFrame::State(ShellMeta::default()),
            ShellFrame::Sync {
                typeahead: b"\x1b[A\0\r\n\xff\xfe raw".to_vec(),
            },
            ShellFrame::Sync { typeahead: vec![] },
            ShellFrame::Candidates {
                generation: Generation(3),
                items: vec![
                    cand(
                        "checkout",
                        Some("switch branches"),
                        "common-commands",
                        Suffix::Space,
                    ),
                    cand("src", None, "directories", Suffix::Slash),
                    cand("--verbose", None, "options", Suffix::Equals),
                    cand("a b\nc\0d", None, "", Suffix::None),
                ],
            },
            ShellFrame::Candidates {
                generation: Generation(0),
                items: vec![],
            },
            ShellFrame::Names(ShellNames {
                aliases: vec!["ll".to_owned(), "g".to_owned()],
                functions: vec!["mkcd".to_owned()],
                builtins: vec!["cd".to_owned(), "echo".to_owned()],
                named_dirs: vec![],
                alias_values: std::collections::BTreeMap::from([
                    ("ll".to_owned(), "ls -la".to_owned()),
                    ("g".to_owned(), "git".to_owned()),
                ]),
                commands: vec!["git".to_owned(), "ls".to_owned(), "sh".to_owned()],
                path: Some("/usr/local/bin:/usr/bin:/bin".to_owned()),
                visual: Some("nvim".to_owned()),
                editor: Some("vim".to_owned()),
                manpath: Some("/usr/share/man:".to_owned()),
            }),
            // Gaps between optional fields keep their position; an explicitly
            // present empty `path` field round-trips as `Some("")`.
            ShellFrame::Names(ShellNames {
                path: Some(String::new()),
                editor: Some("code --wait".to_owned()),
                ..ShellNames::default()
            }),
            ShellFrame::Names(ShellNames::default()),
        ]
    }

    #[test]
    fn requests_round_trip() {
        for request in requests() {
            let bytes = encode_request(&request);
            assert_eq!(decode_request(&bytes), Ok((request, bytes.len())));
        }
    }

    #[test]
    fn frames_round_trip() {
        for frame in frames() {
            let bytes = encode_frame(&frame);
            assert_eq!(decode_frame(&bytes), Ok((frame, bytes.len())));
        }
    }

    #[test]
    fn concatenated_frames_decode_in_order() {
        let all = frames();
        let mut stream: Vec<u8> = all.iter().flat_map(encode_frame).collect();
        stream.extend_from_slice(b"state 1");
        let mut offset = 0;
        for expected in &all {
            let (frame, used) = decode_frame(&stream[offset..]).unwrap();
            assert_eq!(&frame, expected);
            offset += used;
        }
        assert_eq!(
            decode_frame(&stream[offset..]),
            Err(CodecError::UnexpectedEof)
        );
    }

    #[test]
    fn every_strict_prefix_is_unexpected_eof() {
        for frame in frames() {
            let bytes = encode_frame(&frame);
            for end in 0..bytes.len() {
                assert_eq!(
                    decode_frame(&bytes[..end]),
                    Err(CodecError::UnexpectedEof),
                    "prefix {end} of {bytes:?}"
                );
            }
        }
    }

    #[test]
    fn arbitrary_bytes_survive_raw_round_trip() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        for round in 0..200_u64 {
            let fields: Vec<Vec<u8>> = (0..round % 7)
                .map(|i| {
                    (0..(round * 13 + i * 31) % 300)
                        .map(|_| {
                            state ^= state << 13;
                            state ^= state >> 7;
                            state ^= state << 17;
                            state.to_le_bytes()[0]
                        })
                        .collect()
                })
                .collect();
            let bytes = encode_raw("blob", round, &fields);
            let (raw, used) = decode_raw(&bytes).unwrap();
            assert_eq!(used, bytes.len());
            assert_eq!(raw.fields, fields);
            assert_eq!(raw.id, round);
        }
    }

    #[test]
    fn zsh_display_strings_split_into_descriptions() {
        let bytes = encode_raw(
            "candidates",
            9,
            &[
                "checkout",
                "checkout     -- switch branches or restore working tree files",
                "common-commands",
                " ",
                "cherry",
                "",
                "all-commands",
                " ",
                "--all",
                "--all  -- show all",
                "options",
                "",
            ],
        );
        let (ShellFrame::Candidates { generation, items }, _) = decode_frame(&bytes).unwrap()
        else {
            panic!("expected candidates");
        };
        assert_eq!(generation, Generation(9));
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].display, "checkout");
        assert_eq!(
            items[0].description.as_deref(),
            Some("switch branches or restore working tree files")
        );
        assert_eq!(items[0].kind, CandidateKind::Subcommand);
        assert_eq!(items[0].suffix, Suffix::Space);
        assert_eq!(items[1].description, None);
        assert_eq!(items[2].kind, CandidateKind::Flag);
        assert_eq!(items[2].suffix, Suffix::None);
    }

    #[test]
    fn escaped_zsh_matches_show_their_plain_name() {
        let bytes = encode_raw(
            "candidates",
            3,
            &[
                "\\[",
                "",
                "commands",
                " ",
                "my\\ file",
                "",
                "files",
                " ",
                "a\\",
                "",
                "",
                " ",
            ],
        );
        let (ShellFrame::Candidates { items, .. }, _) = decode_frame(&bytes).unwrap() else {
            panic!("expected candidates");
        };
        let pairs: Vec<_> = items
            .iter()
            .map(|item| (item.value.as_str(), item.display.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [("\\[", "["), ("my\\ file", "my file"), ("a\\", "a\\")]
        );
    }

    #[test]
    fn malformed_headers_are_rejected() {
        let cases: [&[u8]; 9] = [
            b"state 1\n",
            b"state 1 0 extra\n",
            b"State 1 0\n",
            b" 1 0\n",
            b"sync x 0\n",
            b"sync -1 0\n",
            b"sync 0 +1\n1\na\n",
            b"sync 0 1\n2\nab!",
            b"sync 0 1\nz\nab\n",
        ];
        for case in cases {
            assert!(
                matches!(decode_frame(case), Err(CodecError::InvalidHeader(_))),
                "{:?} -> {:?}",
                String::from_utf8_lossy(case),
                decode_frame(case)
            );
        }
    }

    #[test]
    fn overlong_lines_are_rejected_without_more_input() {
        let header = vec![b'a'; MAX_HEADER_LINE + 1];
        assert!(matches!(
            decode_raw(&header),
            Err(CodecError::InvalidHeader(_))
        ));
        let length = b"sync 0 1\n123456789012345678901";
        assert!(matches!(
            decode_raw(length),
            Err(CodecError::InvalidHeader(_))
        ));
    }

    #[test]
    fn oversized_frames_are_rejected_early() {
        let too_many = format!("names 0 {}\n", MAX_FIELDS + 1);
        assert_eq!(
            decode_frame(too_many.as_bytes()),
            Err(CodecError::FrameTooLarge)
        );
        let huge_field = format!("sync 0 1\n{}\n", MAX_FRAME_BYTES + 1);
        assert_eq!(
            decode_frame(huge_field.as_bytes()),
            Err(CodecError::FrameTooLarge)
        );
        let cumulative = format!("names 0 2\n{}\n", MAX_FRAME_BYTES - 20);
        let mut bytes = cumulative.into_bytes();
        bytes.resize(bytes.len() + MAX_FRAME_BYTES - 20, b'x');
        bytes.extend_from_slice(b"\n100\n");
        assert_eq!(decode_frame(&bytes), Err(CodecError::FrameTooLarge));
        assert_eq!(
            decode_frame(b"sync 0 18446744073709551615\n"),
            Err(CodecError::FrameTooLarge)
        );
    }

    #[test]
    fn field_count_mismatches_are_invalid() {
        for bytes in [
            encode_raw("state", 1, &["/"]),
            encode_raw("sync", 0, &["a", "b"]),
            encode_raw("candidates", 0, &["a", "b", "c"]),
            encode_raw("names", 0, &["a"]),
            encode_raw("state", 1, &["/", "x", "", "0", "", "0"]),
        ] {
            assert!(
                matches!(decode_frame(&bytes), Err(CodecError::InvalidHeader(_))),
                "{:?}",
                String::from_utf8_lossy(&bytes)
            );
        }
    }

    #[test]
    fn unknown_kinds_report_skippable_length() {
        let mut bytes = encode_raw("future", 5, &["x"]);
        let len = bytes.len();
        bytes.extend(encode_frame(&ShellFrame::Sync { typeahead: vec![] }));
        assert_eq!(
            decode_frame(&bytes),
            Err(CodecError::UnknownKind {
                kind: "future".to_owned(),
                consumed: len
            })
        );
        assert!(decode_frame(&bytes[len..]).is_ok());
        assert!(matches!(
            decode_request(&encode_frame(&ShellFrame::State(ShellMeta::default()))),
            Err(CodecError::UnknownKind { .. })
        ));
    }

    #[test]
    fn tags_map_to_kinds() {
        assert_eq!(kind_for("commands", Suffix::Space), CandidateKind::Command);
        assert_eq!(kind_for("builtins", Suffix::Space), CandidateKind::Builtin);
        assert_eq!(
            kind_for("all-commands", Suffix::Space),
            CandidateKind::Subcommand
        );
        assert_eq!(kind_for("files", Suffix::Space), CandidateKind::File);
        assert_eq!(
            kind_for("globbed-files", Suffix::Slash),
            CandidateKind::Directory
        );
        assert_eq!(
            kind_for("heads-local", Suffix::Space),
            CandidateKind::Branch
        );
        assert_eq!(
            kind_for("parameters", Suffix::None),
            CandidateKind::Variable
        );
        assert_eq!(kind_for("", Suffix::Space), CandidateKind::Value);
    }

    #[test]
    fn legacy_four_field_names_frame_still_decodes() {
        let bytes = encode_raw("names", 0, &["ll", "mkcd", "cd", ""]);
        let (frame, used) = decode_frame(&bytes).unwrap();
        assert_eq!(used, bytes.len());
        assert_eq!(
            frame,
            ShellFrame::Names(ShellNames {
                aliases: vec!["ll".to_owned()],
                functions: vec!["mkcd".to_owned()],
                builtins: vec!["cd".to_owned()],
                named_dirs: vec![],
                alias_values: std::collections::BTreeMap::new(),
                commands: vec![],
                path: None,
                visual: None,
                editor: None,
                manpath: None,
            })
        );
    }

    #[test]
    fn five_field_names_frame_defaults_commands_to_empty() {
        let bytes = encode_raw("names", 0, &["g", "", "cd", "", "g=git"]);
        let (frame, _) = decode_frame(&bytes).unwrap();
        let ShellFrame::Names(names) = frame else {
            panic!("expected names");
        };
        assert_eq!(names.alias_values.get("g").map(String::as_str), Some("git"));
        assert_eq!(names.commands, Vec::<String>::new());
    }

    #[test]
    fn six_field_names_frame_decodes_commands() {
        let bytes = encode_raw("names", 0, &["", "", "cd", "", "", "ls\0sh\0\0git"]);
        let (frame, used) = decode_frame(&bytes).unwrap();
        assert_eq!(used, bytes.len());
        let ShellFrame::Names(names) = frame else {
            panic!("expected names");
        };
        assert_eq!(names.commands, ["ls", "sh", "git"]);
    }

    #[test]
    fn seven_field_names_frame_decodes_live_path() {
        let bytes = encode_raw(
            "names",
            0,
            &[
                "",
                "",
                "cd",
                "",
                "",
                "ls\0git",
                "/home/u/.local/bin:/usr/bin",
            ],
        );
        let (frame, used) = decode_frame(&bytes).unwrap();
        assert_eq!(used, bytes.len());
        let ShellFrame::Names(names) = frame else {
            panic!("expected names");
        };
        assert_eq!(names.commands, ["ls", "git"]);
        assert_eq!(names.path.as_deref(), Some("/home/u/.local/bin:/usr/bin"));
    }

    #[test]
    fn names_frame_decodes_partial_and_bounded_environment_values() {
        let decode = |fields: &[&str]| {
            let bytes = encode_raw("names", 0, fields);
            let (frame, used) = decode_frame(&bytes).unwrap();
            assert_eq!(used, bytes.len());
            let ShellFrame::Names(names) = frame else {
                panic!("expected names");
            };
            (names.path, names.visual, names.editor, names.manpath)
        };
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(
            decode(&["", "", "", "", "", "ls", "/bin", "nvim"]),
            (some("/bin"), some("nvim"), None, None)
        );
        assert_eq!(
            decode(&["", "", "", "", "", "ls", "/bin", "", "vim"]),
            (some("/bin"), None, some("vim"), None)
        );
        // Bash carries `$PATH` in `commands`, leaving the `path` field empty.
        assert_eq!(
            decode(&["", "", "", "", "", "@PATH@:/no/such", "", "", "", "/m:"]),
            (some("/no/such"), None, None, some("/m:"))
        );
        // An explicitly cleared `$PATH` must still decode as `Some("")`, not `None`.
        assert_eq!(
            decode(&["", "", "", "", "", "ls", ""]),
            (some(""), None, None, None)
        );
        assert_eq!(
            decode(&["", "", "", "", "", "@PATH@:", ""]),
            (some(""), None, None, None)
        );

        let longest = "x".repeat(MAX_ENV_VALUE_BYTES);
        let oversized = "x".repeat(MAX_ENV_VALUE_BYTES + 1);
        assert_eq!(
            decode(&[
                "", "", "", "", "", "", "/bin", &longest, &oversized, &oversized
            ]),
            (some("/bin"), Some(longest.clone()), None, None)
        );
    }

    #[test]
    fn names_frame_rejects_bad_field_counts() {
        for n in [0, 3, 11] {
            let fields = vec![""; n];
            assert!(
                matches!(
                    decode_frame(&encode_raw("names", 0, &fields)),
                    Err(CodecError::InvalidHeader(_))
                ),
                "{n} fields"
            );
        }
    }

    #[test]
    fn many_command_names_fit_in_one_frame() {
        let commands: Vec<String> = (0..crate::script::MAX_COMMANDS)
            .map(|i| format!("command-name-{i:05}"))
            .collect();
        let frame = ShellFrame::Names(ShellNames {
            commands,
            ..ShellNames::default()
        });
        let bytes = encode_frame(&frame);
        assert!(bytes.len() < MAX_FRAME_BYTES / 8, "{} bytes", bytes.len());
        assert_eq!(decode_frame(&bytes), Ok((frame, bytes.len())));
    }

    #[test]
    fn bash_requests_use_nul_terminated_fields() {
        assert_eq!(encode_bash_request(3, &ShellRequest::Sync), b"sync 3 0\n");
        assert_eq!(encode_bash_request(0, &ShellRequest::Names), b"names 0 0\n");
        assert_eq!(encode_bash_request(0, &ShellRequest::Abort), b"abort 0 0\n");
        assert_eq!(
            encode_bash_request(1, &ShellRequest::History { limit: 500 }),
            b"history 1 1\n500\0"
        );
        assert_eq!(
            encode_bash_request(
                9,
                &ShellRequest::Complete {
                    generation: Generation(42),
                    buffer: "git ch".to_owned(),
                    cursor: 6,
                }
            ),
            b"complete 42 2\ngit ch\x006\0"
        );
        // Newlines survive; embedded NULs are dropped so the reader stays in sync.
        assert_eq!(
            encode_bash_request(
                0,
                &ShellRequest::Submit {
                    text: "printf 'a\\n'\nb\0c".to_owned()
                }
            ),
            b"submit 0 1\nprintf 'a\\n'\nbc\0"
        );
    }

    #[test]
    fn names_commands_field_can_carry_path_to_scan() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["zdeck-b", "zdeck-a"] {
            std::fs::write(dir.path().join(name), b"").unwrap();
        }
        let mut path_field = PATH_COMMANDS_PREFIX.to_vec();
        path_field.extend_from_slice(format!(":{}", dir.path().display()).as_bytes());
        let bytes = encode_raw("names", 0, &[&b"ll"[..], b"", b"", b"", b"", &path_field]);
        let (frame, _) = decode_frame(&bytes).unwrap();
        let ShellFrame::Names(names) = frame else {
            panic!("expected names");
        };
        assert_eq!(names.path.as_deref(), Some(dir.path().to_str().unwrap()));
        assert_eq!(names.aliases, ["ll"]);
        assert_eq!(names.commands, ["zdeck-a", "zdeck-b"]);
    }
}
