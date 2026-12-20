//! Back, forward and parent directory steps (`Alt-Left`, `Alt-Right`,
//! `Alt-Up` on an empty line).
//!
//! The stacks follow the shell's working directory, whatever changed it.
//! Arriving at the newest "back" entry counts as a step back, so `cd -`
//! and `Alt-Left` agree. Any other change starts a new branch: it pushes the
//! old directory and forgets the forward stack, like a browser.

use super::Deck;
use crate::proto::{DirStep, Effect};

/// Most directories kept in each direction.
const MAX_STEPS: usize = 64;

/// Visited directories on either side of the current one.
#[derive(Debug, Clone, Default)]
pub(super) struct DirHistory {
    back: Vec<String>,
    forward: Vec<String>,
    /// The back or forward step whose `cd` is still running.
    pending: Option<(DirStep, String)>,
}

impl DirHistory {
    /// Settles the pending step once its `cd` exits. A failed `cd` means the
    /// directory is gone or closed to you, so it leaves its stack instead of
    /// blocking every older entry. Returns whether a directory was dropped.
    pub(super) fn finish_step(&mut self, exit_code: i32) -> bool {
        let Some((step, target)) = self.pending.take() else {
            return false;
        };
        let stack = match step {
            DirStep::Back => &mut self.back,
            DirStep::Forward => &mut self.forward,
            DirStep::Parent => return false,
        };
        if exit_code == 0 || stack.last() != Some(&target) {
            return false;
        }
        stack.pop();
        true
    }

    /// Records that the shell moved from `old` to `new`.
    pub(super) fn on_change(&mut self, old: &str, new: &str) {
        if old.is_empty() || old == new {
            return;
        }
        if self.back.last().is_some_and(|dir| dir == new) {
            self.back.pop();
            push_bounded(&mut self.forward, old);
        } else if self.forward.last().is_some_and(|dir| dir == new) {
            self.forward.pop();
            push_bounded(&mut self.back, old);
        } else {
            push_bounded(&mut self.back, old);
            self.forward.clear();
        }
    }

    /// The directory a back or forward step would go to.
    fn target(&self, step: DirStep) -> Option<&str> {
        match step {
            DirStep::Back => self.back.last(),
            DirStep::Forward => self.forward.last(),
            DirStep::Parent => None,
        }
        .map(String::as_str)
    }
}

fn push_bounded(stack: &mut Vec<String>, dir: &str) {
    if stack.last().is_some_and(|last| last == dir) {
        return;
    }
    if stack.len() >= MAX_STEPS {
        stack.remove(0);
    }
    stack.push(dir.to_owned());
}

/// The parent of absolute directory `cwd`, or `None` at the root.
fn parent(cwd: &str) -> Option<&str> {
    let trimmed = cwd.trim_end_matches('/');
    let (head, _) = trimmed.rsplit_once('/')?;
    Some(if head.is_empty() { "/" } else { head })
}

impl Deck {
    /// Runs `cd` to the directory `step` names, as `Alt-C` would.
    pub(super) fn step_directory(&mut self, step: DirStep, effects: &mut Vec<Effect>) {
        let cwd = self.last_meta.cwd.as_str();
        let target = match step {
            DirStep::Parent => parent(cwd),
            _ => self.dirs.target(step),
        };
        let notice = match target.map(|dir| (dir, crate::overlay::cd_command(dir))) {
            Some((dir, Some(command))) => {
                if step != DirStep::Parent {
                    self.dirs.pending = Some((step, dir.to_owned()));
                }
                self.submit(command, effects);
                return;
            }
            // `cd_command` refuses names with control characters, such as a
            // newline, because they cannot be typed back safely.
            Some((_, None)) => "Can't go there: the directory name has control characters",
            None => match step {
                DirStep::Back => "No earlier directory",
                DirStep::Forward => "No later directory",
                DirStep::Parent => "Already at the top",
            },
        };
        self.prompt_notice = Some(notice);
        self.redraw(effects);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_forward_and_new_branches_behave_like_a_browser() {
        let mut dirs = DirHistory::default();
        dirs.on_change("/a", "/b");
        dirs.on_change("/b", "/c");
        assert_eq!(dirs.target(DirStep::Back), Some("/b"));
        dirs.on_change("/c", "/b");
        assert_eq!(dirs.target(DirStep::Back), Some("/a"));
        assert_eq!(dirs.target(DirStep::Forward), Some("/c"));
        dirs.on_change("/b", "/c");
        assert_eq!(dirs.target(DirStep::Forward), None);
        assert_eq!(dirs.target(DirStep::Back), Some("/b"));
        dirs.on_change("/c", "/b");
        dirs.on_change("/b", "/z");
        assert_eq!(dirs.target(DirStep::Forward), None, "a new branch");
        assert_eq!(dirs.back, ["/a", "/b"]);
    }

    #[test]
    fn stacks_stay_bounded_and_skip_repeats() {
        let mut dirs = DirHistory::default();
        dirs.on_change("", "/start");
        assert_eq!(
            dirs.back,
            Vec::<String>::new(),
            "the first report is no move"
        );
        for index in 0..100 {
            dirs.on_change(&format!("/d{index}"), &format!("/d{}", index + 1));
        }
        assert_eq!(dirs.back.len(), MAX_STEPS);
        assert_eq!(dirs.target(DirStep::Back), Some("/d99"));
    }

    #[test]
    fn a_failed_step_drops_its_directory() {
        let mut dirs = DirHistory::default();
        dirs.on_change("/a", "/gone");
        dirs.on_change("/gone", "/c");
        dirs.pending = Some((DirStep::Back, "/gone".to_owned()));
        assert!(dirs.finish_step(1));
        assert_eq!(dirs.target(DirStep::Back), Some("/a"));
        assert!(!dirs.finish_step(1), "nothing pending");

        dirs.pending = Some((DirStep::Back, "/a".to_owned()));
        assert!(!dirs.finish_step(0), "success keeps it for on_change");
        assert_eq!(dirs.target(DirStep::Back), Some("/a"));
    }

    #[test]
    fn parent_of_absolute_paths() {
        assert_eq!(parent("/home/me"), Some("/home"));
        assert_eq!(parent("/home/me/"), Some("/home"));
        assert_eq!(parent("/home"), Some("/"));
        assert_eq!(parent("/"), None);
        assert_eq!(parent(""), None);
    }
}
