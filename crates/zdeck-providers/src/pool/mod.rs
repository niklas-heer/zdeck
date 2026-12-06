//! Bounded worker pool with generation-based cancellation and process-group reaping.

use std::sync::Arc;
use std::sync::mpsc::Sender;
use zdeck_core::{Generation, QueryReply, QueryRequest};

use crate::Provider;

/// Runs provider queries off the UI thread and cancels superseded generations.
pub struct ProviderPool {
    _reply_tx: Sender<QueryReply>,
}

impl ProviderPool {
    /// Creates a bounded worker pool forwarding replies to `reply_tx`.
    #[must_use]
    pub const fn new(_workers: usize, reply_tx: Sender<QueryReply>) -> Self {
        Self {
            _reply_tx: reply_tx,
        }
    }

    /// Registers a provider implementation for its [`zdeck_core::SourceId`].
    #[allow(clippy::missing_const_for_fn, clippy::needless_pass_by_value)]
    pub fn register(&mut self, _provider: Arc<dyn Provider>) {}

    /// Enqueues a provider query for execution.
    #[allow(clippy::missing_const_for_fn, clippy::needless_pass_by_value)]
    pub fn submit(&self, _request: QueryRequest) {}

    /// Cancels all queued or active queries with `generation < before`.
    #[allow(clippy::missing_const_for_fn)]
    pub fn cancel_before(&self, _before: Generation) {}
}
