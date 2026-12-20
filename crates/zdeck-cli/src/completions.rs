//! Shell completion scripts and subcommand help for the `zdeck` command line.
//!
//! One table, [`COMMANDS`], describes every subcommand. `zdeck completions` turns
//! it into a script for Bash, Zsh or fish, and `zdeck <command> --help` prints the
//! matching entry, so the two cannot disagree. The scripts are static text: they
//! never call back into zdeck, and package managers can generate them while
//! building.

use std::fmt::Write as _;
use std::process::ExitCode;

/// Shells that `zdeck completions` can write a script for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionShell {
    /// GNU Bash, 3.2 or newer.
    Bash,
    /// Zsh with `compinit`.
    Zsh,
    /// fish 3 or newer.
    Fish,
}

impl CompletionShell {
    /// Parses the argument of `zdeck completions`.
    ///
    /// # Errors
    ///
    /// Returns a usage message when the shell is missing or unknown.
    pub fn parse(value: Option<&str>) -> Result<Self, String> {
        match value {
            Some("bash") => Ok(Self::Bash),
            Some("zsh") => Ok(Self::Zsh),
            Some("fish") => Ok(Self::Fish),
            Some(other) => Err(format!(
                "unknown completions shell '{other}' (expected bash, zsh or fish)"
            )),
            None => Err("completions needs a shell: bash, zsh or fish".to_owned()),
        }
    }
}

/// What follows an option on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Value {
    /// Nothing; the option is a switch.
    Switch,
    /// A file or directory.
    Path,
    /// A theme name or a theme file.
    Theme,
    /// `auto`, `zsh`, `bash` or a path to one of them.
    Shell,
    /// `bash` or `zsh`.
    Family,
    /// Text that cannot be completed.
    Text,
}

impl Value {
    /// Tag for this kind in the Bash and Zsh scripts.
    const fn tag(self) -> Option<&'static str> {
        match self {
            Self::Switch => None,
            Self::Path => Some("path"),
            Self::Theme => Some("theme"),
            Self::Shell => Some("shell"),
            Self::Family => Some("family"),
            Self::Text => Some("text"),
        }
    }
}

/// One option of a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Flag {
    /// Long spelling, without the dashes.
    long: &'static str,
    /// Short spelling, without the dash.
    short: Option<char>,
    /// Kind of value it takes.
    value: Value,
    /// Placeholder for the value in help text.
    hint: &'static str,
    /// What the option does.
    about: &'static str,
}

impl Flag {
    const fn short(self, short: char) -> Self {
        Self {
            short: Some(short),
            ..self
        }
    }

    /// `-n` and `--tail`, short spelling first.
    fn spellings(&self) -> impl Iterator<Item = String> + use<> {
        self.short
            .map(|short| format!("-{short}"))
            .into_iter()
            .chain(std::iter::once(format!("--{}", self.long)))
    }

    fn is_spelled(&self, word: &str) -> bool {
        self.spellings().any(|spelling| spelling == word)
    }
}

/// An option without a value.
const fn switch(long: &'static str, about: &'static str) -> Flag {
    Flag {
        long,
        short: None,
        value: Value::Switch,
        hint: "",
        about,
    }
}

/// An option with a value.
const fn valued(long: &'static str, value: Value, hint: &'static str, about: &'static str) -> Flag {
    Flag {
        long,
        short: None,
        value,
        hint,
        about,
    }
}

/// A word and its description, offered for a positional argument.
type Choice = (&'static str, &'static str);

/// One `zdeck <command> <sub>`.
#[derive(Debug, PartialEq, Eq)]
struct Sub {
    name: &'static str,
    /// Positional arguments and required options, for the usage line.
    args: &'static str,
    about: &'static str,
    /// Fixed words accepted after `name`.
    choices: &'static [Choice],
    /// Whether a positional argument is a file.
    files: bool,
    /// Whether the arguments are the user's own text, which may be `--help`.
    free_text: bool,
    flags: &'static [Flag],
}

/// A [`Sub`] without arguments, to fill in with struct update syntax.
const SUB: Sub = Sub {
    name: "",
    args: "",
    about: "",
    choices: &[],
    files: false,
    free_text: false,
    flags: &[],
};

/// One top-level `zdeck` command.
#[derive(Debug, PartialEq, Eq)]
struct Entry {
    name: &'static str,
    /// Other accepted spelling.
    alias: Option<&'static str>,
    /// Arguments for the usage line.
    args: &'static str,
    about: &'static str,
    subs: &'static [Sub],
    /// Options accepted by the command and all of its subcommands.
    flags: &'static [Flag],
    /// Whether the arguments are the user's own text.
    free_text: bool,
    /// Whether the command's own module prints its help.
    own_help: bool,
}

/// An [`Entry`] without arguments, to fill in with struct update syntax.
const ENTRY: Entry = Entry {
    name: "",
    alias: None,
    args: "",
    about: "",
    subs: &[],
    flags: &[],
    free_text: false,
    own_help: false,
};

impl Entry {
    fn sub(&self, name: &str) -> Option<&'static Sub> {
        self.subs.iter().find(|sub| sub.name == name)
    }
}

