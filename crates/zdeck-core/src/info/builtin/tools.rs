//! Built-in specs for everyday developer CLI tools.

use crate::info::spec::{CommandSpec, FlagSpec};

/// `rg` (ripgrep).
pub static RG: CommandSpec = CommandSpec::new("rg", "Recursively search files for a regex pattern")
    .args("<pattern> [<path>...]")
    .flags(&[
        FlagSpec::both("-n", "--line-number", "Show line numbers"),
        FlagSpec::both("-i", "--ignore-case", "Search case-insensitively"),
        FlagSpec::both(
            "-S",
            "--smart-case",
            "Ignore case unless the pattern has uppercase",
        ),
        FlagSpec::both("-w", "--word-regexp", "Only match whole words"),
        FlagSpec::both(
            "-F",
            "--fixed-strings",
            "Treat the pattern as a literal string",
        ),
        FlagSpec::both(
            "-l",
            "--files-with-matches",
            "Only print paths with matches",
        ),
        FlagSpec::both("-c", "--count", "Print the match count per file"),
        FlagSpec::both("-t", "--type", "Only search files of <type>")
            .arg("<type>")
            .repeatable(),
        FlagSpec::both("-T", "--type-not", "Skip files of <type>")
            .arg("<type>")
            .repeatable(),
        FlagSpec::both("-g", "--glob", "Include or exclude paths by glob")
            .arg("<glob>")
            .repeatable(),
        FlagSpec::both("-A", "--after-context", "Show <n> lines after each match").arg("<n>"),
        FlagSpec::both("-B", "--before-context", "Show <n> lines before each match").arg("<n>"),
        FlagSpec::both("-C", "--context", "Show <n> lines around each match").arg("<n>"),
        FlagSpec::long("--hidden", "Search hidden files and directories"),
        FlagSpec::both("-u", "--unrestricted", "Reduce filtering (repeat for more)").repeatable(),
        FlagSpec::both("-v", "--invert-match", "Show lines that do not match"),
        FlagSpec::both("-o", "--only-matching", "Print only the matched parts"),
        FlagSpec::long("--files", "List files that would be searched"),
        FlagSpec::both("-r", "--replace", "Replace matches in output").arg("<text>"),
        FlagSpec::short("-U", "Allow matches to span lines (--multiline)"),
    ])
    .examples(&[
        "rg -n 'fn build_info_view' crates/",
        "rg -tl -S todo --hidden",
        "rg -l 'TODO' crates/",
        "rg -F 'foo(bar)' -g '*.rs'",
    ]);

/// `fd` (fast `find` alternative).
pub static FD: CommandSpec = CommandSpec::new("fd", "Find entries in the filesystem quickly")
    .args("[<pattern>] [<path>...]")
    .flags(&[
        FlagSpec::both("-e", "--extension", "Filter by file extension")
            .arg("<ext>")
            .repeatable(),
        FlagSpec::both("-t", "--type", "Filter by type (f|d|l|x|e)")
            .arg("<type>")
            .repeatable(),
        FlagSpec::both("-H", "--hidden", "Include hidden files and directories"),
        FlagSpec::both("-I", "--no-ignore", "Do not respect .gitignore"),
        FlagSpec::both("-u", "--unrestricted", "Include hidden and ignored files"),
        FlagSpec::both("-i", "--ignore-case", "Case-insensitive search"),
        FlagSpec::both("-s", "--case-sensitive", "Case-sensitive search"),
        FlagSpec::both("-F", "--fixed-strings", "Treat pattern as a literal string"),
        FlagSpec::both("-g", "--glob", "Treat the pattern as a glob"),
        FlagSpec::both("-p", "--full-path", "Match pattern against the full path"),
        FlagSpec::both("-E", "--exclude", "Exclude entries matching a glob")
            .arg("<glob>")
            .repeatable(),
        FlagSpec::both("-d", "--max-depth", "Limit the search depth").arg("<depth>"),
        FlagSpec::long("--min-depth", "Only show results at or below <depth>").arg("<depth>"),
        FlagSpec::both("-L", "--follow", "Follow symbolic links"),
        FlagSpec::both("-a", "--absolute-path", "Print absolute paths"),
        FlagSpec::both(
            "-l",
            "--list-details",
            "Use a long listing format with metadata",
        ),
        FlagSpec::both("-S", "--size", "Limit results by file size (e.g. +10m)")
            .arg("<size>")
            .repeatable(),
        FlagSpec::long(
            "--changed-within",
            "Filter files modified more recently than <dur>",
        )
        .arg("<date|dur>"),
        FlagSpec::long(
            "--changed-before",
            "Filter files modified earlier than <dur>",
        )
        .arg("<date|dur>"),
        FlagSpec::both("-0", "--print0", "Separate results with NUL characters"),
        FlagSpec::short("-1", "Limit search to a single result"),
        FlagSpec::both("-q", "--quiet", "Do not print results; exit 0 if matched"),
        FlagSpec::both("-c", "--color", "When to use colors (auto|always|never)").arg("<when>"),
        FlagSpec::long("--format", "Print results using a format template").arg("<fmt>"),
        FlagSpec::both("-x", "--exec", "Run a command for each result").arg("<cmd>"),
        FlagSpec::both("-X", "--exec-batch", "Run a command once with all results").arg("<cmd>"),
    ])
    .examples(&[
        "fd -e rs info",
        "fd -t d -H .git --max-depth 3",
        "fd -H -I '\\.env'",
        "fd -e md -X wc -l",
    ]);

