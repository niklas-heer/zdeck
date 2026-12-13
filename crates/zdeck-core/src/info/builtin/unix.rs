//! Built-in specs for standard Unix/POSIX utilities and everyday CLI tools.

use crate::info::spec::{CommandSpec, FlagSpec};

/// `ls`.
pub static LS: CommandSpec = CommandSpec::new("ls", "List directory contents")
    .args("[<path>...]")
    .flags(&[
        FlagSpec::short("-l", "Use a long listing format"),
        FlagSpec::both("-a", "--all", "Include entries starting with ."),
        FlagSpec::both(
            "-A",
            "--almost-all",
            "Include hidden entries except . and ..",
        ),
        FlagSpec::both("-h", "--human-readable", "Print human-readable sizes"),
        FlagSpec::short("-t", "Sort by modification time, newest first"),
        FlagSpec::both("-r", "--reverse", "Reverse sort order"),
        FlagSpec::short("-S", "Sort by file size, largest first"),
        FlagSpec::both("-R", "--recursive", "List subdirectories recursively"),
        FlagSpec::short("-1", "List one file per line"),
        FlagSpec::both(
            "-d",
            "--directory",
            "List directories themselves, not their contents",
        ),
        FlagSpec::long("--color", "Colorize the output (auto|always|never)").arg("<when>"),
    ])
    .examples(&["ls -la", "ls -lhS", "ls -lt"]);

/// `grep`.
pub static GREP: CommandSpec = CommandSpec::new("grep", "Print lines matching a pattern")
    .args("<pattern> [<file>...]")
    .flags(&[
        FlagSpec::both("-i", "--ignore-case", "Ignore case distinctions"),
        FlagSpec::both("-v", "--invert-match", "Select non-matching lines"),
        FlagSpec::both(
            "-n",
            "--line-number",
            "Prefix each match with its line number",
        ),
        FlagSpec::both("-r", "--recursive", "Search directories recursively"),
        FlagSpec::both(
            "-R",
            "--dereference-recursive",
            "Search recursively and follow all symlinks",
        ),
        FlagSpec::both(
            "-l",
            "--files-with-matches",
            "Only print matching file names",
        ),
        FlagSpec::both("-c", "--count", "Print a count of matching lines per file"),
        FlagSpec::both(
            "-E",
            "--extended-regexp",
            "Interpret patterns as extended regular expressions",
        ),
        FlagSpec::both(
            "-F",
            "--fixed-strings",
            "Interpret patterns as literal strings",
        ),
        FlagSpec::both("-o", "--only-matching", "Print only the matched parts"),
        FlagSpec::both("-w", "--word-regexp", "Match only whole words"),
        FlagSpec::both("-q", "--quiet", "Suppress normal output"),
        FlagSpec::both(
            "-H",
            "--with-filename",
            "Print the file name for each match",
        ),
        FlagSpec::both("-h", "--no-filename", "Suppress file name prefixes"),
        FlagSpec::both("-e", "--regexp", "Use <pattern> for matching")
            .arg("<pattern>")
            .repeatable(),
        FlagSpec::both("-A", "--after-context", "Print <n> lines after each match").arg("<n>"),
        FlagSpec::both(
            "-B",
            "--before-context",
            "Print <n> lines before each match",
        )
        .arg("<n>"),
        FlagSpec::both("-C", "--context", "Print <n> lines of context").arg("<n>"),
        FlagSpec::long("--include", "Search only files matching <glob>")
            .arg("<glob>")
            .repeatable(),
        FlagSpec::long("--exclude", "Skip files matching <glob>")
            .arg("<glob>")
            .repeatable(),
        FlagSpec::long("--color", "Highlight matches (auto|always|never)").arg("<when>"),
    ])
    .examples(&[
        "grep -rn 'TODO' src/",
        "grep -iE 'error|warn' app.log",
        "grep -l 'fn main' crates/**/*.rs",
    ]);

/// `cp`.
pub static CP: CommandSpec = CommandSpec::new("cp", "Copy files and directories")
    .args("<source>... <dest>")
    .flags(&[
        FlagSpec::both("-r", "--recursive", "Copy directories recursively"),
        FlagSpec::both(
            "-a",
            "--archive",
            "Copy recursively and preserve all attributes",
        ),
        FlagSpec::both(
            "-f",
            "--force",
            "Overwrite destination files without prompting",
        ),
        FlagSpec::both("-i", "--interactive", "Prompt before overwriting"),
        FlagSpec::both("-n", "--no-clobber", "Do not overwrite an existing file"),
        FlagSpec::both(
            "-u",
            "--update",
            "Copy only when source is newer than destination",
        ),
        FlagSpec::both("-v", "--verbose", "Explain what is being copied"),
        FlagSpec::short("-p", "Preserve mode, ownership, and timestamps"),
    ])
    .examples(&["cp -a src/ backup/", "cp -iv config.toml config.toml.bak"]);