const JSON: Flag = switch("json", "Print JSON instead of text");
const CONFIG: Flag = valued(
    "config",
    Value::Path,
    "<path>",
    "Use this config file instead of the default",
);
const YES: Flag = switch("yes", "Do not ask for confirmation").short('y');
const SHELL: Flag = valued(
    "shell",
    Value::Shell,
    "<auto|zsh|bash|path>",
    "Use this shell",
);
const ZSH: Flag = valued("zsh", Value::Path, "<path>", "Use this Zsh executable");
const BASH: Flag = valued("bash", Value::Path, "<path>", "Use this Bash executable");
const ROOT: Flag = valued(
    "root",
    Value::Path,
    "<dir>",
    "Use this registry directory instead of the bundled one",
);
const PARAM: Flag = valued(
    "param",
    Value::Text,
    "<name=value>",
    "Set a workflow parameter",
)
.short('p');
const DIR: Flag = valued("dir", Value::Path, "<dir>", "Use this directory");
const KIND: Flag = valued(
    "kind",
    Value::Text,
    "<kind>",
    "completer, widget or diagnostics (detected when left out)",
);
const FORCE: Flag = switch("force", "Replace an existing entry");
const DRAFT: Flag = valued("draft", Value::Text, "<text>", "Command kept as the draft");
const CONTEXT: Flag = valued("context", Value::Text, "<text>", "Short label for the work");
const RECENT: Flag = valued(
    "recent",
    Value::Text,
    "<n>",
    "Number of recent commands to pin",
);

/// Options of `zdeck` without a command.
const SESSION_FLAGS: &[Flag] = &[
    switch("login", "Start the shell as a login shell").short('l'),
    switch("private", "Skip saved history and recent output"),
    switch("native", "Run the plain shell with no zdeck hooks"),
    valued(
        "theme",
        Value::Theme,
        "<name|path>",
        "Use a built-in theme or a theme file",
    ),
    SHELL,
    ZSH,
    BASH,
    CONFIG,
    switch("version", "Print the version").short('V'),
    switch("help", "Print help").short('h'),
];

const DAILY: &[Sub] = &[
    Sub {
        name: "status",
        about: "Show the startup file, integration state and conflicts",
        ..SUB
    },
    Sub {
        name: "preview",
        about: "Print the startup block without changing anything",
        ..SUB
    },
    Sub {
        name: "enable",
        about: "Add or refresh the startup block",
        ..SUB
    },
    Sub {
        name: "disable",
        about: "Remove the startup block",
        ..SUB
    },
    Sub {
        name: "pause",
        about: "Skip daily startup without editing the startup file",
        ..SUB
    },
    Sub {
        name: "resume",
        about: "Undo pause",
        ..SUB
    },
    Sub {
        name: "restore",
        about: "Replace the startup file with the newest backup",
        flags: &[switch("yes", "Do not ask for confirmation")],
        ..SUB
    },
];

const JOBS: &[Sub] = &[
    Sub {
        name: "run",
        args: "[--name <name>] -- <program> [args]",
        about: "Run a program in the background",
        free_text: true,
        flags: &[valued("name", Value::Text, "<name>", "Name of the job")],
        ..SUB
    },
    Sub {
        name: "list",
        about: "List background jobs",
        ..SUB
    },
    Sub {
        name: "logs",
        args: "<job>",
        about: "Show the output of a job",
        flags: &[
            switch("follow", "Keep printing new output").short('f'),
            valued("tail", Value::Text, "<n>", "Show this many lines").short('n'),
            switch("all", "Show all saved output"),
        ],
        ..SUB
    },
    Sub {
        name: "stop",
        args: "<job>",
        about: "Stop a job",
        flags: &[valued(
            "grace",
            Value::Text,
            "<seconds>",
            "Time to exit before the job is killed",
        )],
        ..SUB
    },
    Sub {
        name: "clear",
        args: "[<job>]",
        about: "Delete finished jobs and their output",
        ..SUB
    },
];

const RECOVERY: &[Sub] = &[
    Sub {
        name: "check",
        about: "Report problems in the config file",
        flags: &[JSON],
        ..SUB
    },
    Sub {
        name: "backup",
        about: "Save a copy of the config file",
        ..SUB
    },
    Sub {
        name: "restore",
        args: "[<backup>|latest]",
        about: "Replace the config file with a backup",
        choices: &[("latest", "The newest backup")],
        flags: &[YES],
        ..SUB
    },
    Sub {
        name: "migrate",
        about: "Update old settings to the current format",
        flags: &[YES],
        ..SUB
    },
];

const HISTORY: &[Sub] = &[
    Sub {
        name: "status",
        about: "Show what is saved and where",
        ..SUB
    },
    Sub {
        name: "clear",
        about: "Delete all saved history",
        ..SUB
    },
    Sub {
        name: "forget",
        args: "<command>",
        about: "Delete one command from the saved history",
        free_text: true,
        ..SUB
    },
];

