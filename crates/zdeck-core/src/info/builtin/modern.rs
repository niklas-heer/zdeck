//! Built-in specs for modern CLI utilities: `bat`, `fzf`, `eza`, and `zoxide`.

use crate::info::spec::{CommandSpec, FlagSpec};

/// `bat` / `batcat` (syntax-highlighted `cat` replacement).
pub static BAT: CommandSpec = CommandSpec::new(
    "bat",
    "Display files with syntax highlighting and Git diffs",
)
.aliases(&["batcat"])
.args("[<file>...]")
.flags(&[
    FlagSpec::both("-l", "--language", "Set language for syntax highlighting").arg("<lang>"),
    FlagSpec::both(
        "-p",
        "--plain",
        "Plain style without decorations (-pp disables paging)",
    )
    .repeatable(),
    FlagSpec::both(
        "-n",
        "--number",
        "Only show line numbers, no other decorations",
    ),
    FlagSpec::both("-b", "--number-nonblank", "Number only non-blank lines"),
    FlagSpec::both("-r", "--line-range", "Only print lines from <N> to <M>")
        .arg("<N:M>")
        .repeatable(),
    FlagSpec::both("-H", "--highlight-line", "Highlight line range <N:M>")
        .arg("<N:M>")
        .repeatable(),
    FlagSpec::both("-d", "--diff", "Only show lines changed relative to Git"),
    FlagSpec::long("--diff-context", "Lines of context around Git diff hunks").arg("<n>"),
    FlagSpec::both("-A", "--show-all", "Show non-printable characters"),
    FlagSpec::both(
        "-S",
        "--chop-long-lines",
        "Truncate lines longer than screen width",
    ),
    FlagSpec::long("--wrap", "Text-wrapping mode (auto|never|character|word)").arg("<mode>"),
    FlagSpec::long(
        "--style",
        "Comma-separated style components (full|plain|numbers|grid)",
    )
    .arg("<components>"),
    FlagSpec::long("--theme", "Color theme for syntax highlighting").arg("<theme>"),
    FlagSpec::long("--list-themes", "Display all supported highlighting themes"),
    FlagSpec::both("-L", "--list-languages", "Display all supported languages"),
    FlagSpec::long("--paging", "When to use the pager (auto|never|always)").arg("<when>"),
    FlagSpec::short("-P", "Disable automatic paging (alias for --paging=never)"),
    FlagSpec::long("--color", "When to use colors (auto|never|always)").arg("<when>"),
    FlagSpec::long(
        "--decorations",
        "When to show decorations (auto|never|always)",
    )
    .arg("<when>"),
    FlagSpec::long(
        "--file-name",
        "Display name and syntax hint for stdin input",
    )
    .arg("<name>"),
    FlagSpec::both("-m", "--map-syntax", "Map a file glob to a syntax")
        .arg("<glob:syntax>")
        .repeatable(),
    FlagSpec::long("--tabs", "Set tab width to <n> spaces").arg("<n>"),
    FlagSpec::both("-s", "--squeeze-blank", "Squeeze consecutive empty lines"),
    FlagSpec::both("-u", "--unbuffered", "Read input unbuffered for streaming"),
    FlagSpec::both(
        "-E",
        "--quiet-empty",
        "Produce no output when input is empty",
    ),
])
.examples(&[
    "bat -r 1:40 src/main.rs",
    "bat -d src/lib.rs",
    "bat -l json --paging=never",
    "bat -pp README.md",
]);

/// `fzf` (command-line fuzzy finder).
pub static FZF: CommandSpec = CommandSpec::new("fzf", "Interactive command-line fuzzy finder")
    .flags(&[
        FlagSpec::both(
            "-m",
            "--multi",
            "Enable multi-select with Tab and Shift-Tab",
        ),
        FlagSpec::both("-e", "--exact", "Enable exact-match mode"),
        FlagSpec::both("-i", "--ignore-case", "Case-insensitive matching"),
        FlagSpec::long("--smart-case", "Smart-case matching (default)"),
        FlagSpec::long("--scheme", "Scoring scheme (default|path|history)").arg("<scheme>"),
        FlagSpec::both("-q", "--query", "Start the finder with the given query").arg("<str>"),
        FlagSpec::both(
            "-f",
            "--filter",
            "Non-interactive filter mode; print matches",
        )
        .arg("<str>"),
        FlagSpec::both(
            "-1",
            "--select-1",
            "Automatically select if there is only one match",
        ),
        FlagSpec::both("-0", "--exit-0", "Exit immediately when there is no match"),
        FlagSpec::long("--height", "Display fzf below cursor with given height").arg("<height>"),
        FlagSpec::long("--layout", "Choose layout (default|reverse|reverse-list)").arg("<layout>"),
        FlagSpec::long("--border", "Draw a border around the finder"),
        FlagSpec::long("--preview", "Run command to preview the highlighted line").arg("<cmd>"),
        FlagSpec::long("--preview-window", "Preview window layout and options").arg("<opt>"),
        FlagSpec::long("--prompt", "Input prompt string").arg("<str>"),
        FlagSpec::long("--header", "Static header text inside the finder").arg("<str>"),
        FlagSpec::long(
            "--header-lines",
            "Treat the first <n> input lines as header",
        )
        .arg("<n>"),
        FlagSpec::long("--bind", "Custom key or event bindings")
            .arg("<bindings>")
            .repeatable(),
        FlagSpec::both("-d", "--delimiter", "Field delimiter regex").arg("<regex>"),
        FlagSpec::both("-n", "--nth", "Limit search scope to selected fields").arg("<expr>"),
        FlagSpec::long("--with-nth", "Transform displayed lines by field indices").arg("<expr>"),
        FlagSpec::long("--ansi", "Enable processing of ANSI color codes"),
        FlagSpec::long("--read0", "Read NUL-delimited input items"),
        FlagSpec::long("--print0", "Print NUL-delimited output items"),
        FlagSpec::long("--tac", "Reverse the order of input lines"),
        FlagSpec::long("--cycle", "Enable cyclic scrolling"),
        FlagSpec::long(
            "--disabled",
            "Disable fuzzy search (use as selector/reloader)",
        ),
    ])
    .examples(&[
        "fzf --preview 'bat --color=always {}'",
        "fzf -m --height 40% --layout reverse",
        "fd -t f | fzf -q rs",
        "git log --oneline | fzf --ansi",
    ]);

