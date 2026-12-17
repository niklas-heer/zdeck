//! Curated offline summaries and usage examples for commonly used commands.
//!
//! Consulted by [`CommandKnowledgeIndex`](super::CommandKnowledgeIndex) only
//! when no matching local `tldr` page exists on disk. Never invokes external
//! processes or touches the network, and stores everything in `&'static` tables.
//!
//! Commands already covered by `zdeck-core`'s built-in info specs (`git`,
//! `cargo`, `docker`, `kubectl`, `rg`, `fd`, `curl`, `ssh`, `tar`, `rsync`,
//! `find`, `systemctl`, `tmux`, `gh`, `mise`, `jq`, `cd`, `export`, `chmod`,
//! `ln`) live there instead to keep a single source of truth.

use std::cmp::Reverse;

use super::tldr::{raw_flag_match_score, subcommand_match_score};

/// A curated subcommand entry with concise summary and usage examples.
#[derive(Debug, Clone, Copy)]
struct CuratedSubcommand {
    name: &'static str,
    aliases: &'static [&'static str],
    summary: &'static str,
    examples: &'static [&'static str],
}

impl CuratedSubcommand {
    const fn new(
        name: &'static str,
        summary: &'static str,
        examples: &'static [&'static str],
    ) -> Self {
        Self {
            name,
            aliases: &[],
            summary,
            examples,
        }
    }

    const fn aliases(mut self, aliases: &'static [&'static str]) -> Self {
        self.aliases = aliases;
        self
    }

    fn is_named(&self, word: &str) -> bool {
        self.name == word || self.aliases.contains(&word)
    }
}

/// A curated top-level command entry with optional subcommands.
#[derive(Debug, Clone, Copy)]
struct CuratedCommand {
    name: &'static str,
    aliases: &'static [&'static str],
    summary: &'static str,
    examples: &'static [&'static str],
    subcommands: &'static [CuratedSubcommand],
}

impl CuratedCommand {
    const fn new(
        name: &'static str,
        summary: &'static str,
        examples: &'static [&'static str],
    ) -> Self {
        Self {
            name,
            aliases: &[],
            summary,
            examples,
            subcommands: &[],
        }
    }

    const fn aliases(mut self, aliases: &'static [&'static str]) -> Self {
        self.aliases = aliases;
        self
    }

    const fn subcommands(mut self, subcommands: &'static [CuratedSubcommand]) -> Self {
        self.subcommands = subcommands;
        self
    }

    fn is_named(&self, word: &str) -> bool {
        self.name == word || self.aliases.contains(&word)
    }
}

/// Result of looking up a command/subcommand in the curated offline table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CuratedMatch {
    pub summary: &'static str,
    pub examples: Vec<String>,
    /// `true` when an explicit subcommand entry matched `subcommands[0]`.
    pub matched_subcommand: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct CuratedRankScore {
    subcommand: u16,
    flag: u16,
    order: Reverse<usize>,
}

/// Looks up curated offline examples for `command` + `subcommands` and ranks
/// them by remaining subcommand tokens and optional active `flag`.
#[must_use]
pub(super) fn lookup(
    command: &str,
    subcommands: &[String],
    flag: Option<&str>,
    max_examples: usize,
) -> Option<CuratedMatch> {
    let entry = CURATED_COMMANDS.iter().find(|cmd| cmd.is_named(command))?;
    if let Some(first_sub) = subcommands.first()
        && let Some(sub) = entry.subcommands.iter().find(|s| s.is_named(first_sub))
    {
        let remaining = subcommands.get(1..).unwrap_or_default();
        let examples = rank_examples(sub.examples, remaining, flag, max_examples);
        return Some(CuratedMatch {
            summary: sub.summary,
            examples,
            matched_subcommand: true,
        });
    }

    let examples = rank_examples(entry.examples, subcommands, flag, max_examples);
    Some(CuratedMatch {
        summary: entry.summary,
        examples,
        matched_subcommand: false,
    })
}