const PLUGINS: &[Sub] = &[
    Sub {
        name: "browse",
        args: "[<name>|<search>]",
        about: "List the bundled registry or preview one entry",
        flags: &[JSON, ROOT, CONFIG],
        ..SUB
    },
    Sub {
        name: "install",
        args: "<name>",
        about: "Install a registry entry after a capability preview",
        flags: &[YES, ROOT, CONFIG],
        ..SUB
    },
    Sub {
        name: "new",
        args: "<name>",
        about: "Write a starter completer plugin",
        flags: &[
            DIR,
            valued(
                "commands",
                Value::Text,
                "<a,b>",
                "Commands the plugin completes",
            ),
            switch("force", "Overwrite an existing file"),
            CONFIG,
        ],
        ..SUB
    },
    Sub {
        name: "check",
        args: "<file>",
        about: "Typecheck a plugin and list its capabilities",
        files: true,
        flags: &[KIND, JSON, CONFIG],
        ..SUB
    },
    Sub {
        name: "editor",
        about: "Let editors resolve import zdeck in plugin folders",
        flags: &[DIR, KIND, CONFIG],
        ..SUB
    },
    Sub {
        name: "test",
        args: "<file>",
        about: "Run the test blocks of a plugin",
        files: true,
        flags: &[
            KIND,
            switch("fuzz", "Run property tests with many cases"),
            valued("fuzz-cases", Value::Text, "<n>", "Number of fuzz cases"),
            valued("fuzz-seed", Value::Text, "<n>", "Seed for the fuzz cases"),
            JSON,
            CONFIG,
        ],
        ..SUB
    },
    Sub {
        name: "try",
        args: "<file> --line <text>",
        about: "Preview the menu of a plugin with a mock host",
        files: true,
        flags: &[
            valued("line", Value::Text, "<text>", "Command line to complete"),
            valued("cursor", Value::Text, "<n>", "Cursor position in the line"),
            valued("cwd", Value::Path, "<dir>", "Directory the plugin sees"),
            valued("branch", Value::Text, "<name>", "Git branch to offer"),
            valued("remote", Value::Text, "<name>", "Git remote to offer"),
            valued("ssh-host", Value::Text, "<alias>", "SSH host to offer"),
            valued(
                "env",
                Value::Text,
                "<name=value>",
                "Environment variable to offer",
            ),
            valued(
                "file",
                Value::Text,
                "<name=path>",
                "File the plugin may read",
            ),
            JSON,
            CONFIG,
        ],
        ..SUB
    },
    Sub {
        name: "diff",
        args: "<old> <new>",
        about: "Compare the capabilities of two plugin versions",
        files: true,
        flags: &[
            switch("fail-on-added", "Fail when the new version can do more"),
            JSON,
            CONFIG,
        ],
        ..SUB
    },
    Sub {
        name: "list",
        about: "List loaded plugins",
        flags: &[JSON, CONFIG],
        ..SUB
    },
    Sub {
        name: "trust",
        args: "[list | forget <filter>]",
        about: "List or forget trust decisions for repository plugins",
        choices: &[
            ("list", "List saved trust decisions"),
            ("forget", "Forget matching trust decisions"),
        ],
        flags: &[JSON, switch("all", "Forget every decision")],
        ..SUB
    },
    Sub {
        name: "iface",
        about: "Print the Morrow plugin interface",
        ..SUB
    },
    Sub {
        name: "diagnose",
        args: "[<parser>]",
        about: "Find problems in command output from stdin",
        flags: &[
            valued(
                "command",
                Value::Text,
                "<line>",
                "Command that produced the output",
            ),
            valued(
                "exit-code",
                Value::Text,
                "<n>",
                "Exit status of that command",
            ),
            JSON,
            ROOT,
            CONFIG,
        ],
        ..SUB
    },
];

const WORKFLOW: &[Sub] = &[
    Sub {
        name: "list",
        about: "List saved workflows",
        flags: &[JSON],
        ..SUB
    },
    Sub {
        name: "show",
        args: "<name>",
        about: "Print a workflow with its parameters filled in",
        flags: &[PARAM, JSON],
        ..SUB
    },
    Sub {
        name: "fill",
        args: "<name>",
        about: "Ask for the parameters of a workflow",
        flags: &[
            PARAM,
            switch("print", "Print the finished command"),
            switch("shell", "Start zdeck with the command in the editor"),
        ],
        ..SUB
    },
    Sub {
        name: "save",
        args: "<name> <template>",
        about: "Save a command template with {parameters}",
        flags: &[
            valued(
                "param",
                Value::Text,
                "<name[=value]>",
                "Describe a parameter and its default",
            )
            .short('p'),
            valued(
                "description",
                Value::Text,
                "<text>",
                "What the workflow does",
            )
            .short('d'),
            switch("here", "Offer the workflow only in this directory"),
            valued(
                "dir",
                Value::Path,
                "<dir>",
                "Offer the workflow only in this directory",
            ),
            FORCE,
        ],
        ..SUB
    },
    Sub {
        name: "set",
        args: "<name> <param=value>...",
        about: "Change the default values of a workflow",
        ..SUB
    },
    Sub {
        name: "forget",
        args: "<name>",
        about: "Delete a workflow",
        ..SUB
    },
];

const SESSION: &[Sub] = &[
    Sub {
        name: "list",
        about: "List saved sessions",
        flags: &[JSON],
        ..SUB
    },
    Sub {
        name: "show",
        args: "<name>",
        about: "Print a session",
        flags: &[JSON],
        ..SUB
    },
    Sub {
        name: "save",
        args: "<name>",
        about: "Save the directory, draft and pins of a project",
        flags: &[DIR, DRAFT, CONTEXT, RECENT, FORCE],
        ..SUB
    },
    Sub {
        name: "update",
        args: "<name>",
        about: "Change a saved session",
        flags: &[
            DIR,
            DRAFT,
            switch("no-draft", "Remove the draft"),
            CONTEXT,
            switch("no-context", "Remove the label"),
            RECENT,
        ],
        ..SUB
    },
    Sub {
        name: "pin",
        args: "<name> <command>",
        about: "Keep a command with a session",
        free_text: true,
        ..SUB
    },
    Sub {
        name: "unpin",
        args: "<name> <command|number>",
        about: "Remove a pinned command",
        free_text: true,
        ..SUB
    },
    Sub {
        name: "note",
        args: "<name> <text>",
        about: "Add a note to a session",
        free_text: true,
        ..SUB
    },
    Sub {
        name: "unnote",
        args: "<name> <text|number>",
        about: "Remove a note",
        free_text: true,
        ..SUB
    },
    Sub {
        name: "forget",
        args: "<name>",
        about: "Delete a session",
        ..SUB
    },
    Sub {
        name: "resume",
        args: "<name> [session options]",
        about: "Start zdeck in the directory of a session",
        flags: &[switch("last", "Resume the last used session")],
        ..SUB
    },
];