/// `curl`.
pub static CURL: CommandSpec = CommandSpec::new("curl", "Transfer data to or from a URL")
    .args("<url>...")
    .flags(&[
        FlagSpec::both("-X", "--request", "HTTP method to use").arg("<method>"),
        FlagSpec::both("-H", "--header", "Add a request header")
            .arg("<header>")
            .repeatable(),
        FlagSpec::both("-d", "--data", "Send data in the request body")
            .arg("<data>")
            .repeatable(),
        FlagSpec::long("--json", "Send JSON and set JSON headers").arg("<data>"),
        FlagSpec::both("-o", "--output", "Write output to <file>").arg("<file>"),
        FlagSpec::both("-O", "--remote-name", "Save using the remote file name"),
        FlagSpec::both("-L", "--location", "Follow redirects"),
        FlagSpec::both("-s", "--silent", "Silent mode (no progress)"),
        FlagSpec::both("-S", "--show-error", "Show errors even with -s"),
        FlagSpec::both("-f", "--fail", "Fail on HTTP errors"),
        FlagSpec::both("-i", "--include", "Include response headers in output"),
        FlagSpec::both("-I", "--head", "Fetch headers only"),
        FlagSpec::both("-u", "--user", "Server credentials").arg("<user:password>"),
        FlagSpec::both("-v", "--verbose", "Verbose output"),
        FlagSpec::long("--compressed", "Request a compressed response"),
    ])
    .examples(&[
        "curl -fsSL https://example.com/install.sh",
        "curl -X POST -H 'Content-Type: application/json' -d '{\"a\":1}' localhost:8080",
        "curl -I https://example.com",
        "curl -L -o archive.tar.gz https://example.com/app.tar.gz",
    ]);

/// `ssh`.
pub static SSH: CommandSpec =
    CommandSpec::new("ssh", "Log in to or run a command on a remote host")
        .args("[<user>@]<host> [<command>]")
        .flags(&[
            FlagSpec::short("-p", "Port to connect to").arg("<port>"),
            FlagSpec::short("-i", "Identity (private key) file").arg("<file>"),
            FlagSpec::short("-L", "Forward a local port")
                .arg("<port:host:hostport>")
                .repeatable(),
            FlagSpec::short("-R", "Forward a remote port")
                .arg("<port:host:hostport>")
                .repeatable(),
            FlagSpec::short("-D", "Dynamic SOCKS proxy on a local port").arg("<port>"),
            FlagSpec::short("-J", "Connect through a jump host").arg("<jump>"),
            FlagSpec::short("-N", "Do not run a remote command"),
            FlagSpec::short("-A", "Enable agent forwarding"),
            FlagSpec::short("-t", "Force pseudo-terminal allocation").repeatable(),
            FlagSpec::short("-v", "Verbose mode (repeat for more)").repeatable(),
            FlagSpec::short("-o", "Set a config option")
                .arg("<option>")
                .repeatable(),
        ])
        .examples(&[
            "ssh -p 2222 deploy@example.com",
            "ssh -N -L 5432:localhost:5432 db",
            "ssh -i ~/.ssh/id_ed25519 user@host",
            "ssh -J bastion internal-host",
        ]);

/// `tar`.
pub static TAR: CommandSpec = CommandSpec::new("tar", "Create or extract tape archives")
    .args("<archive> [<path>...]")
    .flags(&[
        FlagSpec::both("-c", "--create", "Create a new archive"),
        FlagSpec::both("-x", "--extract", "Extract files from an archive"),
        FlagSpec::both("-t", "--list", "List archive contents"),
        FlagSpec::both("-f", "--file", "Archive file to use").arg("<archive>"),
        FlagSpec::both("-z", "--gzip", "Filter through gzip"),
        FlagSpec::both("-j", "--bzip2", "Filter through bzip2"),
        FlagSpec::both("-J", "--xz", "Filter through xz"),
        FlagSpec::long("--zstd", "Filter through zstd"),
        FlagSpec::both("-v", "--verbose", "List processed files").repeatable(),
        FlagSpec::both("-C", "--directory", "Change to <dir> first").arg("<dir>"),
        FlagSpec::both(
            "-a",
            "--auto-compress",
            "Pick compression from archive suffix",
        ),
        FlagSpec::both(
            "-p",
            "--preserve-permissions",
            "Preserve extracted file permissions",
        ),
        FlagSpec::both(
            "-k",
            "--keep-old-files",
            "Do not overwrite existing files when extracting",
        ),
        FlagSpec::both("-O", "--to-stdout", "Extract files to standard output"),
        FlagSpec::both("-h", "--dereference", "Follow symlinks when archiving"),
        FlagSpec::long("--exclude", "Exclude files matching a pattern")
            .arg("<pattern>")
            .repeatable(),
        FlagSpec::long("--strip-components", "Strip leading path components").arg("<n>"),
    ])
    .examples(&[
        "tar -xzf release.tar.gz -C /opt",
        "tar -czf backup.tar.gz src/",
        "tar -tf release.tar.gz",
        "tar -xJf archive.tar.xz",
    ]);

/// `rsync`.
pub static RSYNC: CommandSpec = CommandSpec::new("rsync", "Fast incremental file transfer")
    .args("<src>... <dest>")
    .flags(&[
        FlagSpec::both("-a", "--archive", "Archive mode (recursive, keep metadata)"),
        FlagSpec::both("-v", "--verbose", "Increase verbosity"),
        FlagSpec::both("-z", "--compress", "Compress data during transfer"),
        FlagSpec::both("-n", "--dry-run", "Show what would be transferred"),
        FlagSpec::both("-P", "--progress", "Show progress and keep partial files"),
        FlagSpec::long("--delete", "Delete extraneous files from the destination"),
        FlagSpec::long("--exclude", "Exclude files matching a pattern")
            .arg("<pattern>")
            .repeatable(),
        FlagSpec::both("-e", "--rsh", "Remote shell to use").arg("<command>"),
        FlagSpec::both("-h", "--human-readable", "Human-readable numbers"),
    ])
    .examples(&[
        "rsync -avz --delete dist/ host:/srv/www/",
        "rsync -avn src/ backup/",
        "rsync -aP src/ dest/",
        "rsync -av --exclude target/ . host:~/src/",
    ]);

