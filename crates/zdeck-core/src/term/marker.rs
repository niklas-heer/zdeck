//! Authenticated OSC 7734 lifecycle marker payload parsing.
//!
//! A complete marker frame looks like
//! `ESC ] 7734 ; <nonce> ; <verb> [; <arg>...] (BEL | ESC \)`. This module
//! only parses the payload between `7734;` and the terminator; framing and
//! chunk reassembly live in [`super::PtyScanner`].

use crate::proto::{Marker, Micros, Seq};

/// Largest complete OSC 7734 frame (introducer, payload, and terminator
/// included) that the scanner will ever authenticate. Longer frames pass
/// through verbatim.
pub const MAX_MARKER_FRAME: usize = 512;

/// Number of fractional digits kept when converting seconds to microseconds.
const MICROS_DIGITS: usize = 6;

/// Parses `<nonce>;<verb>[;<arg>...]` into a [`Marker`].
///
/// Returns `None` unless `nonce` is non-empty, the payload nonce matches it
/// byte-for-byte, and the verb and every argument parse cleanly with the exact
/// expected arity. Callers must then pass the whole frame through verbatim.
#[must_use]
pub fn parse_marker_payload(payload: &[u8], nonce: &[u8]) -> Option<Marker> {
    if nonce.is_empty() {
        return None;
    }
    let mut fields = payload.split(|&byte| byte == b';');
    if !nonce_eq(fields.next()?, nonce) {
        return None;
    }
    let verb = fields.next()?;
    let args: Vec<&[u8]> = fields.collect();
    match (verb, args.as_slice()) {
        (b"end", [seq, exit_code, at]) => Some(Marker::End {
            seq: parse_seq(seq)?,
            exit_code: parse_exit_code(exit_code)?,
            at_micros: parse_epoch(at)?,
        }),
        (b"ready", [seq]) => Some(Marker::Ready {
            seq: parse_seq(seq)?,
        }),
        (b"accept", []) => Some(Marker::Accept),
        (b"echoed", []) => Some(Marker::Echoed),
        (b"start", [seq, at]) => Some(Marker::Start {
            seq: parse_seq(seq)?,
            at_micros: parse_epoch(at)?,
        }),
        (b"cont", []) => Some(Marker::Continuation),
        _ => None,
    }
}

/// Compares two byte strings without short-circuiting on the first mismatch.
fn nonce_eq(given: &[u8], expected: &[u8]) -> bool {
    given.len() == expected.len()
        && given
            .iter()
            .zip(expected)
            .fold(0_u8, |acc, (left, right)| acc | (left ^ right))
            == 0
}

/// Parses a non-empty run of ASCII decimal digits with overflow checking.
fn parse_u64(digits: &[u8]) -> Option<u64> {
    if digits.is_empty() {
        return None;
    }
    digits.iter().try_fold(0_u64, |acc, &byte| {
        acc.checked_mul(10)?.checked_add(decimal_digit(byte)?)
    })
}

/// Converts one ASCII decimal digit to its value.
fn decimal_digit(byte: u8) -> Option<u64> {
    byte.is_ascii_digit()
        .then(|| byte.checked_sub(b'0').map(u64::from))
        .flatten()
}

fn parse_seq(field: &[u8]) -> Option<Seq> {
    parse_u64(field).map(Seq)
}

/// Parses an optionally negative decimal `i32` exit status.
fn parse_exit_code(field: &[u8]) -> Option<i32> {
    match field.split_first() {
        Some((b'-', magnitude)) => {
            let magnitude = i64::try_from(parse_u64(magnitude)?).ok()?;
            i32::try_from(magnitude.checked_neg()?).ok()
        }
        _ => i32::try_from(parse_u64(field)?).ok(),
    }
}