const WIDGETS: &[Sub] = &[
    Sub {
        name: "check",
        args: "<file>",
        about: "Preview a status widget with sample data",
        files: true,
        ..SUB
    },
    Sub {
        name: "iface",
        about: "Print the Morrow status widget interface",
        ..SUB
    },
];

const SHELLS: &[Sub] = &[
    Sub {
        name: "bash",
        about: "Print the script for Bash",
        ..SUB
    },
    Sub {
        name: "zsh",
        about: "Print the script for Zsh",
        ..SUB
    },
    Sub {
        name: "fish",
        about: "Print the script for fish",
        ..SUB
    },
];

/// Every top-level command except `help`, in the order of `zdeck --help`.
const COMMANDS: &[Entry] = &[
    Entry {
        name: "daily",
        args: "[<command>]",
        about: "Guide or manage automatic startup in local terminals",
        subs: DAILY,
        flags: &[valued(
            "shell",
            Value::Family,
            "<bash|zsh>",
            "Manage the startup file of this shell",
        )],
        own_help: true,
        ..ENTRY
    },
    Entry {
        name: "jobs",
        args: "[<command>]",
        about: "Run and inspect background jobs",
        subs: JOBS,
        own_help: true,
        ..ENTRY
    },
    Entry {
        name: "config",
        args: "<command> [options]",
        about: "Check, back up, restore or migrate the config file",
        subs: RECOVERY,
        flags: &[CONFIG],
        ..ENTRY
    },
    Entry {
        name: "ask",
        args: "[--] <question>",
        about: "Match a request to commands with the offline model",
        free_text: true,
        ..ENTRY
    },
    Entry {
        name: "output",
        args: "clear",
        about: "Manage saved output snapshots",
        subs: &[Sub {
            name: "clear",
            about: "Delete saved output snapshots",
            ..SUB
        }],
        ..ENTRY
    },
    Entry {
        name: "history",
        args: "[<command>]",
        about: "Inspect or delete saved zdeck history",
        subs: HISTORY,
        ..ENTRY
    },
    Entry {
        name: "doctor",
        args: "[options]",
        about: "Check the environment and optional integrations",
        flags: &[JSON, SHELL, ZSH, BASH, CONFIG],
        ..ENTRY
    },
    Entry {
        name: "plugins",
        args: "<command> [options]",
        about: "Write, check, install and trust completer plugins",
        subs: PLUGINS,
        ..ENTRY
    },
    Entry {
        name: "workflow",
        alias: Some("workflows"),
        args: "[<command>] [options]",
        about: "Keep named commands with safely quoted parameters",
        subs: WORKFLOW,
        ..ENTRY
    },
    Entry {
        name: "session",
        alias: Some("sessions"),
        args: "[<command>] [options]",
        about: "Save the state of a project, then resume it",
        subs: SESSION,
        ..ENTRY
    },
    Entry {
        name: "project",
        args: "[--json]",
        about: "Show setup steps, tools, Git state and tasks of this project",
        flags: &[JSON],
        ..ENTRY
    },
    Entry {
        name: "widgets",
        args: "<command>",
        about: "Preview status widgets or print their interface",
        subs: WIDGETS,
        ..ENTRY
    },
    Entry {
        name: "setup",
        args: "[--config <path>]",
        about: "Walk through shell, appearance and history choices",
        flags: &[CONFIG],
        ..ENTRY
    },
    Entry {
        name: "settings",
        args: "[--config <path>]",
        about: "Edit themes, keys, abbreviations and the status bar",
        flags: &[CONFIG],
        ..ENTRY
    },
    Entry {
        name: "themes",
        about: "List color themes",
        ..ENTRY
    },
    Entry {
        name: "tour",
        about: "Practice the time-saving keys on sample data",
        ..ENTRY
    },
    Entry {
        name: "completions",
        args: "<bash|zsh|fish>",
        about: "Print a shell completion script for the zdeck command",
        subs: SHELLS,
        ..ENTRY
    },
    Entry {
        name: "version",
        about: "Print the version",
        ..ENTRY
    },
];

/// Description of `zdeck help`, which takes a command name.
const HELP_ABOUT: &str = "Print help for zdeck or one command";

/// Finds a command by name or alias.
fn find(name: &str) -> Option<&'static Entry> {
    COMMANDS
        .iter()
        .find(|entry| entry.name == name || entry.alias == Some(name))
}

/// A command, and perhaps one subcommand, whose help was requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Topic {
    entry: &'static Entry,
    sub: Option<&'static Sub>,
}

impl Topic {
    /// Finds the topic of `zdeck help <words>`.
    ///
    /// # Errors
    ///
    /// Returns a usage message for an unknown command or subcommand.
    pub fn named(words: &[&str]) -> Result<Self, String> {
        let (name, rest) = words.split_first().ok_or("help needs a command name")?;
        let entry = find(name).ok_or_else(|| format!("no help for unknown command '{name}'"))?;
        let sub = match rest {
            [] => None,
            [word] => Some(
                entry
                    .sub(word)
                    .ok_or_else(|| format!("no help for unknown command '{name} {word}'"))?,
            ),
            [_, extra, ..] => return Err(format!("unexpected argument '{extra}'")),
        };
        Ok(Self { entry, sub })
    }

