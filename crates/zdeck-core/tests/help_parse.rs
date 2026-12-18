//! Acceptance tests for `parse_help`, the parser behind command discovery.
//!
//! Fixtures under `tests/fixtures/help/` are real `--help` captures from tools
//! installed on a development machine (clap, commander.js, GNU coreutils, git,
//! cargo, docker, kubectl, gh, systemctl, npm, go, rustup, mise, uv, fd,
//! ripgrep, pip, podman) plus hand-written samples of formats that were not
//! installed (cobra, click, docopt, Go's `flag` package, busybox, oclif, and a
//! man page with backspace overstrike). Each test checks specific items and
//! that prose, examples, and banners are not turned into items.

use std::fmt::Write as _;

use zdeck_core::info::help::{
    MAX_DESCRIPTION_BYTES, MAX_FLAGS, MAX_HELP_BYTES, MAX_POSITIONALS, MAX_SUBCOMMANDS,
};
use zdeck_core::info::{HelpFlag, HelpPositional, HelpSpec, HelpSubcommand, parse_help};

macro_rules! fixture {
    ($name:literal) => {
        parse_help(include_str!(concat!("fixtures/help/", $name, ".txt")))
    };
}

/// Every fixture, for invariants that hold across formats.
const ALL_FIXTURES: &[(&str, &str)] = &[
    ("argparse", include_str!("fixtures/help/argparse.txt")),
    ("busybox", include_str!("fixtures/help/busybox.txt")),
    ("cargo", include_str!("fixtures/help/cargo.txt")),
    ("clap_agent", include_str!("fixtures/help/clap_agent.txt")),
    ("click", include_str!("fixtures/help/click.txt")),
    ("cobra", include_str!("fixtures/help/cobra.txt")),
    (
        "commander_cursor_agent",
        include_str!("fixtures/help/commander_cursor_agent.txt"),
    ),
    ("docker", include_str!("fixtures/help/docker.txt")),
    ("docopt", include_str!("fixtures/help/docopt.txt")),
    ("fd", include_str!("fixtures/help/fd.txt")),
    ("gh", include_str!("fixtures/help/gh.txt")),
    ("git", include_str!("fixtures/help/git.txt")),
    ("gnu_ls", include_str!("fixtures/help/gnu_ls.txt")),
    ("go", include_str!("fixtures/help/go.txt")),
    ("go_flag", include_str!("fixtures/help/go_flag.txt")),
    ("kubectl", include_str!("fixtures/help/kubectl.txt")),
    (
        "man_overstrike",
        include_str!("fixtures/help/man_overstrike.txt"),
    ),
    ("mise", include_str!("fixtures/help/mise.txt")),
    ("npm", include_str!("fixtures/help/npm.txt")),
    ("oclif", include_str!("fixtures/help/oclif.txt")),
    (
        "oclif_command",
        include_str!("fixtures/help/oclif_command.txt"),
    ),
    ("pip", include_str!("fixtures/help/pip.txt")),
    ("podman", include_str!("fixtures/help/podman.txt")),
    ("rg_short", include_str!("fixtures/help/rg_short.txt")),
    ("rustup", include_str!("fixtures/help/rustup.txt")),
    ("systemctl", include_str!("fixtures/help/systemctl.txt")),
    ("uv", include_str!("fixtures/help/uv.txt")),
];

fn sub<'a>(spec: &'a HelpSpec, name: &str) -> Option<&'a HelpSubcommand> {
    spec.subcommands.iter().find(|s| s.name == name)
}

fn has_sub(spec: &HelpSpec, name: &str) -> bool {
    spec.subcommands.iter().any(|s| s.name == name)
}

fn names(spec: &HelpSpec) -> Vec<&str> {
    spec.subcommands.iter().map(|s| s.name.as_str()).collect()
}

fn long<'a>(spec: &'a HelpSpec, spelling: &str) -> Option<&'a HelpFlag> {
    spec.flags
        .iter()
        .find(|f| f.long.as_deref() == Some(spelling))
}

fn short<'a>(spec: &'a HelpSpec, spelling: &str) -> Option<&'a HelpFlag> {
    spec.flags
        .iter()
        .find(|f| f.short.as_deref() == Some(spelling))
}

fn desc(sub: &HelpSubcommand) -> &str {
    sub.description.as_deref().unwrap_or("")
}

fn flag_desc(flag: &HelpFlag) -> &str {
    flag.description.as_deref().unwrap_or("")
}

fn positional(
    name: &str,
    optional: bool,
    repeatable: bool,
    description: Option<&str>,
) -> HelpPositional {
    HelpPositional {
        name: name.to_owned(),
        description: description.map(str::to_owned),
        optional,
        repeatable,
    }
}

fn assert_flag(
    flag: &HelpFlag,
    short: Option<&str>,
    long: Option<&str>,
    arg: Option<&str>,
    optional: bool,
) {
    assert_eq!(flag.short.as_deref(), short, "{flag:?}");
    assert_eq!(flag.long.as_deref(), long, "{flag:?}");
    assert_eq!(flag.arg.as_deref(), arg, "{flag:?}");
    assert_eq!(flag.arg_optional, optional, "{flag:?}");
}

// ---------------------------------------------------------------------------
// Real captures
// ---------------------------------------------------------------------------