/// `eza` / `exa` (modern replacement for `ls`).
pub static EZA: CommandSpec = CommandSpec::new("eza", "Modern replacement for ls")
    .aliases(&["exa"])
    .args("[<path>...]")
    .flags(&[
        FlagSpec::both("-l", "--long", "Display extended file metadata as a table"),
        FlagSpec::both("-1", "--oneline", "Display one entry per line"),
        FlagSpec::both("-a", "--all", "Show hidden files (repeat for . and ..)").repeatable(),
        FlagSpec::both("-A", "--almost-all", "Show hidden files except . and .."),
        FlagSpec::both("-T", "--tree", "Recurse into directories as a tree"),
        FlagSpec::both("-L", "--level", "Limit depth of recursion").arg("<depth>"),
        FlagSpec::both("-R", "--recurse", "Recurse into directories"),
        FlagSpec::long("--git", "List each file's Git status"),
        FlagSpec::long("--git-ignore", "Ignore files mentioned in .gitignore"),
        FlagSpec::long("--icons", "When to display icons (auto|always|never)").arg("<when>"),
        FlagSpec::long(
            "--group-directories-first",
            "List directories before other files",
        ),
        FlagSpec::both("-h", "--header", "Add a header row to each column"),
        FlagSpec::both(
            "-s",
            "--sort",
            "Sort field (name|size|modified|created|ext|type)",
        )
        .arg("<field>"),
        FlagSpec::both("-r", "--reverse", "Reverse the sort order"),
        FlagSpec::both("-D", "--only-dirs", "List only directories"),
        FlagSpec::both("-f", "--only-files", "List only files"),
        FlagSpec::both("-d", "--treat-dirs-as-files", "List directories themselves"),
        FlagSpec::both("-I", "--ignore-glob", "Pipe-separated globs to ignore").arg("<globs>"),
        FlagSpec::both("-F", "--classify", "Display type indicators by file names"),
        FlagSpec::long("--color", "When to use colors (auto|always|never)").arg("<when>"),
        FlagSpec::long("--total-size", "Show recursive directory sizes"),
        FlagSpec::both("-g", "--group", "List each file's group"),
        FlagSpec::both(
            "-o",
            "--octal-permissions",
            "Show permissions in octal format",
        ),
        FlagSpec::long("--hyperlink", "Display entries as terminal hyperlinks"),
    ])
    .examples(&[
        "eza -la --git --icons=auto",
        "eza -T -L 3 --git-ignore",
        "eza -lh --group-directories-first -s modified",
    ]);

/// `zoxide` (smarter `cd` command).
pub static ZOXIDE: CommandSpec = CommandSpec::new("zoxide", "Smarter cd command for your terminal")
    .args("<command> [<args>]")
    .flags(&[FlagSpec::both("-V", "--version", "Print zoxide version")])
    .subcommands(&[
        CommandSpec::new("query", "Search for a directory in the database")
            .args("[<keywords>...]")
            .flags(&[
                FlagSpec::both("-l", "--list", "List all matching directories"),
                FlagSpec::both("-s", "--score", "Print score alongside each result"),
                FlagSpec::both("-i", "--interactive", "Use interactive selection via fzf"),
                FlagSpec::both("-a", "--all", "Show unavailable directories too"),
                FlagSpec::long("--exclude", "Exclude the given directory").arg("<path>"),
                FlagSpec::long("--base-dir", "Only search within this directory").arg("<path>"),
            ])
            .examples(&[
                "zoxide query -ls zdeck",
                "zoxide query -i",
                "zoxide query --base-dir ~/Projects core",
            ]),
        CommandSpec::new("add", "Add a directory or increment its rank")
            .args("<path>...")
            .examples(&["zoxide add ~/Projects/zdeck"]),
        CommandSpec::new("remove", "Remove a directory from the database")
            .args("<path>...")
            .examples(&["zoxide remove /tmp/old-build"]),
        CommandSpec::new("init", "Generate shell configuration for zoxide")
            .args("<bash | zsh | fish | nushell | posix | powershell>")
            .flags(&[
                FlagSpec::long("--cmd", "Prefix for the z and zi commands").arg("<cmd>"),
                FlagSpec::long("--hook", "Score update hook (none|prompt|pwd)").arg("<hook>"),
                FlagSpec::long("--no-cmd", "Do not define z and zi wrapper commands"),
            ])
            .examples(&["zoxide init zsh", "zoxide init bash --cmd cd"]),
        CommandSpec::new("edit", "Interactively edit the zoxide database")
            .examples(&["zoxide edit"]),
        CommandSpec::new("import", "Import entries from another tool (autojump|z)")
            .args("<path>")
            .flags(&[
                FlagSpec::long("--from", "Application to import from (autojump|z)").arg("<app>"),
                FlagSpec::long("--merge", "Merge into existing database entries"),
            ])
            .examples(&["zoxide import --from=z ~/.z"]),
    ])
    .examples(&["zoxide query -ls", "zoxide init zsh"]);
