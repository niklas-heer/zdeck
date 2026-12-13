//! Curated static command catalog and natural-language training utterances.
//!
//! Every command and explanation in this catalog is a compile-time constant.
//! None of them interpolate user text, shell output, or paths, and none are
//! destructive or flagged by `zdeck`'s X-Ray footgun analyzer.

use super::model::TrainingClass;

/// One safe static command and its concise explanation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandSpec {
    /// Static command placed into the editor for user review.
    pub command: &'static str,
    /// Short explanation shown beside the command.
    pub reason: &'static str,
}

/// One labeled natural-language command intent with its training utterances
/// and safe static suggestions.
#[derive(Debug, Clone, Copy)]
pub struct IntentSpec {
    /// Stable unique intent identifier.
    pub id: &'static str,
    /// Safe static commands offered when this intent matches.
    pub commands: &'static [CommandSpec],
    /// Natural-language training examples used to train the local classifier.
    pub examples: &'static [&'static str],
}

/// Builds the [`TrainingClass`] table consumed by [`super::model::TrainedModel`].
#[must_use]
pub fn training_classes() -> Vec<TrainingClass> {
    INTENTS
        .iter()
        .map(|intent| TrainingClass {
            id: intent.id,
            examples: intent.examples,
        })
        .collect()
}