#[test]
fn clap_long_help_with_descriptions_on_following_lines() {
    let spec = fixture!("clap_agent");
    assert_eq!(spec.summary.as_deref(), Some("Grok Build TUI"));
    assert_eq!(
        spec.usage.as_deref(),
        Some("agent [OPTIONS] [PROMPT]... [COMMAND]")
    );
    assert_eq!(spec.subcommands.len(), 35);
    assert_eq!(spec.flags.len(), 46);

    assert_eq!(
        sub(&spec, "agent-host").expect("agent-host").aliases,
        ["ah"]
    );
    assert_eq!(
        desc(sub(&spec, "agent-host").expect("agent-host")),
        "Run or inspect the agent-host daemon"
    );
    assert_eq!(sub(&spec, "version").expect("version").aliases, ["v"]);
    assert_eq!(sub(&spec, "du").expect("du").aliases, ["disk-usage"]);
    assert_eq!(
        desc(sub(&spec, "mcp").expect("mcp")),
        "Manage MCP server configurations"
    );
    assert!(
        sub(&spec, "help").expect("help").description.is_some(),
        "help is a real subcommand"
    );

    assert_flag(
        long(&spec, "--model").expect("--model"),
        Some("-m"),
        Some("--model"),
        Some("<MODEL>"),
        false,
    );
    assert_eq!(
        flag_desc(long(&spec, "--model").expect("--model")),
        "Model ID to use"
    );
    assert_flag(
        long(&spec, "--resume").expect("--resume"),
        Some("-r"),
        Some("--resume"),
        Some("<SESSION_ID_OR_TITLE>"),
        true,
    );
    assert_flag(
        long(&spec, "--single").expect("--single"),
        Some("-p"),
        Some("--single"),
        Some("<PROMPT>"),
        true,
    );
    assert_eq!(
        flag_desc(long(&spec, "--single").expect("--single")),
        "Single-turn prompt."
    );
    assert_flag(
        long(&spec, "--always-approve").expect("--always-approve"),
        None,
        Some("--always-approve"),
        None,
        false,
    );
    // clap notes are dropped, except the default value.
    assert_eq!(
        flag_desc(long(&spec, "--reasoning-effort").expect("--reasoning-effort")),
        "Reasoning effort for reasoning models"
    );
    assert_eq!(
        flag_desc(long(&spec, "--output-format").expect("--output-format")),
        "Output format for headless mode [default: plain]"
    );
    assert!(!flag_desc(long(&spec, "--sandbox").expect("--sandbox")).contains("[env:"));

    assert_eq!(
        spec.positionals,
        [positional(
            "PROMPT",
            true,
            true,
            Some("Initial prompt for the interactive session")
        )]
    );
    for header in ["Options", "Commands", "Arguments", "Usage"] {
        assert!(!has_sub(&spec, header));
    }
}

#[test]
fn commander_with_wrapped_descriptions() {
    let spec = fixture!("commander_cursor_agent");
    assert_eq!(spec.summary.as_deref(), Some("Start the Cursor Agent"));
    assert_eq!(
        spec.usage.as_deref(),
        Some("cursor-agent [options] [command] [prompt...]")
    );
    assert_eq!(spec.subcommands.len(), 20);
    assert_eq!(spec.flags.len(), 27);

    assert_eq!(sub(&spec, "status").expect("status").aliases, ["whoami"]);
    assert_eq!(
        sub(&spec, "generate-rule").expect("generate-rule").aliases,
        ["rule"]
    );
    assert_eq!(
        desc(sub(&spec, "generate-rule").expect("generate-rule")),
        "Generate a new Cursor rule with interactive prompts"
    );
    assert_eq!(
        desc(sub(&spec, "worker").expect("worker"))
            .split_whitespace()
            .next(),
        Some("Run")
    );
    assert!(desc(sub(&spec, "worker").expect("worker")).ends_with("on this machine."));
    assert_eq!(
        desc(sub(&spec, "login").expect("login")),
        "Authenticate with Cursor."
    );
    assert!(!has_sub(&spec, "options") && !has_sub(&spec, "prompt"));

    assert_flag(
        long(&spec, "--api-key").expect("--api-key"),
        None,
        Some("--api-key"),
        Some("<key>"),
        false,
    );
    assert_eq!(
        flag_desc(long(&spec, "--api-key").expect("--api-key")),
        "API key for authentication (can also use GROK_BUILD_API_KEY or CURSOR_API_KEY env var)"
    );
    assert_flag(
        long(&spec, "--resume").expect("--resume"),
        None,
        Some("--resume"),
        Some("chatId"),
        true,
    );
    assert_flag(
        long(&spec, "--worktree").expect("--worktree"),
        Some("-w"),
        Some("--worktree"),
        Some("name"),
        true,
    );
    assert_eq!(
        flag_desc(long(&spec, "--print").expect("--print")),
        "Print responses to console (for scripts or non-interactive use)."
    );
    assert_flag(
        long(&spec, "--header").expect("--header"),
        Some("-H"),
        Some("--header"),
        Some("<header>"),
        false,
    );

    assert_eq!(
        spec.positionals,
        [positional(
            "prompt",
            true,
            true,
            Some("Initial prompt for the agent")
        )]
    );
}

#[test]
fn gnu_coreutils_ls() {
    let spec = fixture!("gnu_ls");
    assert_eq!(
        spec.summary.as_deref(),
        Some("List information about the FILEs (the current directory by default).")
    );
    assert_eq!(spec.usage.as_deref(), Some("ls [OPTION]... [FILE]..."));
    assert_eq!(spec.subcommands, []);
    assert_eq!(spec.flags.len(), 60);

    assert_flag(
        long(&spec, "--all").expect("--all"),
        Some("-a"),
        Some("--all"),
        None,
        false,
    );
    assert_eq!(
        flag_desc(long(&spec, "--all").expect("--all")),
        "do not ignore entries starting with ."
    );
    assert_flag(
        long(&spec, "--color").expect("--color"),
        None,
        Some("--color"),
        Some("WHEN"),
        true,
    );
    assert_flag(
        long(&spec, "--classify").expect("--classify"),
        Some("-F"),
        Some("--classify"),
        Some("WHEN"),
        true,
    );
    assert_flag(
        long(&spec, "--block-size").expect("--block-size"),
        None,
        Some("--block-size"),
        Some("SIZE"),
        false,
    );
    assert_flag(
        long(&spec, "--ignore").expect("--ignore"),
        Some("-I"),
        Some("--ignore"),
        Some("PATTERN"),
        false,
    );
    assert_flag(
        short(&spec, "-1").expect("-1"),
        Some("-1"),
        None,
        None,
        false,
    );
    assert_eq!(
        flag_desc(short(&spec, "-1").expect("-1")),
        "list one file per line"
    );
    assert!(
        flag_desc(short(&spec, "-c").expect("-c"))
            .starts_with("with -lt: sort by, and show, ctime")
    );
    assert_eq!(spec.positionals, [positional("FILE", true, true, None)]);
}

