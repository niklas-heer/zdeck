//! Atuin shell history provider for inline ghost text and `Ctrl-R` overlay.

use zdeck_core::{QueryError, QueryReply, QueryRequest, SourceId};

use crate::{CancelToken, Provider};

/// Provider querying the local `atuin` history database.
#[derive(Debug, Default)]
pub struct AtuinProvider;

impl AtuinProvider {
    /// Creates a new Atuin provider.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Provider for AtuinProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Atuin
    }

    fn run(&self, request: &QueryRequest, _cancel: &CancelToken) -> QueryReply {
        QueryReply {
            generation: request.generation,
            source: SourceId::Atuin,
            outcome: Err(QueryError::Unavailable),
        }
    }
}