/// Complete catalog of natural-language intents across everyday terminal tasks.
pub const INTENTS: &[IntentSpec] = &[
    // --- Git ---
    IntentSpec {
        id: "git_status",
        commands: &[
            CommandSpec {
                command: "git status --short --branch",
                reason: "Show branch, staged, modified, and untracked files",
            },
            CommandSpec {
                command: "git status",
                reason: "Show full working tree status and branch hints",
            },
        ],
        examples: &[
            "check git status",
            "which files have I changed",
            "show my changed files",
            "what files are modified in git",
            "show untracked and changed files in repo",
            "is my git working tree clean",
            "git repo state and current branch",
            "see what changed in git working directory",
            "list dirty files in git repository",
            "check pending git changes",
        ],
    },
    IntentSpec {
        id: "git_diff_unstaged",
        commands: &[
            CommandSpec {
                command: "git diff",
                reason: "Review unstaged line-by-line changes",
            },
            CommandSpec {
                command: "git diff --stat",
                reason: "Summarize changed files and line counts",
            },
        ],
        examples: &[
            "show unstaged git diff",
            "see my uncommitted edits line by line",
            "what lines did i change in git",
            "view working tree diff before staging",
            "inspect local edits not staged yet",
            "git diff summary of modified files",
            "show diff of unstaged changes",
        ],
    },
    IntentSpec {
        id: "git_diff_staged",
        commands: &[
            CommandSpec {
                command: "git diff --staged",
                reason: "Review staged changes ready to commit",
            },
            CommandSpec {
                command: "git diff --staged --stat",
                reason: "Summarize files staged for the next commit",
            },
        ],
        examples: &[
            "show staged git changes",
            "view git diff cached",
            "what is staged for commit",
            "inspect staged files before committing",
            "review changes added to git index",
            "diff of files already git added",
            "check what will be in my next commit",
        ],
    },
    IntentSpec {
        id: "git_log_recent",
        commands: &[
            CommandSpec {
                command: "git log --oneline --graph --decorate -20",
                reason: "Show recent commits and branch graph",
            },
            CommandSpec {
                command: "git log -10 --stat",
                reason: "Show recent commits with changed file stats",
            },
        ],
        examples: &[
            "show recent git commits",
            "view git commit history graph",
            "compact git log one line per commit",
            "list last commits in repository",
            "browse git commit log with branches",
            "see commit history and changed files",
            "recent git history oneline",
        ],
    },
    IntentSpec {
        id: "git_branches",
        commands: &[
            CommandSpec {
                command: "git branch -vv",
                reason: "List local branches with tracking upstreams",
            },
            CommandSpec {
                command: "git branch -a",
                reason: "List both local and remote git branches",
            },
        ],
        examples: &[
            "list git branches",
            "show all local and remote branches",
            "which git branch am i on",
            "check upstream tracking branches in git",
            "see merged and remote git branches",
            "show git branches with upstream status",
            "list all branches in this repo",
        ],
    },
    IntentSpec {
        id: "git_create_branch",
        commands: &[
            CommandSpec {
                command: "git switch -c <branch>",
                reason: "Create and switch to a new git branch",
            },
            CommandSpec {
                command: "git branch --show-current",
                reason: "Check the current branch before branching",
            },
        ],
        examples: &[
            "create a new git branch",
            "make and switch to a new branch",
            "start a new feature branch in git",
            "checkout new git branch",
            "switch to a brand new branch",
            "branch off current commit in git",
            "create branch from head",
        ],
    },
    IntentSpec {
        id: "git_undo_commit_soft",
        commands: &[
            CommandSpec {
                command: "git reset --soft HEAD~1",
                reason: "Undo the last commit while keeping changes staged",
            },
            CommandSpec {
                command: "git log -5 --oneline",
                reason: "Inspect recent commits before undoing",
            },
        ],
        examples: &[
            "undo last git commit without losing changes",
            "revert last commit keep files staged",
            "uncommit my last commit safely",
            "soft reset previous git commit",
            "undo most recent commit keep edits",
            "take back last git commit without deleting code",
            "rollback last commit keep changes",
        ],
    },
    IntentSpec {
        id: "git_amend_commit",
        commands: &[
            CommandSpec {
                command: "git commit --amend",
                reason: "Edit the last commit message or include staged changes",
            },
            CommandSpec {
                command: "git show --stat HEAD",
                reason: "Inspect the last commit before amending it",
            },
        ],
        examples: &[
            "edit last git commit message",
            "amend previous git commit",
            "fix typo in last commit message",
            "add staged changes to last commit",
            "change message of most recent commit",
            "update last commit without creating a new one",
            "rewrite last commit message",
        ],
    },
    IntentSpec {
        id: "git_stash_save",
        commands: &[
            CommandSpec {
                command: "git stash push -u",
                reason: "Temporarily save modified and untracked files to the stash",
            },
            CommandSpec {
                command: "git stash list",
                reason: "List existing saved stashes",
            },
        ],
        examples: &[
            "stash my uncommitted git changes",
            "temporarily shelve working tree changes",
            "save git changes including untracked files to stash",
            "put current edits aside in git stash",
            "stash local modifications before switching branches",
            "hide unfinished work in git stash",
            "push changes to git stash",
        ],
    },
    IntentSpec {
        id: "git_stash_pop",
        commands: &[
            CommandSpec {
                command: "git stash list",
                reason: "Inspect saved stashes before applying",
            },
            CommandSpec {
                command: "git stash show -p",
                reason: "Preview the diff of the latest stash entry",
            },
            CommandSpec {
                command: "git stash pop",
                reason: "Re-apply and drop the latest stash entry",
            },
        ],
        examples: &[
            "restore stashed git changes",
            "apply and pop latest git stash",
            "get back changes from git stash",
            "view and inspect saved git stashes",
            "unstash my previous work",
            "preview diff inside git stash",
            "pop git stash back into working tree",
        ],
    },
    IntentSpec {
        id: "git_unstage",
        commands: &[
            CommandSpec {
                command: "git restore --staged .",
                reason: "Unstage all files while keeping working tree edits",
            },
            CommandSpec {
                command: "git status --short",
                reason: "Verify which files remain staged",
            },
        ],
        examples: &[
            "unstage files in git",
            "remove file from git staging area",
            "undo git add without losing edits",
            "unstage changes before commit",
            "take files out of git index",
            "git restore staged files",
            "remove staged changes keep local file edits",
        ],
    },
    IntentSpec {
        id: "git_fetch_sync",
        commands: &[
            CommandSpec {
                command: "git fetch --all --prune",
                reason: "Fetch remote updates and prune deleted remote branches",
            },
            CommandSpec {
                command: "git log --oneline '@{upstream}..HEAD'",
                reason: "Show local commits ahead of upstream",
            },
        ],
        examples: &[
            "fetch remote git updates and prune stale branches",
            "check if branch is ahead or behind upstream",
            "sync remote refs without merging",
            "see commits not pushed to origin yet",
            "git fetch all remotes prune deleted branches",
            "compare local branch with upstream commits",
            "check unpushed commits in git",
        ],
    },
    IntentSpec {
        id: "git_blame_search",
        commands: &[
            CommandSpec {
                command: "git log -S '<text>' --oneline",
                reason: "Find commits that added or removed a string",
            },
            CommandSpec {
                command: "git blame <file>",
                reason: "Show who last edited each line of a file",
            },
        ],
        examples: &[
            "who changed this line in git",
            "git blame a file to see line authors",
            "search git history for a string or function",
            "find which commit introduced a line of code",
            "git pickaxe search commits containing text",
            "trace authorship of lines in a file",
            "find commit that added or removed text",
        ],
    },
    IntentSpec {
        id: "git_tags",
        commands: &[
            CommandSpec {
                command: "git tag --sort=-creatordate | head -20",
                reason: "List the newest git tags first",
            },
            CommandSpec {
                command: "git describe --tags --always",
                reason: "Describe the current commit relative to the nearest tag",
            },
        ],
        examples: &[
            "list git tags sorted by date",
            "show latest release tags in git",
            "check current git tag version",
            "see newest tags in repository",
            "describe commit with nearest git tag",
            "show all git version tags",
        ],
    },
    IntentSpec {
        id: "git_conflicts",
        commands: &[
            CommandSpec {
                command: "git diff --name-only --diff-filter=U",
                reason: "List files with unresolved merge or rebase conflicts",
            },
            CommandSpec {
                command: "git status --short",
                reason: "Check conflict markers and merge state",
            },
        ],
        examples: &[
            "list git merge conflict files",
            "which files have conflicts during rebase",
            "find unresolved merge conflicts in git",
            "show unmerged conflicted paths",
            "check remaining git conflicts to resolve",
            "list conflicted files after git merge",
        ],
    },
    IntentSpec {
        id: "git_reflog",
        commands: &[
            CommandSpec {
                command: "git reflog -20",
                reason: "Inspect recent HEAD movements to recover lost commits",
            },
            CommandSpec {
                command: "git log --all --oneline -20",
                reason: "View recent commits across all refs",
            },
        ],
        examples: &[
            "recover lost git commit with reflog",
            "show git reflog history",
            "find deleted commit or branch in git",
            "check head movement history in reflog",
            "recover after bad git reset or rebase",
            "inspect git reflog entries",
        ],
    },
    // --- Files & Search ---
    IntentSpec {
        id: "files_list_hidden",
        commands: &[
            CommandSpec {
                command: "ls -la",
                reason: "List all files including hidden dotfiles with details",
            },
            CommandSpec {
                command: "ls -lat",
                reason: "List all files sorted by newest modification time",
            },
        ],
        examples: &[
            "list all files including hidden dotfiles",
            "show hidden files in directory",
            "list directory contents with sizes and permissions",
            "see dotfiles in current folder",
            "show detailed file listing sorted by time",
            "list every file including dot files",
        ],
    },
    IntentSpec {
        id: "files_find_by_name",
        commands: &[
            CommandSpec {
                command: "find . -maxdepth 4 -name '<pattern>'",
                reason: "Find files matching a filename pattern",
            },
            CommandSpec {
                command: "rg --files",
                reason: "List tracked project files fast while respecting gitignore",
            },
        ],
        examples: &[
            "find files by name recursively",
            "locate a file matching a pattern in subdirectories",
            "search for filename in current folder",
            "find all files with extension in project",
            "list files matching wildcard name",
            "search directory tree for a file name",
        ],
    },
    IntentSpec {
        id: "files_find_recent",
        commands: &[
            CommandSpec {
                command: "find . -maxdepth 4 -type f -mtime -1",
                reason: "Find files modified within the last 24 hours",
            },
            CommandSpec {
                command: "ls -lt | head -20",
                reason: "Show the 20 most recently modified entries here",
            },
        ],
        examples: &[
            "find recently modified files",
            "what files changed today",
            "list newest files in directory",
            "find files edited in the last 24 hours",
            "show most recently updated files",
            "locate files modified recently",
        ],
    },
    IntentSpec {
        id: "files_find_large",
        commands: &[
            CommandSpec {
                command: "du -sh * | sort -h",
                reason: "Rank files and folders in this directory by size",
            },
            CommandSpec {
                command: "find . -type f -size +50M -exec ls -lh {} +",
                reason: "Find individual files larger than 50 MB",
            },
        ],
        examples: &[
            "find large files taking up disk space",
            "locate biggest files in directory",
            "what are the largest files here",
            "search for huge files over 50mb",
            "find heavy files eating storage",
            "sort files by largest size",
            "find big files recursively",
        ],
    },
    IntentSpec {
        id: "files_search_content",
        commands: &[
            CommandSpec {
                command: "rg --line-number '<pattern>'",
                reason: "Search text recursively across files with ripgrep",
            },
            CommandSpec {
                command: "grep -rn '<pattern>' .",
                reason: "Search text recursively with standard grep",
            },
        ],
        examples: &[
            "search for text inside files recursively",
            "grep for a string across the project",
            "find which file contains a word or pattern",
            "search code for matching text with line numbers",
            "look for phrase in all source files",
            "recursive full text search in folder",
            "find occurrences of a string in files",
        ],
    },
    IntentSpec {
        id: "files_count_lines",
        commands: &[
            CommandSpec {
                command: "wc -l <file>",
                reason: "Count lines in a file",
            },
            CommandSpec {
                command: "find . -type f | wc -l",
                reason: "Count total files below this directory",
            },
        ],
        examples: &[
            "count lines in a file",
            "how many lines are in this file",
            "count total number of files in folder",
            "get line and word count of file",
            "count files recursively in directory",
            "number of lines in text file",
        ],
    },
    IntentSpec {
        id: "files_tail_log",
        commands: &[
            CommandSpec {
                command: "tail -f <file>",
                reason: "Follow new lines appended to a log file live",
            },
            CommandSpec {
                command: "tail -n 50 <file>",
                reason: "Show the last 50 lines of a file",
            },
        ],
        examples: &[
            "watch a log file live as it updates",
            "follow log file output in real time",
            "tail last lines of a log file",
            "stream new lines appended to file",
            "view bottom 50 lines of log",
            "monitor log file continuously",
        ],
    },
    IntentSpec {
        id: "files_diff_compare",
        commands: &[
            CommandSpec {
                command: "diff -u <file1> <file2>",
                reason: "Show unified line-by-line diff between two files",
            },
            CommandSpec {
                command: "diff -rq <dir1> <dir2>",
                reason: "Compare two directories briefly for differing files",
            },
        ],
        examples: &[
            "compare two files for differences",
            "diff two text files side by side",
            "compare two folders recursively",
            "check differences between two directories",
            "show unified diff of two files",
            "see what differs between file1 and file2",
        ],
    },
    IntentSpec {
        id: "files_symlinks_path",
        commands: &[
            CommandSpec {
                command: "realpath <path>",
                reason: "Resolve symlinks to the canonical absolute path",
            },
            CommandSpec {
                command: "readlink -f <path>",
                reason: "Follow a symbolic link to its final target",
            },
        ],
        examples: &[
            "resolve symlink to real absolute path",
            "where does this symbolic link point",
            "get canonical full path of file",
            "follow symlink target path",
            "find actual path behind symlink",
            "readlink resolve path",
        ],
    },
    // --- Disk & Storage ---
    IntentSpec {
        id: "disk_free_space",
        commands: &[
            CommandSpec {
                command: "df -h",
                reason: "Show free and used disk space on mounted filesystems",
            },
            CommandSpec {
                command: "df -hi",
                reason: "Show free and used inode counts",
            },
        ],
        examples: &[
            "check free disk space",
            "how much disk space is left",
            "show available storage on drives",
            "check filesystem disk usage human readable",
            "is my hard drive full",
            "view remaining free space on disk",
            "check inode usage on filesystem",
        ],
    },
    IntentSpec {
        id: "disk_dir_usage",
        commands: &[
            CommandSpec {
                command: "du -sh * | sort -h",
                reason: "Show sorted sizes of every item in this folder",
            },
            CommandSpec {
                command: "du -h --max-depth=1",
                reason: "Show disk usage of immediate subdirectories",
            },
        ],
        examples: &[
            "check folder size",
            "how big is each directory here",
            "show disk usage of subdirectories",
            "measure directory size human readable",
            "which subfolder uses the most space",
            "disk usage summary per folder",
        ],
    },
    IntentSpec {
        id: "disk_mounts_blocks",
        commands: &[
            CommandSpec {
                command: "lsblk -f",
                reason: "List block devices, partitions, filesystems, and mountpoints",
            },
            CommandSpec {
                command: "findmnt",
                reason: "Show the tree of mounted filesystems",
            },
        ],
        examples: &[
            "list mounted drives and partitions",
            "show block devices and filesystems",
            "check mounted volumes and usb drives",
            "view disk partition layout and mount points",
            "list disks and mountpoints",
            "show filesystem mount tree",
        ],
    },
    // --- Processes, Memory & CPU ---
    IntentSpec {
        id: "proc_list_search",
        commands: &[
            CommandSpec {
                command: "pgrep -af '<name>'",
                reason: "Find running processes matching a name with full arguments",
            },
            CommandSpec {
                command: "ps aux",
                reason: "List all running processes with user, CPU, and memory",
            },
        ],
        examples: &[
            "list running processes",
            "find pid of a running process",
            "check if a process or program is running",
            "search running processes by name",
            "show all active processes and pids",
            "grep running processes",
        ],
    },
    IntentSpec {
        id: "proc_top_cpu_mem",
        commands: &[
            CommandSpec {
                command: "ps aux --sort=-%cpu | head -20",
                reason: "Show the top processes by CPU usage",
            },
            CommandSpec {
                command: "ps aux --sort=-%mem | head -20",
                reason: "Show the top processes by memory usage",
            },
        ],
        examples: &[
            "what process is using the most cpu",
            "top memory hog processes",
            "find processes eating cpu or ram",
            "sort running processes by cpu usage",
            "show highest memory consuming processes",
            "why is my cpu fan loud high cpu usage",
            "list heaviest processes",
        ],
    },
    IntentSpec {
        id: "proc_memory_usage",
        commands: &[
            CommandSpec {
                command: "free -h",
                reason: "Show total, used, available RAM and swap",
            },
            CommandSpec {
                command: "vmstat 1 5",
                reason: "Sample memory, swap, and CPU activity five times",
            },
        ],
        examples: &[
            "check free memory and ram usage",
            "how much ram is available",
            "show swap and memory consumption",
            "view total and free ram human readable",
            "check if system is using swap memory",
            "inspect memory statistics",
        ],
    },
    IntentSpec {
        id: "proc_uptime_load",
        commands: &[
            CommandSpec {
                command: "uptime",
                reason: "Show system uptime and 1/5/15 minute load averages",
            },
            CommandSpec {
                command: "nproc",
                reason: "Show the number of available CPU cores",
            },
        ],
        examples: &[
            "check system uptime and load average",
            "how long has the machine been running",
            "how many cpu cores do i have",
            "show cpu core count and load",
            "check server load average",
            "view machine uptime",
        ],
    },
    IntentSpec {
        id: "proc_open_files",
        commands: &[
            CommandSpec {
                command: "lsof +D .",
                reason: "List processes holding open files in this directory",
            },
            CommandSpec {
                command: "fuser -v <path>",
                reason: "Show processes currently using a file or mount",
            },
        ],
        examples: &[
            "which process has this file open",
            "find what is locking a file or directory",
            "list open file handles in current folder",
            "see processes using a file",
            "check open files with lsof",
            "what program is holding a lock on this path",
        ],
    },
    IntentSpec {
        id: "proc_background_jobs",
        commands: &[
            CommandSpec {
                command: "jobs -l",
                reason: "List background and suspended shell jobs with PIDs",
            },
            CommandSpec {
                command: "ps -f",
                reason: "Show processes attached to this terminal session",
            },
        ],
        examples: &[
            "list background jobs in shell",
            "show suspended jobs in terminal",
            "check stopped ctrl z jobs",
            "see background tasks running in this shell",
            "view shell job list with pids",
            "what jobs are suspended",
        ],
    },
    // --- Ports & Networking ---
    IntentSpec {
        id: "net_listening_ports",
        commands: &[
            CommandSpec {
                command: "ss -tulpn",
                reason: "List listening TCP and UDP ports with owning processes",
            },
            CommandSpec {
                command: "lsof -iTCP -sTCP:LISTEN -n -P",
                reason: "Show processes listening on TCP ports",
            },
        ],
        examples: &[
            "what is using port 8080",
            "which process is listening on port 3000",
            "list open listening tcp and udp ports",
            "check what server is bound to a port",
            "find process holding port open",
            "show listening network ports and pids",
            "check port conflict in use",
        ],
    },
    IntentSpec {
        id: "net_ip_interfaces",
        commands: &[
            CommandSpec {
                command: "ip -brief addr",
                reason: "Show network interfaces and their local IP addresses",
            },
            CommandSpec {
                command: "ip route",
                reason: "Show the kernel routing table and default gateway",
            },
        ],
        examples: &[
            "show my local ip address",
            "list network interfaces and ipv4 addresses",
            "check default gateway and routing table",
            "what is my machine ip address",
            "inspect wifi and ethernet interfaces",
            "show ip addr and routes",
        ],
    },
    IntentSpec {
        id: "net_dns_lookup",
        commands: &[
            CommandSpec {
                command: "dig +short <host>",
                reason: "Resolve DNS records for a domain name",
            },
            CommandSpec {
                command: "getent hosts <host>",
                reason: "Resolve a hostname using system NSS and /etc/hosts",
            },
        ],
        examples: &[
            "dns lookup for a domain name",
            "resolve hostname to ip address",
            "check dns records with dig",
            "test domain name resolution",
            "query dns a or cname record",
            "check how system resolves hostname",
        ],
    },
    IntentSpec {
        id: "net_http_headers",
        commands: &[
            CommandSpec {
                command: "curl -I '<url>'",
                reason: "Fetch HTTP response headers without downloading the body",
            },
            CommandSpec {
                command: "curl -iLsS -o /dev/null -w '%{http_code} %{time_total}s\\n' '<url>'",
                reason: "Check final HTTP status code and response time",
            },
        ],
        examples: &[
            "check http response headers of a url",
            "test http status code and latency with curl",
            "inspect headers returned by web endpoint",
            "curl head request to check api status",
            "check redirects and http status code",
            "measure url response time",
        ],
    },
    IntentSpec {
        id: "net_connectivity_ping",
        commands: &[
            CommandSpec {
                command: "ping -c 4 <host>",
                reason: "Send four ICMP echo requests to test reachability and latency",
            },
            CommandSpec {
                command: "ss -s",
                reason: "Show overall socket statistics",
            },
        ],
        examples: &[
            "test network connectivity to a host",
            "ping server to check latency and packet loss",
            "check if host is reachable over network",
            "test internet connection with ping",
            "measure round trip ping latency",
            "check if server responds to ping",
        ],
    },
    IntentSpec {
        id: "net_tls_cert",
        commands: &[CommandSpec {
            command: "openssl s_client -connect <host>:443 -servername <host> </dev/null 2>/dev/null | openssl x509 -noout -dates -subject",
            reason: "Inspect a remote host's TLS certificate subject and expiry dates",
        }],
        examples: &[
            "check ssl certificate expiration date",
            "inspect tls certificate of a website",
            "when does https cert expire",
            "verify remote ssl cert dates with openssl",
            "show x509 certificate subject and expiry",
            "check domain tls certificate",
        ],
    },
    IntentSpec {
        id: "net_active_connections",
        commands: &[
            CommandSpec {
                command: "ss -tunap",
                reason: "List active TCP and UDP network connections and owning processes",
            },
            CommandSpec {
                command: "ss -s",
                reason: "Summarize socket counts by protocol state",
            },
        ],
        examples: &[
            "show active network connections",
            "list established tcp sockets",
            "inspect open outbound and inbound connections",
            "netstat replacement show all sockets",
            "view current tcp and udp connections",
            "check established network sessions",
        ],
    },
    IntentSpec {
        id: "net_download_file",
        commands: &[
            CommandSpec {
                command: "curl -fLO '<url>'",
                reason: "Download a file to disk cleanly without executing it",
            },
            CommandSpec {
                command: "curl -I '<url>'",
                reason: "Inspect headers and content length before downloading",
            },
        ],
        examples: &[
            "download a file from url with curl",
            "save remote file to current directory",
            "fetch file over https and keep filename",
            "download archive from web link",
            "curl download file following redirects",
            "fetch remote asset safely to disk",
        ],
    },
    // --- Archives & Compression ---
    IntentSpec {
        id: "archive_tar_extract",
        commands: &[
            CommandSpec {
                command: "tar -tzf <archive.tar.gz> | head -20",
                reason: "Preview archive contents before extracting",
            },
            CommandSpec {
                command: "tar -xzf <archive.tar.gz>",
                reason: "Extract a gzip-compressed tar archive",
            },
        ],
        examples: &[
            "extract a tar gz archive",
            "untar tgz file",
            "unpack tar.gz tarball",
            "decompress gzip tar archive",
            "list and extract tar gz contents",
            "open tar gz file",
            "uncompress tarball",
        ],
    },
    IntentSpec {
        id: "archive_tar_create",
        commands: &[CommandSpec {
            command: "tar -czf <archive.tar.gz> <path>",
            reason: "Create a gzip-compressed tar archive of a file or folder",
        }],
        examples: &[
            "create a tar gz archive of a folder",
            "compress directory into tarball",
            "pack files into tar.gz",
            "make a gzip compressed tar archive",
            "tar and gzip a directory",
            "archive folder to tgz",
        ],
    },
    IntentSpec {
        id: "archive_zip_extract",
        commands: &[
            CommandSpec {
                command: "unzip -l <archive.zip>",
                reason: "List files inside a zip archive before extracting",
            },
            CommandSpec {
                command: "unzip <archive.zip>",
                reason: "Extract a zip archive into the current directory",
            },
        ],
        examples: &[
            "extract a zip file",
            "unzip archive in terminal",
            "list contents of zip file",
            "unpack zip archive",
            "decompress zip folder",
            "open zip file contents",
        ],
    },
    IntentSpec {
        id: "archive_zip_create",
        commands: &[CommandSpec {
            command: "zip -r <archive.zip> <path>",
            reason: "Create a zip archive recursively from a directory",
        }],
        examples: &[
            "create a zip archive of a directory",
            "zip a folder recursively",
            "compress files into a zip file",
            "make zip archive from directory",
            "pack folder into zip",
        ],
    },
    // --- Text, JSON & Checksums ---
    IntentSpec {
        id: "text_json_format",
        commands: &[
            CommandSpec {
                command: "jq '.' <file.json>",
                reason: "Pretty-print and validate JSON with jq",
            },
            CommandSpec {
                command: "python3 -m json.tool <file.json>",
                reason: "Pretty-print and validate JSON using Python",
            },
        ],
        examples: &[
            "pretty print json file",
            "format and validate json in terminal",
            "inspect json fields with jq",
            "prettify minified json",
            "parse json output nicely",
            "format json nicely",
        ],
    },
    IntentSpec {
        id: "text_sort_unique",
        commands: &[CommandSpec {
            command: "sort <file> | uniq -c | sort -nr | head -20",
            reason: "Count and rank the most frequent unique lines",
        }],
        examples: &[
            "count duplicate lines in a file",
            "sort lines and find unique values with frequency",
            "deduplicate and count occurrences of lines",
            "find most frequent lines in log",
            "sort unique lines descending count",
            "frequency count of repeated lines",
        ],
    },
    IntentSpec {
        id: "text_checksum_hash",
        commands: &[
            CommandSpec {
                command: "sha256sum <file>",
                reason: "Compute the SHA-256 checksum of a file",
            },
            CommandSpec {
                command: "sha256sum -c <checksums.txt>",
                reason: "Verify files against a SHA-256 checksum manifest",
            },
        ],
        examples: &[
            "calculate sha256 checksum of a file",
            "verify file hash integrity",
            "compute sha256 digest",
            "check file checksum against hash list",
            "generate sha256 sum of download",
            "hash a file with sha256",
        ],
    },
    IntentSpec {
        id: "text_base64",
        commands: &[
            CommandSpec {
                command: "base64 <file>",
                reason: "Encode a file as Base64",
            },
            CommandSpec {
                command: "base64 --decode <file>",
                reason: "Decode Base64 input back to raw bytes",
            },
        ],
        examples: &[
            "encode file to base64",
            "decode base64 string or file",
            "convert text from base64",
            "base64 encode and decode in terminal",
            "decode base64 payload",
        ],
    },
    // --- Permissions, Users & Environment ---
    IntentSpec {
        id: "perm_inspect",
        commands: &[
            CommandSpec {
                command: "stat <path>",
                reason: "Show octal permissions, owner, group, size, and timestamps",
            },
            CommandSpec {
                command: "ls -la <path>",
                reason: "Show permissions and ownership in listing format",
            },
        ],
        examples: &[
            "check file permissions and owner",
            "inspect octal permissions of file with stat",
            "who owns this file or folder",
            "view file metadata and timestamps",
            "check read write execute permissions",
            "show chmod mode of file",
        ],
    },
    IntentSpec {
        id: "perm_make_executable",
        commands: &[
            CommandSpec {
                command: "chmod u+x <script>",
                reason: "Grant execute permission to the file owner only",
            },
            CommandSpec {
                command: "ls -l <script>",
                reason: "Verify updated file permissions",
            },
        ],
        examples: &[
            "make script executable",
            "add execute permission to shell script",
            "chmod plus x on script file",
            "allow running a local script file",
            "set executable bit on file for owner",
            "mark shell script as executable",
        ],
    },
    IntentSpec {
        id: "env_inspect",
        commands: &[
            CommandSpec {
                command: "printenv PATH",
                reason: "Inspect the executable search PATH",
            },
            CommandSpec {
                command: "which -a <cmd>",
                reason: "Show every matching binary in PATH order",
            },
        ],
        examples: &[
            "check PATH environment variable",
            "show environment variables and path",
            "which binary is executed from path",
            "inspect printenv path order",
            "see all locations of a binary in path",
            "debug path environment variable",
        ],
    },
    IntentSpec {
        id: "user_identity",
        commands: &[
            CommandSpec {
                command: "id",
                reason: "Show current user ID, group ID, and group memberships",
            },
            CommandSpec {
                command: "whoami",
                reason: "Print the current effective username",
            },
        ],
        examples: &[
            "check current username and groups",
            "which groups does my user belong to",
            "show uid gid and user groups",
            "whoami current user identity",
            "list my linux group memberships",
        ],
    },
    IntentSpec {
        id: "sys_info_kernel",
        commands: &[
            CommandSpec {
                command: "uname -a",
                reason: "Show kernel version, hostname, and CPU architecture",
            },
            CommandSpec {
                command: "cat /etc/os-release",
                reason: "Show Linux distribution name and version",
            },
        ],
        examples: &[
            "check linux kernel version and architecture",
            "what operating system distro version am i running",
            "show os release and uname info",
            "check cpu architecture x86 or arm64",
            "view system kernel details",
        ],
    },
    // --- Rust / Cargo ---
    IntentSpec {
        id: "rust_check_build",
        commands: &[
            CommandSpec {
                command: "cargo check --workspace",
                reason: "Type-check the entire Rust workspace fast without linking",
            },
            CommandSpec {
                command: "cargo build",
                reason: "Compile the current Rust package",
            },
        ],
        examples: &[
            "compile and check rust workspace",
            "run cargo check for compiler errors",
            "build rust project with cargo",
            "typecheck rust code quickly",
            "verify rust crate compiles",
            "cargo build workspace",
        ],
    },
    IntentSpec {
        id: "rust_test",
        commands: &[
            CommandSpec {
                command: "cargo test",
                reason: "Run unit, integration, and doc tests",
            },
            CommandSpec {
                command: "cargo test -- --nocapture",
                reason: "Run Rust tests while showing stdout output",
            },
        ],
        examples: &[
            "run rust unit tests with cargo",
            "run cargo test and show println output",
            "execute rust test suite",
            "test rust crate with nocapture",
            "run cargo tests",
            "verify rust tests pass",
        ],
    },
    IntentSpec {
        id: "rust_lint_fmt",
        commands: &[
            CommandSpec {
                command: "cargo clippy --all-targets -- -D warnings",
                reason: "Run strict Clippy lints across all targets",
            },
            CommandSpec {
                command: "cargo fmt --all -- --check",
                reason: "Check Rust code formatting without modifying files",
            },
        ],
        examples: &[
            "run rust clippy linter and fmt check",
            "lint rust code with cargo clippy",
            "check rust formatting with cargo fmt",
            "verify rust lints and formatting before commit",
            "run clippy warnings as errors",
            "check rustfmt formatting",
        ],
    },
    IntentSpec {
        id: "rust_deps_tree",
        commands: &[
            CommandSpec {
                command: "cargo tree",
                reason: "Display the resolved Cargo dependency tree",
            },
            CommandSpec {
                command: "cargo metadata --format-version 1 --no-deps",
                reason: "Inspect workspace package metadata",
            },
        ],
        examples: &[
            "show rust cargo dependency tree",
            "inspect crate dependencies in cargo",
            "why is a crate in cargo lock",
            "list rust project dependencies",
            "view cargo dependency graph",
            "check cargo workspace crates",
        ],
    },
    IntentSpec {
        id: "rust_toolchain",
        commands: &[
            CommandSpec {
                command: "rustup show",
                reason: "Show installed Rust toolchains, targets, and active default",
            },
            CommandSpec {
                command: "rustc --version",
                reason: "Print the active Rust compiler version",
            },
        ],
        examples: &[
            "check installed rust compiler version",
            "show active rustup toolchain and targets",
            "which rustc version am i using",
            "list rustup toolchains",
            "check rust toolchain status",
        ],
    },
    // --- Node / JS ---
    IntentSpec {
        id: "node_scripts_test",
        commands: &[
            CommandSpec {
                command: "npm run",
                reason: "List all scripts defined in package.json",
            },
            CommandSpec {
                command: "npm test",
                reason: "Run the package test script",
            },
        ],
        examples: &[
            "list available npm scripts in package json",
            "run javascript tests with npm",
            "show package.json npm run scripts",
            "execute npm test suite",
            "see what npm commands exist in project",
        ],
    },
    IntentSpec {
        id: "node_deps_audit",
        commands: &[
            CommandSpec {
                command: "npm ls --depth=0",
                reason: "List top-level installed npm dependencies",
            },
            CommandSpec {
                command: "npm outdated",
                reason: "Check which npm packages have newer releases",
            },
        ],
        examples: &[
            "list installed npm packages",
            "check outdated node dependencies",
            "inspect node_modules top level packages",
            "see npm dependency versions",
            "check package versions in node project",
        ],
    },
    IntentSpec {
        id: "node_versions",
        commands: &[
            CommandSpec {
                command: "node -v",
                reason: "Show the active Node.js version",
            },
            CommandSpec {
                command: "npm -v",
                reason: "Show the active npm version",
            },
        ],
        examples: &[
            "check node js version",
            "which version of node and npm is installed",
            "print nodejs version",
            "check npm cli version",
            "show active node runtime version",
        ],
    },
    // --- Python ---
    IntentSpec {
        id: "python_venv",
        commands: &[
            CommandSpec {
                command: "python3 -m venv .venv",
                reason: "Create an isolated Python virtual environment in .venv",
            },
            CommandSpec {
                command: "which python3",
                reason: "Check which Python interpreter is currently active",
            },
        ],
        examples: &[
            "create a python virtual environment",
            "set up python3 venv in project",
            "check active python interpreter path",
            "make new python virtualenv",
            "verify which python3 binary is active",
        ],
    },
    IntentSpec {
        id: "python_test_pytest",
        commands: &[
            CommandSpec {
                command: "pytest",
                reason: "Run the Python test suite with pytest",
            },
            CommandSpec {
                command: "python3 -m unittest",
                reason: "Run tests with Python's built-in unittest runner",
            },
        ],
        examples: &[
            "run python tests with pytest",
            "execute python unittest suite",
            "test python project",
            "run pytest on repo",
            "verify python unit tests",
        ],
    },
    IntentSpec {
        id: "python_packages",
        commands: &[
            CommandSpec {
                command: "python3 -m pip list",
                reason: "List installed Python packages and their versions",
            },
            CommandSpec {
                command: "python3 --version",
                reason: "Show the active Python version",
            },
        ],
        examples: &[
            "list installed python packages with pip",
            "check python pip libraries and versions",
            "show python version and installed modules",
            "inspect pip package list",
            "what python packages are installed",
        ],
    },
    // --- Go ---
    IntentSpec {
        id: "go_test_vet",
        commands: &[
            CommandSpec {
                command: "go test ./...",
                reason: "Run tests across all Go packages in the module",
            },
            CommandSpec {
                command: "go vet ./...",
                reason: "Run Go static analyzer across all packages",
            },
        ],
        examples: &[
            "run go tests for all packages",
            "run go vet static analysis",
            "test golang module",
            "execute go test suite",
            "check go code with go vet",
        ],
    },
    IntentSpec {
        id: "go_mod_env",
        commands: &[
            CommandSpec {
                command: "go version",
                reason: "Show the installed Go toolchain version",
            },
            CommandSpec {
                command: "go env",
                reason: "Inspect Go environment settings such as GOPATH and GOMODCACHE",
            },
            CommandSpec {
                command: "go list -m all",
                reason: "List all Go module dependencies",
            },
        ],
        examples: &[
            "check golang version and go env",
            "list go module dependencies",
            "inspect go environment variables gopath",
            "show go.mod dependency versions",
            "check installed go toolchain",
        ],
    },
    // --- Docker & Containers ---
    IntentSpec {
        id: "docker_containers_ps",
        commands: &[
            CommandSpec {
                command: "docker ps -a",
                reason: "List running and stopped Docker containers",
            },
            CommandSpec {
                command: "docker stats --no-stream",
                reason: "Snapshot container CPU and memory usage",
            },
        ],
        examples: &[
            "list running docker containers",
            "show all stopped and active containers",
            "check docker container status and cpu usage",
            "see docker ps output",
            "inspect running containers in docker",
        ],
    },
    IntentSpec {
        id: "docker_logs",
        commands: &[
            CommandSpec {
                command: "docker logs --tail 100 <container>",
                reason: "Show the last 100 log lines of a Docker container",
            },
            CommandSpec {
                command: "docker ps",
                reason: "List running container names and IDs",
            },
        ],
        examples: &[
            "view docker container logs",
            "tail logs from a running container",
            "check stdout errors of docker container",
            "inspect recent docker logs",
            "debug container output with docker logs",
        ],
    },
    IntentSpec {
        id: "docker_images_disk",
        commands: &[
            CommandSpec {
                command: "docker images",
                reason: "List local Docker images and sizes",
            },
            CommandSpec {
                command: "docker system df",
                reason: "Show disk space used by Docker images, containers, and volumes",
            },
        ],
        examples: &[
            "list local docker images",
            "how much disk space is docker using",
            "check docker system disk usage",
            "show docker images and sizes",
            "inspect docker volumes and image storage",
        ],
    },
    IntentSpec {
        id: "docker_compose_status",
        commands: &[
            CommandSpec {
                command: "docker compose ps",
                reason: "Check status of Docker Compose services",
            },
            CommandSpec {
                command: "docker compose logs --tail 100",
                reason: "Show recent logs across Docker Compose services",
            },
        ],
        examples: &[
            "check docker compose service status",
            "view docker compose logs",
            "list running docker compose stack containers",
            "inspect compose services health",
            "tail docker compose output",
        ],
    },
    // --- Systemd & Services ---
    IntentSpec {
        id: "systemd_service_status",
        commands: &[
            CommandSpec {
                command: "systemctl status <service>",
                reason: "Check status and recent log lines of a systemd service",
            },
            CommandSpec {
                command: "systemctl --failed",
                reason: "List all failed systemd units",
            },
        ],
        examples: &[
            "check systemd service status",
            "list failed systemd services",
            "is a daemon service running in systemctl",
            "inspect why a systemd unit failed",
            "check linux service health",
            "show failed systemctl units",
        ],
    },
    IntentSpec {
        id: "systemd_journal_logs",
        commands: &[
            CommandSpec {
                command: "journalctl -xe -n 50",
                reason: "Show the last 50 system journal entries with explanations",
            },
            CommandSpec {
                command: "journalctl -u <service> -n 50",
                reason: "Show recent journal logs for one systemd service",
            },
        ],
        examples: &[
            "read systemd journal logs",
            "check journalctl logs for a service",
            "view recent system errors in journalctl",
            "inspect daemon logs with journalctl",
            "show last 50 systemd log entries",
        ],
    },
    IntentSpec {
        id: "systemd_list_units",
        commands: &[
            CommandSpec {
                command: "systemctl list-units --type=service --state=running",
                reason: "List currently running systemd services",
            },
            CommandSpec {
                command: "systemctl list-timers",
                reason: "List scheduled systemd timers and next run times",
            },
        ],
        examples: &[
            "list all running systemd services",
            "show active systemd timers",
            "see scheduled systemctl timers and services",
            "what background services are enabled",
            "list running daemons via systemctl",
        ],
    },
    // --- SSH & Keys ---
    IntentSpec {
        id: "ssh_keys_inspect",
        commands: &[
            CommandSpec {
                command: "ls -la ~/.ssh",
                reason: "List SSH keys, config, and permissions in ~/.ssh",
            },
            CommandSpec {
                command: "ssh-add -l",
                reason: "List keys currently loaded in ssh-agent",
            },
        ],
        examples: &[
            "list my ssh keys",
            "check keys loaded in ssh agent",
            "inspect ssh directory and key permissions",
            "see which ssh identities are active",
            "show public ssh keys on machine",
        ],
    },
    IntentSpec {
        id: "ssh_test_debug",
        commands: &[
            CommandSpec {
                command: "ssh -vvv <host>",
                reason: "Test an SSH connection with verbose debug output",
            },
            CommandSpec {
                command: "ssh -T git@github.com",
                reason: "Test SSH key authentication with GitHub",
            },
        ],
        examples: &[
            "debug ssh connection failure verbose",
            "test ssh authentication to github",
            "troubleshoot ssh login handshake",
            "check why ssh refuses my key",
            "verify ssh connection with verbose logging",
        ],
    },
    IntentSpec {
        id: "ssh_fingerprint",
        commands: &[CommandSpec {
            command: "ssh-keygen -lf ~/.ssh/id_ed25519.pub",
            reason: "Display the fingerprint of an SSH public key",
        }],
        examples: &[
            "show ssh key fingerprint",
            "check fingerprint of ed25519 public key",
            "verify ssh public key hash with ssh-keygen",
            "get ssh key sha256 fingerprint",
            "inspect ssh pub key fingerprint",
        ],
    },
    // --- Shell / Zsh / Time ---
    IntentSpec {
        id: "shell_command_type",
        commands: &[
            CommandSpec {
                command: "type -a <cmd>",
                reason: "Show whether a name is an alias, function, builtin, or binary",
            },
            CommandSpec {
                command: "which -a <cmd>",
                reason: "List every matching executable in PATH",
            },
        ],
        examples: &[
            "is this command an alias function or binary",
            "where is a command defined in shell",
            "check what an alias expands to",
            "inspect command type and path",
            "find definition of shell function or alias",
        ],
    },
    IntentSpec {
        id: "shell_aliases",
        commands: &[CommandSpec {
            command: "alias",
            reason: "List all aliases defined in the current shell",
        }],
        examples: &[
            "list all shell aliases",
            "show defined zsh aliases",
            "print my configured command aliases",
            "see what aliases exist in this shell",
            "display active aliases",
        ],
    },
    IntentSpec {
        id: "shell_date_time",
        commands: &[
            CommandSpec {
                command: "date -u",
                reason: "Show the current date and time in UTC",
            },
            CommandSpec {
                command: "date +%s",
                reason: "Print the current Unix epoch timestamp in seconds",
            },
        ],
        examples: &[
            "show current utc date and time",
            "print unix epoch timestamp",
            "get current timestamp in seconds",
            "check system clock in utc",
            "display current date time",
        ],
    },
];