#[test]
fn git_groups_commands_under_prose_headings() {
    let spec = fixture!("git");
    assert_eq!(spec.summary, None);
    assert_eq!(
        spec.usage.as_deref(),
        Some("git [-v | --version] [-h | --help] [-C <path>] [-c <name>=<value>]")
    );
    assert_eq!(
        names(&spec),
        [
            "clone", "init", "add", "mv", "restore", "rm", "bisect", "diff", "grep", "log", "show",
            "status", "backfill", "branch", "commit", "history", "merge", "rebase", "reset",
            "switch", "tag", "fetch", "pull", "push"
        ]
    );
    assert_eq!(
        desc(sub(&spec, "clone").expect("clone")),
        "Clone a repository into a new directory"
    );
    assert_eq!(
        desc(sub(&spec, "history").expect("history")),
        "EXPERIMENTAL: Rewrite history"
    );
    for prose in [
        "start",
        "work",
        "examine",
        "grow",
        "collaborate",
        "git",
        "concept",
    ] {
        assert!(!has_sub(&spec, prose), "{prose} is prose");
    }
    assert_eq!(spec.flags, [], "usage alternatives are not flag rows");
    assert_eq!(spec.positionals, [positional("args", true, false, None)]);
}

#[test]
fn cargo_aliases_and_ellipsis_row() {
    let spec = fixture!("cargo");
    assert_eq!(spec.summary.as_deref(), Some("Rust's package manager"));
    assert_eq!(
        spec.usage.as_deref(),
        Some("cargo [+toolchain] [OPTIONS] [COMMAND]")
    );
    assert_eq!(spec.subcommands.len(), 16);
    assert_eq!(sub(&spec, "build").expect("build").aliases, ["b"]);
    assert_eq!(sub(&spec, "check").expect("check").aliases, ["c"]);
    assert_eq!(sub(&spec, "test").expect("test").aliases, ["t"]);
    assert_eq!(
        sub(&spec, "clean").expect("clean").aliases,
        Vec::<String>::new()
    );
    assert_eq!(
        desc(sub(&spec, "build").expect("build")),
        "Compile the current package"
    );
    assert!(!has_sub(&spec, "..."));

    assert_eq!(spec.flags.len(), 13);
    assert_flag(
        long(&spec, "--verbose").expect("--verbose"),
        Some("-v"),
        Some("--verbose"),
        None,
        false,
    );
    assert_flag(
        long(&spec, "--config").expect("--config"),
        None,
        Some("--config"),
        Some("<KEY=VALUE|PATH>"),
        false,
    );
    assert_flag(
        short(&spec, "-C").expect("-C"),
        Some("-C"),
        None,
        Some("<DIRECTORY>"),
        false,
    );
    assert_eq!(
        flag_desc(short(&spec, "-Z").expect("-Z")),
        "Unstable (nightly-only) flags to Cargo, see 'cargo -Z help' for details"
    );
    assert_eq!(
        spec.positionals,
        [positional("+toolchain", true, false, None)]
    );
}

#[test]
fn docker_grouped_commands_and_global_options() {
    let spec = fixture!("docker");
    assert_eq!(
        spec.summary.as_deref(),
        Some("A self-sufficient runtime for containers")
    );
    assert_eq!(spec.usage.as_deref(), Some("docker [OPTIONS] COMMAND"));
    assert_eq!(spec.subcommands.len(), 59);
    for name in [
        "run",
        "buildx",
        "compose",
        "container",
        "swarm",
        "attach",
        "wait",
    ] {
        assert!(has_sub(&spec, name), "{name}");
    }
    assert!(!has_sub(&spec, "buildx*"));
    assert_eq!(desc(sub(&spec, "buildx").expect("buildx")), "Docker Buildx");
    assert_eq!(spec.flags.len(), 11);
    assert_flag(
        long(&spec, "--context").expect("--context"),
        Some("-c"),
        Some("--context"),
        Some("string"),
        false,
    );
    assert_flag(
        long(&spec, "--tls").expect("--tls"),
        None,
        Some("--tls"),
        None,
        false,
    );
    assert_eq!(spec.positionals, []);
}

#[test]
fn kubectl_parenthesized_group_headers() {
    let spec = fixture!("kubectl");
    assert_eq!(
        spec.summary.as_deref(),
        Some("kubectl controls the Kubernetes cluster manager.")
    );
    assert_eq!(spec.usage.as_deref(), Some("kubectl [flags] [options]"));
    assert_eq!(spec.subcommands.len(), 43);
    for name in [
        "create",
        "explain",
        "rollout",
        "cluster-info",
        "api-resources",
        "version",
    ] {
        assert!(has_sub(&spec, name), "{name}");
    }
    assert_eq!(spec.flags, []);
    assert_eq!(spec.positionals, []);
}

#[test]
fn gh_uppercase_sections_and_colon_names() {
    let spec = fixture!("gh");
    assert_eq!(
        spec.summary.as_deref(),
        Some("Work seamlessly with GitHub from the command line.")
    );
    assert_eq!(
        spec.usage.as_deref(),
        Some("gh <command> <subcommand> [flags]")
    );
    assert_eq!(spec.subcommands.len(), 35);
    assert_eq!(
        desc(sub(&spec, "auth").expect("auth")),
        "Authenticate gh and git with GitHub"
    );
    assert_eq!(
        desc(sub(&spec, "co").expect("co")),
        "Alias for \"pr checkout\""
    );
    assert!(has_sub(&spec, "agent-task"));
    assert!(!has_sub(&spec, "auth:"));
    // HELP TOPICS, EXAMPLES, and LEARN MORE are not commands.
    for name in [
        "accessibility",
        "reference",
        "issue create",
        "$",
        "Use",
        "Read",
    ] {
        assert!(!has_sub(&spec, name), "{name}");
    }
    assert_flag(
        long(&spec, "--help").expect("--help"),
        None,
        Some("--help"),
        Some("true|false"),
        true,
    );
    assert_eq!(spec.positionals, []);
}

