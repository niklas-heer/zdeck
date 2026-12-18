//! The sandbox the `zdeck __help-probe` helper applies before running a probe.
//!
//! The helper is a freshly executed, single-threaded `zdeck`. It first starts
//! a new session ([`detach_session`]), so neither it nor the probe has a
//! controlling terminal: `/dev/tty` cannot be opened, and nothing can be typed
//! into the user's terminal. It then confines itself and replaces itself with
//! the probed binary, so the binary and everything it starts inherit the
//! confinement:
//!
//! - **Linux:** two layers, both required.
//!   - Landlock, best effort up to the newest ABI this build knows, for the
//!     file system: reading and executing stay allowed everywhere; writing,
//!     creating, removing, and renaming files are allowed only below the
//!     probe's private temporary directory (`$TMPDIR`) and on `/dev/null`.
//!     Newer ABIs add TCP (4), UDP (10), and UNIX socket (6, 9) restrictions
//!     and confine signals (6). Any ABI is accepted, because the seccomp
//!     layer covers sockets on every kernel.
//!   - A seccomp filter ([`seccomp`]): `socket()` fails for every address
//!     family, `ioctl(TIOCSTI)` fails, and `io_uring` is unavailable.
//!
//!   Both set `no_new_privs`, so set-user-ID binaries cannot regain rights.
//! - **macOS:** `/usr/bin/sandbox-exec` with [`macos_profile`]: no network,
//!   no Apple events, no signals to other processes, no terminal reads or
//!   ioctls, and no file writes outside the temporary directory and
//!   `/dev/null`.
//!
//! Without a usable sandbox (a kernel without Landlock or seccomp filters, a
//! Mac without `sandbox-exec`, any other system) the helper refuses with exit
//! status 126 instead of running the binary unconfined: a `--help` probe is a
//! convenience, and the user never asked to run that binary.
//!
//! The helper also lowers resource limits: [`CPU_LIMIT_SECS`] of CPU time,
//! [`FILE_SIZE_LIMIT`] per written file, and no core dumps.

use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rustix::process::{Resource, Rlimit};

use super::SandboxStatus;

#[cfg(target_os = "linux")]
pub mod seccomp;

/// Exit status of a helper that refused or failed to start the probe.
pub const REFUSED_EXIT: u8 = 126;

/// CPU seconds a probe may use.
pub const CPU_LIMIT_SECS: u64 = 3;

/// Largest file a probe may write, in bytes.
pub const FILE_SIZE_LIMIT: u64 = 1024 * 1024;

/// Path of the macOS sandbox launcher.
pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Parameter name the macOS profile reads the writable directory from.
pub const PROFILE_TMP_PARAM: &str = "PROBE_TMP";

/// Permission bits for group and other access.
const SHARED_ACCESS: u32 = 0o077;

/// Reports which sandbox the helper would apply on this host.
#[must_use]
pub fn status() -> SandboxStatus {
    platform::status()
}

/// Entry point of the helper; see [`super::run_probe_helper`].
pub fn run_helper(args: &[OsString]) -> ExitCode {
    let request = match prepare(args) {
        Ok(request) => request,
        Err(message) => return refuse(&message),
    };
    if let Err(message) = detach_session() {
        return refuse(&message);
    }
    apply_limits();
    let err = platform::confine_and_exec(&request);
    refuse(&err)
}

/// Starts a new session and process group led by the helper.
///
/// The probe then has no controlling terminal, so it cannot open `/dev/tty`,
/// read the user's keystrokes, or inject input with `TIOCSTI`; and its
/// process group ID equals its process ID, which the supervisor kills.
/// `setsid` fails when the caller already leads a process group, which is why
/// the provider starts the helper without one.
///
/// # Errors
///
/// Returns why no new session could be started.
pub fn detach_session() -> Result<(), String> {
    rustix::process::setsid()
        .map(drop)
        .map_err(|err| format!("cannot start a new session: {err}"))
}

fn refuse(message: &str) -> ExitCode {
    let _ = writeln!(
        std::io::stderr(),
        "zdeck {}: {message}",
        super::HELP_PROBE_ARG
    );
    ExitCode::from(REFUSED_EXIT)
}

