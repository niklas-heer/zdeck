//! "Did you mean" suggestions for a mistyped command word.
//!
//! A suggestion is a known name within a small edit distance of the typed
//! word. Swapping two neighbouring letters (`gti` for `git`) counts as one
//! edit. Short words allow one edit and longer words two, so a suggestion is
//! a plausible typo rather than a different command.

use crate::proto::ShellNames;

/// Words shorter than this get no suggestion: every two-letter name is one
/// edit away from many others.
const MIN_WORD_CHARS: usize = 2;

/// Words up to this many characters allow one edit; longer words allow two.
const ONE_EDIT_MAX_CHARS: usize = 4;

/// Known names closest to `word`, best first.
///
/// Every returned name has the smallest edit distance found. Ties keep a
/// name of the same length first (a swap or a wrong letter is likelier than a
/// missing one), then sort by name, so the result is deterministic. Shell
/// functions starting with `_` are internal helpers and only match a word
/// that starts with `_` too.
pub(super) fn closest_names<'a>(names: &'a ShellNames, word: &str) -> Vec<&'a str> {
    let typed: Vec<char> = word.chars().collect();
    if typed.len() < MIN_WORD_CHARS {
        return Vec::new();
    }
    let mut limit: usize = if typed.len() <= ONE_EDIT_MAX_CHARS {
        1
    } else {
        2
    };
    let hidden = |table_is_functions: bool, name: &str| {
        table_is_functions && name.starts_with('_') && !word.starts_with('_')
    };
    let mut best: Vec<&'a str> = Vec::new();
    let mut scratch = Scratch::default();
    for (is_functions, table) in [
        (false, &names.aliases),
        (true, &names.functions),
        (false, &names.builtins),
        (false, &names.commands),
    ] {
        for name in table {
            if hidden(is_functions, name) || too_far(name, typed.len(), limit) {
                continue;
            }
            let Some(distance) = scratch.distance(&typed, name, limit) else {
                continue;
            };
            if distance < limit {
                best.clear();
                limit = distance;
            }
            if distance == limit && !best.contains(&name.as_str()) {
                best.push(name);
            }
        }
    }
    best.sort_by(|a, b| {
        let a_len = a.chars().count().abs_diff(typed.len());
        let b_len = b.chars().count().abs_diff(typed.len());
        a_len.cmp(&b_len).then_with(|| a.cmp(b))
    });
    best
}

/// Whether `name` has more than `limit` characters more or fewer than a word
/// of `chars` characters, judged from its byte length alone where possible.
///
/// A name has at most as many characters as bytes, and at least a quarter as
/// many. ASCII names have exactly as many, which covers almost every command.
const fn too_far(name: &str, chars: usize, limit: usize) -> bool {
    let bytes = name.len();
    let longest = chars.saturating_add(limit);
    bytes.saturating_add(limit) < chars
        || (bytes > longest && (name.is_ascii() || bytes > longest.saturating_mul(4)))
}

/// Reusable rows for the edit distance table.
#[derive(Default)]
struct Scratch {
    name: Vec<char>,
    before: Vec<usize>,
    previous: Vec<usize>,
    current: Vec<usize>,
}

