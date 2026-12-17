//! Option and precommand-wrapper parsing shared by the info panel, offline
//! completions, and package intent detection.

use super::{basename, is_assignment};

/// Precommand words that run the following word as the real command.
pub const WRAPPERS: &[&str] = &[
    "sudo", "doas", "pkexec", "env", "time", "nohup", "nice", "command", "exec", "builtin",
    "noglob",
];

/// Where the real command starts behind assignments and precommand wrappers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandStart {
    /// Index of the command word.
    pub index: usize,
    /// Whether a wrapper keeps the command from simply running on this system:
    /// another root (`sudo -R`), a split string (`env -S`), or a mere lookup
    /// (`command -v`).
    pub redirected: bool,
}

/// Skips `NAME=value` assignments and precommand wrappers (`sudo`, `env`, ...)
/// with their options and option values to find the real command word.
pub fn command_start(words: &[String]) -> Option<CommandStart> {
    let mut index = 0_usize;
    let mut redirected = false;
    loop {
        let word = words.get(index)?;
        if is_assignment(word) {
            index = index.saturating_add(1);
            continue;
        }
        let wrapper = basename(word);
        if !WRAPPERS.contains(&wrapper) {
            return Some(CommandStart { index, redirected });
        }
        index = index.saturating_add(1);
        while let Some(option) = words.get(index).filter(|word| word.starts_with('-')) {
            index = index.saturating_add(1);
            if option == "--" {
                break;
            }
            let values = read_option(
                option,
                |flag| wrapper_option_values(wrapper, flag),
                |flag, _| redirected |= wrapper_option_redirects(wrapper, flag),
            );
            index = index.saturating_add(values);
        }
    }
}

/// Reads one option token and returns how many following words are its values.
///
/// `arity` tells how many values a flag spelling such as `-u` or `--user`
/// takes. `visit` receives every flag with the value attached to it:
/// `--root=/mnt`, `-r/mnt`, and each letter of a bundle such as `-Syu`.
pub fn read_option<'a>(
    token: &'a str,
    arity: impl Fn(&str) -> usize,
    mut visit: impl FnMut(&str, Option<&'a str>),
) -> usize {
    if token.starts_with("--") {
        let (name, value) = token
            .split_once('=')
            .map_or((token, None), |(name, value)| (name, Some(value)));
        visit(name, value);
        return arity(name).saturating_sub(usize::from(value.is_some()));
    }
    let mut letters = token.strip_prefix('-').unwrap_or_default().chars();
    let mut flag = String::with_capacity(5);
    while let Some(letter) = letters.next() {
        flag.clear();
        flag.push('-');
        flag.push(letter);
        let values = arity(&flag);
        if values == 0 {
            visit(&flag, None);
            continue;
        }
        let attached = letters.as_str();
        if attached.is_empty() {
            visit(&flag, None);
            return values;
        }
        visit(&flag, Some(attached.strip_prefix('=').unwrap_or(attached)));
        return values.saturating_sub(1);
    }
    0
}

/// Number of values `flag` of precommand `wrapper` takes.
fn wrapper_option_values(wrapper: &str, flag: &str) -> usize {
    let takes_value = match wrapper {
        "sudo" => matches!(
            flag,
            "-u" | "-g"
                | "-h"
                | "-p"
                | "-C"
                | "-D"
                | "-r"
                | "-t"
                | "-U"
                | "-T"
                | "-R"
                | "--user"
                | "--group"
                | "--host"
                | "--prompt"
                | "--close-from"
                | "--chdir"
                | "--role"
                | "--type"
                | "--other-user"
                | "--command-timeout"
                | "--chroot"
        ),
        "doas" => matches!(flag, "-u" | "-C"),
        "pkexec" => matches!(flag, "-u" | "--user"),
        "env" => matches!(
            flag,
            "-u" | "-C" | "-S" | "-a" | "--unset" | "--chdir" | "--split-string" | "--argv0"
        ),
        "nice" => matches!(flag, "-n" | "--adjustment"),
        "exec" => flag == "-a",
        "time" => matches!(flag, "-f" | "-o" | "--format" | "--output"),
        _ => false,
    };
    usize::from(takes_value)
}

/// Whether `flag` of `wrapper` runs the command elsewhere or not at all.
fn wrapper_option_redirects(wrapper: &str, flag: &str) -> bool {
    match wrapper {
        "sudo" => matches!(flag, "-R" | "--chroot"),
        "env" => matches!(flag, "-S" | "--split-string"),
        "command" => matches!(flag, "-v" | "-V"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(line: &str) -> Option<(usize, bool)> {
        let words: Vec<String> = line.split(' ').map(str::to_owned).collect();
        command_start(&words).map(|found| (found.index, found.redirected))
    }

    #[test]
    fn wrappers_options_and_assignments_are_skipped() {
        for (line, index) in [
            ("git status", 0),
            ("A=1 B=2 git", 2),
            ("sudo git", 1),
            ("sudo -u root git", 3),
            ("sudo -uroot git", 2),
            ("sudo -nu root git", 3),
            ("sudo -g wheel --user=root git", 4),
            ("sudo -- git", 2),
            ("env -u FOO -i A=1 git", 5),
            ("nice -n 10 nohup git", 4),
            ("nice -10 git", 2),
            ("/usr/bin/sudo -E command -p git", 4),
            ("pkexec --user root git", 3),
        ] {
            assert_eq!(start(line), Some((index, false)), "{line}");
        }
    }

    #[test]
    fn incomplete_and_redirected_wrappers_are_reported() {
        assert_eq!(start("sudo"), None);
        assert_eq!(start("sudo -u"), None);
        assert_eq!(start("sudo -u root"), None);
        assert_eq!(start("sudo -R /mnt git"), Some((3, true)));
        assert_eq!(start("command -v git"), Some((2, true)));
    }
}
