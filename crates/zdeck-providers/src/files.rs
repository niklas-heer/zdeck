//! Bounded file and directory walk feeding the `Ctrl-T` overlay.
//!
//! The walk streams [`QueryData::Files`] batches through
//! [`Provider::run_streaming`]. This stub answers every walk with one empty,
//! final batch.

use zdeck_core::{QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId};

use crate::{CancelToken, Provider};

/// Provider walking the file tree below a root directory.
#[derive(Debug, Clone, Default)]
pub struct FileWalkProvider;

impl FileWalkProvider {
    /// Creates a file walk provider.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Provider for FileWalkProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Files
    }

    fn run(&self, request: &QueryRequest, _cancel: &CancelToken) -> QueryReply {
        let outcome = match request.kind {
            QueryKind::FileWalk { .. } => Ok(QueryData::Files {
                entries: Vec::new(),
                done: true,
                truncated: false,
            }),
            _ => Err(QueryError::Unavailable),
        };
        QueryReply {
            generation: request.generation,
            source: SourceId::Files,
            outcome,
        }
    }
}
