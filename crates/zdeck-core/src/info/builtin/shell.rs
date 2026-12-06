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
    .examples(&["chmod +x script.sh", "chmod -R u=rwX,go=rX public/"]);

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