/// `find`.
pub static FIND: CommandSpec =
    CommandSpec::new("find", "Search for files in a directory hierarchy")
        .args("[<path>...] [<expression>]")
        .flags(&[
            FlagSpec::long("-name", "Match the base name against a glob").arg("<glob>"),
            FlagSpec::long("-iname", "Like -name, but case-insensitive").arg("<glob>"),
            FlagSpec::long("-type", "Match file type (f|d|l)").arg("<type>"),
            FlagSpec::long("-path", "Match the whole path against a glob").arg("<glob>"),
            FlagSpec::long("-maxdepth", "Descend at most <n> levels").arg("<n>"),
            FlagSpec::long("-mtime", "Modified <n> days ago (+n older, -n newer)").arg("<n>"),
            FlagSpec::long("-size", "Match file size (e.g. +10M)").arg("<size>"),
            FlagSpec::long("-exec", "Run a command on each match").arg("<cmd> {} ;"),
            FlagSpec::long("-delete", "Delete matching files"),
            FlagSpec::long("-print0", "Separate results with NUL"),
            FlagSpec::long("-newer", "Modified more recently than <file>").arg("<file>"),
        ])
        .examples(&[
            "find . -type f -name '*.rs' -mtime -1",
            "find /tmp -maxdepth 1 -type d",
            "find . -type f -size +10M",
            "find . -iname '*.log' -maxdepth 2",
        ]);

/// `systemctl`.
pub static SYSTEMCTL: CommandSpec = CommandSpec::new(
    "systemctl",
    "Control the systemd system and service manager",
)
.args("<command> [<unit>...]")
.flags(&[
    FlagSpec::long("--user", "Talk to the user service manager"),
    FlagSpec::long("--now", "Also start or stop the unit (with enable/disable)"),
    FlagSpec::both("-t", "--type", "Filter units by type").arg("<type>"),
    FlagSpec::long("--failed", "Only show failed units"),
    FlagSpec::long("--no-pager", "Do not pipe output into a pager"),
    FlagSpec::both("-a", "--all", "Show all units or properties"),
])
.inherit_flags()
.subcommands(&[
    CommandSpec::new("start", "Start units")
        .args("<unit>...")
        .examples(&["systemctl start docker", "systemctl --user start pipewire"]),
    CommandSpec::new("stop", "Stop units")
        .args("<unit>...")
        .examples(&["systemctl stop docker", "systemctl --user stop pipewire"]),
    CommandSpec::new("restart", "Restart units")
        .args("<unit>...")
        .examples(&[
            "systemctl restart sshd",
            "systemctl --user restart pipewire",
        ]),
    CommandSpec::new("reload", "Reload unit configuration")
        .args("<unit>...")
        .examples(&["systemctl reload nginx"]),
    CommandSpec::new("status", "Show runtime status of units")
        .args("[<unit>...]")
        .examples(&["systemctl status sshd", "systemctl --user status pipewire"]),
    CommandSpec::new("enable", "Enable units to start at boot")
        .args("<unit>...")
        .examples(&["systemctl enable --now docker"]),
    CommandSpec::new("disable", "Disable units")
        .args("<unit>...")
        .examples(&["systemctl disable --now bluetooth"]),
    CommandSpec::new("daemon-reload", "Reload systemd manager configuration")
        .examples(&["systemctl daemon-reload", "systemctl --user daemon-reload"]),
    CommandSpec::new("list-units", "List loaded units").examples(&[
        "systemctl list-units --failed",
        "systemctl list-units -t service",
    ]),
    CommandSpec::new("is-active", "Check whether units are active")
        .args("<unit>...")
        .examples(&["systemctl is-active sshd"]),
])
.examples(&["systemctl status sshd", "systemctl --user restart pipewire"]);