    /// Finds the topic when a command's arguments contain `-h` or `--help`.
    ///
    /// Arguments after `--`, the value of an option and the user's own text are
    /// left alone, so `zdeck jobs run -- ls --help` still runs `ls --help`.
    #[must_use]
    pub fn requested(args: &[&str]) -> Option<Self> {
        let (name, rest) = args.split_first()?;
        let entry = find(name)?;
        let sub = rest.first().and_then(|word| entry.sub(word));
        let topic = Self { entry, sub };
        let rest = rest.get(usize::from(sub.is_some())..).unwrap_or_default();
        let free_text = sub.map_or(entry.free_text, |sub| sub.free_text);
        let searched = if free_text {
            rest.get(..1).unwrap_or_default()
        } else {
            rest
        };
        let mut previous = "";
        for &word in searched {
            let is_value = topic
                .flags()
                .any(|flag| flag.value != Value::Switch && flag.is_spelled(previous));
            if word == "--" && !is_value {
                return None;
            }
            if matches!(word, "-h" | "--help") && !is_value {
                return Some(topic);
            }
            previous = word;
        }
        None
    }

    /// Name of the command when its own module prints the help.
    #[must_use]
    pub fn own_help(&self) -> Option<&'static str> {
        self.entry.own_help.then_some(self.entry.name)
    }

    /// Options of the subcommand, then of the command.
    fn flags(&self) -> impl Iterator<Item = &'static Flag> + use<> {
        self.sub
            .map_or(&[][..], |sub| sub.flags)
            .iter()
            .chain(self.entry.flags)
    }

    /// The text printed for this topic.
    #[must_use]
    pub fn render(&self) -> String {
        let name = self.entry.name;
        let (path, args, about) = self.sub.map_or_else(
            || (name.to_owned(), self.entry.args, self.entry.about),
            |sub| (format!("{name} {}", sub.name), sub.args, sub.about),
        );
        let mut usage = format!("zdeck {path}");
        if !args.is_empty() {
            let _ = write!(usage, " {args}");
        }
        if self.sub.is_some() && self.flags().next().is_some() {
            usage.push_str(" [options]");
        }
        let mut out = format!("{about}\n\nUsage: {usage}\n");
        if self.sub.is_none() && !self.entry.subs.is_empty() {
            let rows: Vec<(String, &str)> = self
                .entry
                .subs
                .iter()
                .map(|sub| (format!("{} {}", sub.name, sub.args), sub.about))
                .collect();
            push_rows(&mut out, "Commands", &rows);
        }
        let mut rows: Vec<(String, &str)> = self
            .flags()
            .map(|flag| (flag_label(flag), flag.about))
            .collect();
        rows.push(("-h, --help".to_owned(), "Print this help"));
        push_rows(&mut out, "Options", &rows);
        if self.sub.is_none() && self.entry.subs.iter().any(|sub| !sub.flags.is_empty()) {
            let _ = writeln!(
                out,
                "\nRun `zdeck {name} <command> --help` for the options of one command."
            );
        }
        out
    }
}

/// `-n, --tail <n>`, indented so that long spellings line up.
fn flag_label(flag: &Flag) -> String {
    let short = flag
        .short
        .map_or_else(|| "    ".to_owned(), |short| format!("-{short}, "));
    format!("{short}--{} {}", flag.long, flag.hint)
        .trim_end()
        .to_owned()
}

/// Appends a titled two-column list.
fn push_rows(out: &mut String, title: &str, rows: &[(String, &str)]) {
    let width = rows
        .iter()
        .map(|(label, _)| label.trim_end().len())
        .max()
        .unwrap_or_default();
    let _ = writeln!(out, "\n{title}:");
    for (label, about) in rows {
        let _ = writeln!(out, "  {:<width$}  {about}", label.trim_end());
    }
}

/// Prints the completion script for `shell`.
pub fn run(shell: CompletionShell) -> ExitCode {
    crate::report::write(&script(shell))
}

/// The completion script for `shell`.
#[must_use]
pub fn script(shell: CompletionShell) -> String {
    match shell {
        CompletionShell::Bash => bash_script(),
        CompletionShell::Zsh => zsh_script(),
        CompletionShell::Fish => fish_script(),
    }
}

/// What can be completed at one place on the command line.
struct Place {
    /// `case` pattern for the first two words after `zdeck`.
    pattern: String,
    /// Words offered for a positional argument.
    choices: Vec<Choice>,
    /// Options offered for a word that starts with a dash.
    flags: Vec<&'static Flag>,
    /// Whether a positional argument is a file.
    files: bool,
}

/// Command names offered for the first word, `help` included.
fn command_choices() -> Vec<Choice> {
    COMMANDS
        .iter()
        .map(|entry| (entry.name, entry.about))
        .chain([("help", HELP_ABOUT)])
        .collect()
}

/// Every place, most specific first. Patterns match `"$first $second"`, where a
/// word that is not there yet is empty.
fn places() -> Vec<Place> {
    let mut out = Vec::new();
    for entry in COMMANDS {
        for sub in entry.subs {
            out.push(Place {
                pattern: format!("'{} {}'", entry.name, sub.name),
                choices: sub.choices.to_vec(),
                flags: sub.flags.iter().chain(entry.flags).collect(),
                files: sub.files,
            });
        }
        let name = entry.name;
        out.push(Place {
            // An option may come before the subcommand; any other word means that
            // the subcommand is unknown and nothing useful can follow.
            pattern: if entry.subs.is_empty() {
                format!("'{name} '*")
            } else {
                format!("'{name} '|'{name} -'*")
            },
            choices: entry.subs.iter().map(|sub| (sub.name, sub.about)).collect(),
            flags: entry.flags.iter().collect(),
            files: false,
        });
    }
    out.push(Place {
        pattern: "'help '".to_owned(),
        choices: COMMANDS.iter().map(|e| (e.name, e.about)).collect(),
        flags: Vec::new(),
        files: false,
    });
    out.push(Place {
        pattern: "' '".to_owned(),
        choices: command_choices(),
        flags: SESSION_FLAGS.iter().collect(),
        files: false,
    });
    out.push(Place {
        pattern: "-*".to_owned(),
        choices: Vec::new(),
        flags: SESSION_FLAGS.iter().collect(),
        files: false,
    });
    out
}

