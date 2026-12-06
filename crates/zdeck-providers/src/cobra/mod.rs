//! Cobra `__complete` completion probe for Go CLIs without Carapace specs.
//!
//! A probe runs only on an explicit `Tab`, and only after the binary passed a
//! non-executing inspection and strict `PATH` trust checks. This stub reports
//! every request as unavailable.

mod cache;
mod detect;
mod parse;
mod trust;

use zdeck_core::{QueryError, QueryReply, QueryRequest, SourceId};

use crate::{CancelToken, Provider};

/// Provider asking trusted Cobra binaries for their own completions.
#[derive(Debug, Clone, Default)]
pub struct CobraProvider;

impl CobraProvider {
    /// Creates a Cobra completion provider.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Provider for CobraProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Cobra
    }

    fn run(&self, request: &QueryRequest, _cancel: &CancelToken) -> QueryReply {
        QueryReply {
            generation: request.generation,
            source: SourceId::Cobra,
            outcome: Err(QueryError::Unavailable),
        }
    }
}