/// `tmux`.
pub static TMUX: CommandSpec = CommandSpec::new("tmux", "Terminal multiplexer")
    .args("[<command> [<flags>]]")
    .flags(&[
        FlagSpec::short("-L", "Use a named server socket").arg("<socket>"),
        FlagSpec::short("-S", "Use a specific socket path").arg("<path>"),
        FlagSpec::short("-f", "Use an alternative config file").arg("<file>"),
        FlagSpec::short("-u", "Force UTF-8 mode"),
        FlagSpec::short("-2", "Force 256-color terminal support"),
        FlagSpec::short("-V", "Report the tmux version"),
    ])
    .subcommands(&[
        CommandSpec::new("new-session", "Create a new session")
            .aliases(&["new"])
            .flags(&[
                FlagSpec::short("-s", "Session name").arg("<name>"),
                FlagSpec::short("-n", "Initial window name").arg("<name>"),
                FlagSpec::short("-d", "Do not attach to the new session"),
                FlagSpec::short("-c", "Start directory").arg("<dir>"),
                FlagSpec::short("-A", "Attach if the session already exists"),
            ])
            .examples(&["tmux new -A -s dev", "tmux new -d -s bg"]),
        CommandSpec::new("attach-session", "Attach to an existing session")
            .aliases(&["attach", "a"])
            .flags(&[
                FlagSpec::short("-t", "Target session").arg("<session>"),
                FlagSpec::short("-d", "Detach other clients"),
                FlagSpec::short("-r", "Attach in read-only mode"),
                FlagSpec::short("-c", "Set session working directory").arg("<dir>"),
            ])
            .examples(&["tmux attach -t dev", "tmux attach -d -t dev"]),
        CommandSpec::new("list-sessions", "List sessions")
            .aliases(&["ls"])
            .flags(&[FlagSpec::short("-F", "Custom output format string").arg("<format>")])
            .examples(&[
                "tmux ls",
                "tmux ls -F '#{session_name}: #{session_windows} windows'",
            ]),
        CommandSpec::new("list-windows", "List windows in a session")
            .aliases(&["lsw"])
            .flags(&[
                FlagSpec::short("-a", "List windows across all sessions"),
                FlagSpec::short("-t", "Target session").arg("<session>"),
                FlagSpec::short("-F", "Custom output format string").arg("<format>"),
            ])
            .examples(&["tmux list-windows -a", "tmux lsw -t dev"]),
        CommandSpec::new("list-panes", "List panes in a window or session")
            .aliases(&["lsp"])
            .flags(&[
                FlagSpec::short("-a", "List panes across all sessions"),
                FlagSpec::short("-s", "List all panes in the target session"),
                FlagSpec::short("-t", "Target window or session").arg("<target>"),
                FlagSpec::short("-F", "Custom output format string").arg("<format>"),
            ])
            .examples(&["tmux list-panes -s -t dev"]),
        CommandSpec::new("kill-session", "Destroy a session")
            .flags(&[
                FlagSpec::short("-t", "Target session").arg("<session>"),
                FlagSpec::short("-a", "Kill all sessions except the target"),
            ])
            .examples(&["tmux kill-session -t dev", "tmux kill-session -a -t dev"]),
        CommandSpec::new("kill-window", "Destroy a window")
            .aliases(&["killw"])
            .flags(&[
                FlagSpec::short("-t", "Target window").arg("<window>"),
                FlagSpec::short("-a", "Kill all windows except the target"),
            ])
            .examples(&["tmux kill-window -t dev:2"]),
        CommandSpec::new("kill-pane", "Destroy a pane")
            .aliases(&["killp"])
            .flags(&[
                FlagSpec::short("-t", "Target pane").arg("<pane>"),
                FlagSpec::short("-a", "Kill all panes except the target"),
            ])
            .examples(&["tmux kill-pane -a"]),
        CommandSpec::new("kill-server", "Kill the server and all sessions")
            .examples(&["tmux kill-server"]),
        CommandSpec::new("detach-client", "Detach the current or target client")
            .aliases(&["detach"])
            .flags(&[
                FlagSpec::short("-a", "Detach all other clients"),
                FlagSpec::short("-s", "Detach all clients attached to <session>").arg("<session>"),
                FlagSpec::short("-t", "Target client").arg("<client>"),
            ])
            .examples(&["tmux detach-client -a"]),
        CommandSpec::new("rename-session", "Rename a session")
            .aliases(&["rename"])
            .args("<new-name>")
            .flags(&[FlagSpec::short("-t", "Target session").arg("<session>")])
            .examples(&["tmux rename-session -t 0 dev"]),
        CommandSpec::new("rename-window", "Rename a window")
            .aliases(&["renamew"])
            .args("<new-name>")
            .flags(&[FlagSpec::short("-t", "Target window").arg("<window>")])
            .examples(&["tmux rename-window editor"]),
        CommandSpec::new("split-window", "Split the current pane")
            .aliases(&["splitw"])
            .flags(&[
                FlagSpec::short("-h", "Split horizontally (side by side)"),
                FlagSpec::short("-v", "Split vertically (stacked)"),
                FlagSpec::short("-c", "Start directory").arg("<dir>"),
                FlagSpec::short("-d", "Do not focus the new pane"),
                FlagSpec::short("-l", "Size of the new pane (cells or %)").arg("<size>"),
                FlagSpec::short("-t", "Target pane").arg("<pane>"),
            ])
            .examples(&["tmux split-window -h", "tmux split-window -v -c \"$PWD\""]),
        CommandSpec::new("new-window", "Create a new window")
            .aliases(&["neww"])
            .flags(&[
                FlagSpec::short("-n", "Window name").arg("<name>"),
                FlagSpec::short("-c", "Start directory").arg("<dir>"),
                FlagSpec::short("-d", "Do not focus the new window"),
                FlagSpec::short("-t", "Target session or window").arg("<target>"),
            ])
            .examples(&["tmux new-window -n logs", "tmux new-window -d -n server"]),
        CommandSpec::new("select-window", "Select a window")
            .aliases(&["selectw"])
            .flags(&[
                FlagSpec::short("-t", "Target window").arg("<window>"),
                FlagSpec::short("-n", "Select the next window"),
                FlagSpec::short("-p", "Select the previous window"),
                FlagSpec::short("-l", "Select the last active window"),
            ])
            .examples(&["tmux select-window -t dev:1"]),
        CommandSpec::new("select-pane", "Select a pane")
            .aliases(&["selectp"])
            .flags(&[
                FlagSpec::short("-t", "Target pane").arg("<pane>"),
                FlagSpec::short("-U", "Select pane above"),
                FlagSpec::short("-D", "Select pane below"),
                FlagSpec::short("-L", "Select pane to the left"),
                FlagSpec::short("-R", "Select pane to the right"),
                FlagSpec::short("-T", "Set pane title").arg("<title>"),
            ])
            .examples(&["tmux select-pane -t dev:0.1"]),
        CommandSpec::new("send-keys", "Send keystrokes to a pane")
            .aliases(&["send"])
            .args("<key>...")
            .flags(&[
                FlagSpec::short("-t", "Target pane").arg("<pane>"),
                FlagSpec::short("-l", "Send keys literally without name lookup"),
                FlagSpec::short("-R", "Reset the terminal state"),
            ])
            .examples(&["tmux send-keys -t dev:0.0 'cargo test' Enter"]),
        CommandSpec::new("capture-pane", "Capture the contents of a pane")
            .aliases(&["capturep"])
            .flags(&[
                FlagSpec::short("-p", "Print captured text to stdout"),
                FlagSpec::short("-t", "Target pane").arg("<pane>"),
                FlagSpec::short("-S", "Starting line number (negative for history)").arg("<line>"),
                FlagSpec::short("-E", "Ending line number").arg("<line>"),
                FlagSpec::short("-J", "Join wrapped lines and preserve trailing spaces"),
            ])
            .examples(&["tmux capture-pane -p -S -200"]),
        CommandSpec::new("set-option", "Set a session, window, or server option")
            .aliases(&["set"])
            .args("<option> [<value>]")
            .flags(&[
                FlagSpec::short("-g", "Set global session or window option"),
                FlagSpec::short("-w", "Set a window option"),
                FlagSpec::short("-s", "Set a server option"),
                FlagSpec::short("-u", "Unset the option"),
                FlagSpec::short("-t", "Target session or window").arg("<target>"),
            ])
            .examples(&["tmux set-option -g mouse on"]),
        CommandSpec::new("source-file", "Execute commands from a file")
            .aliases(&["source"])
            .args("<path>")
            .examples(&["tmux source ~/.tmux.conf"]),
    ])
    .examples(&["tmux new -A -s dev", "tmux attach -t dev"]);

