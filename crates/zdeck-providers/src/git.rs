//! Async Git repository status provider for the `zdeck` status bar.

use zdeck_core::{QueryError, QueryReply, QueryRequest, SourceId};

use crate::{CancelToken, Provider};

/// Provider inspecting Git branch, dirty counts, and upstream ahead/behind counts.
#[derive(Debug, Default)]
pub struct GitProvider;

impl GitProvider {
    /// Creates a new Git status provider.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Provider for GitProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Git
    }

    fn run(&self, request: &QueryRequest, _cancel: &CancelToken) -> QueryReply {
        QueryReply {
            generation: request.generation,
            source: SourceId::Git,
            outcome: Err(QueryError::Unavailable),
        }
    }
}