/// What the helper was asked to run, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperRequest {
    /// Absolute path of the binary to run.
    pub binary: PathBuf,
    /// Its arguments.
    pub args: Vec<OsString>,
    /// Canonical private directory the probe may write to.
    pub temp: PathBuf,
}

/// Parses `[--] <binary> <args...>` and the `TMPDIR` the provider set.
fn prepare(args: &[OsString]) -> Result<HelperRequest, String> {
    let args = match args.split_first() {
        Some((first, rest)) if first == "--" => rest,
        _ => args,
    };
    let (binary, rest) = args
        .split_first()
        .ok_or_else(|| "usage: -- <binary> [args...]".to_owned())?;
    let binary = PathBuf::from(binary);
    if !binary.is_absolute() {
        return Err("the binary must be an absolute path".to_owned());
    }
    let temp = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .ok_or_else(|| "TMPDIR is not set".to_owned())?;
    let temp = private_dir(&temp)?;
    Ok(HelperRequest {
        binary,
        args: rest.to_vec(),
        temp,
    })
}

/// Checks that `dir` is an absolute directory private to this user and
/// returns its canonical path.
fn private_dir(dir: &Path) -> Result<PathBuf, String> {
    if !dir.is_absolute() {
        return Err("TMPDIR must be absolute".to_owned());
    }
    let canonical = fs::canonicalize(dir).map_err(|err| format!("TMPDIR: {err}"))?;
    let metadata = fs::metadata(&canonical).map_err(|err| format!("TMPDIR: {err}"))?;
    let uid = rustix::process::geteuid().as_raw();
    let private = metadata.is_dir()
        && metadata.uid() == uid
        && metadata.permissions().mode() & SHARED_ACCESS == 0;
    if private {
        Ok(canonical)
    } else {
        Err("TMPDIR is not a private directory of this user".to_owned())
    }
}

/// Lowers CPU time, file size, and core dump limits. Failures are ignored:
/// the sandbox, not the limits, is what keeps the probe harmless.
fn apply_limits() {
    for (resource, limit) in [
        (Resource::Cpu, CPU_LIMIT_SECS),
        (Resource::Fsize, FILE_SIZE_LIMIT),
        (Resource::Core, 0),
    ] {
        let current = rustix::process::getrlimit(resource);
        let lowered = current.maximum.map_or(limit, |maximum| maximum.min(limit));
        let _ = rustix::process::setrlimit(
            resource,
            Rlimit {
                current: Some(lowered),
                maximum: Some(lowered),
            },
        );
    }
}

/// The macOS `sandbox-exec` profile. The writable directory is passed as the
/// [`PROFILE_TMP_PARAM`] parameter, never spliced into the text.
///
/// Later rules win in SBPL, so the denials follow `(allow default)` and the
/// one write exception follows the write denial. Terminal devices
/// (`/dev/tty`, `/dev/ttys*`) may be neither read nor sent ioctls, so a probe
/// can neither prompt the user nor inject keystrokes.
#[must_use]
pub fn macos_profile() -> String {
    format!(
        "(version 1)\n\
         (allow default)\n\
         (deny network*)\n\
         (deny appleevent-send)\n\
         (deny signal (target others))\n\
         (deny file-read* file-ioctl (regex #\"^/dev/tty\"))\n\
         (deny file-write*)\n\
         (allow file-write* (subpath (param \"{PROFILE_TMP_PARAM}\")) (literal \"/dev/null\"))\n"
    )
}

/// Arguments for `sandbox-exec` that run `request` under [`macos_profile`].
#[must_use]
pub fn sandbox_exec_args(request: &HelperRequest) -> Vec<OsString> {
    let mut param = OsString::from(format!("{PROFILE_TMP_PARAM}="));
    param.push(&request.temp);
    let mut args = vec![
        OsString::from("-p"),
        OsString::from(macos_profile()),
        OsString::from("-D"),
        param,
        request.binary.clone().into_os_string(),
    ];
    args.extend(request.args.iter().cloned());
    args
}

