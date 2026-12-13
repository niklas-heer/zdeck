//! Static command specification types used by the built-in knowledge base.
//!
//! Specs are plain `&'static` data built with `const` builder methods so the
//! whole knowledge base lives in read-only memory and needs no I/O or
//! allocation to consult.

/// A single command-line flag (option) of a command or subcommand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlagSpec {
    /// Short spelling such as `"-b"`, if any.
    pub short: Option<&'static str>,
    /// Long spelling such as `"--all-targets"`, if any.
    pub long: Option<&'static str>,
    /// Placeholder for the flag's value such as `"<branch>"`, if it takes one.
    pub arg: Option<&'static str>,
    /// One-line description of what the flag does.
    pub description: &'static str,
    /// Whether the flag may meaningfully be passed more than once.
    pub repeatable: bool,
}

impl FlagSpec {
    /// Creates a flag that only has a short spelling.
    #[must_use]
    pub const fn short(short: &'static str, description: &'static str) -> Self {
        Self {
            short: Some(short),
            long: None,
            arg: None,
            description,
            repeatable: false,
        }
    }

    /// Creates a flag that only has a long spelling.
    #[must_use]
    pub const fn long(long: &'static str, description: &'static str) -> Self {
        Self {
            short: None,
            long: Some(long),
            arg: None,
            description,
            repeatable: false,
        }
    }

    /// Creates a flag with both a short and a long spelling.
    #[must_use]
    pub const fn both(short: &'static str, long: &'static str, description: &'static str) -> Self {
        Self {
            short: Some(short),
            long: Some(long),
            arg: None,
            description,
            repeatable: false,
        }
    }

    /// Marks the flag as taking a value described by `arg` (for example `"<branch>"`).
    #[must_use]
    pub const fn arg(mut self, arg: &'static str) -> Self {
        self.arg = Some(arg);
        self
    }

    /// Marks the flag as repeatable across the same command invocation.
    #[must_use]
    pub const fn repeatable(mut self) -> Self {
        self.repeatable = true;
        self
    }

    /// Returns whether `token` spells this flag exactly (`-b`, `--all`).
    #[must_use]
    pub fn matches(&self, token: &str) -> bool {
        self.short == Some(token) || self.long == Some(token)
    }

    /// Returns whether this flag consumes the following word as its value.
    #[must_use]
    pub const fn takes_value(&self) -> bool {
        self.arg.is_some()
    }

    /// Formats the flag as a single help line, for example
    /// `"-n, --line-number — Show line numbers"` or
    /// `"-b <new-branch> — Create and switch to a new branch"`.
    #[must_use]
    pub fn help_line(&self) -> String {
        let mut line = String::new();
        if let Some(short) = self.short {
            line.push_str(short);
        }
        if let Some(long) = self.long {
            if !line.is_empty() {
                line.push_str(", ");
            }
            line.push_str(long);
        }
        if let Some(arg) = self.arg {
            line.push(' ');
            line.push_str(arg);
        }
        line.push_str(" — ");
        line.push_str(self.description);
        line
    }
}

/// A command or subcommand with its flags, positional arguments, nested
/// subcommands, and usage examples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandSpec {
    /// Word that invokes this command or subcommand (for example `"checkout"`).
    pub name: &'static str,
    /// Alternative spellings that resolve to this spec (for example `"co"`).
    pub aliases: &'static [&'static str],
    /// One-line summary of what the command does.
    pub summary: &'static str,
    /// Expected positional arguments, for example `"<branch | path>"`.
    pub args: Option<&'static str>,
    /// Flags accepted at this level.
    pub flags: &'static [FlagSpec],
    /// Whether `flags` are also accepted after nested subcommands.
    pub inherit_flags: bool,
    /// Nested subcommands.
    pub subcommands: &'static [Self],
    /// Concise real-world usage examples.
    pub examples: &'static [&'static str],
}

impl CommandSpec {
    /// Creates a spec with a name and summary and no other details.
    #[must_use]
    pub const fn new(name: &'static str, summary: &'static str) -> Self {
        Self {
            name,
            aliases: &[],
            summary,
            args: None,
            flags: &[],
            inherit_flags: false,
            subcommands: &[],
            examples: &[],
        }
    }

    /// Sets alternative spellings.
    #[must_use]
    pub const fn aliases(mut self, aliases: &'static [&'static str]) -> Self {
        self.aliases = aliases;
        self
    }

    /// Sets the expected positional argument hint.
    #[must_use]
    pub const fn args(mut self, args: &'static str) -> Self {
        self.args = Some(args);
        self
    }

    /// Sets the accepted flags.
    #[must_use]
    pub const fn flags(mut self, flags: &'static [FlagSpec]) -> Self {
        self.flags = flags;
        self
    }

    /// Marks this spec's flags as also accepted after its subcommands.
    #[must_use]
    pub const fn inherit_flags(mut self) -> Self {
        self.inherit_flags = true;
        self
    }

    /// Sets the nested subcommands.
    #[must_use]
    pub const fn subcommands(mut self, subcommands: &'static [Self]) -> Self {
        self.subcommands = subcommands;
        self
    }

    /// Sets the usage examples.
    #[must_use]
    pub const fn examples(mut self, examples: &'static [&'static str]) -> Self {
        self.examples = examples;
        self
    }

    /// Returns whether `word` names this spec directly or through an alias.
    #[must_use]
    pub fn is_named(&self, word: &str) -> bool {
        self.name == word || self.aliases.contains(&word)
    }

    /// Finds a direct subcommand named `word` (or one of its aliases).
    #[must_use]
    pub fn subcommand(&self, word: &str) -> Option<&'static Self> {
        self.subcommands.iter().find(|sub| sub.is_named(word))
    }

    /// Finds a flag at this level spelled exactly `token`.
    #[must_use]
    pub fn flag(&self, token: &str) -> Option<&'static FlagSpec> {
        self.flags.iter().find(|flag| flag.matches(token))
    }
}