/// Parses an epoch timestamp into whole microseconds.
///
/// Integers are taken as microseconds. Values with a `.` (or a locale `,`)
/// decimal separator, such as Zsh `$EPOCHREALTIME`, are taken as seconds;
/// the fraction is truncated to microseconds using integer arithmetic only.
fn parse_epoch(field: &[u8]) -> Option<Micros> {
    let Some(separator) = field.iter().position(|&byte| byte == b'.' || byte == b',') else {
        return parse_u64(field).map(Micros);
    };
    let (secs, rest) = field.split_at_checked(separator)?;
    let fraction = rest.get(1..)?;
    let secs = parse_u64(secs)?;
    if fraction.is_empty() || !fraction.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let micros = fraction
        .iter()
        .copied()
        .chain(std::iter::repeat(b'0'))
        .take(MICROS_DIGITS)
        .try_fold(0_u64, |acc, byte| {
            acc.checked_mul(10)?.checked_add(decimal_digit(byte)?)
        })?;
    secs.checked_mul(1_000_000)?.checked_add(micros).map(Micros)
}

#[cfg(test)]
mod tests {
    use super::{parse_epoch, parse_exit_code, parse_marker_payload};
    use crate::proto::{Marker, Micros, Seq};

    const NONCE: &[u8] = b"0123456789abcdef0123456789abcdef";

    fn payload(rest: &str) -> Vec<u8> {
        let mut bytes = NONCE.to_vec();
        bytes.push(b';');
        bytes.extend_from_slice(rest.as_bytes());
        bytes
    }

    #[test]
    fn parses_every_verb() {
        assert_eq!(
            parse_marker_payload(&payload("end;7;130;1700000000123456"), NONCE),
            Some(Marker::End {
                seq: Seq(7),
                exit_code: 130,
                at_micros: Micros(1_700_000_000_123_456),
            })
        );
        assert_eq!(
            parse_marker_payload(&payload("ready;8"), NONCE),
            Some(Marker::Ready { seq: Seq(8) })
        );
        assert_eq!(
            parse_marker_payload(&payload("accept"), NONCE),
            Some(Marker::Accept)
        );
        assert_eq!(
            parse_marker_payload(&payload("start;9;1700000000.5"), NONCE),
            Some(Marker::Start {
                seq: Seq(9),
                at_micros: Micros(1_700_000_000_500_000),
            })
        );
        assert_eq!(
            parse_marker_payload(&payload("cont"), NONCE),
            Some(Marker::Continuation)
        );
        assert_eq!(
            parse_marker_payload(&payload("echoed"), NONCE),
            Some(Marker::Echoed)
        );
    }

    #[test]
    fn rejects_wrong_nonce_arity_and_garbage() {
        let wrong = b"0123456789abcdef0123456789abcdeX;accept";
        assert_eq!(parse_marker_payload(wrong, NONCE), None);
        assert_eq!(parse_marker_payload(b"short;accept", NONCE), None);
        assert_eq!(parse_marker_payload(b";accept", b""), None);
        for bad in [
            "accept;1",
            "echoed;1",
            "cont;",
            "ready",
            "ready;",
            "ready;+1",
            "ready;1x",
            "ready;18446744073709551616",
            "end;1;0",
            "end;1;0;1;2",
            "end;1;--1;5",
            "end;1;2147483648;5",
            "start;1;.5",
            "start;1;5.",
            "start;1;5.1.2",
            "start;1;5.-1",
            "start;1;18446744073709.551616",
            "launch",
            "",
        ] {
            assert_eq!(parse_marker_payload(&payload(bad), NONCE), None, "{bad}");
        }
    }

    #[test]
    fn exit_codes_cover_i32_range() {
        assert_eq!(parse_exit_code(b"0"), Some(0));
        assert_eq!(parse_exit_code(b"-1"), Some(-1));
        assert_eq!(parse_exit_code(b"-2147483648"), Some(i32::MIN));
        assert_eq!(parse_exit_code(b"2147483647"), Some(i32::MAX));
        assert_eq!(parse_exit_code(b"-"), None);
    }

    #[test]
    fn epoch_realtime_is_exact() {
        // 0.1 + float rounding would give ...099999 with f64 arithmetic.
        assert_eq!(
            parse_epoch(b"1700000000.100000"),
            Some(Micros(1_700_000_000_100_000))
        );
        assert_eq!(
            parse_epoch(b"1700000000.123456789"),
            Some(Micros(1_700_000_000_123_456))
        );
        assert_eq!(
            parse_epoch(b"1700000000,25"),
            Some(Micros(1_700_000_000_250_000))
        );
        assert_eq!(parse_epoch(b"42"), Some(Micros(42)));
        assert_eq!(parse_epoch(b"0.000001"), Some(Micros(1)));
    }
}
