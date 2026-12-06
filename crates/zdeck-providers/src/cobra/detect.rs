//! Non-executing binary inspection that recognizes Cobra CLIs.
//!
//! A Go binary built with Cobra embeds its module path (`spf13/cobra`) and the
//! name of the hidden completion command (`__complete`). The scan reads the
//! file in bounded chunks and never runs it. Consecutive chunks overlap by one
//! byte less than the longest marker, so a marker split across a chunk
//! boundary is still found.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use zdeck_core::QueryError;

use crate::CancelToken;

/// Bytes read per chunk.
pub const CHUNK_SIZE: usize = 64 * 1024;

/// Most bytes inspected per file; markers past this point are not seen.
pub const MAX_SCAN_BYTES: u64 = 64 * 1024 * 1024;

/// Marker proving the binary links the Cobra library.
pub const COBRA_MARKER: &[u8] = b"spf13/cobra";

/// Marker proving the binary contains the hidden completion command. It is
/// also a prefix of `__completeNoDesc`, so one search covers both names.
pub const COMPLETE_MARKER: &[u8] = b"__complete";

/// Reports whether the file at `path` looks like a Cobra CLI, without running it.
///
/// # Errors
///
/// Returns [`QueryError::Cancelled`] when `cancel` fires mid-scan and
/// [`QueryError::Io`] when the file cannot be read.
pub fn is_cobra_binary(path: &Path, cancel: &CancelToken) -> Result<bool, QueryError> {
    let file =
        File::open(path).map_err(|err| QueryError::Io(format!("{}: {err}", path.display())))?;
    scan_for_markers(file.take(MAX_SCAN_BYTES), cancel)
}

/// Reports whether `reader` contains both [`COBRA_MARKER`] and [`COMPLETE_MARKER`].
///
/// Reads in [`CHUNK_SIZE`] pieces and stops as soon as both markers were seen
/// or the reader ends. The caller bounds the total by limiting `reader`.
///
/// # Errors
///
/// Returns [`QueryError::Cancelled`] when `cancel` fires between chunks and
/// [`QueryError::Io`] when a read fails.
pub fn scan_for_markers(mut reader: impl Read, cancel: &CancelToken) -> Result<bool, QueryError> {
    let overlap = COBRA_MARKER
        .len()
        .max(COMPLETE_MARKER.len())
        .saturating_sub(1);
    let mut window: Vec<u8> = Vec::with_capacity(CHUNK_SIZE.saturating_add(overlap));
    let mut chunk = vec![0_u8; CHUNK_SIZE];
    let mut found_cobra = false;
    let mut found_complete = false;
    loop {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }
        let read = match reader.read(&mut chunk) {
            Ok(0) => return Ok(false),
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(QueryError::Io(err.to_string())),
        };
        window.extend_from_slice(chunk.get(..read).unwrap_or_default());
        found_cobra = found_cobra || contains(&window, COBRA_MARKER);
        found_complete = found_complete || contains(&window, COMPLETE_MARKER);
        if found_cobra && found_complete {
            return Ok(true);
        }
        let keep_from = window.len().saturating_sub(overlap);
        window.drain(..keep_from);
    }
}

/// Whether `needle` occurs in `haystack`.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    let Some((&first, rest)) = needle.split_first() else {
        return true;
    };
    let mut offset = 0_usize;
    while let Some(tail) = haystack.get(offset..) {
        let Some(found) = tail.iter().position(|&byte| byte == first) else {
            return false;
        };
        let start = offset.saturating_add(found).saturating_add(1);
        let end = start.saturating_add(rest.len());
        match haystack.get(start..end) {
            Some(candidate) if candidate == rest => return true,
            Some(_) => offset = start,
            None => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_finds_markers_anywhere() {
        assert!(contains(b"xxspf13/cobra", COBRA_MARKER));
        assert!(contains(b"spf13/cobraxx", COBRA_MARKER));
        assert!(contains(b"sspf13/cobra", COBRA_MARKER));
        assert!(!contains(b"spf13/cobr", COBRA_MARKER));
        assert!(!contains(b"", COBRA_MARKER));
        assert!(contains(b"abc", b""));
    }
}
