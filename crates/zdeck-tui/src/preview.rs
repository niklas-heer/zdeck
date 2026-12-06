//! Sample deck view used to preview themes outside a live session.

use zdeck_core::{Mode, Size, ViewModel};

/// Returns a deterministic sample [`ViewModel`] for theme previews.
#[must_use]
pub fn sample_view() -> ViewModel {
    ViewModel {
        mode: Mode::Prompt,
        size: Size::default(),
        ..ViewModel::default()
    }
}
