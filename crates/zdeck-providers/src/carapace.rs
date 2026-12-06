//! Carapace external completion provider (`carapace <cmd> export`).

use zdeck_core::{QueryError, QueryReply, QueryRequest, SourceId};

use crate::{CancelToken, Provider};

/// Provider invoking the local `carapace` binary.
#[derive(Debug, Default)]
pub struct CarapaceProvider;

impl CarapaceProvider {
    /// Creates a new Carapace provider.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Provider for CarapaceProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Carapace
    }

    fn run(&self, request: &QueryRequest, _cancel: &CancelToken) -> QueryReply {
        QueryReply {
            generation: request.generation,
            source: SourceId::Carapace,
            outcome: Err(QueryError::Unavailable),
        }
    }
}
