//! Curated static error-diagnosis catalog and training examples for
//! [`super::explain`].
//!
//! Matches common stderr and stdout failures from the most recent failed
//! command in memory and returns only static, non-destructive diagnostic or
//! recovery commands with plain-language explanations. Raw command output,
//! paths, and tokens are never interpolated or echoed.

use super::catalog::CommandSpec;
use super::model::TrainingClass;

/// One labeled error diagnosis class.
#[derive(Debug, Clone, Copy)]
pub struct ErrorSpec {
    /// Stable unique error identifier.
    pub id: &'static str,
    /// Safe static diagnostic or recovery commands with cause explanations.
    pub commands: &'static [CommandSpec],
    /// Representative real-world error snippets used to train the classifier.
    pub examples: &'static [&'static str],
}

/// Builds the [`TrainingClass`] table for the error diagnosis model.
#[must_use]
pub fn training_classes() -> Vec<TrainingClass> {
    ERRORS
        .iter()
        .map(|spec| TrainingClass {
            id: spec.id,
            examples: spec.examples,
        })
        .collect()
}

/// Complete catalog of common terminal, toolchain, Git, network, and OS errors.
pub const ERRORS: &[ErrorSpec] = &[
    ErrorSpec {
        id: "err_command_not_found",
        commands: &[
            CommandSpec {
                command: "printenv PATH",
                reason: "Command was not found in PATH; inspect your executable search path",
            },
            CommandSpec {
                command: "which -a <cmd>",
                reason: "Check whether the binary is installed under another name or directory",
            },
            CommandSpec {
                command: "hash -r",
                reason: "Refresh the shell's cached command lookup table",
            },
        ],
        examples: &[
            "zsh: command not found: foo",
            "bash: bar: command not found",
            "sh: 1: tool: not found",
            "env: 'python': No such file or directory",
            "exec: executable file not found in $PATH",
        ],
    },
    ErrorSpec {
        id: "err_permission_denied",
        commands: &[
            CommandSpec {
                command: "ls -la",
                reason: "Access was denied; check file permissions and ownership here",
            },
            CommandSpec {
                command: "id",
                reason: "Check your current user and group memberships",
            },
            CommandSpec {
                command: "stat <path>",
                reason: "Inspect exact permission bits and owner of the target path",
            },
        ],
        examples: &[
            "zsh: permission denied: ./deploy.sh",
            "Permission denied (os error 13)",
            "EACCES: permission denied, open file",
            "Operation not permitted",
            "cannot open file: Permission denied",
        ],
    },
    ErrorSpec {
        id: "err_no_such_file",
        commands: &[
            CommandSpec {
                command: "pwd",
                reason: "Target path was missing; verify your current working directory",
            },
            CommandSpec {
                command: "ls -la",
                reason: "Check exact filenames and hidden entries in this directory",
            },
        ],
        examples: &[
            "No such file or directory (os error 2)",
            "ENOENT: no such file or directory, open",
            "cat: config.toml: No such file or directory",
            "ls: cannot access missing_path: No such file or directory",
            "cd: no such file or directory: nonexistent",
        ],
    },
    ErrorSpec {
        id: "err_port_in_use",
        commands: &[
            CommandSpec {
                command: "ss -tulpn",
                reason: "Port is already bound; list listening TCP and UDP processes",
            },
            CommandSpec {
                command: "lsof -iTCP -sTCP:LISTEN -n -P",
                reason: "Find which process owns the listening TCP port",
            },
        ],
        examples: &[
            "Error: listen EADDRINUSE: address already in use 0.0.0.0:3000",
            "OSError: [Errno 98] Address already in use",
            "bind: address already in use",
            "failed to bind port: Address already in use (os error 98)",
            "listen tcp :8080: bind: address already in use",
        ],
    },
    ErrorSpec {
        id: "err_connection_refused",
        commands: &[
            CommandSpec {
                command: "ss -tulpn",
                reason: "Connection was refused; verify whether the target server is listening",
            },
            CommandSpec {
                command: "systemctl --failed",
                reason: "Check if a local background service failed to start",
            },
        ],
        examples: &[
            "curl: (7) Failed to connect to localhost port 8080: Connection refused",
            "Error: connect ECONNREFUSED 127.0.0.1:5432",
            "dial tcp 127.0.0.1:6379: connect: connection refused",
            "Connection refused (os error 111)",
            "ssh: connect to host server port 22: Connection refused",
        ],
    },
    ErrorSpec {
        id: "err_dns_resolution",
        commands: &[
            CommandSpec {
                command: "cat /etc/resolv.conf",
                reason: "DNS lookup failed; inspect configured DNS resolvers",
            },
            CommandSpec {
                command: "getent hosts example.com",
                reason: "Test system hostname resolution",
            },
            CommandSpec {
                command: "ip route",
                reason: "Verify network routes and default gateway",
            },
        ],
        examples: &[
            "curl: (6) Could not resolve host: api.example.com",
            "Temporary failure in name resolution",
            "Error: getaddrinfo ENOTFOUND api.example.com",
            "Name or service not known",
            "nodename nor servname provided, or not known",
            "lookup host: no such host",
        ],
    },
    ErrorSpec {
        id: "err_tls_certificate",
        commands: &[
            CommandSpec {
                command: "date -u",
                reason: "TLS certificate validation failed; verify the system clock is accurate",
            },
            CommandSpec {
                command: "openssl version -d",
                reason: "Check where OpenSSL looks for trusted CA certificates",
            },
        ],
        examples: &[
            "curl: (60) SSL certificate problem: unable to get local issuer certificate",
            "x509: certificate signed by unknown authority",
            "Error: certificate has expired CERT_HAS_EXPIRED",
            "TLS handshake failure: self-signed certificate in certificate chain",
            "SSLCertVerificationError: certificate verify failed",
        ],
    },
    ErrorSpec {
        id: "err_disk_full",
        commands: &[
            CommandSpec {
                command: "df -h",
                reason: "Disk is full; check available space on mounted filesystems",
            },
            CommandSpec {
                command: "df -hi",
                reason: "Check whether the filesystem ran out of inodes",
            },
            CommandSpec {
                command: "du -sh * | sort -h",
                reason: "Find the largest folders in the current directory",
            },
        ],
        examples: &[
            "No space left on device (os error 28)",
            "ENOSPC: no space left on device, write",
            "write error: No space left on device",
            "fatal: write error: No space left on device",
            "cannot create temp file: No space left on device",
        ],
    },
    ErrorSpec {
        id: "err_out_of_memory",
        commands: &[
            CommandSpec {
                command: "free -h",
                reason: "Process ran out of memory; inspect available RAM and swap",
            },
            CommandSpec {
                command: "ps aux --sort=-%mem | head -20",
                reason: "See which processes currently consume the most memory",
            },
        ],
        examples: &[
            "Cannot allocate memory (os error 12)",
            "ENOMEM: not enough memory",
            "FATAL ERROR: Reached heap limit Allocation failed - JavaScript heap out of memory",
            "MemoryError: unable to allocate array",
            "signal: 9, SIGKILL: killed out of memory oom",
        ],
    },
    ErrorSpec {
        id: "err_git_not_repo",
        commands: &[
            CommandSpec {
                command: "pwd",
                reason: "Not inside a Git repository; confirm your working directory",
            },
            CommandSpec {
                command: "ls -la",
                reason: "Check whether a .git directory exists here",
            },
        ],
        examples: &[
            "fatal: not a git repository (or any of the parent directories): .git",
            "fatal: not a git repository",
            "error: not in a git directory",
            "fatal: this operation must be run in a work tree",
        ],
    },
    ErrorSpec {
        id: "err_git_merge_conflict",
        commands: &[
            CommandSpec {
                command: "git diff --name-only --diff-filter=U",
                reason: "Merge or rebase hit conflicts; list unresolved files",
            },
            CommandSpec {
                command: "git status --short",
                reason: "Review conflict state and unmerged paths",
            },
        ],
        examples: &[
            "CONFLICT (content): Merge conflict in src/lib.rs",
            "Automatic merge failed; fix conflicts and then commit the result.",
            "error: could not apply commit; resolve all conflicts manually",
            "Unmerged paths: both modified",
            "fatal: Exiting because of an unresolved conflict.",
        ],
    },
    ErrorSpec {
        id: "err_git_dirty_tree",
        commands: &[
            CommandSpec {
                command: "git status --short",
                reason: "Local edits blocked the Git operation; review modified files",
            },
            CommandSpec {
                command: "git diff --stat",
                reason: "Summarize uncommitted edits before stashing or committing",
            },
            CommandSpec {
                command: "git stash push -u",
                reason: "Temporarily stash local changes so you can retry safely",
            },
        ],
        examples: &[
            "error: Your local changes to the following files would be overwritten by checkout",
            "Please commit your changes or stash them before you switch branches.",
            "error: cannot pull with rebase: You have unstaged changes.",
            "error: Your local changes to the following files would be overwritten by merge",
            "Please commit or stash them before merging",
        ],
    },
    ErrorSpec {
        id: "err_git_non_fast_forward",
        commands: &[
            CommandSpec {
                command: "git fetch --all --prune",
                reason: "Remote has newer commits; fetch upstream history first",
            },
            CommandSpec {
                command: "git status --short --branch",
                reason: "Check how many commits your branch is ahead and behind",
            },
            CommandSpec {
                command: "git log --oneline --graph --all -15",
                reason: "Inspect how local and remote branches diverged",
            },
        ],
        examples: &[
            "! [rejected] main -> main (non-fast-forward)",
            "error: failed to push some refs to origin",
            "hint: Updates were rejected because the remote contains work that you do not have locally",
            "hint: Updates were rejected because the tip of your current branch is behind",
            "! [rejected] feature -> feature (fetch first)",
        ],
    },
    ErrorSpec {
        id: "err_git_no_upstream",
        commands: &[
            CommandSpec {
                command: "git branch -vv",
                reason: "Branch has no upstream tracking ref; inspect local branch tracking",
            },
            CommandSpec {
                command: "git remote -v",
                reason: "Check configured Git remotes before setting upstream",
            },
        ],
        examples: &[
            "fatal: The current branch feature has no upstream branch.",
            "There is no tracking information for the current branch.",
            "To push the current branch and set the remote as upstream, use git push --set-upstream",
            "fatal: no upstream configured for branch",
        ],
    },
    ErrorSpec {
        id: "err_git_lock_file",
        commands: &[
            CommandSpec {
                command: "pgrep -af git",
                reason: "Git lock file exists; check whether another git process is still running",
            },
            CommandSpec {
                command: "ls -la .git",
                reason: "Inspect .git/index.lock timestamp before cleaning a stale lock",
            },
        ],
        examples: &[
            "fatal: Unable to create '.git/index.lock': File exists.",
            "Another git process seems to be running in this repository",
            "fatal: cannot lock ref: unable to create lock file",
            "index.lock file exists another git process running",
        ],
    },
    ErrorSpec {
        id: "err_git_detached_head",
        commands: &[
            CommandSpec {
                command: "git status --short --branch",
                reason: "HEAD is detached; inspect current commit and working tree",
            },
            CommandSpec {
                command: "git branch -a",
                reason: "List available branches to switch back to",
            },
            CommandSpec {
                command: "git log -5 --oneline",
                reason: "Review commits on detached HEAD before creating a branch",
            },
        ],
        examples: &[
            "You are in 'detached HEAD' state.",
            "HEAD detached at origin/main",
            "fatal: You are not currently on a branch.",
            "detached HEAD state you can look around make experimental changes",
        ],
    },
    ErrorSpec {
        id: "err_git_auth_failed",
        commands: &[
            CommandSpec {
                command: "ssh -T git@github.com",
                reason: "Git authentication failed; test SSH key authentication",
            },
            CommandSpec {
                command: "ssh-add -l",
                reason: "Check which SSH keys are loaded in ssh-agent",
            },
            CommandSpec {
                command: "git remote -v",
                reason: "Verify whether the remote uses SSH or HTTPS",
            },
        ],
        examples: &[
            "git@github.com: Permission denied (publickey).",
            "fatal: Could not read from remote repository. Please make sure you have the correct access rights",
            "remote: Invalid username or password. fatal: Authentication failed",
            "fatal: could not read Username for https: terminal prompts disabled",
            "Permission denied (publickey,keyboard-interactive)",
        ],
    },
    ErrorSpec {
        id: "err_ssh_host_key",
        commands: &[
            CommandSpec {
                command: "ls -la ~/.ssh",
                reason: "SSH host key changed or failed verification; inspect ~/.ssh/known_hosts",
            },
            CommandSpec {
                command: "ssh -vvv <host>",
                reason: "Run verbose SSH diagnostics to verify host identity before updating keys",
            },
        ],
        examples: &[
            "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!",
            "Host key verification failed.",
            "Offending ED25519 key in known_hosts",
            "IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY",
            "Are you sure you want to continue connecting? Host key verification failed",
        ],
    },
    ErrorSpec {
        id: "err_cargo_compile",
        commands: &[
            CommandSpec {
                command: "cargo check --workspace",
                reason: "Rust compilation failed; re-check workspace diagnostics quickly",
            },
            CommandSpec {
                command: "cargo test --no-run",
                reason: "Check whether test targets also fail to compile",
            },
        ],
        examples: &[
            "error[E0308]: mismatched types expected String found &str",
            "error[E0425]: cannot find value in this scope",
            "error[E0382]: borrow of moved value",
            "error: could not compile `my_crate` (lib) due to 2 previous errors",
            "error[E0599]: no method named found for struct",
            "error[E0277]: the trait bound is not satisfied",
        ],
    },
    ErrorSpec {
        id: "err_cargo_manifest",
        commands: &[
            CommandSpec {
                command: "pwd",
                reason: "Cargo could not find or parse Cargo.toml; verify your directory",
            },
            CommandSpec {
                command: "ls -la",
                reason: "Check for Cargo.toml in the current folder",
            },
            CommandSpec {
                command: "cargo metadata --format-version 1 --no-deps",
                reason: "Validate workspace manifest structure",
            },
        ],
        examples: &[
            "error: could not find `Cargo.toml` in directory or any parent directory",
            "error: failed to parse manifest at Cargo.toml",
            "error: no targets specified in the manifest",
            "Caused by: failed to parse manifest TOML parse error",
        ],
    },
    ErrorSpec {
        id: "err_cargo_deps_lock",
        commands: &[
            CommandSpec {
                command: "cargo tree",
                reason: "Dependency resolution failed; inspect the Cargo dependency graph",
            },
            CommandSpec {
                command: "rustc --version",
                reason: "Check whether your Rust compiler meets crate MSRV requirements",
            },
        ],
        examples: &[
            "error: failed to select a version for the requirement",
            "error: the lock file Cargo.lock needs to be updated but --locked was passed",
            "error: package requires rustc 1.85 or newer",
            "error[E0432]: unresolved import crate dependency",
            "error: no matching package named found in registry",
        ],
    },
    ErrorSpec {
        id: "err_node_missing_module",
        commands: &[
            CommandSpec {
                command: "npm ls --depth=0",
                reason: "Node could not resolve a module; inspect installed dependencies",
            },
            CommandSpec {
                command: "node -v",
                reason: "Verify the active Node.js runtime version",
            },
            CommandSpec {
                command: "ls -la",
                reason: "Check whether node_modules and package.json are present here",
            },
        ],
        examples: &[
            "Error: Cannot find module 'express'",
            "Error [ERR_MODULE_NOT_FOUND]: Cannot find package imported from",
            "Module not found: Error: Can't resolve dependency in node_modules",
            "Cannot find module './dist/index.js' Require stack",
        ],
    },
    ErrorSpec {
        id: "err_npm_missing_script",
        commands: &[
            CommandSpec {
                command: "npm run",
                reason: "Requested npm script does not exist; list available package.json scripts",
            },
            CommandSpec {
                command: "jq '.scripts' package.json",
                reason: "Inspect the scripts section of package.json",
            },
        ],
        examples: &[
            "npm error Missing script: \"dev\"",
            "npm ERR! Missing script: \"build\"",
            "npm error To see a list of scripts, run: npm run",
            "ERR_PNPM_NO_SCRIPT Missing script: test",
        ],
    },
    ErrorSpec {
        id: "err_python_module_not_found",
        commands: &[
            CommandSpec {
                command: "which python3",
                reason: "Python import failed; confirm which interpreter or virtualenv is active",
            },
            CommandSpec {
                command: "printenv VIRTUAL_ENV",
                reason: "Check whether the expected Python virtual environment is activated",
            },
            CommandSpec {
                command: "python3 -m pip list",
                reason: "List packages installed in the active Python environment",
            },
        ],
        examples: &[
            "ModuleNotFoundError: No module named 'requests'",
            "ImportError: cannot import name 'foo' from 'bar'",
            "Traceback (most recent call last): ModuleNotFoundError: No module named 'pytest'",
            "ImportError: No module named yaml",
        ],
    },
    ErrorSpec {
        id: "err_python_syntax",
        commands: &[
            CommandSpec {
                command: "python3 --version",
                reason: "Python syntax or indentation failed; confirm the active Python version",
            },
            CommandSpec {
                command: "which python3",
                reason: "Verify which Python binary executed the script",
            },
        ],
        examples: &[
            "SyntaxError: invalid syntax",
            "IndentationError: unexpected indent",
            "TabError: inconsistent use of tabs and spaces in indentation",
            "SyntaxError: unmatched ')' in python file",
        ],
    },
    ErrorSpec {
        id: "err_go_module_or_build",
        commands: &[
            CommandSpec {
                command: "go env",
                reason: "Go build or module resolution failed; inspect Go environment settings",
            },
            CommandSpec {
                command: "go list -m all",
                reason: "Inspect module dependencies in go.mod",
            },
            CommandSpec {
                command: "go version",
                reason: "Check the active Go compiler version",
            },
        ],
        examples: &[
            "go: go.mod file not found in current directory or any parent directory",
            "missing go.sum entry for module providing package",
            "cannot find package in any of GOROOT GOPATH",
            "go: updates to go.mod needed; to update it: go mod tidy",
        ],
    },
    ErrorSpec {
        id: "err_docker_daemon",
        commands: &[
            CommandSpec {
                command: "systemctl status docker",
                reason: "Cannot reach Docker daemon; check whether the Docker service is running",
            },
            CommandSpec {
                command: "id",
                reason: "Check whether your user belongs to the docker group",
            },
            CommandSpec {
                command: "ls -la /var/run/docker.sock",
                reason: "Inspect permissions on the Docker Unix socket",
            },
        ],
        examples: &[
            "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
            "permission denied while trying to connect to the Docker daemon socket at unix:///var/run/docker.sock",
            "ERROR: Couldn't connect to Docker daemon",
            "failed to connect to the docker API: dial unix /var/run/docker.sock",
        ],
    },
    ErrorSpec {
        id: "err_docker_not_found",
        commands: &[
            CommandSpec {
                command: "docker ps -a",
                reason: "Container or image was not found; list existing containers",
            },
            CommandSpec {
                command: "docker images",
                reason: "List locally available Docker images and tags",
            },
        ],
        examples: &[
            "Error response from daemon: No such container: web",
            "Error response from daemon: No such image: myapp:latest",
            "Error response from daemon: pull access denied for repo, repository does not exist",
            "Error response from daemon: manifest for image not found: manifest unknown",
        ],
    },
    ErrorSpec {
        id: "err_resource_busy_locked",
        commands: &[
            CommandSpec {
                command: "lsof +D .",
                reason: "File or resource is busy or locked; check open file handles here",
            },
            CommandSpec {
                command: "ps aux",
                reason: "Check for another process holding the lock",
            },
        ],
        examples: &[
            "Text file busy (os error 26)",
            "ETXTBSY: text file busy",
            "E: Could not get lock /var/lib/dpkg/lock-frontend. It is held by process",
            "Resource temporarily unavailable: could not acquire lock",
            "Device or resource busy",
        ],
    },
    ErrorSpec {
        id: "err_crash_sigsegv",
        commands: &[
            CommandSpec {
                command: "coredumpctl list | tail -10",
                reason: "Process crashed with a fatal signal; inspect recent core dumps",
            },
            CommandSpec {
                command: "ulimit -a",
                reason: "Check stack, memory, and core file resource limits",
            },
        ],
        examples: &[
            "Segmentation fault (core dumped)",
            "zsh: segmentation fault ./app",
            "Aborted (core dumped) SIGABRT",
            "Bus error (core dumped) SIGBUS",
            "signal: 11, SIGSEGV: invalid memory reference",
        ],
    },
    ErrorSpec {
        id: "err_shell_syntax",
        commands: &[
            CommandSpec {
                command: "fc -ln -5",
                reason: "Shell rejected command syntax; review your last five commands for quotes or tokens",
            },
            CommandSpec {
                command: "zsh --version",
                reason: "Confirm which shell version parsed the command",
            },
        ],
        examples: &[
            "zsh: parse error near `|'",
            "bash: syntax error near unexpected token `)'",
            "bash: unexpected EOF while looking for matching `\"'",
            "zsh: unmatched quote in command line",
            "syntax error: unexpected end of file",
        ],
    },
    ErrorSpec {
        id: "err_network_timeout",
        commands: &[
            CommandSpec {
                command: "ip route",
                reason: "Network request timed out; check your routing table and gateway",
            },
            CommandSpec {
                command: "ss -s",
                reason: "Inspect socket health and active connections",
            },
            CommandSpec {
                command: "cat /etc/resolv.conf",
                reason: "Verify DNS resolver settings",
            },
        ],
        examples: &[
            "curl: (28) Operation timed out after 30000 milliseconds",
            "Error: connect ETIMEDOUT",
            "dial tcp: i/o timeout",
            "context deadline exceeded while connecting to server",
            "ssh: connect to host server port 22: Connection timed out",
        ],
    },
    ErrorSpec {
        id: "err_readonly_fs",
        commands: &[
            CommandSpec {
                command: "findmnt",
                reason: "Filesystem is mounted read-only; inspect mount options",
            },
            CommandSpec {
                command: "df -h",
                reason: "Check filesystem status and available space",
            },
        ],
        examples: &[
            "Read-only file system (os error 30)",
            "EROFS: read-only file system, mkdir",
            "cannot touch file: Read-only file system",
            "write failed: Read-only file system",
        ],
    },
    ErrorSpec {
        id: "err_too_many_open_files",
        commands: &[
            CommandSpec {
                command: "ulimit -n",
                reason: "Process hit the open file descriptor limit; check current nofile limit",
            },
            CommandSpec {
                command: "ulimit -a",
                reason: "Inspect all shell process resource limits",
            },
        ],
        examples: &[
            "Too many open files (os error 24)",
            "EMFILE: too many open files, open",
            "ENFILE: file table overflow too many open files in system",
            "accept failed: too many open files",
        ],
    },
];