/// `mv`.
pub static MV: CommandSpec = CommandSpec::new("mv", "Move or rename files")
    .args("<source>... <dest>")
    .flags(&[
        FlagSpec::both("-f", "--force", "Do not prompt before overwriting"),
        FlagSpec::both("-i", "--interactive", "Prompt before overwriting"),
        FlagSpec::both("-n", "--no-clobber", "Do not overwrite an existing file"),
        FlagSpec::both("-u", "--update", "Move only when source is newer"),
        FlagSpec::both("-v", "--verbose", "Explain what is being moved"),
    ])
    .examples(&["mv -iv old.txt new.txt", "mv dist/ release/"]);

/// `rm`.
pub static RM: CommandSpec = CommandSpec::new("rm", "Remove files or directories")
    .args("<file>...")
    .flags(&[
        FlagSpec::both(
            "-r",
            "--recursive",
            "Remove directories and their contents recursively",
        ),
        FlagSpec::both("-f", "--force", "Ignore nonexistent files and never prompt"),
        FlagSpec::short("-i", "Prompt before every removal"),
        FlagSpec::both("-d", "--dir", "Remove empty directories"),
        FlagSpec::both("-v", "--verbose", "Explain what is being removed"),
    ])
    .examples(&["rm -i old.log", "rm -rf build/"]);

/// `mkdir`.
pub static MKDIR: CommandSpec = CommandSpec::new("mkdir", "Create directories")
    .args("<dir>...")
    .flags(&[
        FlagSpec::both("-p", "--parents", "Create parent directories as needed"),
        FlagSpec::both("-m", "--mode", "Set file permissions").arg("<mode>"),
        FlagSpec::both(
            "-v",
            "--verbose",
            "Print a message for each created directory",
        ),
    ])
    .examples(&["mkdir -p src/components", "mkdir -m 700 ~/.ssh"]);

/// `chown`.
pub static CHOWN: CommandSpec = CommandSpec::new("chown", "Change file owner and group")
    .args("<owner>[:<group>] <file>...")
    .flags(&[
        FlagSpec::both(
            "-R",
            "--recursive",
            "Operate on files and directories recursively",
        ),
        FlagSpec::both(
            "-v",
            "--verbose",
            "Output a diagnostic for every file processed",
        ),
        FlagSpec::both(
            "-h",
            "--no-dereference",
            "Affect symlinks instead of their targets",
        ),
        FlagSpec::long("--reference", "Copy owner and group from <file>").arg("<file>"),
    ])
    .examples(&["chown -R $USER:$USER ./data", "chown root:wheel /etc/hosts"]);

/// `du`.
pub static DU: CommandSpec = CommandSpec::new("du", "Estimate file and directory space usage")
    .args("[<path>...]")
    .flags(&[
        FlagSpec::both(
            "-h",
            "--human-readable",
            "Print sizes in human-readable units",
        ),
        FlagSpec::both(
            "-s",
            "--summarize",
            "Display only a total for each argument",
        ),
        FlagSpec::both(
            "-a",
            "--all",
            "Write counts for all files, not just directories",
        ),
        FlagSpec::both("-c", "--total", "Produce a grand total"),
        FlagSpec::both("-d", "--max-depth", "Limit directory recursion depth").arg("<n>"),
        FlagSpec::both(
            "-x",
            "--one-file-system",
            "Skip directories on other filesystems",
        ),
    ])
    .examples(&["du -sh *", "du -h -d 1 ."]);

/// `df`.
pub static DF: CommandSpec = CommandSpec::new("df", "Report filesystem disk space usage")
    .args("[<file>...]")
    .flags(&[
        FlagSpec::both("-h", "--human-readable", "Print sizes in powers of 1024"),
        FlagSpec::both("-T", "--print-type", "Print filesystem type"),
        FlagSpec::both(
            "-i",
            "--inodes",
            "List inode information instead of block usage",
        ),
        FlagSpec::both("-a", "--all", "Include pseudo and duplicate filesystems"),
        FlagSpec::both("-P", "--portability", "Use POSIX output format"),
    ])
    .examples(&["df -h", "df -hT /"]);

