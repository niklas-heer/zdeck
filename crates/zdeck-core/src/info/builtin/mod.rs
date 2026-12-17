//! Built-in, zero-I/O knowledge base of everyday developer commands.
//!
//! Every entry is a `&'static` [`CommandSpec`] so lookups never allocate or
//! touch the filesystem. Live provider metadata (for example Carapace) takes
//! precedence over these tables in [`build_info_view`](super::build_info_view);
//! the tables make the info panel useful out of the box when no provider
//! answered yet.

mod build;
mod cargo;
mod containers;
mod git;
mod infra;
mod languages;
mod modern;
mod packages;
mod shell;
mod tools;
mod unix;

use super::spec::CommandSpec;

/// All built-in top-level command specs.
pub static BUILTIN_SPECS: &[&CommandSpec] = &[
    &git::GIT,
    &cargo::CARGO,
    &containers::DOCKER,
    &containers::KUBECTL,
    &infra::HELM,
    &infra::PODMAN,
    &infra::TERRAFORM,
    &languages::UV,
    &languages::NPM,
    &languages::PNPM,
    &languages::BUN,
    &languages::GO,
    &languages::RUSTUP,
    &languages::PIP,
    &languages::PYTEST,
    &languages::RUFF,
    &build::CMAKE,
    &build::NINJA,
    &modern::BAT,
    &modern::FZF,
    &modern::EZA,
    &modern::ZOXIDE,
    &infra::PSQL,
    &infra::SQLITE3,
    &infra::OPENSSL,
    &infra::GPG,
    &tools::RG,
    &tools::FD,
    &tools::CURL,
    &tools::SSH,
    &tools::TAR,
    &tools::RSYNC,
    &tools::FIND,
    &tools::SYSTEMCTL,
    &tools::TMUX,
    &tools::GH,
    &tools::MISE,
    &tools::JQ,
    &tools::BREW,
    &packages::PACMAN,
    &packages::YAY,
    &packages::PARU,
    &packages::APT,
    &packages::APT_GET,
    &packages::DNF,
    &packages::APK,
    &packages::ZYPPER,
    &packages::FLATPAK,
    &packages::NIX,
    &packages::OMARCHY,
    &shell::CD,
    &shell::EXPORT,
    &shell::CHMOD,
    &shell::LN,
    &unix::LS,
    &unix::GREP,
    &unix::CP,
    &unix::MV,
    &unix::RM,
    &unix::MKDIR,
    &unix::CHOWN,
    &unix::DU,
    &unix::DF,
    &unix::PS,
    &unix::KILL,
    &unix::SED,
    &unix::AWK,
    &unix::SORT,
    &unix::HEAD,
    &unix::TAIL,
    &unix::WC,
    &unix::XARGS,
    &unix::DIFF,
    &unix::SCP,
    &unix::JOURNALCTL,
    &unix::SS,
    &unix::IP,
    &unix::MAKE,
    &unix::JUST,
    &unix::PYTHON,
];

pub use shell::builtin_summary;

/// Looks up the built-in spec for a top-level command name such as `"git"`.
///
/// Accepts a path (`/usr/bin/git`) and matches on its final component.
#[must_use]
pub fn lookup(command: &str) -> Option<&'static CommandSpec> {
    let name = command.rsplit('/').next().unwrap_or(command);
    BUILTIN_SPECS
        .iter()
        .copied()
        .find(|spec| spec.is_named(name))
}