/// `gh` (GitHub CLI).
pub static GH: CommandSpec = CommandSpec::new("gh", "Work with GitHub from the command line")
    .args("<command> <subcommand> [<flags>]")
    .flags(&[FlagSpec::both("-R", "--repo", "Select another repository").arg("<owner/repo>")])
    .inherit_flags()
    .subcommands(&[
        CommandSpec::new("pr", "Manage pull requests")
            .args("<create | checkout | list | view | merge | diff>")
            .subcommands(&[
                CommandSpec::new("create", "Create a pull request")
                    .flags(&[
                        FlagSpec::both("-t", "--title", "Pull request title").arg("<title>"),
                        FlagSpec::both("-b", "--body", "Pull request body").arg("<body>"),
                        FlagSpec::both("-d", "--draft", "Mark as a draft"),
                        FlagSpec::both("-f", "--fill", "Use commit info for title and body"),
                        FlagSpec::both("-B", "--base", "Base branch").arg("<branch>"),
                        FlagSpec::both("-w", "--web", "Open the web browser to create"),
                    ])
                    .examples(&["gh pr create --fill --draft"]),
                CommandSpec::new("checkout", "Check out a pull request locally")
                    .aliases(&["co"])
                    .args("<number | url | branch>")
                    .examples(&["gh pr checkout 42"]),
                CommandSpec::new("list", "List pull requests")
                    .flags(&[
                        FlagSpec::both("-s", "--state", "Filter by state").arg("<state>"),
                        FlagSpec::both("-A", "--author", "Filter by author").arg("<user>"),
                    ])
                    .examples(&["gh pr list", "gh pr list -A @me -s open"]),
                CommandSpec::new("view", "View a pull request")
                    .args("[<number | url | branch>]")
                    .flags(&[FlagSpec::both("-w", "--web", "Open in the browser")])
                    .examples(&["gh pr view", "gh pr view 42 --web"]),
                CommandSpec::new("merge", "Merge a pull request")
                    .args("[<number | url | branch>]")
                    .flags(&[
                        FlagSpec::both("-s", "--squash", "Squash the commits into one"),
                        FlagSpec::both("-r", "--rebase", "Rebase the commits onto the base"),
                        FlagSpec::both("-d", "--delete-branch", "Delete the branch after merging"),
                        FlagSpec::long("--auto", "Merge automatically when checks pass"),
                    ])
                    .examples(&[
                        "gh pr merge --squash --delete-branch",
                        "gh pr merge --auto --rebase",
                    ]),
                CommandSpec::new("diff", "View changes in a pull request")
                    .examples(&["gh pr diff", "gh pr diff 42"]),
                CommandSpec::new("checks", "Show CI status for a pull request")
                    .examples(&["gh pr checks", "gh pr checks --watch"]),
            ])
            .examples(&["gh pr create --fill", "gh pr checkout 42"]),
        CommandSpec::new("issue", "Manage issues")
            .subcommands(&[
                CommandSpec::new("create", "Create an issue")
                    .flags(&[
                        FlagSpec::both("-t", "--title", "Issue title").arg("<title>"),
                        FlagSpec::both("-b", "--body", "Issue body").arg("<body>"),
                        FlagSpec::both("-l", "--label", "Add labels").arg("<name>"),
                    ])
                    .examples(&["gh issue create -t \"Bug title\" -l bug"]),
                CommandSpec::new("list", "List issues").examples(&["gh issue list --assignee @me"]),
                CommandSpec::new("view", "View an issue")
                    .args("<number | url>")
                    .examples(&["gh issue view 42 --web"]),
            ])
            .examples(&["gh issue list --assignee @me"]),
        CommandSpec::new("repo", "Manage repositories")
            .subcommands(&[
                CommandSpec::new("clone", "Clone a repository")
                    .args("<repository> [<directory>]")
                    .examples(&["gh repo clone cli/cli"]),
                CommandSpec::new("view", "View a repository")
                    .flags(&[FlagSpec::both("-w", "--web", "Open in the browser")])
                    .examples(&["gh repo view --web"]),
                CommandSpec::new("create", "Create a new repository")
                    .args("[<name>]")
                    .examples(&["gh repo create my-repo --private"]),
                CommandSpec::new("fork", "Fork a repository")
                    .args("[<repository>]")
                    .examples(&["gh repo fork cli/cli --clone"]),
            ])
            .examples(&["gh repo clone cli/cli", "gh repo view --web"]),
        CommandSpec::new("run", "View and manage workflow runs")
            .subcommands(&[
                CommandSpec::new("list", "List recent workflow runs")
                    .examples(&["gh run list -L 10"]),
                CommandSpec::new("view", "View a workflow run")
                    .args("[<run-id>]")
                    .examples(&["gh run view --log-failed"]),
                CommandSpec::new("watch", "Watch a run until it completes")
                    .args("[<run-id>]")
                    .examples(&["gh run watch"]),
                CommandSpec::new("rerun", "Rerun a workflow run")
                    .args("[<run-id>]")
                    .examples(&["gh run rerun --failed"]),
            ])
            .examples(&["gh run watch", "gh run view --log-failed"]),
        CommandSpec::new("auth", "Authenticate gh and git with GitHub").subcommands(&[
            CommandSpec::new("login", "Log in to a GitHub account").examples(&["gh auth login"]),
            CommandSpec::new("status", "Show authentication status").examples(&["gh auth status"]),
        ]),
        CommandSpec::new("api", "Make an authenticated GitHub API request")
            .args("<endpoint>")
            .examples(&["gh api repos/{owner}/{repo}/pulls"]),
    ])
    .examples(&["gh pr create --fill", "gh run watch"]);

