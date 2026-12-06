//! Fuzzy matching and scoring of overlay rows.
//!
//! Reserved for the shared overlay matcher that produces
//! [`OverlayRowView::match_indices`](crate::OverlayRowView) for the history,
//! directory, files, and theme overlays. Until it lands, overlays filter with
//! the case-insensitive term filter in the parent module.
