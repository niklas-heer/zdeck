//! In-process filesystem path and `PATH` executable completion provider.

use zdeck_core::{QueryError, QueryReply, QueryRequest, SourceId};

use crate::{CancelToken, Provider};

/// Fast in-process filesystem and `PATH` command provider.
#[derive(Debug, Default)]
pub struct FilesystemProvider;

impl FilesystemProvider {
    /// Creates a new filesystem/PATH completion provider.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Provider for FilesystemProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Filesystem
    }

    fn run(&self, request: &QueryRequest, _cancel: &CancelToken) -> QueryReply {
        QueryReply {
            generation: request.generation,
            source: SourceId::Filesystem,
            outcome: Err(QueryError::Unavailable),
        }
    }
}