#[test]
fn systemctl_placeholder_rows_and_overflowing_names() {
    let spec = fixture!("systemctl");
    assert_eq!(
        spec.summary.as_deref(),
        Some("Query or send control commands to the system manager.")
    );
    assert_eq!(spec.usage.as_deref(), Some("systemctl [OPTION…] COMMAND …"));
    assert_eq!(spec.subcommands.len(), 76);
    assert_eq!(
        desc(sub(&spec, "list-units").expect("list-units")),
        "List units currently in memory"
    );
    assert_eq!(
        desc(sub(&spec, "mount-image").expect("mount-image")),
        "Mount an image from the host into a unit's namespace"
    );
    assert_eq!(
        desc(sub(&spec, "set-property").expect("set-property")),
        "Sets one or more properties of a unit"
    );
    assert_eq!(
        desc(sub(&spec, "reload-or-restart").expect("reload-or-restart")),
        "Reload one or more units if possible, otherwise start or restart"
    );
    // "Environment Commands" is a commands section, not an ignored one.
    assert!(has_sub(&spec, "set-environment"));
    for placeholder in ["UNIT…", "PATTERN…", "[list-units", "UNIT"] {
        assert!(!has_sub(&spec, placeholder), "{placeholder}");
    }

    assert_eq!(spec.flags.len(), 66);
    assert_flag(
        long(&spec, "--help").expect("--help"),
        Some("-h"),
        Some("--help"),
        None,
        false,
    );
    assert_flag(
        long(&spec, "--host").expect("--host"),
        Some("-H"),
        Some("--host"),
        Some("[USER@]HOST"),
        false,
    );
    assert_flag(
        short(&spec, "-P").expect("-P"),
        Some("-P"),
        None,
        Some("NAME"),
        false,
    );
    assert_eq!(spec.positionals, []);
}

#[test]
fn npm_comma_list_of_commands() {
    let spec = fixture!("npm");
    assert_eq!(spec.summary, None);
    assert_eq!(spec.usage.as_deref(), Some("npm <command>"));
    assert_eq!(spec.subcommands.len(), 72);
    assert_eq!(
        spec.subcommands.first().map(|s| s.name.as_str()),
        Some("access")
    );
    assert_eq!(
        spec.subcommands.last().map(|s| s.name.as_str()),
        Some("whoami")
    );
    for name in ["install-ci-test", "help-search", "view", "ll"] {
        assert!(has_sub(&spec, name), "{name}");
        assert_eq!(sub(&spec, name).expect(name).description, None);
    }
    for prose in ["npm", "Specify", "or", "More"] {
        assert!(!has_sub(&spec, prose), "{prose}");
    }
    assert_eq!(spec.flags, []);
}

#[test]
fn go_tool_tab_indented_commands() {
    let spec = fixture!("go");
    assert_eq!(
        spec.summary.as_deref(),
        Some("Go is a tool for managing Go source code.")
    );
    assert_eq!(spec.usage.as_deref(), Some("go <command> [arguments]"));
    assert_eq!(spec.subcommands.len(), 19);
    assert_eq!(
        desc(sub(&spec, "fmt").expect("fmt")),
        "gofmt (reformat) package sources"
    );
    assert!(has_sub(&spec, "work"));
    // "Additional help topics" are not commands.
    for topic in ["buildconstraint", "gopath", "go.mod", "c"] {
        assert!(!has_sub(&spec, topic), "{topic}");
    }
    assert_eq!(
        spec.positionals,
        [positional("arguments", true, false, None)]
    );
}

#[test]
fn rustup_banner_and_example_section() {
    let spec = fixture!("rustup");
    assert_eq!(
        spec.summary.as_deref(),
        Some("The Rust toolchain installer")
    );
    assert_eq!(
        spec.usage.as_deref(),
        Some("rustup[EXE] [OPTIONS] [+toolchain] [COMMAND]")
    );
    assert_eq!(spec.subcommands.len(), 18);
    assert!(has_sub(&spec, "toolchain") && has_sub(&spec, "completions"));
    // "Common commands:" holds examples, not rows.
    for prose in ["Update", "Install", "rustup", "$"] {
        assert!(!has_sub(&spec, prose), "{prose}");
    }
    assert_eq!(spec.flags.len(), 4);
    assert_eq!(
        spec.positionals,
        [positional(
            "+toolchain",
            true,
            false,
            Some("Release channel (e.g. +stable) or custom toolchain to set override")
        )]
    );
}

#[test]
fn mise_ascii_art_wrapped_aliases_and_paragraph_after_argument() {
    let spec = fixture!("mise");
    assert_eq!(
        spec.summary.as_deref(),
        Some(
            "mise installs the development tools your projects need, sets their environment variables, and runs their tasks."
        )
    );
    assert_eq!(
        spec.usage.as_deref(),
        Some("mise [FLAGS] [TASK] [SUBCOMMAND]")
    );
    assert_eq!(spec.subcommands.len(), 70);
    assert_eq!(
        sub(&spec, "backends").expect("backends").aliases,
        ["b", "backend", "backend-list"]
    );
    assert_eq!(
        desc(sub(&spec, "backends").expect("backends")),
        "Manage backends"
    );
    assert_eq!(
        sub(&spec, "daemons").expect("daemons").aliases,
        ["daemon"],
        "alias note wraps to the next line"
    );
    assert_eq!(
        desc(sub(&spec, "daemons").expect("daemons")),
        "[experimental] Manage project daemons with pitchfork"
    );
    assert_eq!(spec.flags.len(), 13);
    assert_eq!(
        flag_desc(long(&spec, "--quiet").expect("--quiet")),
        "Suppress non-error messages"
    );
    assert_eq!(
        flag_desc(long(&spec, "--env").expect("--env")),
        "Load the `mise.<ENV>.toml` config files (same as MISE_ENV)"
    );
    assert_eq!(
        spec.positionals,
        [positional("TASK", true, false, Some("Task to run"))]
    );
}