/// Theme names for `--theme`, in the order of `zdeck themes`.
fn theme_names() -> Vec<&'static str> {
    ["auto", "omarchy"]
        .into_iter()
        .chain(zdeck_tui::Theme::available_presets().iter().copied())
        .collect()
}

/// `--config:path` for every spelling of every option that takes a value.
fn value_tags(flags: &[&'static Flag]) -> Vec<String> {
    flags
        .iter()
        .filter_map(|flag| flag.value.tag().map(|tag| (flag, tag)))
        .flat_map(|(flag, tag)| flag.spellings().map(move |word| format!("{word}:{tag}")))
        .collect()
}

fn bash_script() -> String {
    let mut cases = String::new();
    for place in places() {
        let choices: Vec<&str> = place.choices.iter().map(|(name, _)| *name).collect();
        let flags: Vec<String> = place.flags.iter().flat_map(|f| f.spellings()).collect();
        let _ = writeln!(cases, "    {})", place.pattern);
        for (variable, words) in [
            ("choices", choices.join(" ")),
            ("flags", flags.join(" ")),
            ("takes", value_tags(&place.flags).join(" ")),
            ("files", if place.files { "1" } else { "" }.to_owned()),
        ] {
            if !words.is_empty() {
                let _ = writeln!(cases, "      {variable}='{words}'");
            }
        }
        cases.push_str("      ;;\n");
    }
    BASH_TEMPLATE
        .replace("@CASES@", cases.trim_end())
        .replace("@THEMES@", &theme_names().join(" "))
}

/// Bash 3.2 has neither `compopt` nor `mapfile`. It also splits `--theme=nord`
/// into three words, because `=` is one of its completion word breaks.
const BASH_TEMPLATE: &str = r#"# Bash completion for zdeck, written by `zdeck completions bash`.

_zdeck() {
  local IFS=$' \t\n'
  local cur=${COMP_WORDS[COMP_CWORD]}
  local prev='' first='' second='' prefix='' i
  local choices='' flags='' takes='' files=''
  COMPREPLY=()

  if [ "$COMP_CWORD" -gt 0 ]; then
    prev=${COMP_WORDS[COMP_CWORD-1]}
  fi
  if [ "$COMP_CWORD" -gt 1 ]; then
    first=${COMP_WORDS[1]}
  fi
  if [ "$COMP_CWORD" -gt 2 ]; then
    second=${COMP_WORDS[2]}
  fi
  if [ "$cur" = '=' ]; then
    cur=''
  elif [ "$prev" = '=' ] && [ "$COMP_CWORD" -gt 2 ]; then
    prev=${COMP_WORDS[COMP_CWORD-2]}
  else
    case "$cur" in
      --*=*)
        prev=${cur%%=*}
        prefix="$prev="
        cur=${cur#*=}
        ;;
    esac
  fi

  # Words after -- belong to another program.
  for ((i = 1; i < COMP_CWORD; i++)); do
    if [ "${COMP_WORDS[i]}" = '--' ]; then
      return 0
    fi
  done

  case "$first $second" in
@CASES@
  esac

  # Without a reply, readline completes file names.
  case " $takes " in
    *" $prev:path "* | *" $prev:text "*)
      return 0
      ;;
    *" $prev:theme "*)
      choices='@THEMES@'
      flags=''
      ;;
    *" $prev:shell "*)
      choices='auto zsh bash'
      flags=''
      ;;
    *" $prev:family "*)
      choices='bash zsh'
      flags=''
      ;;
  esac

  case "$cur" in
    -*)
      choices=$flags
      ;;
    *)
      if [ -z "$choices$files" ]; then
        choices=$flags
      fi
      ;;
  esac
  if [ -n "$choices" ]; then
    COMPREPLY=($(compgen -P "$prefix" -W "$choices" -- "$cur"))
  fi
  return 0
}

complete -o default -F _zdeck zdeck
"#;

/// `'name:description'` entries for `_describe`.
fn zsh_entries<'a>(rows: impl Iterator<Item = (String, &'a str)>) -> String {
    let mut out = String::new();
    for (name, about) in rows {
        let _ = write!(out, "\n        '{name}:{about}'");
    }
    out
}

fn zsh_script() -> String {
    let mut cases = String::new();
    for place in places() {
        let _ = writeln!(cases, "    ({})", place.pattern);
        let choices = zsh_entries(
            place
                .choices
                .iter()
                .map(|(name, about)| ((*name).to_owned(), *about)),
        );
        let flags = zsh_entries(
            place
                .flags
                .iter()
                .flat_map(|flag| flag.spellings().map(|word| (word, flag.about))),
        );
        for (variable, entries) in [("choices", choices), ("flags", flags)] {
            if !entries.is_empty() {
                let _ = writeln!(cases, "      {variable}=({entries}\n      )");
            }
        }
        let takes = value_tags(&place.flags);
        if !takes.is_empty() {
            let _ = writeln!(cases, "      takes=({})", takes.join(" "));
        }
        if place.files {
            cases.push_str("      files=1\n");
        }
        cases.push_str("      ;;\n");
    }
    ZSH_TEMPLATE
        .replace("@CASES@", cases.trim_end())
        .replace("@THEMES@", &theme_names().join(" "))
}