#[cfg(target_os = "linux")]
mod platform {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    use landlock::{
        ABI, Access, AccessFs, AccessNet, BitFlags, LandlockStatus, RestrictSelf, Ruleset,
        RulesetAttr, RulesetCreatedAttr, RulesetError, RulesetStatus, Scope, make_bitflags,
        path_beneath_rules,
    };

    use super::{HelperRequest, SandboxStatus, seccomp};

    /// Newest Landlock ABI this build asks for; older kernels get what they
    /// support (best effort).
    const TARGET_ABI: ABI = ABI::V10;

    /// Both layers are required: Landlock for files, seccomp for sockets.
    pub(super) fn status() -> SandboxStatus {
        // Without flags and `no_new_privs`, this only queries the kernel.
        let landlock = match RestrictSelf::default().no_new_privs(false).apply() {
            Ok(status) => describe(status.landlock),
            Err(err) => SandboxStatus::Unavailable(format!("Landlock query failed: {err}")),
        };
        match (landlock, seccomp::availability()) {
            (SandboxStatus::Landlock { abi }, Err(reason)) => {
                SandboxStatus::Unavailable(format!("Landlock ABI {abi} without seccomp: {reason}"))
            }
            (status, _) => status,
        }
    }

    fn describe(status: LandlockStatus) -> SandboxStatus {
        match status {
            LandlockStatus::Available { effective_abi, .. } => {
                effective_abi.to_string().parse::<u32>().map_or_else(
                    |_| SandboxStatus::Unavailable("Landlock ABI unknown".to_owned()),
                    |abi| SandboxStatus::Landlock { abi },
                )
            }
            LandlockStatus::NotEnabled => {
                SandboxStatus::Unavailable("Landlock is not enabled in this kernel".to_owned())
            }
            LandlockStatus::NotImplemented => {
                SandboxStatus::Unavailable("this kernel has no Landlock".to_owned())
            }
        }
    }

    /// Access rights on `/dev/null`, the one file outside the temporary
    /// directory a probe may write.
    const fn dev_null_access() -> BitFlags<AccessFs> {
        make_bitflags!(AccessFs::{ReadFile | WriteFile | Truncate})
    }

    /// Restricts this process; returns the enforcement level.
    fn restrict(request: &HelperRequest) -> Result<RulesetStatus, RulesetError> {
        let status = Ruleset::default()
            .handle_access(AccessFs::from_all(TARGET_ABI))?
            .handle_access(AccessNet::from_all(TARGET_ABI))?
            .scope(Scope::from_all(TARGET_ABI))?
            .create()?
            .add_rules(path_beneath_rules(["/"], AccessFs::from_read(TARGET_ABI)))?
            .add_rules(path_beneath_rules(
                [request.temp.as_path()],
                AccessFs::from_all(TARGET_ABI),
            ))?
            .add_rules(path_beneath_rules(["/dev/null"], dev_null_access()))?
            .restrict_self()?;
        Ok(status.ruleset)
    }