#[test]
fn uv_clap_short_help_with_option_groups() {
    let spec = fixture!("uv");
    assert_eq!(
        spec.summary.as_deref(),
        Some("An extremely fast Python package manager.")
    );
    assert_eq!(spec.usage.as_deref(), Some("uv [OPTIONS] <COMMAND>"));
    assert_eq!(spec.subcommands.len(), 23);
    assert_eq!(
        desc(sub(&spec, "pip").expect("pip")),
        "Manage Python packages with a pip-compatible interface"
    );
    assert_eq!(spec.flags.len(), 18);
    assert_flag(
        long(&spec, "--no-cache").expect("--no-cache"),
        Some("-n"),
        Some("--no-cache"),
        None,
        false,
    );
    assert_eq!(
        flag_desc(long(&spec, "--no-cache").expect("--no-cache")),
        "Avoid reading from or writing to the cache, instead using a temporary directory for the duration of the operation"
    );
    assert_flag(
        long(&spec, "--cache-dir").expect("--cache-dir"),
        None,
        Some("--cache-dir"),
        Some("<CACHE_DIR>"),
        false,
    );
    assert_eq!(spec.positionals, [], "<COMMAND> is not a positional");
}

#[test]
fn fd_lowercase_positionals() {
    let spec = fixture!("fd");
    assert_eq!(
        spec.summary.as_deref(),
        Some("A program to find entries in your filesystem with regex and glob based matching.")
    );
    assert_eq!(
        spec.usage.as_deref(),
        Some("fd [OPTIONS] [pattern] [path]...")
    );
    assert_eq!(spec.flags.len(), 49);
    assert_flag(
        long(&spec, "--hidden").expect("--hidden"),
        Some("-H"),
        Some("--hidden"),
        None,
        false,
    );
    assert_eq!(spec.positionals.len(), 2);
    let pattern = &spec.positionals[0];
    assert_eq!(
        (pattern.name.as_str(), pattern.optional, pattern.repeatable),
        ("pattern", true, false)
    );
    assert!(
        pattern
            .description
            .as_deref()
            .unwrap_or("")
            .starts_with("the search pattern")
    );
    let path = &spec.positionals[1];
    assert_eq!(
        (path.name.as_str(), path.optional, path.repeatable),
        ("path", true, true)
    );
}

#[test]
fn ripgrep_banner_uppercase_sections_and_punctuation_flag() {
    let spec = fixture!("rg_short");
    assert_eq!(
        spec.summary.as_deref(),
        Some(
            "ripgrep (rg) recursively searches the current directory for lines matching a regex pattern."
        )
    );
    assert_eq!(
        spec.usage.as_deref(),
        Some("rg [OPTIONS] PATTERN [PATH ...]")
    );
    assert_eq!(spec.flags.len(), 108);
    assert_flag(
        long(&spec, "--regexp").expect("--regexp"),
        Some("-e"),
        Some("--regexp"),
        Some("PATTERN"),
        false,
    );
    assert_flag(
        long(&spec, "--hidden").expect("--hidden"),
        Some("-."),
        Some("--hidden"),
        None,
        false,
    );
    assert_eq!(
        spec.positionals,
        [
            positional(
                "PATTERN",
                false,
                false,
                Some("A regular expression used for searching.")
            ),
            positional("PATH", true, true, Some("A file or directory to search.")),
        ]
    );
}

#[test]
fn pip_optparse_style() {
    let spec = fixture!("pip");
    assert_eq!(spec.usage.as_deref(), Some("pip <command> [options]"));
    assert_eq!(spec.subcommands.len(), 18);
    assert_eq!(
        desc(sub(&spec, "install").expect("install")),
        "Install packages."
    );
    assert_eq!(spec.flags.len(), 26);
    assert_flag(
        long(&spec, "--python").expect("--python"),
        None,
        Some("--python"),
        Some("<python>"),
        false,
    );
    assert_eq!(
        flag_desc(long(&spec, "--isolated").expect("--isolated")),
        "Run pip in an isolated mode, ignoring environment variables and user configuration."
    );
}

#[test]
fn podman_cobra_name_overflowing_its_column() {
    let spec = fixture!("podman");
    assert_eq!(
        spec.summary.as_deref(),
        Some("Manage pods, containers and images")
    );
    assert_eq!(spec.usage.as_deref(), Some("podman [options] [command]"));
    assert_eq!(spec.subcommands.len(), 63);
    assert_eq!(
        desc(sub(&spec, "auto-update").expect("auto-update")),
        "Auto update containers according to their auto-update policy"
    );
    assert!(!has_sub(&spec, "Auto"));
    assert_eq!(spec.flags.len(), 32);
    assert_flag(
        long(&spec, "--cdi-spec-dir").expect("--cdi-spec-dir"),
        None,
        Some("--cdi-spec-dir"),
        Some("stringArray"),
        false,
    );
}

// ---------------------------------------------------------------------------
// Generated and hand-written samples
// ---------------------------------------------------------------------------