/// `mise` (dev tools, env vars, and task runner).
pub static MISE: CommandSpec =
    CommandSpec::new("mise", "Manage dev tool versions, env vars, and tasks")
        .args("<command> [<args>]")
        .flags(&[
            FlagSpec::both("-C", "--cd", "Change directory before running").arg("<dir>"),
            FlagSpec::both("-y", "--yes", "Answer yes to all prompts"),
            FlagSpec::both("-v", "--verbose", "Show extra output").repeatable(),
        ])
        .inherit_flags()
        .subcommands(&[
            CommandSpec::new("install", "Install tool versions")
                .aliases(&["i"])
                .args("[<tool>@<version>...]")
                .examples(&["mise install", "mise install node@22"]),
            CommandSpec::new("use", "Install a tool and pin it in mise.toml")
                .aliases(&["u"])
                .args("<tool>@<version>...")
                .flags(&[
                    FlagSpec::both("-g", "--global", "Pin in the global config"),
                    FlagSpec::both("-e", "--env", "Pin in mise.<env>.toml").arg("<env>"),
                ])
                .examples(&["mise use rust@stable", "mise use -g node@lts"]),
            CommandSpec::new("run", "Run a task defined in mise.toml")
                .aliases(&["r"])
                .args("<task> [<args>...]")
                .examples(&["mise run check", "mise run test -- --nocapture"]),
            CommandSpec::new("tasks", "List or manage tasks").examples(&["mise tasks"]),
            CommandSpec::new("exec", "Run a command with tools on PATH")
                .aliases(&["x"])
                .args("[<tool>@<version>...] -- <command>")
                .examples(&["mise exec python@3.12 -- python -V"]),
            CommandSpec::new("ls", "List installed and active tool versions")
                .aliases(&["list"])
                .examples(&["mise ls", "mise ls --current"]),
            CommandSpec::new("upgrade", "Upgrade outdated tools")
                .aliases(&["up"])
                .examples(&["mise upgrade", "mise upgrade --dry-run"]),
            CommandSpec::new("doctor", "Diagnose mise setup problems").examples(&["mise doctor"]),
            CommandSpec::new("trust", "Trust a mise config file")
                .args("[<path>]")
                .examples(&["mise trust", "mise trust mise.toml"]),
        ])
        .examples(&["mise run check", "mise use rust@stable"]);

/// `jq` (JSON processor).
pub static JQ: CommandSpec = CommandSpec::new("jq", "Command-line JSON processor")
    .args("<filter> [<file>...]")
    .flags(&[
        FlagSpec::both("-r", "--raw-output", "Print strings without JSON quotes"),
        FlagSpec::long("--raw-output0", "Print raw strings separated by NUL bytes"),
        FlagSpec::both("-j", "--join-output", "Like -r, without trailing newlines"),
        FlagSpec::both("-c", "--compact-output", "One compact line per result"),
        FlagSpec::both("-s", "--slurp", "Read all inputs into one array"),
        FlagSpec::both("-R", "--raw-input", "Read each line as a raw string"),
        FlagSpec::both(
            "-e",
            "--exit-status",
            "Set exit status from the last output",
        ),
        FlagSpec::both("-n", "--null-input", "Run the filter without reading input"),
        FlagSpec::both("-f", "--from-file", "Load the jq filter from <file>").arg("<file>"),
        FlagSpec::both("-S", "--sort-keys", "Sort object keys in output"),
        FlagSpec::both("-a", "--ascii-output", "Force output to pure ASCII"),
        FlagSpec::both(
            "-C",
            "--color-output",
            "Colorize JSON output even when piped",
        ),
        FlagSpec::both("-M", "--monochrome-output", "Disable colored JSON output"),
        FlagSpec::long("--tab", "Use tabs for indentation"),
        FlagSpec::long("--indent", "Use <n> spaces for indentation (0..7)").arg("<n>"),
        FlagSpec::long("--unbuffered", "Flush output after each JSON object"),
        FlagSpec::both("-L", "--library-path", "Search jq modules from <dir>")
            .arg("<dir>")
            .repeatable(),
        FlagSpec::long("--arg", "Bind $name to a string value")
            .arg("<name> <value>")
            .repeatable(),
        FlagSpec::long("--argjson", "Bind $name to a JSON value")
            .arg("<name> <json>")
            .repeatable(),
        FlagSpec::long("--rawfile", "Bind $name to raw text contents of <file>")
            .arg("<name> <file>")
            .repeatable(),
        FlagSpec::long("--slurpfile", "Bind $name to JSON array from <file>")
            .arg("<name> <file>")
            .repeatable(),
    ])
    .examples(&[
        "jq -r '.items[].name' data.json",
        "curl -s api/x | jq '.data | length'",
        "jq -c '.[] | {id, name}' data.json",
        "jq -S '.' config.json",
    ]);