    /// Landlock first, then seccomp, then `exec`. The filters are compiled
    /// before either is applied, so a build failure refuses early.
    pub(super) fn confine_and_exec(request: &HelperRequest) -> String {
        let programs = match seccomp::programs() {
            Ok(programs) => programs,
            Err(err) => return format!("seccomp: {err}; refusing to run unconfined"),
        };
        match restrict(request) {
            Ok(RulesetStatus::NotEnforced) => {
                return "Landlock is unavailable; refusing to run unconfined".to_owned();
            }
            // Any ABI confines writes; seccomp covers what older ones miss.
            Ok(RulesetStatus::FullyEnforced | RulesetStatus::PartiallyEnforced) => {}
            Err(err) => return format!("Landlock: {err}"),
        }
        if let Err(err) = seccomp::apply(&programs) {
            return format!("seccomp: {err}; refusing to run unconfined");
        }
        let err = Command::new(&request.binary).args(&request.args).exec();
        format!("exec {}: {err}", request.binary.display())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn ruleset_handles_every_write_and_network_right() {
            let handled = AccessFs::from_all(TARGET_ABI);
            let read = AccessFs::from_read(TARGET_ABI);
            assert!(handled.contains(AccessFs::WriteFile | AccessFs::MakeReg));
            assert!(handled.contains(AccessFs::RemoveFile | AccessFs::Refer));
            assert!(handled.contains(AccessFs::ResolveUnix));
            assert!(!read.contains(AccessFs::WriteFile));
            assert!(read.contains(AccessFs::Execute | AccessFs::ReadFile | AccessFs::ReadDir));
            let net = AccessNet::from_all(TARGET_ABI);
            assert!(net.contains(AccessNet::BindTcp | AccessNet::ConnectTcp));
            assert!(Scope::from_all(TARGET_ABI).contains(Scope::AbstractUnixSocket));
            assert!(!dev_null_access().contains(AccessFs::Execute));
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    use super::{HelperRequest, SANDBOX_EXEC, SandboxStatus, sandbox_exec_args};

    pub(super) fn status() -> SandboxStatus {
        if Path::new(SANDBOX_EXEC).is_file() {
            SandboxStatus::SandboxExec
        } else {
            SandboxStatus::Unavailable(format!("{SANDBOX_EXEC} is missing"))
        }
    }

    /// The session was already detached by [`super::run_helper`], so
    /// `sandbox-exec` and the probe start without a controlling terminal.
    pub(super) fn confine_and_exec(request: &HelperRequest) -> String {
        if !Path::new(SANDBOX_EXEC).is_file() {
            return format!("{SANDBOX_EXEC} is missing; refusing to run unconfined");
        }
        let err = Command::new(SANDBOX_EXEC)
            .args(sandbox_exec_args(request))
            .exec();
        format!("exec {SANDBOX_EXEC}: {err}")
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod platform {
    use super::{HelperRequest, SandboxStatus};

    pub(super) fn status() -> SandboxStatus {
        SandboxStatus::Unavailable("no supported sandbox on this system".to_owned())
    }

    pub(super) fn confine_and_exec(request: &HelperRequest) -> String {
        let _ = request;
        "no supported sandbox on this system; refusing to run unconfined".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_profile_denies_network_and_foreign_writes() {
        let profile = macos_profile();
        let lines: Vec<&str> = profile.lines().collect();
        assert_eq!(
            lines,
            [
                "(version 1)",
                "(allow default)",
                "(deny network*)",
                "(deny appleevent-send)",
                "(deny signal (target others))",
                "(deny file-read* file-ioctl (regex #\"^/dev/tty\"))",
                "(deny file-write*)",
                "(allow file-write* (subpath (param \"PROBE_TMP\")) (literal \"/dev/null\"))",
            ]
        );
        // Parentheses balance, and no path is spliced into the text.
        let open = profile.matches('(').count();
        assert_eq!(open, profile.matches(')').count());
        assert!(!profile.contains("/tmp"));
        let request = HelperRequest {
            binary: PathBuf::from("/usr/bin/tool"),
            args: vec![OsString::from("sub"), OsString::from("--help")],
            temp: PathBuf::from("/private/tmp/zdeck-help-1-0"),
        };
        let args = sandbox_exec_args(&request);
        assert_eq!(args.get(2).unwrap(), "-D");
        assert_eq!(
            args.get(3).unwrap(),
            "PROBE_TMP=/private/tmp/zdeck-help-1-0"
        );
        assert_eq!(&args[4..], ["/usr/bin/tool", "sub", "--help"]);
    }

    #[test]
    fn helper_rejects_relative_binaries_and_missing_arguments() {
        assert!(prepare(&[]).is_err());
        assert!(prepare(&[OsString::from("--")]).is_err());
        assert!(prepare(&[OsString::from("--"), OsString::from("tool")]).is_err());
    }

    #[test]
    fn private_dir_requires_owner_only_mode() {
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(private_dir(dir.path()).is_ok());
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_dir(dir.path()).is_err());
        assert!(private_dir(Path::new("relative")).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn landlock_and_seccomp_are_available_here() {
        assert!(
            matches!(status(), SandboxStatus::Landlock { abi } if abi >= 1),
            "{}",
            status()
        );
        assert!(status().to_string().ends_with(" + seccomp"), "{}", status());
    }
}