#[test]
fn python_argparse_with_untitled_subparsers() {
    let spec = fixture!("argparse");
    assert_eq!(
        spec.summary.as_deref(),
        Some("Track tasks from the command line.")
    );
    assert_eq!(
        spec.usage.as_deref(),
        Some("todo [-h] [-v] [-c PATH] [--color {auto,always,never}] [--dry-run]")
    );
    assert_eq!(
        names(&spec),
        ["add", "list", "done"],
        "ls is an alias, not a command"
    );
    assert_eq!(sub(&spec, "list").expect("list").aliases, ["ls"]);
    assert_eq!(
        desc(sub(&spec, "done").expect("done")),
        "mark a task as finished"
    );
    assert_eq!(spec.flags.len(), 5);
    assert_flag(
        long(&spec, "--config").expect("--config"),
        Some("-c"),
        Some("--config"),
        Some("PATH"),
        false,
    );
    assert_flag(
        long(&spec, "--color").expect("--color"),
        None,
        Some("--color"),
        Some("{auto,always,never}"),
        false,
    );
    assert_eq!(
        flag_desc(long(&spec, "--color").expect("--color")),
        "when to use colors"
    );
    // The positional is on the wrapped second usage line.
    assert_eq!(
        spec.positionals,
        [positional("files", true, true, Some("task files to load"))]
    );
    assert!(!has_sub(&spec, "todo"), "the Examples epilog is ignored");
}

#[test]
fn argparse_legacy_headers_and_titled_subcommands() {
    let text = "usage: tool [-h] {up,down} ...\n\npositional arguments:\n  {up,down}   what to do\n    up        bring it up\n    down      take it down\n\noptional arguments:\n  -h, --help  show this help message and exit\n";
    let spec = parse_help(text);
    assert_eq!(names(&spec), ["up", "down"]);
    assert_eq!(desc(sub(&spec, "down").expect("down")), "take it down");
    assert_flag(
        long(&spec, "--help").expect("--help"),
        Some("-h"),
        Some("--help"),
        None,
        false,
    );
    assert_eq!(spec.positionals, [], "the choice set is not a positional");
}

#[test]
fn cobra_aliases_examples_and_global_flags() {
    let spec = fixture!("cobra");
    assert_eq!(
        spec.summary.as_deref(),
        Some(
            "Hugo is a fast and flexible static site generator built with love by spf13 and friends in Go."
        )
    );
    assert_eq!(spec.usage.as_deref(), Some("hugo [flags]"));
    assert_eq!(
        names(&spec),
        ["completion", "config", "help", "new", "server"]
    );
    assert_eq!(
        desc(sub(&spec, "server").expect("server")),
        "A high performance webserver"
    );
    assert_eq!(spec.flags.len(), 9);
    assert_flag(
        long(&spec, "--baseURL").expect("--baseURL"),
        Some("-b"),
        Some("--baseURL"),
        Some("string"),
        false,
    );
    assert_flag(
        long(&spec, "--buildDrafts").expect("--buildDrafts"),
        Some("-D"),
        Some("--buildDrafts"),
        None,
        false,
    );
    // Global Flags are flags too.
    assert_flag(
        long(&spec, "--source").expect("--source"),
        Some("-s"),
        Some("--source"),
        Some("string"),
        false,
    );
    assert!(
        spec.flags
            .iter()
            .all(|f| f.long.as_deref() != Some("--port")),
        "examples ignored"
    );
    assert_eq!(spec.positionals, []);
}

#[test]
fn click_indented_summary() {
    let spec = fixture!("click");
    assert_eq!(
        spec.summary.as_deref(),
        Some(
            "Repo is a command line tool that showcases how to build complex command line interfaces with Click."
        )
    );
    assert_eq!(
        spec.usage.as_deref(),
        Some("repo [OPTIONS] COMMAND [ARGS]...")
    );
    assert_eq!(
        names(&spec),
        ["clone", "commit", "copy", "delete", "setuser"]
    );
    assert_eq!(
        desc(sub(&spec, "clone").expect("clone")),
        "Clones a repository."
    );
    assert_flag(
        long(&spec, "--config").expect("--config"),
        None,
        Some("--config"),
        Some("KEY"),
        false,
    );
    assert_eq!(
        flag_desc(long(&spec, "--config").expect("--config")),
        "Overrides a config key/value pair."
    );
    assert_flag(
        long(&spec, "--repo-home").expect("--repo-home"),
        None,
        Some("--repo-home"),
        Some("REPO_HOME"),
        false,
    );
    assert_eq!(spec.positionals, [positional("ARGS", true, true, None)]);
}

#[test]
fn docopt_space_separated_spellings() {
    let spec = fixture!("docopt");
    assert_eq!(spec.summary.as_deref(), Some("Naval Fate."));
    assert_eq!(spec.usage.as_deref(), Some("naval_fate ship new <name>..."));
    assert_eq!(spec.subcommands, []);
    assert_eq!(spec.flags.len(), 5);
    assert_flag(
        long(&spec, "--help").expect("--help"),
        Some("-h"),
        Some("--help"),
        None,
        false,
    );
    assert_flag(
        long(&spec, "--speed").expect("--speed"),
        None,
        Some("--speed"),
        Some("<kn>"),
        false,
    );
    assert_eq!(
        flag_desc(long(&spec, "--speed").expect("--speed")),
        "Speed in knots [default: 10]."
    );
    assert_eq!(spec.positionals, [positional("name", false, true, None)]);
}

#[test]
fn go_flag_package_single_dash_long_options() {
    let spec = fixture!("go_flag");
    assert_eq!(spec.summary, None);
    assert_eq!(spec.usage, None, "`Usage of greet:` has no synopsis");
    assert_eq!(spec.subcommands, []);
    assert_eq!(spec.flags.len(), 4);
    assert_flag(
        long(&spec, "-count").expect("-count"),
        None,
        Some("-count"),
        Some("int"),
        false,
    );
    assert_eq!(
        flag_desc(long(&spec, "-count").expect("-count")),
        "how many times to greet (default 1)"
    );
    assert_flag(
        long(&spec, "-name").expect("-name"),
        None,
        Some("-name"),
        Some("string"),
        false,
    );
    assert_flag(
        short(&spec, "-v").expect("-v"),
        Some("-v"),
        None,
        None,
        false,
    );
    assert_eq!(
        flag_desc(short(&spec, "-v").expect("-v")),
        "print the version and exit"
    );
    assert_flag(
        long(&spec, "-verbose").expect("-verbose"),
        None,
        Some("-verbose"),
        None,
        false,
    );
    assert_eq!(
        flag_desc(long(&spec, "-verbose").expect("-verbose")),
        "log every step"
    );
}

