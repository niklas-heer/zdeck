//! Reading job output safely for a terminal.
//!
//! Logs hold the program's raw bytes. They are never written to the terminal
//! as they are: [`Sanitizer`] drops escape sequences (colors, cursor moves,
//! OSC 52 clipboard writes, title changes, hyperlinks), control characters,
//! and invisible or bidirectional characters. A carriage return starts the
//! line again, so progress bars show their last state. Invalid UTF-8 becomes
//! U+FFFD.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::time::Duration;

use rustix::fs::OFlags;

use super::store::{self, LOG, OLD_LOG};
use crate::history_store::open_file;

/// Longest line kept, in characters. Longer lines are cut.
const MAX_LINE_CHARS: usize = 4096;
const FOLLOW_TICK: Duration = Duration::from_millis(200);

/// Streaming terminal sanitizer. Bytes may arrive in any split; escape
/// sequences and UTF-8 characters spanning two reads are handled.
#[derive(Default)]
pub struct Sanitizer {
    parser: vte::Parser,
    lines: Lines,
    /// Start of a UTF-8 character cut off at the end of the last read.
    pending: Vec<u8>,
}

#[derive(Default)]
struct Lines {
    current: String,
    chars: usize,
    carriage: bool,
    done: Vec<String>,
}

impl Lines {
    fn push(&mut self, ch: char) {
        if self.carriage {
            self.current.clear();
            self.chars = 0;
            self.carriage = false;
        }
        if self.chars < MAX_LINE_CHARS {
            self.current.push(ch);
            self.chars = self.chars.saturating_add(1);
        }
    }
}

impl vte::Perform for Lines {
    fn print(&mut self, ch: char) {
        if store::safe_char(ch) {
            self.push(ch);
        }
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' => {
                self.done.push(std::mem::take(&mut self.current));
                self.chars = 0;
                self.carriage = false;
            }
            b'\r' => self.carriage = true,
            b'\t' => {
                for _ in 0..4 {
                    self.push(' ');
                }
            }
            _ => {}
        }
    }
}

impl Sanitizer {
    /// Feeds raw bytes and returns the lines they completed.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        // vte drops a byte after a character split across two reads, so
        // hold an incomplete trailing character back until it is complete.
        let mut joined = std::mem::take(&mut self.pending);
        joined.extend_from_slice(bytes);
        let cut = incomplete_tail(&joined);
        self.pending = joined.split_off(joined.len().saturating_sub(cut));
        self.parser.advance(&mut self.lines, &joined);
        std::mem::take(&mut self.lines.done)
    }

    /// Returns the unfinished last line, if it holds text.
    pub fn finish(&mut self) -> Option<String> {
        let pending = std::mem::take(&mut self.pending);
        self.parser.advance(&mut self.lines, &pending);
        self.lines.chars = 0;
        let line = std::mem::take(&mut self.lines.current);
        (!line.is_empty()).then_some(line)
    }
}

/// Length of an incomplete UTF-8 character at the end of `bytes`.
fn incomplete_tail(bytes: &[u8]) -> usize {
    for back in 1..=3_usize.min(bytes.len()) {
        let Some(&byte) = bytes.get(bytes.len().saturating_sub(back)) else {
            break;
        };
        if byte & 0xC0 == 0x80 {
            continue;
        }
        let needed = match byte {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => return 0,
        };
        return if needed > back { back } else { 0 };
    }
    0
}

/// Sanitizes a complete byte buffer into lines.
#[cfg(test)]
pub fn sanitize(bytes: &[u8]) -> Vec<String> {
    let mut sanitizer = Sanitizer::default();
    let mut lines = sanitizer.feed(bytes);
    lines.extend(sanitizer.finish());
    lines
}

/// Writes text to stdout; a closed pipe means the reader is done.
enum Out {
    Open,
    Closed,
}

fn emit(out: &mut impl Write, lines: &[String]) -> io::Result<Out> {
    for line in lines {
        match writeln!(out, "{line}") {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => return Ok(Out::Closed),
            Err(err) => return Err(err),
        }
    }
    match out.flush() {
        Ok(()) => Ok(Out::Open),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(Out::Closed),
        Err(err) => Err(err),
    }
}

/// Prints the last `tail` lines (all with `None`), then keeps printing new
/// output until the job ends when `follow` is set.
pub fn show(root: &Path, id: u64, tail: Option<usize>, follow: bool) -> Result<(), String> {
    let job_fd = store::open_job(root, id)
        .map_err(|err| format!("cannot open job {id}: {err}"))?
        .ok_or_else(|| format!("no job {id}"))?;
    let mut sanitizer = Sanitizer::default();
    let mut lines = Vec::new();
    if let Some(old) = open_log(&job_fd, OLD_LOG)? {
        read_into(&old, &mut sanitizer, &mut lines)?;
    }
    let mut current = open_log(&job_fd, LOG)?;
    if let Some(file) = &current {
        read_into(file, &mut sanitizer, &mut lines)?;
    }
    if let Some(keep) = tail {
        let skip = lines.len().saturating_sub(keep);
        lines.drain(..skip);
    }
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let write_err = |err: io::Error| format!("cannot write output: {err}");
    if matches!(emit(&mut out, &lines).map_err(write_err)?, Out::Closed) {
        return Ok(());
    }
    if follow {
        loop {
            // Check the state first, then drain: output written before the
            // job ended is always printed.
            let ended = store::state(&job_fd).is_final();
            let mut fresh = Vec::new();
            if let Some(file) = &current {
                read_into(file, &mut sanitizer, &mut fresh)?;
            }
            if rotated(&job_fd, current.as_ref()) {
                // The writer renamed the old segment before switching, so
                // draining the old handle once more loses nothing.
                if let Some(file) = &current {
                    read_into(file, &mut sanitizer, &mut fresh)?;
                }
                current = open_log(&job_fd, LOG)?;
                if let Some(file) = &current {
                    read_into(file, &mut sanitizer, &mut fresh)?;
                }
            }
            if matches!(emit(&mut out, &fresh).map_err(write_err)?, Out::Closed) {
                return Ok(());
            }
            if ended {
                break;
            }
            std::thread::sleep(FOLLOW_TICK);
        }
    }
    let rest: Vec<String> = sanitizer.finish().into_iter().collect();
    emit(&mut out, &rest).map_err(write_err)?;
    Ok(())
}