/// `ps`.
pub static PS: CommandSpec = CommandSpec::new("ps", "Report a snapshot of current processes")
    .flags(&[
        FlagSpec::short("-e", "Select all processes"),
        FlagSpec::short("-f", "Do full-format listing"),
        FlagSpec::short("-a", "Select all processes with a tty"),
        FlagSpec::short("-u", "Display user-oriented format"),
        FlagSpec::short("-x", "Include processes without a controlling tty"),
        FlagSpec::short("-p", "Select by process ID").arg("<pid>"),
        FlagSpec::short("-o", "User-defined output columns").arg("<format>"),
        FlagSpec::long("--forest", "ASCII art process tree"),
        FlagSpec::long("--sort", "Specify sorting order").arg("<key>"),
    ])
    .examples(&["ps aux", "ps -ef", "ps -eo pid,ppid,cmd --forest"]);

/// `kill`.
pub static KILL: CommandSpec = CommandSpec::new("kill", "Send a signal to a process or job")
    .args("<pid>...")
    .flags(&[
        FlagSpec::short("-s", "Specify the signal to send").arg("<signal>"),
        FlagSpec::short("-l", "List signal names"),
    ])
    .examples(&["kill -s TERM 1234", "kill -l"]);

/// `sed`.
pub static SED: CommandSpec = CommandSpec::new("sed", "Stream editor for transforming text")
    .args("<script> [<file>...]")
    .flags(&[
        FlagSpec::both("-i", "--in-place", "Edit files in place"),
        FlagSpec::both(
            "-e",
            "--expression",
            "Add the script to commands to execute",
        )
        .arg("<script>")
        .repeatable(),
        FlagSpec::both(
            "-E",
            "--regexp-extended",
            "Use extended regular expressions",
        ),
        FlagSpec::both(
            "-n",
            "--quiet",
            "Suppress automatic printing of pattern space",
        ),
        FlagSpec::both("-f", "--file", "Add commands from <script-file>")
            .arg("<file>")
            .repeatable(),
    ])
    .examples(&[
        "sed -n '1,20p' file.txt",
        "sed -E 's/foo/bar/g' input.txt",
        "sed -i 's/old/new/g' config.toml",
    ]);

/// `awk`.
pub static AWK: CommandSpec = CommandSpec::new("awk", "Pattern scanning and text processing")
    .args("<program> [<file>...]")
    .flags(&[
        FlagSpec::short("-F", "Use <sep> as the input field separator").arg("<sep>"),
        FlagSpec::short("-v", "Assign a variable before execution")
            .arg("<var=val>")
            .repeatable(),
        FlagSpec::short("-f", "Read the program source from <file>")
            .arg("<file>")
            .repeatable(),
    ])
    .examples(&[
        "awk -F: '{print $1}' /etc/passwd",
        "awk '{sum += $1} END {print sum}' numbers.txt",
    ]);

/// `sort`.
pub static SORT: CommandSpec = CommandSpec::new("sort", "Sort lines of text files")
    .args("[<file>...]")
    .flags(&[
        FlagSpec::both("-r", "--reverse", "Reverse the result of comparisons"),
        FlagSpec::both("-n", "--numeric-sort", "Compare according to numeric value"),
        FlagSpec::both(
            "-h",
            "--human-numeric-sort",
            "Compare human-readable numbers (e.g. 2K, 1G)",
        ),
        FlagSpec::both("-u", "--unique", "Output only unique lines"),
        FlagSpec::both("-k", "--key", "Sort via a key field")
            .arg("<keydef>")
            .repeatable(),
        FlagSpec::both("-t", "--field-separator", "Use <sep> as field separator").arg("<sep>"),
        FlagSpec::both("-f", "--ignore-case", "Fold lower case to upper case"),
        FlagSpec::both("-V", "--version-sort", "Natural sort of version numbers"),
        FlagSpec::both("-o", "--output", "Write result to <file>").arg("<file>"),
    ])
    .examples(&["sort -rh", "sort -t, -k2 -n data.csv", "sort -u names.txt"]);

/// `head`.
pub static HEAD: CommandSpec = CommandSpec::new("head", "Output the first part of files")
    .args("[<file>...]")
    .flags(&[
        FlagSpec::both("-n", "--lines", "Print the first <n> lines").arg("<n>"),
        FlagSpec::both("-c", "--bytes", "Print the first <n> bytes").arg("<n>"),
        FlagSpec::both("-q", "--quiet", "Never print file name headers"),
        FlagSpec::both("-v", "--verbose", "Always print file name headers"),
    ])
    .examples(&["head -n 20 app.log", "head -c 64 data.bin"]);