#[test]
fn busybox_function_list() {
    let spec = fixture!("busybox");
    assert_eq!(
        spec.summary.as_deref(),
        Some(
            "BusyBox is a multi-call binary that combines many common Unix utilities into a single executable."
        )
    );
    assert_eq!(
        spec.usage.as_deref(),
        Some("busybox [function [arguments]...]")
    );
    assert_eq!(spec.subcommands.len(), 18);
    assert_eq!(
        spec.subcommands.first().map(|s| s.name.as_str()),
        Some("acpid")
    );
    assert!(has_sub(&spec, "add-shell") && has_sub(&spec, "zcip"));
    assert!(!has_sub(&spec, "[") && !has_sub(&spec, "[["));
    assert_eq!(spec.flags, [], "`or:` usage alternatives are not flag rows");
}

#[test]
fn oclif_topics_and_commands() {
    let spec = fixture!("oclif");
    assert_eq!(spec.summary.as_deref(), Some("CLI to interact with Heroku"));
    assert_eq!(spec.usage.as_deref(), Some("heroku [COMMAND]"));
    assert_eq!(
        names(&spec),
        ["access", "addons", "apps", "autocomplete", "help", "login"]
    );
    assert_eq!(
        desc(sub(&spec, "access").expect("access")),
        "manage user access to apps"
    );
    assert!(!has_sub(&spec, "heroku"), "VERSION is ignored");
}

#[test]
fn oclif_command_arguments_and_examples() {
    let spec = fixture!("oclif_command");
    assert_eq!(spec.summary.as_deref(), Some("Create a new app"));
    assert_eq!(spec.subcommands, []);
    assert_eq!(spec.flags.len(), 5);
    assert_flag(
        long(&spec, "--buildpack").expect("--buildpack"),
        Some("-b"),
        Some("--buildpack"),
        Some("<value>"),
        false,
    );
    assert_eq!(
        spec.positionals,
        [positional(
            "APP",
            true,
            false,
            Some("name of app to create")
        )]
    );
}

#[test]
fn man_page_overstrike_and_escapes() {
    let spec = fixture!("man_overstrike");
    assert_eq!(spec.usage.as_deref(), Some("ls [OPTION]... [FILE]..."));
    assert_eq!(
        spec.summary.as_deref(),
        Some("List information about the FILEs (the current directory by default).")
    );
    assert_flag(
        long(&spec, "--all").expect("--all"),
        Some("-a"),
        Some("--all"),
        None,
        false,
    );
    assert_flag(
        long(&spec, "--color").expect("--color"),
        None,
        Some("--color"),
        Some("WHEN"),
        true,
    );
    assert_eq!(spec.flags.len(), 2);
}

#[test]
fn ansi_colored_output_parses_like_plain_output() {
    let plain = include_str!("fixtures/help/clap_agent.txt");
    let colored = plain
        .replace("Usage:", "\u{1b}[1m\u{1b}[4mUsage:\u{1b}[0m")
        .replace("Options:", "\u{1b}[1m\u{1b}[4mOptions:\u{1b}[0m")
        .replace("Commands:", "\u{1b}[1;4mCommands:\u{1b}[0m")
        .replace("--model", "\u{1b}[1m--model\u{1b}[0m")
        .replace("  mcp ", "  \u{1b}[1mmcp\u{1b}[0m ")
        .replace('\n', "\r\n");
    assert_eq!(parse_help(&colored), parse_help(plain));
}

// ---------------------------------------------------------------------------
// Invariants and robustness
// ---------------------------------------------------------------------------

fn assert_clean(label: &str, spec: &HelpSpec) {
    let mut texts: Vec<&str> = Vec::new();
    texts.extend(spec.summary.as_deref());
    texts.extend(spec.usage.as_deref());
    for s in &spec.subcommands {
        assert!(is_command_name(&s.name), "{label}: bad name {:?}", s.name);
        for alias in &s.aliases {
            assert!(is_command_name(alias), "{label}: bad alias {alias:?}");
        }
        texts.extend(s.description.as_deref());
    }
    for f in &spec.flags {
        assert!(f.short.is_some() || f.long.is_some(), "{label}: {f:?}");
        texts.extend(f.description.as_deref());
        texts.extend(f.arg.as_deref());
    }
    for p in &spec.positionals {
        texts.push(&p.name);
        texts.extend(p.description.as_deref());
    }
    for text in texts {
        assert!(
            !text.chars().any(char::is_control),
            "{label}: control char in {text:?}"
        );
        assert!(!text.is_empty(), "{label}: empty text");
    }
    let described = spec
        .subcommands
        .iter()
        .filter_map(|s| s.description.as_deref())
        .chain(spec.flags.iter().filter_map(|f| f.description.as_deref()))
        .chain(
            spec.positionals
                .iter()
                .filter_map(|p| p.description.as_deref()),
        )
        .chain(spec.summary.as_deref());
    for d in described {
        assert!(d.len() <= MAX_DESCRIPTION_BYTES, "{label}: {d:?} too long");
    }
    assert!(spec.subcommands.len() <= MAX_SUBCOMMANDS);
    assert!(spec.flags.len() <= MAX_FLAGS);
    assert!(spec.positionals.len() <= MAX_POSITIONALS);
}

fn is_command_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= 64
        && chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || "._:+-".contains(c))
}

#[test]
fn every_fixture_yields_clean_bounded_deterministic_output() {
    for (label, text) in ALL_FIXTURES {
        let spec = parse_help(text);
        assert!(!spec.is_empty(), "{label}");
        assert_clean(label, &spec);
        assert_eq!(spec, parse_help(text), "{label}: deterministic");
    }
}

#[test]
fn empty_and_blank_input_yield_nothing() {
    assert!(parse_help("").is_empty());
    assert!(parse_help("\n\n   \n\t\r\n").is_empty());
    assert_eq!(parse_help(""), HelpSpec::default());
}

