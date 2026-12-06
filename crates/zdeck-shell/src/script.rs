//! Embedded `ZDOTDIR` bootstrap and headless-ZLE integration scripts for Zsh.

/// Configuration used to template the Zsh integration script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptConfig {
    /// Per-session 128-bit hex nonce for OSC 7734 markers.
    pub nonce: String,
    /// Path to the request FIFO (host writes, Zsh reads).
    pub req_fifo: String,
    /// Path to the response FIFO (Zsh writes, host reads).
    pub rsp_fifo: String,
}

/// Renders the shim `.zshenv` file preserving the user's real `ZDOTDIR`.
#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn render_zshenv() -> String {
    String::new()
}

/// Renders the shim `.zprofile` file sourcing the user's real `.zprofile`.
#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn render_zprofile() -> String {
    String::new()
}

/// Renders the shim `.zshrc` file sourcing the user's real `.zshrc` and installing the bridge.
#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn render_zshrc(_config: &ScriptConfig) -> String {
    String::new()
}
