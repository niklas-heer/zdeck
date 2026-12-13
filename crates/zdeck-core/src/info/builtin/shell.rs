//! Built-in specs for shell builtins and core file utilities.

use crate::info::spec::{CommandSpec, FlagSpec};

/// `cd` builtin.
pub static CD: CommandSpec = CommandSpec::new("cd", "Change the current working directory")
    .args("[<dir> | - | ~]")
    .flags(&[
        FlagSpec::short("-P", "Resolve symlinks to the physical directory"),
        FlagSpec::short("-L", "Follow symlinks logically (default)"),
    ])
    .examples(&["cd -", "cd ~/Projects"]);

/// `export` builtin.
pub static EXPORT: CommandSpec =
    CommandSpec::new("export", "Mark variables for export to child processes")
        .args("<NAME>[=<value>]...")
        .flags(&[FlagSpec::short("-p", "List all exported variables")])
        .examples(&[
            "export RUST_LOG=debug",
            "export PATH=\"$HOME/.local/bin:$PATH\"",
        ]);

/// `chmod`.
pub static CHMOD: CommandSpec = CommandSpec::new("chmod", "Change file mode bits")
    .args("<mode> <file>...")
    .flags(&[
        FlagSpec::both(
            "-R",
            "--recursive",
            "Change files and directories recursively",
        ),
        FlagSpec::both("-v", "--verbose", "Report every file processed"),
        FlagSpec::long("--reference", "Copy the mode of <file>").arg("<file>"),
    ])
    .examples(&[
        "chmod +x script.sh",
        "chmod -R u=rwX,go=rX public/",
        "chmod 600 ~/.ssh/id_ed25519",
    ]);

/// `ln`.
pub static LN: CommandSpec = CommandSpec::new("ln", "Create links between files")
    .args("<target> <link-name>")
    .flags(&[
        FlagSpec::both(
            "-s",
            "--symbolic",
            "Create a symbolic link instead of a hard link",
        ),
        FlagSpec::both("-f", "--force", "Remove an existing destination file"),
        FlagSpec::both(
            "-n",
            "--no-dereference",
            "Treat a symlink to a dir as a file",
        ),
        FlagSpec::both("-r", "--relative", "Create a link relative to its location"),
        FlagSpec::both("-v", "--verbose", "Print the name of each linked file"),
    ])
    .examples(&[
        "ln -sf ~/dotfiles/zshrc ~/.zshrc",
        "ln -sr target/release/zdeck bin/",
    ]);

/// Concise one-line summaries for common Zsh and Bash shell builtins.
pub static BUILTIN_SUMMARIES: &[(&str, &str)] = &[
    ("alias", "Define or list command aliases"),
    ("autoload", "Mark a Zsh function for lazy loading"),
    ("bg", "Resume suspended jobs in the background"),
    ("bind", "Display or set Bash Readline key bindings"),
    ("bindkey", "Display or set Zsh line-editor key bindings"),
    ("builtin", "Run a shell builtin, bypassing functions"),
    ("command", "Run an external command, bypassing functions"),
    ("compdef", "Bind a Zsh completion function to a command"),
    ("declare", "Declare variables and give them attributes"),
    ("dirs", "Display the directory stack"),
    ("disown", "Remove jobs from the shell job table"),
    ("echo", "Print arguments separated by spaces"),
    ("emulate", "Temporarily set Zsh shell emulation mode"),
    ("enable", "Enable or disable shell builtins"),
    ("eval", "Execute arguments as a shell command"),
    ("exec", "Replace the shell with a command or redirect FDs"),
    ("exit", "Exit the shell with an optional status code"),
    ("fc", "List, edit, or re-run commands from history"),
    (
        "fg",
        "Bring a background or suspended job to the foreground",
    ),
    ("getopts", "Parse positional option flags in a script"),
    ("hash", "Inspect or modify the shell command hash table"),
    ("help", "Display help for Bash builtin commands"),
    ("history", "Display or manipulate the command history list"),
    ("jobs", "List active background and suspended jobs"),
    ("kill", "Send a signal to a process or job"),
    ("local", "Declare variables local to the current function"),
    ("popd", "Pop the top directory off the directory stack"),
    ("print", "Print arguments with Zsh formatting options"),
    (
        "printf",
        "Format and print data according to a format string",
    ),
    ("pushd", "Push a directory onto the directory stack and cd"),
    ("pwd", "Print the current working directory"),
    ("read", "Read a line from standard input into variables"),
    ("readonly", "Mark variables as read-only"),
    ("rehash", "Rebuild the Zsh command hash table from PATH"),
    ("return", "Return from a shell function or sourced script"),
    (
        "set",
        "Set or unset shell options and positional parameters",
    ),
    ("setopt", "Enable Zsh shell options"),
    ("shift", "Shift positional parameters to the left"),
    ("shopt", "Toggle Bash shell behavior options"),
    (
        "source",
        "Execute commands from a file in the current shell",
    ),
    ("trap", "Run a command when the shell receives a signal"),
    ("type", "Show how a command name would be interpreted"),
    ("typeset", "Declare variables and set their attributes"),
    ("ulimit", "Get or set shell resource limits"),
    ("umask", "Display or set the default file-creation mask"),
    ("unalias", "Remove alias definitions"),
    ("unfunction", "Remove Zsh function definitions"),
    ("unset", "Remove variables or functions from the shell"),
    ("unsetopt", "Disable Zsh shell options"),
    ("wait", "Wait for background jobs to finish"),
    ("whence", "Show how Zsh resolves each command name"),
    ("which", "Show the full definition or path of commands"),
    ("zstyle", "Configure Zsh completion and module styles"),
];

/// Returns a short one-line summary for a common Zsh/Bash builtin.
#[must_use]
pub fn builtin_summary(name: &str) -> Option<&'static str> {
    BUILTIN_SUMMARIES
        .iter()
        .find_map(|(builtin, summary)| (*builtin == name).then_some(*summary))
}