/// `tail`.
pub static TAIL: CommandSpec = CommandSpec::new("tail", "Output the last part of files")
    .args("[<file>...]")
    .flags(&[
        FlagSpec::both("-n", "--lines", "Output the last <n> lines").arg("<n>"),
        FlagSpec::both("-f", "--follow", "Output appended data as the file grows"),
        FlagSpec::short("-F", "Follow by name and retry if the file rotates"),
        FlagSpec::both("-c", "--bytes", "Output the last <n> bytes").arg("<n>"),
        FlagSpec::both("-q", "--quiet", "Never print file name headers"),
    ])
    .examples(&["tail -f app.log", "tail -n 50 server.log"]);

/// `wc`.
pub static WC: CommandSpec = CommandSpec::new("wc", "Print newline, word, and byte counts")
    .args("[<file>...]")
    .flags(&[
        FlagSpec::both("-l", "--lines", "Print the newline counts"),
        FlagSpec::both("-w", "--words", "Print the word counts"),
        FlagSpec::both("-c", "--bytes", "Print the byte counts"),
        FlagSpec::both("-m", "--chars", "Print the character counts"),
        FlagSpec::both("-L", "--max-line-length", "Print the maximum display width"),
    ])
    .examples(&["wc -l src/*.rs", "git diff --name-only | wc -l"]);

/// `xargs`.
pub static XARGS: CommandSpec =
    CommandSpec::new("xargs", "Build and execute command lines from stdin")
        .args("[<command> [<args>...]]")
        .flags(&[
            FlagSpec::both("-0", "--null", "Input items are separated by NUL"),
            FlagSpec::both("-n", "--max-args", "Use at most <n> arguments per command").arg("<n>"),
            FlagSpec::short("-I", "Replace occurrences of <str> with input").arg("<str>"),
            FlagSpec::both("-P", "--max-procs", "Run up to <n> processes in parallel").arg("<n>"),
            FlagSpec::both(
                "-r",
                "--no-run-if-empty",
                "Do not run the command when input is empty",
            ),
            FlagSpec::both("-t", "--verbose", "Print the command before executing it"),
            FlagSpec::both("-p", "--interactive", "Prompt the user before each command"),
            FlagSpec::both("-d", "--delimiter", "Input items are separated by <delim>")
                .arg("<delim>"),
        ])
        .examples(&[
            "find . -name '*.log' -print0 | xargs -0 rm",
            "xargs -P 4 -I {} echo {}",
        ]);

/// `diff`.
pub static DIFF: CommandSpec = CommandSpec::new("diff", "Compare files line by line")
    .args("<file1> <file2>")
    .flags(&[
        FlagSpec::both("-u", "--unified", "Output unified context diff"),
        FlagSpec::both("-r", "--recursive", "Recursively compare subdirectories"),
        FlagSpec::both("-q", "--brief", "Report only when files differ"),
        FlagSpec::both("-i", "--ignore-case", "Ignore case differences"),
        FlagSpec::both("-w", "--ignore-all-space", "Ignore all white space"),
        FlagSpec::both(
            "-b",
            "--ignore-space-change",
            "Ignore changes in the amount of white space",
        ),
        FlagSpec::both("-y", "--side-by-side", "Output in two columns"),
        FlagSpec::long("--color", "Colorize the output (auto|always|never)").arg("<when>"),
    ])
    .examples(&["diff -u old.toml new.toml", "diff -rq dir1/ dir2/"]);

/// `scp`.
pub static SCP: CommandSpec = CommandSpec::new("scp", "Securely copy files over SSH")
    .args("<source>... <target>")
    .flags(&[
        FlagSpec::short("-r", "Recursively copy entire directories"),
        FlagSpec::short("-P", "Port to connect to on the remote host").arg("<port>"),
        FlagSpec::short("-i", "Identity (private key) file").arg("<file>"),
        FlagSpec::short("-p", "Preserve modification times and modes"),
        FlagSpec::short("-C", "Enable compression"),
        FlagSpec::short("-q", "Quiet mode (disable progress meter)"),
        FlagSpec::short("-v", "Verbose mode").repeatable(),
        FlagSpec::short("-J", "Connect through a jump host").arg("<jump>"),
        FlagSpec::short("-o", "Pass an SSH config option")
            .arg("<option>")
            .repeatable(),
    ])
    .examples(&[
        "scp -r dist/ deploy@host:/srv/app/",
        "scp -P 2222 host:~/backup.tar.gz .",
    ]);

