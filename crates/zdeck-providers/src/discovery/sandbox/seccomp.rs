//! The seccomp filter the Linux helper installs after Landlock.
//!
//! Landlock confines file writes on every ABI, but it only restricts TCP from
//! ABI 4, UDP from ABI 10, and UNIX sockets from ABI 6 and 9. On older
//! kernels a probe could otherwise reach the session bus (and ask systemd to
//! start a unit outside the sandbox), the Docker socket, or the network. The
//! filter closes those paths on every kernel:
//!
//! - `socket()` fails with `EACCES` for every address family, so no network,
//!   UNIX, netlink, packet, or vsock socket can be created;
//! - `ioctl(fd, TIOCSTI, ...)` fails with `EPERM` before the kernel looks at
//!   `fd`, so no keystrokes can be pushed into a terminal;
//! - `io_uring_setup`, `io_uring_enter`, and `io_uring_register` fail with
//!   `ENOSYS`, because `io_uring` can create sockets without calling `socket()`.
//!
//! Every other system call is allowed. On `x86_64` the same calls made through
//! the x32 ABI are denied too, and system calls of any other architecture
//! (32-bit `int 0x80`) kill the process. Architectures other than `x86_64`
//! and `aarch64` have no filter, so the helper refuses to probe there.

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(super) use self::supported::{apply, programs};

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
pub(super) use self::unsupported::{apply, programs};

/// `TIOCSTI`, the same on `x86_64` and `aarch64` (`asm-generic/ioctls.h`).
pub const TIOCSTI: u32 = 0x5412;

/// Whether this kernel can install the filter.
///
/// Reads `/proc/self/status`: a kernel built with seccomp filter support
/// reports `Seccomp_filters` there (Linux 5.9 and later; Landlock already
/// needs 5.13). When the file cannot be read, the answer is left to the
/// helper, which refuses if installing fails.
///
/// # Errors
///
/// Returns why the filter cannot be used.
pub fn availability() -> Result<(), String> {
    programs()?;
    match std::fs::read_to_string("/proc/self/status") {
        Ok(status)
            if !status
                .lines()
                .any(|line| line.starts_with("Seccomp_filters:")) =>
        {
            Err("this kernel has no seccomp filter support".to_owned())
        }
        _ => Ok(()),
    }
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod supported {
    use std::collections::BTreeMap;

    use rustix::io::Errno;
    use seccompiler::{
        BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
        SeccompRule, TargetArch,
    };

    use super::TIOCSTI;

    #[cfg(target_arch = "x86_64")]
    const TARGET: TargetArch = TargetArch::x86_64;
    #[cfg(target_arch = "aarch64")]
    const TARGET: TargetArch = TargetArch::aarch64;

    /// Bit that marks an x32 system call on `x86_64`.
    #[cfg(target_arch = "x86_64")]
    const X32_SYSCALL_BIT: i64 = 0x4000_0000;

    /// The x32 number of `ioctl`, which differs from the 64-bit one.
    #[cfg(target_arch = "x86_64")]
    const X32_IOCTL: i64 = 514;

    /// The compiled filters, installed in order.
    #[derive(Debug, Clone)]
    pub struct Programs(Vec<BpfProgram>);

    /// `nr` and its x32 aliases (`extra` is an x32-only number for the same call).
    #[cfg(target_arch = "x86_64")]
    fn numbers(nr: i64, extra: Option<i64>) -> Vec<i64> {
        let mut numbers = vec![nr, X32_SYSCALL_BIT | nr];
        numbers.extend(extra.map(|extra| X32_SYSCALL_BIT | extra));
        numbers
    }

    /// `nr` alone: this architecture has no second ABI.
    #[cfg(not(target_arch = "x86_64"))]
    fn numbers(nr: i64, _extra: Option<i64>) -> Vec<i64> {
        vec![nr]
    }

    fn errno(code: Errno) -> Result<SeccompAction, String> {
        u32::try_from(code.raw_os_error())
            .map(SeccompAction::Errno)
            .map_err(|_| "errno out of range".to_owned())
    }

    /// One filter: the listed calls (under `rule`, or unconditionally) fail
    /// with `code`; everything else is allowed.
    fn deny(calls: &[i64], rule: Option<&SeccompRule>, code: Errno) -> Result<BpfProgram, String> {
        let rules: BTreeMap<i64, Vec<SeccompRule>> = calls
            .iter()
            .map(|nr| (*nr, rule.into_iter().cloned().collect()))
            .collect();
        let filter = SeccompFilter::new(rules, SeccompAction::Allow, errno(code)?, TARGET)
            .map_err(|err| err.to_string())?;
        BpfProgram::try_from(filter).map_err(|err| err.to_string())
    }

    /// Compiles the filters.
    ///
    /// # Errors
    ///
    /// Returns why a filter could not be built.
    pub fn programs() -> Result<Programs, String> {
        let sockets = numbers(libc::SYS_socket, None);
        let tiocsti = SeccompRule::new(vec![
            SeccompCondition::new(
                1,
                SeccompCmpArgLen::Dword,
                SeccompCmpOp::Eq,
                u64::from(TIOCSTI),
            )
            .map_err(|err| err.to_string())?,
        ])
        .map_err(|err| err.to_string())?;
        #[cfg(target_arch = "x86_64")]
        let ioctls = numbers(libc::SYS_ioctl, Some(X32_IOCTL));
        #[cfg(not(target_arch = "x86_64"))]
        let ioctls = numbers(libc::SYS_ioctl, None);
        let io_uring: Vec<i64> = [
            libc::SYS_io_uring_setup,
            libc::SYS_io_uring_enter,
            libc::SYS_io_uring_register,
        ]
        .into_iter()
        .flat_map(|nr| numbers(nr, None))
        .collect();
        Ok(Programs(vec![
            deny(&sockets, None, Errno::ACCESS)?,
            deny(&ioctls, Some(&tiocsti), Errno::PERM)?,
            deny(&io_uring, None, Errno::NOSYS)?,
        ]))
    }

    /// Installs `programs` on the calling thread (and sets `no_new_privs`).
    ///
    /// # Errors
    ///
    /// Returns why the kernel refused a filter.
    pub fn apply(programs: &Programs) -> Result<(), String> {
        for program in &programs.0 {
            seccompiler::apply_filter(program).map_err(|err| err.to_string())?;
        }
        Ok(())
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod unsupported {
    /// No filter exists for this architecture.
    #[derive(Debug, Clone)]
    pub struct Programs;

    pub fn programs() -> Result<Programs, String> {
        Err("no seccomp filter for this CPU architecture".to_owned())
    }

    pub fn apply(programs: &Programs) -> Result<(), String> {
        let _ = programs;
        Err("no seccomp filter for this CPU architecture".to_owned())
    }
}

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests {
    use super::*;

    #[test]
    fn filters_compile_here() {
        let available = availability();
        assert!(available.is_ok(), "{available:?}");
    }

    #[test]
    fn tiocsti_matches_libc() {
        assert_eq!(i128::from(TIOCSTI), i128::from(libc::TIOCSTI));
    }
}
