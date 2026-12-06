//! Standard shell-integration sequences for the outer terminal.
//!
//! `zdeck` keeps its private OSC 7734 markers away from the outer terminal
//! and emits FinalTerm/OSC 133 prompt marks and OSC 7 working-directory
//! reports instead, so native prompt jumping and "open in cwd" keep working.
//! Every sequence is terminated with ST (`ESC \`).

/// OSC 133 `A`: a prompt is about to be drawn.
#[must_use]
pub const fn osc133_prompt_start() -> &'static [u8] {
    b"\x1b]133;A\x1b\\"
}

/// OSC 133 `B`: the prompt ended and command input begins.
#[must_use]
pub const fn osc133_command_start() -> &'static [u8] {
    b"\x1b]133;B\x1b\\"
}

/// OSC 133 `C`: the command was submitted and its output begins.
#[must_use]
pub const fn osc133_command_executed() -> &'static [u8] {
    b"\x1b]133;C\x1b\\"
}

/// OSC 133 `D;<exit>`: the command finished with `exit_code`.
#[must_use]
pub fn osc133_command_finished(exit_code: i32) -> Vec<u8> {
    format!("\x1b]133;D;{exit_code}\x1b\\").into_bytes()
}

/// OSC 7 `file://<hostname><cwd>` working-directory report.
///
/// Every byte of the path other than RFC 3986 unreserved characters and `/`
/// is percent-encoded, which also keeps control bytes from ending the OSC
/// early. A relative `cwd` gets a leading `/` so the hostname stays intact.
///
/// ```
/// use zdeck_core::term::osc7_cwd;
///
/// assert_eq!(
///     osc7_cwd("box", "/home/me/My Files/%"),
///     b"\x1b]7;file://box/home/me/My%20Files/%25\x1b\\".to_vec()
/// );
/// ```
#[must_use]
pub fn osc7_cwd(hostname: &str, cwd: &str) -> Vec<u8> {
    let mut out = b"\x1b]7;file://".to_vec();
    percent_encode(&mut out, hostname.as_bytes(), false);
    if !cwd.starts_with('/') {
        out.push(b'/');
    }
    percent_encode(&mut out, cwd.as_bytes(), true);
    out.extend_from_slice(b"\x1b\\");
    out
}

/// Appends `bytes`, keeping unreserved characters (and `/` when
/// `keep_slash` is set) and encoding everything else as `%XX`.
fn percent_encode(out: &mut Vec<u8>, bytes: &[u8], keep_slash: bool) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &byte in bytes {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if unreserved || (keep_slash && byte == b'/') {
            out.push(byte);
        } else {
            let high = HEX.get(usize::from(byte >> 4)).copied().unwrap_or(b'0');
            let low = HEX.get(usize::from(byte & 0x0f)).copied().unwrap_or(b'0');
            out.extend_from_slice(&[b'%', high, low]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        osc7_cwd, osc133_command_executed, osc133_command_finished, osc133_command_start,
        osc133_prompt_start,
    };

    #[test]
    fn osc133_marks() {
        assert_eq!(osc133_prompt_start(), b"\x1b]133;A\x1b\\");
        assert_eq!(osc133_command_start(), b"\x1b]133;B\x1b\\");
        assert_eq!(osc133_command_executed(), b"\x1b]133;C\x1b\\");
        assert_eq!(osc133_command_finished(0), b"\x1b]133;D;0\x1b\\".to_vec());
        assert_eq!(osc133_command_finished(-1), b"\x1b]133;D;-1\x1b\\".to_vec());
    }

    #[test]
    fn osc7_encodes_path_and_host() {
        assert_eq!(
            osc7_cwd("my host", "/tmp/ä;\x07/x~y"),
            b"\x1b]7;file://my%20host/tmp/%C3%A4%3B%07/x~y\x1b\\".to_vec()
        );
        assert_eq!(
            osc7_cwd("a/b", "rel"),
            b"\x1b]7;file://a%2Fb/rel\x1b\\".to_vec()
        );
        assert_eq!(osc7_cwd("", "/"), b"\x1b]7;file:///\x1b\\".to_vec());
    }
}
