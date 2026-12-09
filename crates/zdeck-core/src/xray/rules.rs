//! Footgun rules applied to each resolved simple command.

use crate::proto::{GitStatusInfo, RiskDiagnostic, RiskSeverity, ShellNames};

use super::lex::{self, Redirect, Segment, Word};

/// Precommand words that run the following word as the real command.
const WRAPPERS: &[&str] = &[
    "sudo", "doas", "env", "time", "nohup", "nice", "command", "exec", "builtin", "noglob",
];
/// Reserved words that may precede a command without changing what runs.
const KEYWORDS: &[&str] = &[
    "!", "{", "}", "if", "then", "else", "elif", "fi", "do", "done", "while", "until", "case",
    "esac", "function",
];
/// Branch names whose remote history should never be force-pushed casually.
const PROTECTED_BRANCHES: &[&str] = &["main", "master", "production"];
/// Interpreters that run a script read from standard input.
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "mksh", "ash", "fish"];
/// Commands that download content.
const FETCHERS: &[&str] = &["curl", "wget"];
/// Command-line SQL clients whose arguments are SQL.
const SQL_CLIENTS: &[&str] = &[
    "psql",
    "mysql",
    "mariadb",
    "sqlite3",
    "sqlite",
    "sqlcmd",
    "clickhouse-client",
    "clickhouse",
    "cockroach",
    "duckdb",
    "pgcli",
    "mycli",
    "litecli",
    "usql",
    "snowsql",
    "bq",
    "trino",
    "cqlsh",
];
/// Partition editors flagged unless they only list.
const PARTITION_TOOLS: &[&str] = &["fdisk", "sfdisk", "gdisk", "sgdisk", "cfdisk", "parted"];
/// `/dev` targets that are safe to write.
const BENIGN_DEVICES: &[&str] = &[
    "/dev/null",
    "/dev/zero",
    "/dev/stdout",
    "/dev/stderr",
    "/dev/tty",
    "/dev/random",
    "/dev/urandom",
];
/// `/dev` name prefixes of block devices.
const BLOCK_DEVICE_PREFIXES: &[&str] = &[
    "sd", "hd", "vd", "xvd", "nvme", "mmcblk", "disk", "rdisk", "mapper/", "dm-", "md", "loop",
];
/// Alias expansions followed per command (guards against alias loops).
const MAX_ALIAS_EXPANSIONS: usize = 2;
/// Nesting limit for `sh -c '...'` and `eval '...'` re-analysis.
const MAX_NESTING: u8 = 2;

/// A simple command after assignments, wrappers, and aliases were resolved.
#[derive(Debug, Clone)]
struct Command {
    name: String,
    args: Vec<Word>,
    redirects: Vec<Redirect>,
    piped: bool,
}

/// Analyzes every simple command in `buffer`.
pub fn analyze(
    buffer: &str,
    names: &ShellNames,
    git: Option<&GitStatusInfo>,
    depth: u8,
    out: &mut Vec<RiskDiagnostic>,
) {
    let mut commands = Vec::new();
    for segment in lex::segments(buffer) {
        resolve(segment, names, &mut Vec::new(), &mut commands);
    }
    for (index, command) in commands.iter().enumerate() {
        check_command(command, git, out);
        if command.piped
            && SHELLS.contains(&command.name.as_str())
            && upstream(&commands, index).any(|c| FETCHERS.contains(&c.name.as_str()))
        {
            out.push(danger(
                "Pipe to shell",
                format!(
                    "Runs a downloaded script in {} without review",
                    command.name
                ),
            ));
        }
        if depth < MAX_NESTING
            && let Some(script) = nested_script(command)
        {
            analyze(&script, names, git, depth.saturating_add(1), out);
        }
    }
    check_sql(&commands, out);
}