/// `brew` (Homebrew).
///
/// `--json` takes its optional version attached (`--json=v2`), so it never
/// consumes the following word.
pub static BREW: CommandSpec =
    CommandSpec::new("brew", "Install and manage packages with Homebrew")
        .args("<command> [<formula | cask>...]")
        .flags(&[
            FlagSpec::both("-q", "--quiet", "Make some output quieter"),
            FlagSpec::both("-v", "--verbose", "Make some output more verbose"),
            FlagSpec::both("-d", "--debug", "Show debugging information"),
        ])
        .inherit_flags()
        .subcommands(&[
            CommandSpec::new("install", "Install formulae or casks")
                .args("<formula | cask>...")
                .flags(&[
                    BREW_FORMULA,
                    BREW_CASK,
                    FlagSpec::both("-n", "--dry-run", "Show what would be installed"),
                    FlagSpec::both("-y", "--no-ask", "Do not ask for confirmation"),
                    FlagSpec::both("-f", "--force", "Overwrite existing files or versions"),
                    FlagSpec::both(
                        "-s",
                        "--build-from-source",
                        "Compile instead of using a bottle",
                    ),
                    FlagSpec::long("--HEAD", "Install the latest development version"),
                    FlagSpec::long("--only-dependencies", "Install only the dependencies"),
                    FlagSpec::long("--overwrite", "Delete conflicting files while linking"),
                    FlagSpec::long("--adopt", "Take over an app that is already installed"),
                ])
                .examples(&[
                    "brew install ripgrep",
                    "brew install --cask firefox",
                    "brew install --dry-run ffmpeg",
                ]),
            CommandSpec::new("uninstall", "Uninstall formulae or casks")
                .aliases(&["remove", "rm"])
                .args("<installed formula | cask>...")
                .flags(&[
                    BREW_FORMULA,
                    BREW_CASK,
                    FlagSpec::both("-n", "--dry-run", "Show what would be uninstalled"),
                    FlagSpec::both("-f", "--force", "Delete every installed version"),
                    FlagSpec::long("--zap", "Remove all files associated with a cask"),
                    FlagSpec::long(
                        "--ignore-dependencies",
                        "Uninstall even when other formulae need it",
                    ),
                ])
                .examples(&[
                    "brew uninstall ripgrep",
                    "brew uninstall --cask firefox",
                    "brew uninstall --zap --cask firefox",
                ]),
            CommandSpec::new("upgrade", "Upgrade outdated formulae and casks")
                .args("[<installed formula | cask>...]")
                .flags(&[
                    BREW_FORMULA,
                    BREW_CASK,
                    BREW_GREEDY,
                    FlagSpec::both("-n", "--dry-run", "Show what would be upgraded"),
                    FlagSpec::both("-y", "--no-ask", "Do not ask for confirmation"),
                    FlagSpec::both("-f", "--force", "Overwrite existing files or versions"),
                    FlagSpec::both(
                        "-s",
                        "--build-from-source",
                        "Compile instead of using a bottle",
                    ),
                ])
                .examples(&[
                    "brew upgrade",
                    "brew upgrade --dry-run",
                    "brew upgrade --cask --greedy",
                ]),
            CommandSpec::new(
                "update",
                "Fetch the newest Homebrew and package definitions",
            )
            .aliases(&["up"])
            .flags(&[FlagSpec::both(
                "-f",
                "--force",
                "Always do a slower, full update check",
            )])
            .examples(&["brew update", "brew update && brew upgrade"]),
            CommandSpec::new("search", "Search for formulae and casks by name")
                .args("<text | /regex/>...")
                .flags(&[
                    BREW_FORMULA,
                    BREW_CASK,
                    FlagSpec::long("--desc", "Search descriptions as well as names"),
                ])
                .examples(&["brew search postgres", "brew search --cask '/^visual/'"]),
            CommandSpec::new("info", "Show details about formulae, casks, or Homebrew")
                .aliases(&["abv"])
                .args("[<formula | cask>...]")
                .flags(&[
                    BREW_FORMULA,
                    BREW_CASK,
                    FlagSpec::long("--json", "Print JSON (--json=v2 includes casks)"),
                    FlagSpec::long("--installed", "Limit output to installed packages"),
                    FlagSpec::long("--analytics", "Show install statistics"),
                    FlagSpec::long("--github", "Open the package source on GitHub"),
                ])
                .examples(&["brew info ripgrep", "brew info --json=v2 ripgrep"]),
            CommandSpec::new("list", "List installed packages or the files of one")
                .aliases(&["ls"])
                .args("[<installed formula | cask>...]")
                .flags(&[
                    BREW_FORMULA,
                    BREW_CASK,
                    FlagSpec::long("--versions", "Show installed version numbers"),
                    FlagSpec::long("--pinned", "List only pinned packages"),
                    FlagSpec::long("--full-name", "Print fully-qualified names"),
                    FlagSpec::long("--json", "Print installed packages as JSON"),
                    FlagSpec::short("-1", "Print one entry per line"),
                ])
                .examples(&[
                    "brew list --versions",
                    "brew list --cask",
                    "brew list ripgrep",
                ]),
            CommandSpec::new("outdated", "List packages that have a newer version")
                .args("[<formula | cask>...]")
                .flags(&[
                    BREW_FORMULA,
                    BREW_CASK,
                    BREW_GREEDY,
                    FlagSpec::long("--json", "Print JSON (--json=v2)"),
                ])
                .examples(&["brew outdated", "brew outdated --greedy"]),
            CommandSpec::new("cleanup", "Remove old versions and stale downloads")
                .args("[<formula | cask>...]")
                .flags(&[
                    FlagSpec::both("-n", "--dry-run", "Show what would be removed"),
                    FlagSpec::both("-s", "--scrub", "Also remove the latest downloads"),
                    FlagSpec::long("--prune", "Remove cache files older than <days>")
                        .arg("<days | all>"),
                ])
                .examples(&["brew cleanup --dry-run", "brew cleanup --prune=all"]),
            CommandSpec::new("doctor", "Check the system for potential problems")
                .aliases(&["dr"])
                .flags(&[FlagSpec::long(
                    "--list-checks",
                    "List all diagnostic checks",
                )])
                .examples(&["brew doctor"]),
            CommandSpec::new("tap", "Add a package repository, or list added ones")
                .args("[<user>/<repo>] [<url>]")
                .flags(&[
                    FlagSpec::long("--custom-remote", "Change the URL of an existing tap"),
                    FlagSpec::long("--repair", "Repair a tap's links and remote branches"),
                ])
                .examples(&["brew tap", "brew tap user/repo"]),
            CommandSpec::new("untap", "Remove a package repository")
                .args("<user>/<repo>...")
                .flags(&[FlagSpec::both(
                    "-f",
                    "--force",
                    "Untap even when its packages are installed",
                )])
                .examples(&["brew untap user/repo"]),
            CommandSpec::new("bundle", "Install or record packages with a Brewfile")
                .flags(&[
                    FlagSpec::long("--file", "Use the Brewfile at <path>").arg("<path>"),
                    FlagSpec::both("-g", "--global", "Use the global Brewfile"),
                ])
                .inherit_flags()
                .subcommands(&[
                    CommandSpec::new("install", "Install everything in the Brewfile")
                        .flags(&[FlagSpec::long(
                            "--no-upgrade",
                            "Do not upgrade outdated packages",
                        )])
                        .examples(&["brew bundle install --file ./Brewfile"]),
                    CommandSpec::new("dump", "Write installed packages to a Brewfile")
                        .flags(&[FlagSpec::both(
                            "-f",
                            "--force",
                            "Overwrite an existing Brewfile",
                        )])
                        .examples(&["brew bundle dump --global --force"]),
                    CommandSpec::new("check", "Check that the Brewfile is fully installed")
                        .examples(&["brew bundle check --verbose"]),
                    CommandSpec::new("cleanup", "Uninstall packages missing from the Brewfile")
                        .flags(&[
                            FlagSpec::both("-f", "--force", "Actually uninstall the packages"),
                            FlagSpec::long("--zap", "Zap casks instead of uninstalling them"),
                        ])
                        .examples(&["brew bundle cleanup"]),
                    CommandSpec::new("list", "List the entries in the Brewfile")
                        .flags(&[
                            FlagSpec::long("--all", "List every kind of entry"),
                            FlagSpec::long("--formula", "List formulae"),
                            FlagSpec::long("--cask", "List casks"),
                        ])
                        .examples(&["brew bundle list --all"]),
                    CommandSpec::new("edit", "Open the Brewfile in your editor")
                        .examples(&["brew bundle edit --global"]),
                ])
                .examples(&[
                    "brew bundle",
                    "brew bundle --file ./Brewfile",
                    "brew bundle dump --global --force",
                ]),
            CommandSpec::new("services", "Manage background services")
                .subcommands(&[
                    CommandSpec::new("list", "List managed services")
                        .flags(&[BREW_SERVICES_JSON])
                        .examples(&["brew services list"]),
                    CommandSpec::new("info", "Show the state of a service")
                        .args("<formula>")
                        .flags(&[BREW_SERVICES_ALL, BREW_SERVICES_JSON])
                        .examples(&["brew services info postgresql@17"]),
                    CommandSpec::new("start", "Start a service now and at login")
                        .args("<formula>")
                        .flags(&[BREW_SERVICES_ALL, BREW_SERVICES_FILE])
                        .examples(&["brew services start postgresql@17"]),
                    CommandSpec::new("run", "Start a service without starting it at login")
                        .args("<formula>")
                        .flags(&[BREW_SERVICES_ALL, BREW_SERVICES_FILE])
                        .examples(&["brew services run redis"]),
                    CommandSpec::new("stop", "Stop a service and its start at login")
                        .args("<formula>")
                        .flags(&[
                            BREW_SERVICES_ALL,
                            FlagSpec::long("--keep", "Keep starting the service at login"),
                        ])
                        .examples(&["brew services stop redis"]),
                    CommandSpec::new("restart", "Restart a service now and start it at login")
                        .args("<formula>")
                        .flags(&[BREW_SERVICES_ALL, BREW_SERVICES_FILE])
                        .examples(&["brew services restart redis"]),
                    CommandSpec::new("kill", "Stop a service but keep its start at login")
                        .args("<formula>")
                        .flags(&[BREW_SERVICES_ALL])
                        .examples(&["brew services kill redis"]),
                    CommandSpec::new("cleanup", "Remove all unused services")
                        .examples(&["brew services cleanup"]),
                ])
                .examples(&["brew services list", "brew services restart postgresql@17"]),
            CommandSpec::new("reinstall", "Uninstall and install a package again")
                .args("<formula | cask>...")
                .flags(&[
                    BREW_FORMULA,
                    BREW_CASK,
                    FlagSpec::both("-y", "--no-ask", "Do not ask for confirmation"),
                    FlagSpec::both("-f", "--force", "Overwrite existing files or versions"),
                    FlagSpec::both(
                        "-s",
                        "--build-from-source",
                        "Compile instead of using a bottle",
                    ),
                    FlagSpec::long("--zap", "Remove all files associated with a cask"),
                ])
                .examples(&["brew reinstall ripgrep", "brew reinstall --cask firefox"]),
            CommandSpec::new("pin", "Hold packages back from upgrades")
                .args("<installed formula | cask>...")
                .flags(&[BREW_FORMULA, BREW_CASK])
                .examples(&["brew pin node"]),
            CommandSpec::new("unpin", "Allow pinned packages to be upgraded again")
                .args("<installed formula | cask>...")
                .flags(&[BREW_FORMULA, BREW_CASK])
                .examples(&["brew unpin node"]),
            CommandSpec::new("link", "Link an installed package into Homebrew's prefix")
                .aliases(&["ln"])
                .args("<installed formula | cask>...")
                .flags(&[
                    BREW_FORMULA,
                    BREW_CASK,
                    FlagSpec::both("-n", "--dry-run", "Show what would be linked"),
                    FlagSpec::both("-f", "--force", "Allow linking keg-only formulae"),
                    FlagSpec::long("--overwrite", "Delete conflicting files while linking"),
                ])
                .examples(&["brew link --overwrite node", "brew link --dry-run node"]),
            CommandSpec::new("deps", "Show the dependencies of packages")
                .args("[<formula | cask>...]")
                .flags(&[
                    BREW_FORMULA,
                    BREW_CASK,
                    FlagSpec::long("--tree", "Show dependencies as a tree"),
                    FlagSpec::both("-1", "--direct", "Show only direct dependencies"),
                    FlagSpec::long("--installed", "Show dependencies of installed packages"),
                    FlagSpec::long("--missing", "Show only missing dependencies"),
                    FlagSpec::long("--include-build", "Include build dependencies"),
                ])
                .examples(&["brew deps --tree ffmpeg", "brew deps --installed"]),
            CommandSpec::new("autoremove", "Uninstall dependencies nothing needs anymore")
                .flags(&[FlagSpec::both(
                    "-n",
                    "--dry-run",
                    "Show what would be uninstalled",
                )])
                .examples(&["brew autoremove --dry-run"]),
            CommandSpec::new("leaves", "List formulae nothing else depends on")
                .flags(&[
                    FlagSpec::both(
                        "-r",
                        "--installed-on-request",
                        "Only list formulae you installed yourself",
                    ),
                    FlagSpec::both(
                        "-p",
                        "--installed-as-dependency",
                        "Only list formulae installed as dependencies",
                    ),
                ])
                .examples(&["brew leaves --installed-on-request"]),
        ])
        .examples(&[
            "brew install ripgrep",
            "brew update && brew upgrade",
            "brew search postgres",
            "brew bundle --file ./Brewfile",
        ]);

const BREW_FORMULA: FlagSpec = FlagSpec::long("--formula", "Treat names as formulae only");
const BREW_CASK: FlagSpec = FlagSpec::long("--cask", "Treat names as casks only");
const BREW_GREEDY: FlagSpec =
    FlagSpec::both("-g", "--greedy", "Include casks that update themselves");
const BREW_SERVICES_ALL: FlagSpec = FlagSpec::long("--all", "Act on all services");
const BREW_SERVICES_JSON: FlagSpec = FlagSpec::long("--json", "Print JSON");
const BREW_SERVICES_FILE: FlagSpec =
    FlagSpec::long("--file", "Use the service file at <path>").arg("<path>");