fn open_log(job_fd: &OwnedFd, name: &str) -> Result<Option<File>, String> {
    open_file(job_fd, name, OFlags::RDONLY).map_err(|err| format!("cannot open job output: {err}"))
}

/// Reads from the file's position to its end, at most one log's worth.
fn read_into(
    file: &File,
    sanitizer: &mut Sanitizer,
    lines: &mut Vec<String>,
) -> Result<(), String> {
    let mut bytes = Vec::new();
    let reader = file;
    reader
        .take(store::MAX_LOG_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("cannot read job output: {err}"))?;
    lines.extend(sanitizer.feed(&bytes));
    Ok(())
}

/// Whether `output.log` now names a different file than the open handle.
fn rotated(job_fd: &OwnedFd, current: Option<&File>) -> bool {
    let on_disk = rustix::fs::statat(job_fd, LOG, rustix::fs::AtFlags::SYMLINK_NOFOLLOW).ok();
    match (current, on_disk) {
        (None, Some(_)) => true,
        (Some(file), Some(disk)) => rustix::fs::fstat(file.as_fd())
            .is_ok_and(|open| open.st_ino != disk.st_ino || open.st_dev != disk.st_dev),
        (_, None) => false,
    }
}

/// Appends program output to the log, rotating into `output.old.log` once a
/// segment is full. Write errors (a full disk) drop output but keep
/// draining, so the program never blocks on a full pipe.
pub fn pump(mut reader: impl Read, job_fd: &OwnedFd) {
    let open = || {
        open_file(
            job_fd,
            LOG,
            OFlags::WRONLY | OFlags::CREATE | OFlags::APPEND,
        )
        .ok()
        .flatten()
    };
    let mut log = open();
    let mut size = log
        .as_ref()
        .and_then(|file| file.metadata().ok())
        .map_or(0, |meta| meta.len());
    let mut buf = [0_u8; 8192];
    loop {
        let read = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let Some(chunk) = buf.get(..read) else { break };
        let len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
        if size.saturating_add(len) > store::LOG_SEGMENT_BYTES && size > 0 {
            if rustix::fs::renameat(job_fd, LOG, job_fd, OLD_LOG).is_ok() {
                log = open();
                size = 0;
            } else {
                log = None;
            }
        }
        if let Some(file) = log.as_mut() {
            if file.write_all(chunk).is_ok() {
                size = size.saturating_add(len);
            } else {
                log = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_escapes_controls_and_invisible_text() {
        let raw = b"\x1b[31mred\x1b[0m ok\n\x1b]52;c;ZXZpbA==\x07after\n\x1b]0;title\x07t\xe2\x80\xaeext\x07\n";
        assert_eq!(sanitize(raw), vec!["red ok", "after", "text"]);
    }

    #[test]
    fn carriage_returns_keep_the_last_state() {
        assert_eq!(sanitize(b"10%\r50%\r100%\ndone\r\n"), vec!["100%", "done"]);
    }

    #[test]
    fn split_sequences_and_utf8_survive_chunking() {
        let raw = "a\u{1b}[1mb\u{1b}[0m é ✓\n".as_bytes();
        for split in 0..raw.len() {
            let (left, right) = raw.split_at(split);
            let mut sanitizer = Sanitizer::default();
            let mut lines = sanitizer.feed(left);
            lines.extend(sanitizer.feed(right));
            assert_eq!(lines, vec!["ab é ✓"], "split at {split}");
        }
    }

    #[test]
    fn long_lines_are_cut_and_invalid_utf8_is_replaced() {
        let long = vec![b'x'; MAX_LINE_CHARS + 50];
        assert_eq!(sanitize(&long)[0].chars().count(), MAX_LINE_CHARS);
        assert_eq!(sanitize(b"a\xffb"), vec!["a\u{fffd}b"]);
    }

    #[test]
    fn pump_rotates_within_bounds() {
        let tmp = tempfile::tempdir().unwrap();
        let fd = crate::history_store::open_dir(tmp.path(), true)
            .unwrap()
            .unwrap();
        let chunk = vec![b'y'; 4096];
        let total = usize::try_from(store::MAX_LOG_BYTES * 3).unwrap();
        let data: Vec<u8> = chunk.iter().copied().cycle().take(total).collect();
        pump(data.as_slice(), &fd);
        let size = |name: &str| std::fs::metadata(tmp.path().join(name)).unwrap().len();
        assert!(size(LOG) <= store::LOG_SEGMENT_BYTES);
        assert!(size(OLD_LOG) <= store::LOG_SEGMENT_BYTES);
        assert!(size(LOG) + size(OLD_LOG) <= store::MAX_LOG_BYTES);
    }
}
