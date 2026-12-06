//! Contextual command info engine (active command synopsis, subcommand, flag help, examples).

use crate::proto::{Candidate, CommandInfoData, CursorContext, InfoView};

/// Builds an [`InfoView`] from cursor context, selected candidate, and optional provider metadata.
#[must_use]
pub fn build_info_view(
    _ctx: &CursorContext,
    selected: Option<&Candidate>,
    provider_info: Option<&CommandInfoData>,
) -> Option<InfoView> {
    if let Some(info) = provider_info {
        return Some(InfoView {
            title: info.synopsis.clone(),
            summary: info.summary.clone(),
            active_flag: info.active_flag.clone(),
            expected_arg: info.expected_arg.clone(),
            examples: info.examples.clone(),
        });
    }
    selected.and_then(|cand| {
        cand.description.as_ref().map(|desc| InfoView {
            title: cand.display.clone(),
            summary: desc.clone(),
            active_flag: None,
            expected_arg: None,
            examples: Vec::new(),
        })
    })
}