#[test]
fn binary_garbage_never_panics() {
    let mut state: u64 = 0x2545_f491_4f6c_dd1d;
    for round in 0..64 {
        let bytes: Vec<u8> = (0..4096)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state.to_le_bytes()[0]
            })
            .collect();
        let text = String::from_utf8_lossy(&bytes);
        let spec = parse_help(&text);
        assert_clean(&format!("garbage {round}"), &spec);
    }
}

#[test]
fn replacement_characters_and_multibyte_text_are_safe() {
    let text = "Usage: t\u{fffd}ol [OPTIONS] <F\u{fffd}LE>\n\nCommands:\n  \u{fffd}bad   Not a name\n  r\u{e9}sum\u{e9}  Also not ASCII\n  ok     Fine \u{fffd} here\n\nOptions:\n  -\u{e9}, --caf\u{e9}  accented\n  --plain  Plain \u{1f600} emoji\n";
    let spec = parse_help(text);
    assert_eq!(names(&spec), ["ok"]);
    assert_eq!(desc(sub(&spec, "ok").expect("ok")), "Fine \u{fffd} here");
    assert_eq!(spec.flags.len(), 1);
    assert_eq!(
        flag_desc(long(&spec, "--plain").expect("--plain")),
        "Plain \u{1f600} emoji"
    );
    assert_clean("multibyte", &spec);
}

#[test]
fn huge_input_is_bounded() {
    let mut text = String::from("Commands:\n");
    for i in 0..20_000 {
        writeln!(text, "  cmd{i}  Command number {i}").unwrap();
    }
    text.push_str("Options:\n");
    for i in 0..20_000 {
        writeln!(text, "  --flag-{i}  Flag number {i}").unwrap();
    }
    let spec = parse_help(&text);
    assert_eq!(spec.subcommands.len(), MAX_SUBCOMMANDS);
    assert!(spec.flags.len() <= MAX_FLAGS);
    assert_clean("huge", &spec);
}

#[test]
fn text_past_the_byte_limit_is_ignored() {
    let mut text = String::from("Commands:\n  early  Seen\n");
    while text.len() < MAX_HELP_BYTES {
        text.push_str("  \u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\n");
    }
    text.push_str("  late  Past the limit\n");
    let spec = parse_help(&text);
    assert!(has_sub(&spec, "early"));
    assert!(!has_sub(&spec, "late"));
}

#[test]
fn extremely_long_lines_are_cut_on_char_boundaries() {
    let long_desc = "\u{e9}".repeat(30_000);
    let text = format!(
        "{}\n\nCommands:\n  run  {long_desc}\n\nOptions:\n  --x  {long_desc}\n{}\n",
        "S\u{e9}".repeat(10_000),
        "x".repeat(50_000)
    );
    let spec = parse_help(&text);
    let run = desc(sub(&spec, "run").expect("run"));
    assert!(run.len() <= MAX_DESCRIPTION_BYTES && run.len() > MAX_DESCRIPTION_BYTES - 4);
    assert!(run.chars().all(|c| c == '\u{e9}'));
    assert!(flag_desc(long(&spec, "--x").expect("--x")).len() <= MAX_DESCRIPTION_BYTES);
    assert_clean("long lines", &spec);

    let one_line = "a ".repeat(MAX_HELP_BYTES);
    assert_clean("one line", &parse_help(&one_line));
}

#[test]
fn deeply_nested_indentation_and_brackets_are_safe() {
    let mut text = String::from("Options:\n  -a, --all  first\n");
    for depth in 0..2_000 {
        text.push_str(&" ".repeat(depth));
        text.push_str("nested continuation\n");
    }
    writeln!(
        text,
        "Usage: tool {}x{}",
        "[".repeat(50_000),
        "]".repeat(50_000)
    )
    .unwrap();
    let spec = parse_help(&text);
    assert_eq!(flag_desc(long(&spec, "--all").expect("--all")), "first");
    assert_eq!(spec.flags.len(), 1);
    assert_clean("nested", &spec);
}

#[test]
fn positional_and_name_limits_hold() {
    let mut placeholders = String::new();
    for i in 0..100 {
        write!(placeholders, " <ARG{i}>").unwrap();
    }
    let spec = parse_help(&format!("Usage: tool{placeholders}\n"));
    assert_eq!(spec.positionals.len(), MAX_POSITIONALS);
    assert!(!spec.positionals[0].optional);

    let long_name = "a".repeat(65);
    let spec = parse_help(&format!("Commands:\n  {long_name}  Too long\n  ok  Fine\n"));
    assert_eq!(names(&spec), ["ok"]);
}

#[test]
fn prose_in_command_sections_is_not_a_command() {
    let text = "Commands:\n  run       Run it\n  Run the given thing and then report back\n  see the manual for more details\n  build, b  Build it\n\nExamples:\n  deploy    Not a command here\n";
    let spec = parse_help(text);
    assert_eq!(names(&spec), ["run", "build"]);
    assert_eq!(sub(&spec, "build").expect("build").aliases, ["b"]);
}

#[test]
fn usage_on_its_own_line_and_summary_after_it() {
    let spec = parse_help(
        "usage:\n    tool <input> [output]\n\nConvert files between formats. Supports many.\n",
    );
    assert_eq!(spec.usage.as_deref(), Some("tool <input> [output]"));
    assert_eq!(
        spec.summary.as_deref(),
        Some("Convert files between formats.")
    );
    assert_eq!(
        spec.positionals,
        [
            positional("input", false, false, None),
            positional("output", true, false, None)
        ]
    );
}

#[test]
fn version_banner_is_not_a_summary() {
    let spec = parse_help("tool 1.2.3\n\nUsage: tool [OPTIONS]\n");
    assert_eq!(spec.summary, None);
    assert_eq!(spec.usage.as_deref(), Some("tool [OPTIONS]"));
}