/// Resolves one segment into commands, expanding aliases and stripping wrappers.
fn resolve(
    segment: Segment,
    names: &ShellNames,
    expanded: &mut Vec<String>,
    out: &mut Vec<Command>,
) {
    let start = command_start(&segment.words);
    let Some(word) = segment.words.get(start) else {
        if !segment.redirects.is_empty() {
            out.push(Command {
                name: String::new(),
                args: Vec::new(),
                redirects: segment.redirects,
                piped: segment.piped,
            });
        }
        return;
    };
    let body =
        (!word.quoted && expanded.len() < MAX_ALIAS_EXPANSIONS && !expanded.contains(&word.text))
            .then(|| names.alias_values.get(&word.text))
            .flatten()
            .filter(|body| !body.trim().is_empty());
    if let Some(body) = body {
        let mut text = body.clone();
        for rest in segment.words.iter().skip(start.saturating_add(1)) {
            text.push(' ');
            text.push_str(&rest.raw);
        }
        let mut inner = lex::segments(&text);
        if let Some(first) = inner.first_mut() {
            first.piped = first.piped || segment.piped;
        }
        if let Some(last) = inner.last_mut() {
            last.redirects.extend(segment.redirects);
        }
        expanded.push(word.text.clone());
        for inner_segment in inner {
            resolve(inner_segment, names, expanded, out);
        }
        expanded.pop();
        return;
    }
    out.push(Command {
        name: basename(&word.text).to_owned(),
        args: segment
            .words
            .iter()
            .skip(start.saturating_add(1))
            .cloned()
            .collect(),
        redirects: segment.redirects,
        piped: segment.piped,
    });
}

/// Index of the word that names the command, after assignments,
/// reserved words, and precommand wrappers with their options.
fn command_start(words: &[Word]) -> usize {
    let mut index = 0_usize;
    while let Some(word) = words.get(index) {
        let text = word.text.as_str();
        if is_assignment(word) || (!word.quoted && KEYWORDS.contains(&text)) {
            index = index.saturating_add(1);
            continue;
        }
        let name = basename(text);
        if word.quoted || !WRAPPERS.contains(&name) {
            break;
        }
        index = index.saturating_add(1);
        while let Some(option) = words.get(index) {
            let opt = option.text.as_str();
            if opt == "--" {
                index = index.saturating_add(1);
                break;
            }
            if !opt.starts_with('-') || opt == "-" {
                break;
            }
            index = index.saturating_add(1);
            if wrapper_option_takes_value(name, opt) {
                index = index.saturating_add(1);
            }
        }
    }
    index
}

/// Whether wrapper `name`'s option `opt` consumes the next word.
fn wrapper_option_takes_value(name: &str, opt: &str) -> bool {
    let (short, long): (&[&str], &[&str]) = match name {
        "sudo" => (
            &[
                "-u", "-g", "-h", "-p", "-C", "-D", "-r", "-t", "-U", "-T", "-R",
            ],
            &[
                "--user",
                "--group",
                "--host",
                "--prompt",
                "--close-from",
                "--chdir",
                "--role",
                "--type",
                "--other-user",
                "--command-timeout",
                "--chroot",
            ],
        ),
        "doas" => (&["-u", "-C"], &[]),
        "env" => (
            &["-u", "-C", "-S"],
            &["--unset", "--chdir", "--split-string"],
        ),
        "nice" => (&["-n"], &["--adjustment"]),
        "exec" => (&["-a"], &[]),
        "time" => (&["-f", "-o"], &["--format", "--output"]),
        _ => (&[], &[]),
    };
    short.contains(&opt) || long.contains(&opt)
}

