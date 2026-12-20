//! Asynchronous completion, history, directory, and Git status providers
//! executed on a bounded worker pool with prompt cancellation.

pub mod atuin;
pub mod carapace;
pub mod cobra;
pub mod diagnostics;
pub mod discovery;
pub mod files;
pub mod fs;
pub mod git;
pub mod knowledge;
pub mod packages;
pub mod plugin;
pub mod plugin_editor;
pub mod pool;
pub mod registry;
pub mod tool_path;
pub mod widgets;
pub mod xray;
pub mod zoxide;

pub use tool_path::{resolve_trusted_tool, trusted_child_path};

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use zdeck_core::{QueryReply, QueryRequest, SourceId};

/// Cooperative cancellation token checked by providers and subprocess wrappers.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    /// Creates a new active cancellation token.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Signals cancellation to all clones of this token.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// Returns `true` if cancellation has been requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Uniform trait implemented by every completion/history/context provider.
pub trait Provider: Send + Sync {
    /// Unique [`SourceId`] served by this provider.
    fn source_id(&self) -> SourceId;

    /// Executes `request`, honoring `cancel` promptly.
    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply;

    /// Executes `request`, passing each partial reply to `emit` as it becomes
    /// available.
    ///
    /// Streaming providers (for example, the `Ctrl-T` file walk) emit several
    /// batches and mark the last one done. The default runs [`Provider::run`]
    /// and emits its single reply.
    fn run_streaming(
        &self,
        request: &QueryRequest,
        cancel: &CancelToken,
        emit: &mut dyn FnMut(QueryReply),
    ) {
        emit(self.run(request, cancel));
    }
}