/// `journalctl`.
pub static JOURNALCTL: CommandSpec = CommandSpec::new("journalctl", "Query the systemd journal")
    .flags(&[
        FlagSpec::both("-u", "--unit", "Show logs for the specified systemd unit")
            .arg("<unit>")
            .repeatable(),
        FlagSpec::both("-f", "--follow", "Follow new journal entries"),
        FlagSpec::both("-n", "--lines", "Number of recent log lines to show").arg("<n>"),
        FlagSpec::both("-e", "--pager-end", "Jump to the end of the journal"),
        FlagSpec::both("-b", "--boot", "Show messages from a specific boot"),
        FlagSpec::both("-p", "--priority", "Filter by message priority").arg("<level>"),
        FlagSpec::both("-S", "--since", "Show entries not older than <date>").arg("<date>"),
        FlagSpec::both("-U", "--until", "Show entries not newer than <date>").arg("<date>"),
        FlagSpec::long("--user", "Show messages from user services"),
        FlagSpec::both(
            "-x",
            "--catalog",
            "Add message explanations where available",
        ),
        FlagSpec::long("--no-pager", "Do not pipe output into a pager"),
        FlagSpec::both("-o", "--output", "Change journal output mode").arg("<mode>"),
    ])
    .examples(&[
        "journalctl -u sshd -f",
        "journalctl --user -u pipewire -n 50",
        "journalctl -b -p err",
    ]);

/// `ss`.
pub static SS: CommandSpec = CommandSpec::new("ss", "Investigate network sockets")
    .flags(&[
        FlagSpec::both("-t", "--tcp", "Display TCP sockets"),
        FlagSpec::both("-u", "--udp", "Display UDP sockets"),
        FlagSpec::both("-l", "--listening", "Display only listening sockets"),
        FlagSpec::both("-n", "--numeric", "Do not resolve service names"),
        FlagSpec::both("-p", "--processes", "Show process using socket"),
        FlagSpec::both(
            "-a",
            "--all",
            "Display both listening and non-listening sockets",
        ),
        FlagSpec::both("-4", "--ipv4", "Display only IPv4 sockets"),
        FlagSpec::both("-6", "--ipv6", "Display only IPv6 sockets"),
        FlagSpec::both("-s", "--summary", "Print summary statistics"),
    ])
    .examples(&["ss -tulnp", "ss -tna"]);

/// `ip`.
pub static IP: CommandSpec =
    CommandSpec::new("ip", "Show and manipulate routing and network devices")
        .args("<object> [<command>]")
        .flags(&[
            FlagSpec::both("-c", "--color", "Colorize output"),
            FlagSpec::both("-j", "--json", "Output results in JSON format"),
            FlagSpec::long("-br", "Print basic information in tabular form"),
            FlagSpec::long("--brief", "Print basic information in tabular form"),
            FlagSpec::short("-4", "Use IPv4 only"),
            FlagSpec::short("-6", "Use IPv6 only"),
            FlagSpec::both("-s", "--stats", "Output more statistics").repeatable(),
        ])
        .subcommands(&[
            CommandSpec::new("addr", "Protocol address management")
                .aliases(&["a", "address"])
                .subcommands(&[
                    CommandSpec::new("show", "Show protocol addresses")
                        .examples(&["ip -br addr show"]),
                    CommandSpec::new("add", "Add a new protocol address")
                        .args("<addr> dev <iface>")
                        .examples(&["ip addr add 10.0.0.2/24 dev eth0"]),
                    CommandSpec::new("del", "Delete a protocol address")
                        .args("<addr> dev <iface>")
                        .examples(&["ip addr del 10.0.0.2/24 dev eth0"]),
                ])
                .examples(&["ip -br addr", "ip addr show"]),
            CommandSpec::new("route", "Routing table management")
                .aliases(&["r"])
                .subcommands(&[
                    CommandSpec::new("show", "List routing table entries")
                        .examples(&["ip route show"]),
                    CommandSpec::new("get", "Get a single route to a destination")
                        .args("<address>")
                        .examples(&["ip route get 1.1.1.1"]),
                    CommandSpec::new("add", "Add a new route")
                        .args("<dest> via <gateway>")
                        .examples(&["ip route add default via 192.168.1.1"]),
                    CommandSpec::new("del", "Delete a route")
                        .args("<dest>")
                        .examples(&["ip route del default"]),
                ])
                .examples(&["ip route", "ip route get 1.1.1.1"]),
            CommandSpec::new("link", "Network device configuration")
                .aliases(&["l"])
                .subcommands(&[
                    CommandSpec::new("show", "Display device attributes")
                        .examples(&["ip -br link show"]),
                    CommandSpec::new("set", "Change device attributes")
                        .args("<dev> [up | down]")
                        .examples(&["ip link set eth0 up"]),
                ])
                .examples(&["ip -br link", "ip link set eth0 up"]),
            CommandSpec::new("neigh", "Neighbor (ARP/NDP) table management")
                .aliases(&["n"])
                .examples(&["ip neigh show"]),
            CommandSpec::new("netns", "Manage network namespaces")
                .subcommands(&[
                    CommandSpec::new("list", "List network namespaces")
                        .examples(&["ip netns list"]),
                    CommandSpec::new("exec", "Run a command in a network namespace")
                        .args("<name> <command>")
                        .examples(&["ip netns exec ns1 ip addr"]),
                ])
                .examples(&["ip netns list"]),
        ])
        .examples(&["ip -br addr", "ip route"]);

