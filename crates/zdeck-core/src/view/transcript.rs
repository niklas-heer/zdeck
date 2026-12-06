//! Committed transcript formatter for submitted and cancelled commands.

use super::editor::{CONTINUATION_PREFIX, highlighted_lines};
use crate::proto::{HighlightSpan, Role, StyledLine, StyledSpan};

/// Glyph that opens the first line of a committed command.
const PROMPT_GLYPH: &str = "❯ ";

/// Formats a submitted or cancelled command as transcript lines.
///
/// The first line starts with `❯ `, and continuation lines start with `· `.
/// Syntax roles from `spans` color the command text. A cancelled command is
/// dimmed throughout and ends with ` ^C`. The output carries no right-aligned
/// padding or decoration, so copying a line from scrollback yields exactly the
/// command text.
///
/// ```
/// use zdeck_core::proto::{ByteSpan, HighlightSpan, Role};
/// use zdeck_core::view::format_committed_lines;
///
/// let spans = [HighlightSpan { span: ByteSpan::new(0, 2).unwrap(), role: Role::SyntaxCommand }];
/// let lines = format_committed_lines("ls", &spans, false);
/// assert_eq!(lines.len(), 1);
/// ```
#[must_use]
pub fn format_committed_lines(
    command: &str,
    spans: &[HighlightSpan],
    cancelled: bool,
) -> Vec<StyledLine> {
    let mut lines = highlighted_lines(command, spans);

    for (index, line) in lines.iter_mut().enumerate() {
        let glyph = if index == 0 {
            StyledSpan::new(PROMPT_GLYPH, Role::PromptSymbol)
        } else {
            StyledSpan::new(CONTINUATION_PREFIX, Role::Dimmed)
        };
        line.spans.insert(0, glyph);
    }

    if cancelled {
        for span in lines.iter_mut().flat_map(|line| line.spans.iter_mut()) {
            span.role = Role::Dimmed;
        }
        let mark = if command.is_empty() { "^C" } else { " ^C" };
        if let Some(last) = lines.last_mut() {
            last.spans.push(StyledSpan::new(mark, Role::Dimmed));
        }
    }

    lines
}
