//! Zoxide directory frecency completion and `Alt-C` overlay provider.

use zdeck_core::{QueryError, QueryReply, QueryRequest, SourceId};

use crate::{CancelToken, Provider};

/// Provider querying the local `zoxide` database.
#[derive(Debug, Default)]
pub struct ZoxideProvider;

impl ZoxideProvider {
    /// Creates a new Zoxide provider.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Provider for ZoxideProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Zoxide
    }

    fn run(&self, request: &QueryRequest, _cancel: &CancelToken) -> QueryReply {
        QueryReply {
            generation: request.generation,
            source: SourceId::Zoxide,
            outcome: Err(QueryError::Unavailable),
        }
    }
}