/// `make`.
pub static MAKE: CommandSpec = CommandSpec::new("make", "Build targets defined in a Makefile")
    .args("[<target>...]")
    .flags(&[
        FlagSpec::both("-f", "--file", "Read <file> as a makefile")
            .arg("<file>")
            .repeatable(),
        FlagSpec::both(
            "-C",
            "--directory",
            "Change to <dir> before reading makefiles",
        )
        .arg("<dir>")
        .repeatable(),
        FlagSpec::both("-j", "--jobs", "Allow <n> jobs at once").arg("<n>"),
        FlagSpec::both("-n", "--dry-run", "Print commands without executing them"),
        FlagSpec::both("-B", "--always-make", "Unconditionally make all targets"),
        FlagSpec::both(
            "-k",
            "--keep-going",
            "Continue as much as possible after an error",
        ),
        FlagSpec::both("-s", "--silent", "Do not echo recipes as they run"),
    ])
    .examples(&["make -j$(nproc)", "make -n test", "make -C docs html"]);

/// `just`.
pub static JUST: CommandSpec = CommandSpec::new("just", "Run project recipes from a justfile")
    .args("[<recipe>...]")
    .flags(&[
        FlagSpec::both("-l", "--list", "List available recipes"),
        FlagSpec::both("-f", "--justfile", "Use <path> as the justfile").arg("<path>"),
        FlagSpec::both(
            "-d",
            "--working-directory",
            "Use <dir> as the working directory",
        )
        .arg("<dir>"),
        FlagSpec::both(
            "-n",
            "--dry-run",
            "Print what just would do without running",
        ),
        FlagSpec::both("-s", "--show", "Show information about <recipe>").arg("<recipe>"),
        FlagSpec::both(
            "-u",
            "--unsorted",
            "Return list and summary entries in source order",
        ),
        FlagSpec::long("--choose", "Select recipes to run with a chooser"),
        FlagSpec::long("--evaluate", "Evaluate and print all variables"),
        FlagSpec::long("--summary", "List names of available recipes"),
        FlagSpec::long("--fmt", "Format and overwrite the justfile"),
    ])
    .examples(&["just --list", "just --dry-run build"]);

/// `python3` / `python`.
pub static PYTHON: CommandSpec = CommandSpec::new("python3", "Run Python scripts or modules")
    .aliases(&["python"])
    .args("[<script> | -m <module>] [<args>...]")
    .flags(&[
        FlagSpec::short("-m", "Run library module as a script").arg("<module>"),
        FlagSpec::short("-c", "Execute Python code passed as a string").arg("<code>"),
        FlagSpec::short("-i", "Inspect interactively after running script"),
        FlagSpec::short("-u", "Force stdout and stderr streams to be unbuffered"),
        FlagSpec::short("-v", "Trace import statements").repeatable(),
        FlagSpec::short("-q", "Do not print version and copyright messages"),
        FlagSpec::short("-O", "Remove assert statements and __debug__ code").repeatable(),
        FlagSpec::short("-W", "Warning control")
            .arg("<action>")
            .repeatable(),
        FlagSpec::both("-V", "--version", "Print the Python version number"),
    ])
    .examples(&[
        "python3 -m venv .venv",
        "python3 -m http.server 8000",
        "python3 -c 'import sys; print(sys.version)'",
    ]);