impl Scratch {
    /// Optimal string alignment distance between `typed` and `name`, or
    /// `None` once it must exceed `limit`.
    fn distance(&mut self, typed: &[char], name: &str, limit: usize) -> Option<usize> {
        self.name.clear();
        self.name.extend(name.chars());
        let (a, b) = (typed, self.name.as_slice());
        if a.len().abs_diff(b.len()) > limit {
            return None;
        }
        let width = b.len().saturating_add(1);
        self.before.clear();
        self.before.resize(width, 0);
        self.previous.clear();
        self.previous.extend(0..width);
        self.current.clear();
        self.current.resize(width, 0);
        for (i, &ca) in a.iter().enumerate() {
            let row = i.saturating_add(1);
            if let Some(first) = self.current.first_mut() {
                *first = row;
            }
            let mut row_min = row;
            for (j, &cb) in b.iter().enumerate() {
                let col = j.saturating_add(1);
                let cost = usize::from(ca != cb);
                let substitute = self
                    .previous
                    .get(j)
                    .copied()
                    .unwrap_or(usize::MAX)
                    .saturating_add(cost);
                let delete = self
                    .previous
                    .get(col)
                    .copied()
                    .unwrap_or(usize::MAX)
                    .saturating_add(1);
                let insert = self
                    .current
                    .get(j)
                    .copied()
                    .unwrap_or(usize::MAX)
                    .saturating_add(1);
                let mut value = substitute.min(delete).min(insert);
                if i > 0
                    && j > 0
                    && a.get(i.saturating_sub(1)) == Some(&cb)
                    && b.get(j.saturating_sub(1)) == Some(&ca)
                {
                    let swap = self
                        .before
                        .get(j.saturating_sub(1))
                        .copied()
                        .unwrap_or(usize::MAX);
                    value = value.min(swap.saturating_add(1));
                }
                if let Some(cell) = self.current.get_mut(col) {
                    *cell = value;
                }
                row_min = row_min.min(value);
            }
            if row_min > limit {
                return None;
            }
            std::mem::swap(&mut self.before, &mut self.previous);
            std::mem::swap(&mut self.previous, &mut self.current);
        }
        self.previous
            .last()
            .copied()
            .filter(|&distance| distance <= limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(commands: &[&str]) -> ShellNames {
        ShellNames {
            commands: commands.iter().map(|&name| name.to_owned()).collect(),
            ..ShellNames::default()
        }
    }

    fn distance(a: &str, b: &str) -> Option<usize> {
        let typed: Vec<char> = a.chars().collect();
        Scratch::default().distance(&typed, b, 3)
    }

    #[test]
    fn swaps_count_as_one_edit() {
        assert_eq!(distance("gti", "git"), Some(1));
        assert_eq!(distance("sl", "ls"), Some(1));
        assert_eq!(distance("dokcer", "docker"), Some(1));
        assert_eq!(distance("kubectl", "kubectl"), Some(0));
        assert_eq!(distance("pyhton3", "python3"), Some(1));
        assert_eq!(distance("abc", "xyz"), Some(3));
        assert_eq!(distance("a", "abcde"), None);
    }

    #[test]
    fn suggests_the_closest_names_with_same_length_first() {
        let names = names(&["git", "gt", "gitk", "grep", "docker", "dockerd"]);
        assert_eq!(closest_names(&names, "gti"), ["git", "gt"]);
        assert_eq!(closest_names(&names, "dokcer"), ["docker"]);
        assert_eq!(closest_names(&names, "gi"), ["gt", "git"]);
    }

    #[test]
    fn short_words_allow_one_edit_and_longer_words_two() {
        let names = names(&["make", "kubectl"]);
        assert!(closest_names(&names, "mkea").is_empty(), "two edits");
        assert_eq!(closest_names(&names, "kubetcl"), ["kubectl"]);
        assert_eq!(closest_names(&names, "kubctel"), ["kubectl"]);
        assert!(closest_names(&names, "m").is_empty(), "too short");
    }

    #[test]
    fn history_breaks_ties_among_any_number_of_close_names() {
        let close: Vec<String> = ('a'..='h')
            .chain(['z'])
            .map(|ch| format!("git{ch}"))
            .collect();
        let names = ShellNames {
            commands: close,
            ..ShellNames::default()
        };
        let fix =
            crate::syntax::suggest_command(&names, "gitx", |name| usize::from(name == "gitz"));
        assert_eq!(fix.as_deref(), Some("gitz"));
    }

    #[test]
    fn internal_functions_stay_hidden() {
        let names = ShellNames {
            functions: vec!["_git".to_owned(), "gitx".to_owned()],
            ..ShellNames::default()
        };
        assert_eq!(closest_names(&names, "gitt"), ["gitx"]);
        assert_eq!(closest_names(&names, "_gti"), ["_git"]);
    }
}