fn is_assignment(word: &Word) -> bool {
    word.raw.split_once('=').is_some_and(|(name, _)| {
        let mut chars = name.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn basename(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// Commands feeding `commands[index]` through consecutive pipes, nearest first.
fn upstream(commands: &[Command], index: usize) -> impl Iterator<Item = &Command> {
    let mut at = index;
    std::iter::from_fn(move || {
        if !commands.get(at)?.piped {
            return None;
        }
        at = at.checked_sub(1)?;
        commands.get(at)
    })
}

/// Script text run by `sh -c '...'` or `eval ...`, re-analyzed one level deeper.
fn nested_script(command: &Command) -> Option<String> {
    if command.name == "eval" {
        let joined = command
            .args
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        return (!joined.is_empty()).then_some(joined);
    }
    if !SHELLS.contains(&command.name.as_str()) {
        return None;
    }
    let mut args = command.args.iter();
    while let Some(arg) = args.next() {
        let text = arg.text.as_str();
        if text.starts_with("--") {
            continue;
        }
        let cluster = text.strip_prefix('-')?;
        if cluster.contains('c') {
            return args.next().map(|script| script.text.clone());
        }
    }
    None
}

// ----------------------------------------------------------------------
// Rule dispatch
// ----------------------------------------------------------------------

fn check_command(command: &Command, git: Option<&GitStatusInfo>, out: &mut Vec<RiskDiagnostic>) {
    let args = command.args.as_slice();
    let name = command.name.as_str();
    match name {
        "rm" => check_rm(args, out),
        "git" => check_git(args, git, out),
        "kubectl" => check_kubectl(args, out),
        "helm" => check_helm(args, out),
        "chmod" | "chown" | "chgrp" => check_permissions(name, args, out),
        "dd" => check_dd(args, out),
        "wipefs" => {
            if !has_short(args, 'n') && !has_long(args, "--no-act") {
                out.push(danger(
                    "Wipe signatures",
                    "wipefs erases filesystem and partition signatures".to_owned(),
                ));
            }
        }
        _ if name == "mkfs" || name.starts_with("mkfs.") || name == "mke2fs" => {
            let target = positionals(args, &[]).last().map(|w| w.text.clone());
            out.push(danger(
                "Format filesystem",
                format!(
                    "{name} erases everything on {}",
                    target.as_deref().unwrap_or("the target device")
                ),
            ));
        }
        _ if PARTITION_TOOLS.contains(&name)
            && !has_short(args, 'l')
            && !has_long(args, "--list") =>
        {
            out.push(danger(
                "Partition editor",
                format!("{name} can rewrite the partition table"),
            ));
        }
        _ => {}
    }
    for redirect in &command.redirects {
        if let Redirect::Target(target) = redirect
            && is_block_device(&target.text)
        {
            out.push(danger(
                "Raw disk write",
                format!("Redirects output straight onto {}", target.text),
            ));
        }
    }
}

// ----------------------------------------------------------------------
// rm, chmod, chown
// ----------------------------------------------------------------------

fn check_rm(args: &[Word], out: &mut Vec<RiskDiagnostic>) {
    let recursive = has_short(args, 'r') || has_short(args, 'R') || has_long(args, "--recursive");
    let force = has_short(args, 'f') || has_long(args, "--force");
    let no_preserve = has_long(args, "--no-preserve-root");
    let armed = no_preserve || (recursive && force);
    if !armed {
        return;
    }
    let targets = positionals(args, &[]);
    if let Some(reason) = targets.iter().find_map(|t| broad_target_reason(t)) {
        out.push(danger("Recursive force delete", format!("rm -rf {reason}")));
        return;
    }
    if no_preserve {
        out.push(danger(
            "Recursive force delete",
            "rm --no-preserve-root disables the guard against deleting /".to_owned(),
        ));
        return;
    }
    if let Some(first) = targets.first() {
        out.push(caution(
            "Recursive force delete",
            format!(
                "Deletes {} and everything below it without asking",
                first.text
            ),
        ));
    }
}

fn check_permissions(name: &str, args: &[Word], out: &mut Vec<RiskDiagnostic>) {
    let recursive = has_short(args, 'R') || has_long(args, "--recursive");
    let no_preserve = has_long(args, "--no-preserve-root");
    if !recursive && !no_preserve {
        return;
    }
    let positional = positionals(args, &[]);
    let mode = positional
        .first()
        .map(|w| w.text.as_str())
        .unwrap_or_default();
    let targets = positional.get(1..).unwrap_or_default();
    if let Some(reason) = targets.iter().find_map(|t| broad_target_reason(t)) {
        out.push(danger(
            "Recursive permission change",
            format!("{name} -R {reason}"),
        ));
        return;
    }
    if name == "chmod"
        && world_writable(mode)
        && let Some(first) = targets.first()
    {
        out.push(caution(
            "World-writable files",
            format!("chmod -R {mode} lets every user modify {}", first.text),
        ));
    }
}

/// Explains why `word` is too broad a target for a recursive operation.
fn broad_target_reason(word: &Word) -> Option<String> {
    if let Some(var) = var_prefixed_path(word) {
        return Some(format!(
            "on {}: if ${var} is empty or unset this starts at /",
            word.raw
        ));
    }
    let normalized = normalize_path(&word.text);
    let broad = normalized.is_empty()
        || matches!(normalized, "~" | "$HOME" | "${HOME}")
        || normalized.split('/').all(|part| matches!(part, "." | ".."))
        || normalized
            .strip_prefix('/')
            .is_some_and(|rest| !rest.contains('/'));
    broad.then(|| match normalized {
        "" => format!("on {} wipes the whole filesystem", word.text),
        "~" | "$HOME" | "${HOME}" => format!("on {} wipes your home directory", word.text),
        _ if normalized.starts_with('/') => {
            format!("on {} hits a top-level system directory", word.text)
        }
        _ => format!("on {} hits the current or parent directory", word.text),
    })
}

/// Strips trailing `/`, `/*`, and `/.` so `/`, `/*`, and `~/` compare as roots.
fn normalize_path(text: &str) -> &str {
    let mut current = text;
    loop {
        let next = current
            .strip_suffix("/*")
            .or_else(|| current.strip_suffix("/."))
            .unwrap_or(current)
            .trim_end_matches('/');
        if next == current {
            return current;
        }
        current = next;
    }
}

/// Name of a variable that starts a path (`$DIR/...`), which becomes `/...` when empty.
///
/// `${VAR:?}` guards and the always-set `HOME` and `PWD` are not reported.
fn var_prefixed_path(word: &Word) -> Option<String> {
    let raw = word.raw.strip_prefix('"').unwrap_or(&word.raw);
    let rest = raw.strip_prefix('$')?;
    let (name, after) = if let Some(braced) = rest.strip_prefix('{') {
        let (inner, after) = braced.split_once('}')?;
        if inner.contains('?') {
            return None;
        }
        (inner, after)
    } else {
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        rest.split_at_checked(end)?
    };
    let valid = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let after = after.strip_prefix('"').unwrap_or(after);
    (valid && after.starts_with('/') && !matches!(name, "HOME" | "PWD")).then(|| name.to_owned())
}

/// Whether a `chmod` mode grants write access to everyone.
fn world_writable(mode: &str) -> bool {
    if !mode.is_empty() && mode.len() <= 4 && mode.chars().all(|c| c.is_digit(8)) {
        return mode
            .chars()
            .last()
            .is_some_and(|c| matches!(c, '2' | '3' | '6' | '7'));
    }
    mode.split(',').any(|clause| {
        clause.split_once('+').is_some_and(|(who, perms)| {
            (who.is_empty() || who.contains('o') || who.contains('a')) && perms.contains('w')
        })
    })
}

// ----------------------------------------------------------------------
// git
// ----------------------------------------------------------------------

/// Git global options that take a separate value word.
const GIT_VALUE_OPTIONS: &[&str] = &[
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--exec-path",
    "--config-env",
    "--super-prefix",
];

fn check_git(args: &[Word], git: Option<&GitStatusInfo>, out: &mut Vec<RiskDiagnostic>) {
    let Some((index, sub)) = subcommand(args, GIT_VALUE_OPTIONS) else {
        return;
    };
    let rest = args.get(index.saturating_add(1)..).unwrap_or_default();
    match sub.text.as_str() {
        "push" => check_git_push(rest, git, out),
        "reset" if has_long(rest, "--hard") => out.push(caution(
            "Hard reset",
            "git reset --hard discards uncommitted changes".to_owned(),
        )),
        "clean"
            if (has_short(rest, 'f') || has_long(rest, "--force"))
                && !has_short(rest, 'n')
                && !has_long(rest, "--dry-run") =>
        {
            out.push(caution(
                "Delete untracked files",
                "git clean permanently removes untracked files".to_owned(),
            ));
        }
        "checkout"
            if positionals(rest, &[])
                .iter()
                .any(|w| is_everything(&w.text)) =>
        {
            out.push(caution(
                "Discard changes",
                "git checkout overwrites uncommitted changes in the working tree".to_owned(),
            ));
        }
        "restore"
            if positionals(rest, &["-s", "--source"])
                .iter()
                .any(|w| is_everything(&w.text))
                && (!(has_short(rest, 'S') || has_long(rest, "--staged"))
                    || has_short(rest, 'W')
                    || has_long(rest, "--worktree")) =>
        {
            out.push(caution(
                "Discard changes",
                "git restore overwrites uncommitted changes in the working tree".to_owned(),
            ));
        }
        _ => {}
    }
}

/// Pathspecs that cover the whole working tree.
fn is_everything(text: &str) -> bool {
    matches!(text, "." | "./" | ":/" | "*" | ":/*")
}

fn check_git_push(args: &[Word], git: Option<&GitStatusInfo>, out: &mut Vec<RiskDiagnostic>) {
    let positional = positionals(
        args,
        &["-o", "--push-option", "--repo", "--receive-pack", "--exec"],
    );
    let refspecs = positional.get(1..).unwrap_or_default();
    let force = has_long(args, "--force")
        || has_short(args, 'f')
        || refspecs.iter().any(|w| w.text.starts_with('+'));
    if !force {
        return;
    }
    let current = git
        .filter(|info| !info.detached && !info.branch.is_empty())
        .map(|info| info.branch.clone());
    let explicit: Vec<String> = refspecs
        .iter()
        .map(|w| destination(&w.text))
        .map(|dst| match (dst.as_str(), &current) {
            ("HEAD" | "@", Some(branch)) => branch.clone(),
            _ => dst,
        })
        .collect();
    let protected = if explicit.is_empty() {
        current
            .clone()
            .filter(|branch| PROTECTED_BRANCHES.contains(&branch.as_str()))
    } else {
        explicit
            .iter()
            .find(|branch| PROTECTED_BRANCHES.contains(&branch.as_str()))
            .cloned()
    };
    if let Some(branch) = protected {
        out.push(danger(
            "Force push to protected branch",
            format!("Rewrites remote history on {branch}; prefer --force-with-lease"),
        ));
        return;
    }
    let target = explicit
        .first()
        .cloned()
        .or(current)
        .unwrap_or_else(|| "the current branch".to_owned());
    out.push(caution(
        "Force push",
        format!("Rewrites remote history on {target}; prefer --force-with-lease"),
    ));
}

/// Destination branch of a push refspec (`+src:refs/heads/dst` -> `dst`).
fn destination(refspec: &str) -> String {
    let spec = refspec.strip_prefix('+').unwrap_or(refspec);
    let dst = spec.rsplit_once(':').map_or(spec, |(_, dst)| dst);
    dst.strip_prefix("refs/heads/").unwrap_or(dst).to_owned()
}

// ----------------------------------------------------------------------
// kubectl, helm
// ----------------------------------------------------------------------

const KUBECTL_VALUE_OPTIONS: &[&str] = &[
    "-n",
    "--namespace",
    "--context",
    "--cluster",
    "--kubeconfig",
    "--user",
    "-s",
    "--server",
    "--as",
    "-l",
    "--selector",
    "-f",
    "--filename",
];
const HELM_VALUE_OPTIONS: &[&str] = &[
    "-n",
    "--namespace",
    "--kube-context",
    "--kubeconfig",
    "--kube-apiserver",
];

fn check_kubectl(args: &[Word], out: &mut Vec<RiskDiagnostic>) {
    let Some((_, sub)) = subcommand(args, KUBECTL_VALUE_OPTIONS) else {
        return;
    };
    if sub.text != "delete" {
        return;
    }
    let all = has_long(args, "--all") || has_long(args, "--all-namespaces") || has_short(args, 'A');
    cluster_delete(
        "kubectl delete",
        args,
        &["--namespace", "--context", "--cluster"],
        all,
        out,
    );
}

fn check_helm(args: &[Word], out: &mut Vec<RiskDiagnostic>) {
    let Some((_, sub)) = subcommand(args, HELM_VALUE_OPTIONS) else {
        return;
    };
    if !matches!(sub.text.as_str(), "uninstall" | "delete" | "del" | "un") {
        return;
    }
    let all = has_long(args, "--all-namespaces") || has_short(args, 'A');
    cluster_delete(
        "helm uninstall",
        args,
        &["--namespace", "--kube-context"],
        all,
        out,
    );
}

fn cluster_delete(
    label: &str,
    args: &[Word],
    scope_options: &[&str],
    all: bool,
    out: &mut Vec<RiskDiagnostic>,
) {
    let mut scopes = option_values(args, scope_options);
    scopes.extend(option_values(args, &["-n"]));
    if let Some(scope) = scopes
        .iter()
        .find(|value| value.to_ascii_lowercase().contains("prod"))
    {
        out.push(danger(
            "Production delete",
            format!("{label} targets {scope}"),
        ));
    } else if all {
        out.push(danger(
            "Bulk delete",
            format!("{label} applies to every matching resource"),
        ));
    } else {
        out.push(caution(
            "Cluster delete",
            format!("{label} removes live resources"),
        ));
    }
}

// ----------------------------------------------------------------------
// Disks
// ----------------------------------------------------------------------

fn check_dd(args: &[Word], out: &mut Vec<RiskDiagnostic>) {
    for arg in args {
        if let Some(target) = arg.text.strip_prefix("of=")
            && target.starts_with("/dev/")
            && !BENIGN_DEVICES.contains(&target)
            && !target.starts_with("/dev/fd/")
        {
            out.push(danger(
                "Raw disk write",
                format!("dd overwrites the device {target}"),
            ));
        }
    }
}

fn is_block_device(path: &str) -> bool {
    path.strip_prefix("/dev/").is_some_and(|device| {
        BLOCK_DEVICE_PREFIXES
            .iter()
            .any(|prefix| device.starts_with(prefix))
    })
}

// ----------------------------------------------------------------------
// SQL
// ----------------------------------------------------------------------

/// Flags destructive SQL in each pipeline. Lowercase SQL only counts when a
/// SQL client is part of the pipeline; elsewhere only uppercase keywords do.
fn check_sql(commands: &[Command], out: &mut Vec<RiskDiagnostic>) {
    let mut start = 0_usize;
    while start < commands.len() {
        let mut end = start.saturating_add(1);
        while commands.get(end).is_some_and(|c| c.piped) {
            end = end.saturating_add(1);
        }
        let chain = commands.get(start..end).unwrap_or_default();
        let any_case = chain.iter().any(|c| SQL_CLIENTS.contains(&c.name.as_str()));
        let hit = chain.iter().find_map(|command| {
            let mut text = command
                .args
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            for redirect in &command.redirects {
                if let Redirect::Heredoc(body) = redirect {
                    text.push(' ');
                    text.push_str(body);
                }
            }
            destructive_sql(&text, any_case)
        });
        if let Some(statement) = hit {
            out.push(danger(
                "Destructive SQL",
                format!("{statement} permanently removes data"),
            ));
        }
        start = end;
    }
}

fn destructive_sql(text: &str, any_case: bool) -> Option<&'static str> {
    let keyword = |token: &str, expected: &str| {
        if any_case {
            token.eq_ignore_ascii_case(expected)
        } else {
            token == expected
        }
    };
    let tokens: Vec<&str> = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|t| !t.is_empty())
        .collect();
    for pair in tokens.windows(2) {
        let [first, second] = pair else {
            continue;
        };
        if keyword(first, "DROP") {
            for (object, label) in [
                ("TABLE", "DROP TABLE"),
                ("DATABASE", "DROP DATABASE"),
                ("SCHEMA", "DROP SCHEMA"),
            ] {
                if keyword(second, object) {
                    return Some(label);
                }
            }
        }
        if keyword(first, "TRUNCATE") {
            return Some("TRUNCATE");
        }
    }
    None
}

// ----------------------------------------------------------------------
// Argument helpers
// ----------------------------------------------------------------------

/// Arguments before a `--` terminator.
fn options(args: &[Word]) -> impl Iterator<Item = &str> {
    args.iter()
        .map(|w| w.text.as_str())
        .take_while(|text| *text != "--")
}

/// Whether a short option cluster (`-rf`) contains `flag`.
fn has_short(args: &[Word], flag: char) -> bool {
    options(args).any(|text| {
        text.strip_prefix('-')
            .is_some_and(|cluster| !cluster.starts_with('-') && cluster.contains(flag))
    })
}

/// Whether `--name` or `--name=value` is present.
fn has_long(args: &[Word], name: &str) -> bool {
    options(args).any(|text| {
        text.strip_prefix(name)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
    })
}

/// Values of options such as `-n prod`, `-nprod`, `--context=prod`, `--context prod`.
fn option_values(args: &[Word], names: &[&str]) -> Vec<String> {
    let mut values = Vec::new();
    let mut words = args.iter().map(|w| w.text.as_str());
    while let Some(text) = words.next() {
        for name in names {
            let Some(rest) = text.strip_prefix(name) else {
                continue;
            };
            if rest.is_empty() {
                if let Some(value) = words.next() {
                    values.push(value.to_owned());
                }
                break;
            }
            let short = !name.starts_with("--");
            if let Some(value) = rest.strip_prefix('=') {
                values.push(value.to_owned());
            } else if short {
                values.push(rest.to_owned());
            }
        }
    }
    values
}

/// Non-option arguments, skipping the values of `value_options`.
fn positionals<'a>(args: &'a [Word], value_options: &[&str]) -> Vec<&'a Word> {
    let mut out = Vec::new();
    let mut words = args.iter();
    let mut ended = false;
    while let Some(word) = words.next() {
        let text = word.text.as_str();
        if ended || !text.starts_with('-') || text == "-" {
            out.push(word);
        } else if text == "--" {
            ended = true;
        } else if value_options.contains(&text) {
            words.next();
        }
    }
    out
}

/// The first non-option word with its index, skipping global option values.
fn subcommand<'a>(args: &'a [Word], value_options: &[&str]) -> Option<(usize, &'a Word)> {
    let mut skip_next = false;
    for (index, word) in args.iter().enumerate() {
        if std::mem::take(&mut skip_next) {
            continue;
        }
        let text = word.text.as_str();
        if value_options.contains(&text) {
            skip_next = true;
        } else if !text.starts_with('-') {
            return Some((index, word));
        }
    }
    None
}

fn danger(title: &str, reason: String) -> RiskDiagnostic {
    RiskDiagnostic {
        severity: RiskSeverity::Danger,
        title: title.to_owned(),
        reason,
    }
}

fn caution(title: &str, reason: String) -> RiskDiagnostic {
    RiskDiagnostic {
        severity: RiskSeverity::Caution,
        title: title.to_owned(),
        reason,
    }
}