/// Works both as an autoloaded `_zdeck` file on `fpath` and when sourced after
/// `compinit`.
const ZSH_TEMPLATE: &str = r#"#compdef zdeck
# Zsh completion for zdeck, written by `zdeck completions zsh`.

_zdeck() {
  local first second previous word kind ret=1
  local -i files=0
  local -a choices flags takes themes
  themes=(@THEMES@)

  (( CURRENT > 2 )) && first=${words[2]}
  (( CURRENT > 3 )) && second=${words[3]}
  previous=${words[CURRENT-1]}
  if [[ $PREFIX == --*=* ]]; then
    previous=${PREFIX%%=*}
    compset -P 1 '*='
  fi

  # Words after -- belong to another program.
  for word in "${(@)words[2,CURRENT-1]}"; do
    if [[ $word == -- ]]; then
      _files
      return
    fi
  done

  case "$first $second" in
@CASES@
  esac

  for kind in path theme shell family text; do
    (( ${takes[(Ie)$previous:$kind]} )) && break
    kind=''
  done
  case $kind in
    (path)
      _files
      return
      ;;
    (theme)
      compadd -- $themes && ret=0
      _files && ret=0
      return ret
      ;;
    (shell)
      compadd -- auto zsh bash && ret=0
      _files && ret=0
      return ret
      ;;
    (family)
      compadd -- bash zsh
      return
      ;;
    (text)
      _message 'value'
      return
      ;;
  esac

  if [[ $PREFIX != -* ]]; then
    if (( $#choices )); then
      _describe 'command' choices
      return
    elif (( files )); then
      _files
      return
    fi
  fi
  (( $#flags )) && _describe -o 'option' flags
}

if [[ ${funcstack[1]} == _zdeck ]]; then
  _zdeck "$@"
elif (( ${+functions[compdef]} )); then
  compdef _zdeck zdeck
fi
"#;

fn fish_script() -> String {
    let mut out = FISH_HEADER.to_owned();
    let mut words = |condition: &str, choices: &mut dyn Iterator<Item = Choice>| {
        for (name, about) in choices {
            let _ = writeln!(
                out,
                "complete -c zdeck -n '{condition}' -a {name} -d '{about}'"
            );
        }
    };
    words("__zdeck_first", &mut command_choices().into_iter());
    words(
        "__zdeck_needs help",
        &mut COMMANDS.iter().map(|entry| (entry.name, entry.about)),
    );
    for entry in COMMANDS {
        words(
            &format!("__zdeck_needs {}", entry.name),
            &mut entry.subs.iter().map(|sub| (sub.name, sub.about)),
        );
        for sub in entry.subs {
            words(
                &format!("__zdeck_at {} {}", entry.name, sub.name),
                &mut sub.choices.iter().copied(),
            );
        }
    }
    let themes = theme_names().join(" ");
    let mut flags = |condition: &str, flags: &[Flag]| {
        for flag in flags {
            let _ = write!(out, "complete -c zdeck -n '{condition}'");
            if let Some(short) = flag.short {
                let _ = write!(out, " -s {short}");
            }
            let _ = write!(out, " -l {}", flag.long);
            match flag.value {
                Value::Switch => {}
                Value::Path => out.push_str(" -r -F"),
                Value::Theme => {
                    let _ = write!(out, " -r -F -a '{themes}'");
                }
                Value::Shell => out.push_str(" -r -F -a 'auto zsh bash'"),
                Value::Family => out.push_str(" -x -a 'bash zsh'"),
                Value::Text => out.push_str(" -x"),
            }
            let _ = writeln!(out, " -d '{}'", flag.about);
        }
    };
    flags("__zdeck_top", SESSION_FLAGS);
    for entry in COMMANDS {
        flags(&format!("__zdeck_at {}", entry.name), entry.flags);
        for sub in entry.subs {
            flags(
                &format!("__zdeck_at {} {}", entry.name, sub.name),
                sub.flags,
            );
        }
    }
    for entry in COMMANDS {
        for sub in entry.subs.iter().filter(|sub| sub.files) {
            let _ = writeln!(
                out,
                "complete -c zdeck -n '__zdeck_at {} {}' -F",
                entry.name, sub.name
            );
        }
    }
    out
}

const FISH_HEADER: &str = r#"# fish completion for zdeck, written by `zdeck completions fish`.

# No word after zdeck yet.
function __zdeck_first
    test (count (commandline -opc)) -lt 2
end

# No command yet; options may be there.
function __zdeck_top
    set -l tokens (commandline -opc)
    test (count $tokens) -lt 2
    or string match -q -- '-*' $tokens[2]
end

# The given command is there, but not its subcommand.
function __zdeck_needs
    set -l tokens (commandline -opc)
    test (count $tokens) -ge 2
    and test "$tokens[2]" = "$argv[1]"
    and begin
        test (count $tokens) -eq 2
        or string match -q -- '-*' $tokens[3]
    end
end

# The words after zdeck start with the given ones.
function __zdeck_at
    set -l tokens (commandline -opc)
    set -e tokens[1]
    test (count $tokens) -ge (count $argv)
    or return 1
    for i in (seq (count $argv))
        test "$tokens[$i]" = "$argv[$i]"
        or return 1
    end
end

complete -c zdeck -f
"#;

/// Command lines for every subcommand and option, for checking the table against
/// the argument parser. Each group holds one option after each fixed word the
/// subcommand takes; at least one line of a group must parse.
#[cfg(test)]
pub fn sample_lines() -> Vec<Vec<Vec<String>>> {
    let mut out = Vec::new();
    for entry in COMMANDS {
        let mut starts = vec![(vec![vec![entry.name.to_owned()]], entry.flags.to_vec())];
        if !entry.subs.is_empty() {
            starts.clear();
        }
        for sub in entry.subs {
            let mut line = vec![entry.name.to_owned(), sub.name.to_owned()];
            let lines = if sub.choices.is_empty() {
                // `name` stands in for each required argument.
                let required = sub.args.split(' ').take_while(|arg| arg.starts_with('<'));
                line.extend(required.map(|_| "name".to_owned()));
                vec![line]
            } else {
                let with = |(word, _): &Choice| [line.clone(), vec![(*word).to_owned()]].concat();
                sub.choices.iter().map(with).collect()
            };
            starts.push((lines, [sub.flags, entry.flags].concat()));
        }
        for (lines, flags) in starts {
            out.push(lines.clone());
            for flag in flags {
                for spelling in flag.spellings() {
                    let mut option = vec![spelling];
                    if flag.value != Value::Switch {
                        option.push("1".to_owned());
                    }
                    let with = |line: &Vec<String>| [line.clone(), option.clone()].concat();
                    out.push(lines.iter().map(with).collect());
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_flag() -> impl Iterator<Item = &'static Flag> {
        COMMANDS
            .iter()
            .flat_map(|entry| {
                entry
                    .flags
                    .iter()
                    .chain(entry.subs.iter().flat_map(|sub| sub.flags))
            })
            .chain(SESSION_FLAGS)
    }

    #[test]
    fn descriptions_are_safe_inside_the_generated_scripts() {
        let abouts = command_choices()
            .into_iter()
            .chain(COMMANDS.iter().flat_map(|entry| {
                entry.subs.iter().flat_map(|sub| {
                    std::iter::once((sub.name, sub.about)).chain(sub.choices.iter().copied())
                })
            }))
            .map(|(_, about)| about)
            .chain(every_flag().map(|flag| flag.about));
        for about in abouts {
            assert_ne!(about, "");
            assert!(
                !about.contains(['\'', '"', ':', '[', ']', '`', '$', '\\', '\n']),
                "{about}"
            );
        }
        for theme in theme_names() {
            assert!(
                theme
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '-'),
                "{theme}"
            );
        }
    }

    #[test]
    fn scripts_cover_every_command_and_option() {
        for shell in [
            CompletionShell::Bash,
            CompletionShell::Zsh,
            CompletionShell::Fish,
        ] {
            let text = script(shell);
            for slot in ["@CASES@", "@THEMES@"] {
                assert!(!text.contains(slot), "{shell:?} has an unfilled template");
            }
            for entry in COMMANDS {
                assert!(text.contains(entry.name), "{shell:?}: {}", entry.name);
                for sub in entry.subs {
                    assert!(text.contains(sub.name), "{shell:?}: {}", sub.name);
                }
            }
            for flag in every_flag() {
                assert!(text.contains(flag.long), "{shell:?}: {}", flag.long);
            }
            assert!(text.contains("tokyo-night"), "{shell:?}");
        }
    }

    #[test]
    fn help_is_found_only_among_zdecks_own_arguments() {
        let path = |args: &[&str]| {
            Topic::requested(args).map(|topic| (topic.entry.name, topic.sub.map(|sub| sub.name)))
        };
        assert_eq!(path(&["doctor", "--help"]), Some(("doctor", None)));
        assert_eq!(path(&["doctor", "--json", "-h"]), Some(("doctor", None)));
        assert_eq!(path(&["sessions", "-h"]), Some(("session", None)));
        assert_eq!(
            path(&["plugins", "try", "a.mr", "--help"]),
            Some(("plugins", Some("try")))
        );
        assert_eq!(
            path(&["history", "forget", "--help"]),
            Some(("history", Some("forget")))
        );
        // The value of an option, the user's own text and another program's arguments.
        assert_eq!(path(&["plugins", "try", "--line", "--help"]), None);
        assert_eq!(path(&["session", "note", "bug", "--help"]), None);
        assert_eq!(path(&["jobs", "run", "--", "ls", "--help"]), None);
        assert_eq!(path(&["jobs", "run", "ls", "--help"]), None);
        assert_eq!(path(&["ask", "what does", "--help"]), None);
        assert_eq!(path(&["ask", "--", "--help"]), None);
        assert_eq!(path(&["ask", "--help"]), Some(("ask", None)));
        assert_eq!(path(&["--login", "--help"]), None);
        assert_eq!(path(&["doctor"]), None);
        assert_eq!(path(&[]), None);
    }

    #[test]
    fn help_text_lists_commands_and_options() {
        let text = Topic::named(&["plugins"]).unwrap().render();
        assert!(text.contains("Usage: zdeck plugins <command> [options]\n"));
        assert!(text.contains("  try <file> --line <text>"), "{text}");
        assert!(text.contains("zdeck plugins <command> --help"), "{text}");

        let text = Topic::named(&["jobs", "logs"]).unwrap().render();
        assert!(text.contains("Usage: zdeck jobs logs <job> [options]\n"));
        assert!(text.contains("  -n, --tail <n>"), "{text}");
        assert!(text.contains("      --all "), "{text}");

        assert!(Topic::named(&["nope"]).is_err());
        assert!(Topic::named(&["plugins", "nope"]).is_err());
        assert!(Topic::named(&["plugins", "try", "x"]).is_err());
        assert!(Topic::named(&[]).is_err());
    }
}
