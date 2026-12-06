//! Length-prefixed FIFO frame codec for [`zdeck_core::ShellRequest`] and [`zdeck_core::ShellFrame`].

use zdeck_core::{ShellFrame, ShellRequest};

/// Errors encountered while decoding a control frame from Zsh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// Incomplete frame header or payload.
    UnexpectedEof,
    /// Invalid frame header or field length.
    InvalidHeader(String),
    /// Frame exceeded safety bounds.
    FrameTooLarge,
}

/// Encodes a [`ShellRequest`] into a length-prefixed wire frame.
#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn encode_request(_request: &ShellRequest) -> Vec<u8> {
    Vec::new()
}

/// Decodes one [`ShellFrame`] from the front of `bytes`, returning `(frame, bytes_consumed)`.
///
/// # Errors
/// Returns [`CodecError`] when the frame is malformed or incomplete.
#[allow(clippy::missing_const_for_fn)]
pub fn decode_frame(_bytes: &[u8]) -> Result<(ShellFrame, usize), CodecError> {
    Err(CodecError::UnexpectedEof)
}