fn rank_examples(
    examples: &[&'static str],
    subcommands: &[String],
    flag: Option<&str>,
    max_examples: usize,
) -> Vec<String> {
    if examples.is_empty() || max_examples == 0 {
        return Vec::new();
    }
    let mut scored: Vec<(CuratedRankScore, &str)> = examples
        .iter()
        .enumerate()
        .map(|(idx, &example)| {
            let score = CuratedRankScore {
                subcommand: subcommand_match_score(example, subcommands),
                flag: flag.map_or(0, |f| raw_flag_match_score(example, f)),
                order: Reverse(idx),
            };
            (score, example)
        })
        .collect();
    scored.sort_by_key(|(score, _)| Reverse(*score));

    let mut out = Vec::with_capacity(max_examples.min(scored.len()));
    for (_, example) in scored {
        if out.len() >= max_examples {
            break;
        }
        if !out.iter().any(|existing| existing == example) {
            out.push(example.to_owned());
        }
    }
    out
}

/// Curated offline fallback knowledge for common CLI tools when local `tldr`
/// pages are absent.
static CURATED_COMMANDS: &[CuratedCommand] = &[
    // --- Core Unix file and text utilities ---
    CuratedCommand::new(
        "ls",
        "List directory contents",
        &["ls -la", "ls -lhS", "ls -lt <dir>", "ls -1 <dir>"],
    ),
    CuratedCommand::new(
        "cp",
        "Copy files and directories",
        &[
            "cp <src> <dst>",
            "cp -r <src_dir> <dst_dir>",
            "cp -a <src> <dst>",
            "cp -i <src> <dst>",
        ],
    ),
    CuratedCommand::new(
        "mv",
        "Move or rename files and directories",
        &[
            "mv <old> <new>",
            "mv -i <src> <dst>",
            "mv -n <src> <dst>",
            "mv -v <files...> <dir>/",
        ],
    ),
    CuratedCommand::new(
        "rm",
        "Remove files or directories",
        &["rm -i <file>", "rm -r <dir>", "rm -v <file>"],
    ),
    CuratedCommand::new(
        "mkdir",
        "Create directories",
        &[
            "mkdir -p <path/to/dir>",
            "mkdir -m 755 <dir>",
            "mkdir -v <dir>",
        ],
    ),
    CuratedCommand::new(
        "cat",
        "Concatenate and print files",
        &["cat <file>", "cat -n <file>", "cat <file1> <file2> > <out>"],
    ),
    CuratedCommand::new(
        "head",
        "Output the first part of files",
        &["head -n 20 <file>", "head -c 256 <file>"],
    ),
    CuratedCommand::new(
        "tail",
        "Output the last part of files",
        &[
            "tail -f <logfile>",
            "tail -n 50 <file>",
            "tail -F <logfile>",
        ],
    ),
    CuratedCommand::new(
        "grep",
        "Search text using patterns",
        &[
            "grep -rn '<pattern>' <dir>",
            "grep -i '<pattern>' <file>",
            "grep -l '<pattern>' <files...>",
            "grep -v '<pattern>' <file>",
        ],
    )
    .aliases(&["egrep", "fgrep"]),
    CuratedCommand::new(
        "sed",
        "Stream editor for filtering and transforming text",
        &[
            "sed 's/<old>/<new>/g' <file>",
            "sed -n '10,20p' <file>",
            "sed -i.bak 's/<old>/<new>/g' <file>",
            "sed -E 's/<regex>/<repl>/g' <file>",
        ],
    ),
    CuratedCommand::new(
        "awk",
        "Pattern scanning and text processing language",
        &[
            "awk '{print $1, $3}' <file>",
            "awk -F',' '{print $2}' <data.csv>",
            "awk '$3 > 100 {print $0}' <file>",
        ],
    ),
    CuratedCommand::new(
        "sort",
        "Sort lines of text files",
        &[
            "sort <file>",
            "sort -rn <file>",
            "sort -u <file>",
            "sort -t',' -k2 <data.csv>",
        ],
    ),
    CuratedCommand::new(
        "uniq",
        "Report or omit repeated adjacent lines",
        &[
            "sort <file> | uniq -c | sort -rn",
            "uniq -d <file>",
            "uniq -i <file>",
        ],
    ),
    CuratedCommand::new(
        "wc",
        "Print newline, word, and byte counts",
        &["wc -l <file>", "wc -w <file>", "wc -c <file>"],
    ),
    CuratedCommand::new(
        "cut",
        "Remove sections from each line of files",
        &["cut -d',' -f1,3 <data.csv>", "cut -c1-10 <file>"],
    ),
    CuratedCommand::new(
        "tr",
        "Translate or delete characters",
        &[
            "tr '[:upper:]' '[:lower:]' < <file>",
            "tr -d '\\r' < <file>",
            "tr -s ' ' < <file>",
        ],
    ),
    CuratedCommand::new(
        "xargs",
        "Build and execute commands from standard input",
        &[
            "xargs -I{} echo {}",
            "xargs -0 -n 1 <cmd>",
            "xargs -P 4 -n 1 <cmd>",
        ],
    ),
    CuratedCommand::new(
        "tee",
        "Read from stdin and write to stdout and files",
        &["<cmd> | tee <output.log>", "<cmd> | tee -a <output.log>"],
    ),
    CuratedCommand::new(
        "diff",
        "Compare files line by line",
        &[
            "diff -u <old> <new>",
            "diff -ru <dir1> <dir2>",
            "diff -q <file1> <file2>",
        ],
    ),
    CuratedCommand::new(
        "du",
        "Estimate file and directory disk usage",
        &["du -sh *", "du -h --max-depth=1 <dir>", "du -sh <dir>"],
    ),
    CuratedCommand::new(
        "df",
        "Report filesystem disk space usage",
        &["df -h", "df -hT", "df -i"],
    ),
    CuratedCommand::new(
        "chown",
        "Change file owner and group",
        &[
            "chown <user>:<group> <file>",
            "chown -R <user>:<group> <dir>",
        ],
    ),
    CuratedCommand::new(
        "stat",
        "Display file or filesystem status",
        &["stat <file>", "stat -L <symlink>"],
    ),
    CuratedCommand::new(
        "zip",
        "Package and compress files into a ZIP archive",
        &[
            "zip -r <archive.zip> <dir>",
            "zip -r <archive.zip> <dir> -x '*.git*'",
        ],
    ),
    CuratedCommand::new(
        "unzip",
        "List, test, and extract files from a ZIP archive",
        &["unzip <archive.zip> -d <dir>", "unzip -l <archive.zip>"],
    ),
    CuratedCommand::new(
        "gzip",
        "Compress or decompress files with gzip",
        &["gzip -k <file>", "gzip -d <file.gz>", "gzip -9 <file>"],
    ),
    // --- Process, system, and networking tools ---
    CuratedCommand::new(
        "ps",
        "Report a snapshot of current processes",
        &["ps aux", "ps -ef", "ps -o pid,ppid,cmd -p <pid>"],
    ),
    CuratedCommand::new(
        "kill",
        "Send a signal to a process",
        &["kill -TERM <pid>", "kill -HUP <pid>", "kill -l"],
    ),
    CuratedCommand::new(
        "lsof",
        "List open files and network sockets",
        &[
            "lsof -i :8080",
            "lsof -iTCP -sTCP:LISTEN -P -n",
            "lsof -p <pid>",
        ],
    ),
    CuratedCommand::new(
        "ss",
        "Inspect network sockets",
        &["ss -tulpn", "ss -ltn", "ss -s"],
    ),
    CuratedCommand::new(
        "ping",
        "Send ICMP echo requests to a network host",
        &["ping -c 4 <host>", "ping -i 0.5 -c 5 <host>"],
    ),
    CuratedCommand::new(
        "dig",
        "DNS lookup utility",
        &[
            "dig +short <domain>",
            "dig @1.1.1.1 <domain> MX",
            "dig -x <ip>",
        ],
    ),
    CuratedCommand::new(
        "scp",
        "Copy files securely over SSH",
        &[
            "scp <file> <user>@<host>:<path>",
            "scp -r <dir> <user>@<host>:<path>",
            "scp -P 2222 <file> <user>@<host>:<path>",
        ],
    ),
    CuratedCommand::new(
        "watch",
        "Run a command repeatedly and display its output",
        &["watch -n 2 <command>", "watch -d -n 1 <command>"],
    ),
    CuratedCommand::new(
        "journalctl",
        "Query the systemd journal",
        &[
            "journalctl -u <unit> -f",
            "journalctl -b -p err",
            "journalctl --since '1 hour ago'",
            "journalctl --user -u <unit> -n 50",
        ],
    ),
    CuratedCommand::new(
        "openssl",
        "OpenSSL cryptographic and TLS toolkit",
        &[
            "openssl s_client -connect <host>:443",
            "openssl x509 -in <cert.pem> -text -noout",
            "openssl rand -hex 32",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "s_client",
            "Connect to a TLS/SSL server for diagnostics",
            &[
                "openssl s_client -connect <host>:443",
                "openssl s_client -servername <host> -connect <host>:443",
            ],
        ),
        CuratedSubcommand::new(
            "x509",
            "Display or convert X.509 certificates",
            &[
                "openssl x509 -in <cert.pem> -text -noout",
                "openssl x509 -in <cert.pem> -enddate -noout",
            ],
        ),
        CuratedSubcommand::new(
            "rand",
            "Generate pseudo-random bytes",
            &["openssl rand -hex 32", "openssl rand -base64 24"],
        ),
    ]),
    CuratedCommand::new(
        "base64",
        "Encode or decode Base64 data",
        &["base64 <file>", "base64 -d <encoded.txt>"],
    ),
    CuratedCommand::new(
        "sha256sum",
        "Compute and verify SHA-256 checksums",
        &["sha256sum <file>", "sha256sum -c <SHA256SUMS>"],
    ),
    // --- Modern developer CLI tools & databases ---
    CuratedCommand::new(
        "bat",
        "Cat clone with syntax highlighting and Git integration",
        &[
            "bat <file>",
            "bat -p <file>",
            "bat -r 10:40 <file>",
            "bat -l json <file>",
        ],
    ),
    CuratedCommand::new(
        "eza",
        "Modern replacement for ls",
        &[
            "eza -la --git",
            "eza --tree --level=2",
            "eza -lh --sort=modified",
        ],
    ),
    CuratedCommand::new(
        "fzf",
        "General-purpose command-line fuzzy finder",
        &[
            "fzf --preview 'bat --color=always {}'",
            "fzf -m --height 40%",
            "fzf -q '<query>'",
        ],
    ),
    CuratedCommand::new(
        "hyperfine",
        "Command-line benchmarking tool",
        &[
            "hyperfine --warmup 3 '<cmd1>' '<cmd2>'",
            "hyperfine -N -r 10 '<cmd>'",
        ],
    ),
    CuratedCommand::new(
        "make",
        "Build targets defined in a Makefile",
        &[
            "make <target>",
            "make -j4",
            "make -n <target>",
            "make -C <dir> <target>",
        ],
    ),
    CuratedCommand::new(
        "just",
        "Command runner for recipes in a justfile",
        &[
            "just --list",
            "just <recipe>",
            "just -n <recipe>",
            "just -f <justfile> <recipe>",
        ],
    ),
    CuratedCommand::new(
        "sqlite3",
        "Command-line interface for SQLite databases",
        &[
            "sqlite3 <db.sqlite> '.tables'",
            "sqlite3 -header -column <db.sqlite> '<sql>'",
            "sqlite3 <db.sqlite> '.schema'",
        ],
    ),
    CuratedCommand::new(
        "psql",
        "PostgreSQL interactive terminal",
        &[
            "psql -U <user> -d <db>",
            "psql <url> -c '<sql>'",
            "psql -f <script.sql> -d <db>",
        ],
    ),
    CuratedCommand::new(
        "redis-cli",
        "Command-line client for Redis",
        &[
            "redis-cli -h <host> -p 6379 ping",
            "redis-cli -n 0 get <key>",
            "redis-cli --scan --pattern '<prefix>*'",
        ],
    ),
    CuratedCommand::new(
        "ffmpeg",
        "Convert, record, and stream audio and video",
        &[
            "ffmpeg -i <in.mp4> -c copy <out.mkv>",
            "ffmpeg -i <video.mp4> -vn <audio.mp3>",
            "ffmpeg -ss 00:00:10 -i <in.mp4> -t 5 <clip.mp4>",
            "ffmpeg -i <in.mov> -vf scale=1280:-1 <out.mp4>",
        ],
    ),
    // --- Package managers and infrastructure ---
    CuratedCommand::new(
        "brew",
        "The Missing Package Manager for macOS and Linux",
        &[
            "brew install <formula>",
            "brew upgrade",
            "brew search <query>",
            "brew list",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "install",
            "Install a formula or cask",
            &["brew install <formula>", "brew install --cask <app>"],
        ),
        CuratedSubcommand::new(
            "upgrade",
            "Upgrade outdated formulae and casks",
            &["brew upgrade", "brew upgrade <formula>"],
        ),
        CuratedSubcommand::new(
            "search",
            "Search available formulae and casks",
            &["brew search <query>", "brew search --cask <query>"],
        ),
        CuratedSubcommand::new(
            "info",
            "Display information about a formula or cask",
            &["brew info <formula>", "brew info --json=v2 <formula>"],
        ),
        CuratedSubcommand::new(
            "list",
            "List installed formulae and casks",
            &["brew list", "brew list --cask"],
        )
        .aliases(&["ls"]),
        CuratedSubcommand::new(
            "uninstall",
            "Uninstall a formula or cask",
            &["brew uninstall <formula>", "brew uninstall --cask <app>"],
        )
        .aliases(&["remove", "rm"]),
        CuratedSubcommand::new(
            "services",
            "Manage background services with launchctl or systemd",
            &["brew services list", "brew services restart <service>"],
        ),
        CuratedSubcommand::new(
            "update",
            "Fetch the newest version of Homebrew and all formulae",
            &["brew update", "brew update && brew upgrade"],
        )
        .aliases(&["up"]),
        CuratedSubcommand::new(
            "outdated",
            "List installed formulae and casks with updates available",
            &["brew outdated", "brew outdated --cask --greedy"],
        ),
        CuratedSubcommand::new(
            "cleanup",
            "Remove old versions and stale downloads",
            &["brew cleanup --dry-run", "brew cleanup --prune=all"],
        ),
        CuratedSubcommand::new(
            "doctor",
            "Check the system for potential problems",
            &["brew doctor", "brew doctor --verbose"],
        )
        .aliases(&["dr"]),
        CuratedSubcommand::new(
            "tap",
            "List taps or add a third-party formula repository",
            &["brew tap", "brew tap <user>/<repo>"],
        ),
        CuratedSubcommand::new(
            "untap",
            "Remove a tapped formula repository",
            &["brew untap <user>/<repo>"],
        ),
        CuratedSubcommand::new(
            "bundle",
            "Install or record dependencies listed in a Brewfile",
            &[
                "brew bundle",
                "brew bundle dump --file=<Brewfile>",
                "brew bundle check",
            ],
        ),
        CuratedSubcommand::new(
            "reinstall",
            "Uninstall and install a formula or cask again",
            &["brew reinstall <formula>", "brew reinstall --cask <app>"],
        ),
        CuratedSubcommand::new(
            "pin",
            "Keep a formula at its installed version during upgrades",
            &["brew pin <formula>", "brew list --pinned"],
        ),
        CuratedSubcommand::new(
            "unpin",
            "Allow a pinned formula to be upgraded again",
            &["brew unpin <formula>"],
        ),
        CuratedSubcommand::new(
            "link",
            "Symlink an installed formula into the Homebrew prefix",
            &["brew link <formula>", "brew link --overwrite <formula>"],
        )
        .aliases(&["ln"]),
        CuratedSubcommand::new(
            "deps",
            "Show the dependencies of a formula",
            &["brew deps --tree <formula>", "brew deps --installed"],
        ),
        CuratedSubcommand::new(
            "autoremove",
            "Uninstall dependencies that are no longer needed",
            &["brew autoremove --dry-run", "brew autoremove"],
        ),
        CuratedSubcommand::new(
            "leaves",
            "List installed formulae that nothing else depends on",
            &["brew leaves", "brew leaves --installed-on-request"],
        ),
    ]),
    CuratedCommand::new(
        "apt",
        "Debian and Ubuntu package manager",
        &[
            "sudo apt update && sudo apt upgrade",
            "sudo apt install <package>",
            "apt search <query>",
            "apt show <package>",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "update",
            "Refresh package index lists",
            &["sudo apt update"],
        ),
        CuratedSubcommand::new(
            "upgrade",
            "Upgrade installed packages",
            &["sudo apt upgrade", "sudo apt full-upgrade"],
        ),
        CuratedSubcommand::new(
            "install",
            "Install packages",
            &[
                "sudo apt install <package>",
                "sudo apt install -y <package>",
            ],
        ),
        CuratedSubcommand::new(
            "search",
            "Search package names and descriptions",
            &["apt search <query>"],
        ),
        CuratedSubcommand::new(
            "remove",
            "Remove installed packages",
            &["sudo apt remove <package>", "sudo apt autoremove"],
        ),
    ]),
    CuratedCommand::new(
        "pacman",
        "Arch Linux package manager",
        &[
            "sudo pacman -Syu",
            "sudo pacman -S <package>",
            "pacman -Ss <query>",
            "pacman -Qs <query>",
            "sudo pacman -Rns <package>",
            "pacman -Qi <package>",
        ],
    ),
    CuratedCommand::new(
        "yay",
        "Pacman wrapper that also installs from the AUR",
        &[
            "yay",
            "yay -S <package>",
            "yay -Ss <query>",
            "yay -Rns <package>",
            "yay -Si <package>",
            "yay -Qua",
            "yay -Yc",
        ],
    ),
    CuratedCommand::new(
        "paru",
        "Pacman wrapper and AUR helper that reviews PKGBUILDs",
        &[
            "paru",
            "paru -S <package>",
            "paru -Ss <query>",
            "paru -Rns <package>",
            "paru -Gp <package>",
            "paru -Qua",
            "paru -c",
        ],
    ),
    CuratedCommand::new(
        "dnf",
        "Fedora and RHEL package manager",
        &[
            "sudo dnf upgrade",
            "sudo dnf install <package>",
            "dnf search <query>",
            "sudo dnf remove <package>",
        ],
    )
    .aliases(&["dnf5"])
    .subcommands(&[
        CuratedSubcommand::new(
            "install",
            "Install packages and their dependencies",
            &[
                "sudo dnf install <package>",
                "sudo dnf install ./<file.rpm>",
            ],
        ),
        CuratedSubcommand::new(
            "remove",
            "Remove packages and unneeded dependencies",
            &["sudo dnf remove <package>"],
        ),
        CuratedSubcommand::new(
            "upgrade",
            "Upgrade installed packages",
            &["sudo dnf upgrade", "sudo dnf upgrade --refresh"],
        )
        .aliases(&["update"]),
        CuratedSubcommand::new(
            "search",
            "Search package names and summaries",
            &["dnf search <query>"],
        ),
        CuratedSubcommand::new("info", "Show package details", &["dnf info <package>"]),
        CuratedSubcommand::new(
            "provides",
            "Find the package that provides a file or command",
            &["dnf provides '*/bin/<command>'"],
        ),
        CuratedSubcommand::new(
            "history",
            "Show or undo past transactions",
            &["dnf history list", "sudo dnf history undo last"],
        ),
        CuratedSubcommand::new(
            "autoremove",
            "Remove dependencies nothing needs anymore",
            &["sudo dnf autoremove"],
        ),
    ]),
    CuratedCommand::new(
        "apk",
        "Alpine Linux package manager",
        &[
            "apk add <package>",
            "apk add --no-cache <package>",
            "apk search <query>",
            "apk del <package>",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "add",
            "Install packages",
            &["apk add <package>", "apk add --no-cache <package>"],
        ),
        CuratedSubcommand::new("del", "Remove packages", &["apk del <package>"]),
        CuratedSubcommand::new("update", "Refresh the repository indexes", &["apk update"]),
        CuratedSubcommand::new(
            "upgrade",
            "Upgrade installed packages",
            &["apk upgrade", "apk upgrade --available"],
        ),
        CuratedSubcommand::new(
            "search",
            "Search package names",
            &["apk search <query>", "apk search -v -d <query>"],
        ),
        CuratedSubcommand::new(
            "info",
            "List installed packages or show details",
            &["apk info", "apk info -a <package>"],
        ),
    ]),
    CuratedCommand::new(
        "zypper",
        "openSUSE and SUSE package manager",
        &[
            "sudo zypper refresh",
            "sudo zypper install <package>",
            "zypper search <query>",
            "sudo zypper dup",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "refresh",
            "Refresh the repository metadata",
            &["sudo zypper refresh"],
        )
        .aliases(&["ref"]),
        CuratedSubcommand::new(
            "install",
            "Install packages",
            &["sudo zypper install <package>"],
        )
        .aliases(&["in"]),
        CuratedSubcommand::new(
            "remove",
            "Remove packages",
            &[
                "sudo zypper remove <package>",
                "sudo zypper remove --clean-deps <package>",
            ],
        )
        .aliases(&["rm"]),
        CuratedSubcommand::new(
            "update",
            "Update installed packages",
            &["sudo zypper update"],
        )
        .aliases(&["up"]),
        CuratedSubcommand::new(
            "dist-upgrade",
            "Upgrade the whole distribution",
            &["sudo zypper dup", "sudo zypper dup --dry-run"],
        )
        .aliases(&["dup"]),
        CuratedSubcommand::new(
            "search",
            "Search package names",
            &["zypper search <query>", "zypper search --installed-only"],
        )
        .aliases(&["se"]),
        CuratedSubcommand::new("info", "Show package details", &["zypper info <package>"])
            .aliases(&["if"]),
    ]),
    CuratedCommand::new(
        "flatpak",
        "Install and run sandboxed desktop applications",
        &[
            "flatpak install flathub <app-id>",
            "flatpak run <app-id>",
            "flatpak update",
            "flatpak list --app",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "install",
            "Install an application or runtime",
            &[
                "flatpak install flathub <app-id>",
                "flatpak install --user flathub <app-id>",
            ],
        ),
        CuratedSubcommand::new(
            "run",
            "Run an application",
            &["flatpak run <app-id>", "flatpak run --command=sh <app-id>"],
        ),
        CuratedSubcommand::new(
            "update",
            "Update applications and runtimes",
            &["flatpak update", "flatpak update <app-id>"],
        ),
        CuratedSubcommand::new(
            "uninstall",
            "Remove applications or unused runtimes",
            &["flatpak uninstall <app-id>", "flatpak uninstall --unused"],
        )
        .aliases(&["remove"]),
        CuratedSubcommand::new(
            "search",
            "Search applications in the configured remotes",
            &["flatpak search <query>"],
        ),
        CuratedSubcommand::new(
            "list",
            "List installed applications and runtimes",
            &["flatpak list --app"],
        ),
        CuratedSubcommand::new(
            "info",
            "Show details of an installed application",
            &[
                "flatpak info <app-id>",
                "flatpak info --show-permissions <app-id>",
            ],
        ),
    ]),
    CuratedCommand::new(
        "podman",
        "Daemonless container engine",
        &[
            "podman ps -a",
            "podman run --rm -it alpine sh",
            "podman build -t <name>:<tag> .",
            "podman logs -f <container>",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "run",
            "Run a command in a new container",
            &[
                "podman run --rm -it alpine sh",
                "podman run -d -p 8080:80 --name web nginx",
            ],
        ),
        CuratedSubcommand::new(
            "ps",
            "List containers",
            &["podman ps -a", "podman ps --format '{{.Names}}'"],
        ),
        CuratedSubcommand::new(
            "exec",
            "Run a command in a running container",
            &["podman exec -it <container> sh"],
        ),
        CuratedSubcommand::new(
            "build",
            "Build an image from a Containerfile",
            &[
                "podman build -t <name>:<tag> .",
                "podman build -f Containerfile .",
            ],
        ),
        CuratedSubcommand::new(
            "logs",
            "Fetch container logs",
            &["podman logs -f --tail 100 <container>"],
        ),
        CuratedSubcommand::new(
            "images",
            "List local images",
            &["podman images", "podman images -a"],
        ),
    ]),
    CuratedCommand::new(
        "helm",
        "Kubernetes package manager",
        &[
            "helm list -A",
            "helm upgrade --install <release> <chart>",
            "helm template <release> <chart>",
            "helm repo update",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "install",
            "Install a Helm chart",
            &[
                "helm install <release> <chart> -n <ns>",
                "helm install <release> <chart> -f values.yaml",
            ],
        ),
        CuratedSubcommand::new(
            "upgrade",
            "Upgrade or install a Helm release",
            &[
                "helm upgrade --install <release> <chart>",
                "helm upgrade <release> <chart> -f values.yaml --dry-run",
            ],
        ),
        CuratedSubcommand::new(
            "list",
            "List Helm releases",
            &["helm list -A", "helm list -n <ns>"],
        )
        .aliases(&["ls"]),
        CuratedSubcommand::new(
            "uninstall",
            "Uninstall a Helm release",
            &["helm uninstall <release> -n <ns>"],
        ),
        CuratedSubcommand::new(
            "template",
            "Render chart templates locally",
            &["helm template <release> <chart> -f values.yaml"],
        ),
        CuratedSubcommand::new(
            "repo",
            "Manage Helm chart repositories",
            &["helm repo add <name> <url>", "helm repo update"],
        ),
    ]),
    CuratedCommand::new(
        "terraform",
        "Manage infrastructure as code",
        &[
            "terraform init",
            "terraform plan -out=tfplan",
            "terraform apply tfplan",
            "terraform fmt -recursive",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "init",
            "Initialize a Terraform working directory",
            &["terraform init", "terraform init -upgrade"],
        ),
        CuratedSubcommand::new(
            "plan",
            "Show changes required by the current configuration",
            &["terraform plan", "terraform plan -out=tfplan"],
        ),
        CuratedSubcommand::new(
            "apply",
            "Create or update infrastructure",
            &["terraform apply", "terraform apply tfplan"],
        ),
        CuratedSubcommand::new(
            "destroy",
            "Destroy managed infrastructure",
            &["terraform destroy -target=<addr>"],
        ),
        CuratedSubcommand::new(
            "fmt",
            "Reformat configuration files to canonical style",
            &["terraform fmt -recursive", "terraform fmt -check"],
        ),
        CuratedSubcommand::new(
            "validate",
            "Validate configuration syntax and consistency",
            &["terraform validate"],
        ),
        CuratedSubcommand::new(
            "state",
            "Inspect and manipulate Terraform state",
            &["terraform state list", "terraform state show <addr>"],
        ),
    ]),
    CuratedCommand::new(
        "nix",
        "Purely functional package manager and build tool",
        &[
            "nix develop",
            "nix build",
            "nix run nixpkgs#<pkg>",
            "nix flake check",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "develop",
            "Run a bash shell with build dependencies",
            &["nix develop", "nix develop -c $SHELL"],
        ),
        CuratedSubcommand::new(
            "build",
            "Build a derivation or flake output",
            &["nix build", "nix build .#<package>"],
        ),
        CuratedSubcommand::new(
            "run",
            "Run a Nix application",
            &["nix run nixpkgs#<pkg> -- <args>"],
        ),
        CuratedSubcommand::new(
            "flake",
            "Manage Nix flakes",
            &["nix flake update", "nix flake check"],
        ),
        CuratedSubcommand::new(
            "shell",
            "Start a shell with the listed packages in PATH",
            &["nix shell nixpkgs#ripgrep nixpkgs#jq"],
        ),
        CuratedSubcommand::new(
            "search",
            "Search for packages in a flake",
            &["nix search nixpkgs <query>"],
        ),
    ]),
    // --- Language toolchains and VCS ---
    CuratedCommand::new(
        "python",
        "Python language interpreter",
        &[
            "python -m venv .venv",
            "python -m http.server 8000",
            "python -c 'print(1 + 1)'",
            "python -m pytest",
        ],
    )
    .aliases(&["python3"]),
    CuratedCommand::new(
        "pip",
        "Python package installer",
        &[
            "pip install <package>",
            "pip install -r requirements.txt",
            "pip list --outdated",
            "pip freeze > requirements.txt",
        ],
    )
    .aliases(&["pip3"])
    .subcommands(&[
        CuratedSubcommand::new(
            "install",
            "Install Python packages",
            &[
                "pip install <package>",
                "pip install -r requirements.txt",
                "pip install -e .",
            ],
        ),
        CuratedSubcommand::new(
            "uninstall",
            "Uninstall Python packages",
            &["pip uninstall <package>"],
        ),
        CuratedSubcommand::new(
            "list",
            "List installed packages",
            &["pip list", "pip list --outdated"],
        ),
        CuratedSubcommand::new(
            "freeze",
            "Output installed packages in requirements format",
            &["pip freeze > requirements.txt"],
        ),
        CuratedSubcommand::new(
            "show",
            "Show metadata for installed packages",
            &["pip show <package>"],
        ),
    ]),
    CuratedCommand::new(
        "uv",
        "Fast Python package and project manager",
        &[
            "uv run <script.py>",
            "uv add <package>",
            "uv sync",
            "uv venv",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "run",
            "Run a command or script in the project environment",
            &["uv run pytest", "uv run --with requests <script.py>"],
        ),
        CuratedSubcommand::new(
            "add",
            "Add dependencies to pyproject.toml",
            &["uv add <package>", "uv add --dev pytest"],
        ),
        CuratedSubcommand::new(
            "sync",
            "Sync the project's environment with uv.lock",
            &["uv sync", "uv sync --frozen"],
        ),
        CuratedSubcommand::new(
            "venv",
            "Create a virtual environment",
            &["uv venv", "uv venv --python 3.12"],
        ),
        CuratedSubcommand::new(
            "tool",
            "Run and install Python CLI tools",
            &["uv tool run ruff check", "uv tool install ruff"],
        ),
        CuratedSubcommand::new(
            "pip",
            "Manage Python packages with a pip-compatible interface",
            &["uv pip install -r requirements.txt", "uv pip list"],
        ),
        CuratedSubcommand::new(
            "init",
            "Create a new Python project",
            &["uv init <project>", "uv init --lib <package>"],
        ),
    ]),
    CuratedCommand::new(
        "pytest",
        "Python testing framework",
        &[
            "pytest -k '<expr>'",
            "pytest -x -v <tests/test_app.py>",
            "pytest -s <test_file.py>",
            "pytest --lf",
        ],
    ),
    CuratedCommand::new(
        "ruff",
        "Fast Python linter and formatter",
        &[
            "ruff check .",
            "ruff check --fix .",
            "ruff format .",
            "ruff format --check .",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "check",
            "Lint Python files",
            &["ruff check .", "ruff check --fix .", "ruff check --watch ."],
        ),
        CuratedSubcommand::new(
            "format",
            "Format Python files",
            &["ruff format .", "ruff format --check ."],
        ),
    ]),
    CuratedCommand::new(
        "node",
        "Node.js JavaScript runtime",
        &[
            "node <script.js>",
            "node --watch <server.js>",
            "node -e 'console.log(process.versions)'",
            "node --test",
        ],
    ),
    CuratedCommand::new(
        "npm",
        "Node.js package manager",
        &["npm install", "npm run <script>", "npm test", "npm ci"],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "install",
            "Install project or package dependencies",
            &[
                "npm install",
                "npm install -D <package>",
                "npm install <package>",
            ],
        )
        .aliases(&["i", "add"]),
        CuratedSubcommand::new(
            "run",
            "Run a script defined in package.json",
            &["npm run dev", "npm run build", "npm run test -- --watch"],
        ),
        CuratedSubcommand::new(
            "test",
            "Run the package's test script",
            &["npm test", "npm test -- --watch"],
        )
        .aliases(&["t"]),
        CuratedSubcommand::new(
            "ci",
            "Clean install dependencies from package-lock.json",
            &["npm ci"],
        ),
        CuratedSubcommand::new(
            "exec",
            "Run a command from a local or remote npm package",
            &["npm exec -- <pkg> <args>"],
        ),
        CuratedSubcommand::new("outdated", "Check for outdated packages", &["npm outdated"]),
        CuratedSubcommand::new(
            "update",
            "Update packages to newer semver-compatible versions",
            &["npm update", "npm update <package>"],
        ),
    ]),
    CuratedCommand::new(
        "npx",
        "Execute a binary from an npm package",
        &["npx <pkg> <args>", "npx --no-install <cmd>"],
    ),
    CuratedCommand::new(
        "pnpm",
        "Fast, disk-space efficient Node.js package manager",
        &[
            "pnpm install",
            "pnpm add -D <package>",
            "pnpm run <script>",
            "pnpm dlx <pkg>",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "install",
            "Install all project dependencies",
            &["pnpm install", "pnpm install --frozen-lockfile"],
        )
        .aliases(&["i"]),
        CuratedSubcommand::new(
            "add",
            "Add a package to dependencies",
            &["pnpm add <package>", "pnpm add -D <package>"],
        ),
        CuratedSubcommand::new(
            "run",
            "Run a package.json script",
            &["pnpm run dev", "pnpm run build"],
        ),
        CuratedSubcommand::new(
            "dlx",
            "Fetch and run a package without installing it",
            &["pnpm dlx <pkg> <args>"],
        ),
        CuratedSubcommand::new(
            "test",
            "Run the package's test script",
            &["pnpm test", "pnpm --filter <pkg> test"],
        ),
        CuratedSubcommand::new(
            "update",
            "Update dependencies",
            &["pnpm update --interactive"],
        ),
    ]),
    CuratedCommand::new(
        "yarn",
        "JavaScript package manager",
        &[
            "yarn install",
            "yarn add -D <package>",
            "yarn <script>",
            "yarn dlx <pkg>",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "install",
            "Install project dependencies",
            &["yarn install", "yarn install --immutable"],
        ),
        CuratedSubcommand::new(
            "add",
            "Add dependencies to package.json",
            &["yarn add <package>", "yarn add -D <package>"],
        ),
        CuratedSubcommand::new(
            "run",
            "Run a defined package script",
            &["yarn run build", "yarn run dev"],
        ),
        CuratedSubcommand::new(
            "dlx",
            "Run a package in a temporary environment",
            &["yarn dlx <pkg> <args>"],
        ),
        CuratedSubcommand::new("test", "Run the test script", &["yarn test"]),
    ]),
    CuratedCommand::new(
        "bun",
        "Fast JavaScript runtime, bundler, and package manager",
        &[
            "bun run <script>",
            "bun install",
            "bun test",
            "bun add -d <package>",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "run",
            "Run a file or package.json script",
            &["bun run dev", "bun run --watch <file.ts>"],
        ),
        CuratedSubcommand::new(
            "install",
            "Install dependencies",
            &["bun install", "bun install --frozen-lockfile"],
        )
        .aliases(&["i"]),
        CuratedSubcommand::new(
            "add",
            "Add a dependency",
            &["bun add <package>", "bun add -d <package>"],
        ),
        CuratedSubcommand::new(
            "test",
            "Run tests with Bun's test runner",
            &["bun test", "bun test --watch"],
        ),
        CuratedSubcommand::new(
            "x",
            "Run a package binary without installing it",
            &["bun x <pkg> <args>"],
        ),
        CuratedSubcommand::new(
            "build",
            "Bundle TypeScript and JavaScript files",
            &["bun build <entry.ts> --outdir dist"],
        ),
    ]),
    CuratedCommand::new(
        "deno",
        "Secure JavaScript and TypeScript runtime",
        &[
            "deno run <script.ts>",
            "deno test",
            "deno task <name>",
            "deno check <file.ts>",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "run",
            "Run a JavaScript or TypeScript program",
            &[
                "deno run --allow-net <server.ts>",
                "deno run --watch <app.ts>",
            ],
        ),
        CuratedSubcommand::new("test", "Run tests", &["deno test", "deno test --watch"]),
        CuratedSubcommand::new(
            "task",
            "Run a task defined in deno.json",
            &["deno task", "deno task dev"],
        ),
        CuratedSubcommand::new(
            "fmt",
            "Format source files",
            &["deno fmt", "deno fmt --check"],
        ),
        CuratedSubcommand::new("lint", "Lint source files", &["deno lint"]),
        CuratedSubcommand::new(
            "check",
            "Type-check dependencies and modules",
            &["deno check <main.ts>"],
        ),
    ]),
    CuratedCommand::new(
        "go",
        "Tool for managing Go source code",
        &["go test ./...", "go build ./...", "go run .", "go mod tidy"],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "build",
            "Compile packages and dependencies",
            &["go build ./...", "go build -o <bin> ./cmd/<app>"],
        ),
        CuratedSubcommand::new(
            "test",
            "Test Go packages",
            &[
                "go test ./...",
                "go test -v -run <TestName> ./...",
                "go test -race ./...",
            ],
        ),
        CuratedSubcommand::new(
            "run",
            "Compile and run a Go program",
            &["go run .", "go run ./cmd/<app>"],
        ),
        CuratedSubcommand::new(
            "mod",
            "Maintain Go modules",
            &["go mod tidy", "go mod download"],
        ),
        CuratedSubcommand::new(
            "vet",
            "Report likely mistakes in Go packages",
            &["go vet ./..."],
        ),
        CuratedSubcommand::new("fmt", "Format Go package sources", &["go fmt ./..."]),
        CuratedSubcommand::new(
            "get",
            "Add or update module dependencies",
            &["go get <module>@latest", "go get -u ./..."],
        ),
    ]),
    CuratedCommand::new(
        "rustup",
        "Manage Rust toolchains and targets",
        &[
            "rustup update",
            "rustup show",
            "rustup target add <triple>",
            "rustup component add clippy rustfmt",
        ],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "update",
            "Update installed Rust toolchains and rustup",
            &["rustup update", "rustup update stable"],
        ),
        CuratedSubcommand::new(
            "toolchain",
            "Install and manage Rust toolchains",
            &["rustup toolchain list", "rustup toolchain install nightly"],
        ),
        CuratedSubcommand::new(
            "target",
            "Manage cross-compilation targets",
            &[
                "rustup target add wasm32-unknown-unknown",
                "rustup target list --installed",
            ],
        ),
        CuratedSubcommand::new(
            "component",
            "Manage toolchain components",
            &[
                "rustup component add clippy rustfmt",
                "rustup component list --installed",
            ],
        ),
        CuratedSubcommand::new(
            "show",
            "Show active and installed toolchains",
            &["rustup show", "rustup show active-toolchain"],
        ),
        CuratedSubcommand::new(
            "override",
            "Configure directory toolchain overrides",
            &["rustup override set nightly", "rustup override unset"],
        ),
    ]),
    CuratedCommand::new(
        "jj",
        "Jujutsu version control system",
        &["jj status", "jj log -r 'trunk()..@'", "jj diff", "jj new"],
    )
    .subcommands(&[
        CuratedSubcommand::new(
            "status",
            "Show working copy and repository status",
            &["jj status"],
        )
        .aliases(&["st"]),
        CuratedSubcommand::new(
            "log",
            "Show revision history",
            &["jj log", "jj log -r 'trunk()..@'", "jj log -n 10"],
        ),
        CuratedSubcommand::new(
            "diff",
            "Compare file contents between revisions",
            &["jj diff", "jj diff -r @- --stat"],
        ),
        CuratedSubcommand::new(
            "new",
            "Create a new empty change",
            &["jj new", "jj new main -m '<msg>'"],
        ),
        CuratedSubcommand::new(
            "describe",
            "Update the change description",
            &["jj describe -m '<msg>'", "jj describe -r @-"],
        )
        .aliases(&["desc"]),
        CuratedSubcommand::new(
            "bookmark",
            "Manage bookmarks (Git branches)",
            &[
                "jj bookmark list",
                "jj bookmark set <name> -r @-",
                "jj bookmark track <name>@origin",
            ],
        )
        .aliases(&["b"]),
        CuratedSubcommand::new(
            "rebase",
            "Move revisions to different parents",
            &["jj rebase -d main", "jj rebase -s <rev> -d main"],
        ),
        CuratedSubcommand::new(
            "squash",
            "Move changes from a revision into its parent",
            &["jj squash", "jj squash -i"],
        ),
        CuratedSubcommand::new(
            "git",
            "Interact with Git remotes",
            &["jj git fetch", "jj git push --bookmark <name>"],
        ),
        CuratedSubcommand::new("undo", "Undo the last Jujutsu operation", &["jj undo"]),
    ]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curated_entries_are_well_formed_and_unique() {
        let mut cmd_names: Vec<&str> = Vec::new();
        for cmd in CURATED_COMMANDS {
            assert_ne!(cmd.name.trim(), "");
            assert!(
                !cmd.summary.trim().is_empty(),
                "{} missing summary",
                cmd.name
            );
            assert!(
                !cmd.examples.is_empty(),
                "{} missing top-level examples",
                cmd.name
            );
            cmd_names.push(cmd.name);
            cmd_names.extend(cmd.aliases.iter().copied());
            for ex in cmd.examples {
                assert_valid_example(cmd.name, ex);
            }

            let mut sub_names: Vec<&str> = Vec::new();
            for sub in cmd.subcommands {
                assert_ne!(sub.name.trim(), "");
                assert!(
                    !sub.summary.trim().is_empty(),
                    "{} {} missing summary",
                    cmd.name,
                    sub.name
                );
                assert!(
                    !sub.examples.is_empty(),
                    "{} {} missing examples",
                    cmd.name,
                    sub.name
                );
                sub_names.push(sub.name);
                sub_names.extend(sub.aliases.iter().copied());
                for ex in sub.examples {
                    assert_valid_example(&format!("{} {}", cmd.name, sub.name), ex);
                }
            }
            let sub_total = sub_names.len();
            sub_names.sort_unstable();
            sub_names.dedup();
            assert_eq!(
                sub_names.len(),
                sub_total,
                "{} has duplicate subcommand names",
                cmd.name
            );
        }

        let cmd_total = cmd_names.len();
        cmd_names.sort_unstable();
        cmd_names.dedup();
        assert_eq!(
            cmd_names.len(),
            cmd_total,
            "duplicate curated command names"
        );
    }

    fn assert_valid_example(label: &str, example: &str) {
        assert!(!example.trim().is_empty(), "{label}: empty example");
        assert!(
            !example.starts_with("$ "),
            "{label}: example should not start with '$ ': {example}"
        );
        assert!(
            !example.chars().any(char::is_control),
            "{label}: control char in example: {example:?}"
        );
        assert!(
            example.chars().count() <= 72,
            "{label}: example too wide for info panel ({} chars): {example}",
            example.chars().count()
        );
    }
}
