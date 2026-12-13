//! Built-in spec for `git`.

use crate::info::spec::{CommandSpec, FlagSpec};

/// `git` and its everyday subcommands.
pub static GIT: CommandSpec = CommandSpec::new("git", "Distributed version control system")
    .args("<command> [<args>]")
    .flags(&[
        FlagSpec::short("-C", "Run as if git was started in <path>")
            .arg("<path>")
            .repeatable(),
        FlagSpec::short("-c", "Set a config value for this invocation")
            .arg("<name>=<value>")
            .repeatable(),
        FlagSpec::long("--no-pager", "Do not pipe output into a pager"),
        FlagSpec::long("--version", "Print the git version"),
    ])
    .subcommands(&[
        STATUS,
        CHECKOUT,
        SWITCH,
        COMMIT,
        PUSH,
        PULL,
        REBASE,
        LOG,
        DIFF,
        STASH,
        BRANCH,
        WORKTREE,
        BISECT,
        CHERRY_PICK,
        RESET,
        RESTORE,
        MERGE,
        FETCH,
        ADD,
        CLONE,
    ])
    .examples(&["git status -sb", "git log --oneline --graph"]);

const STATUS: CommandSpec = CommandSpec::new("status", "Show the working tree status")
    .args("[<pathspec>...]")
    .flags(&[
        FlagSpec::both("-s", "--short", "Give the output in short format"),
        FlagSpec::both("-b", "--branch", "Show branch and tracking info"),
        FlagSpec::both(
            "-u",
            "--untracked-files",
            "Show untracked files (no|normal|all)",
        )
        .arg("[<mode>]"),
        FlagSpec::long("--ignored", "Also show ignored files"),
    ])
    .examples(&["git status -sb", "git status --ignored", "git status -uall"]);

const CHECKOUT: CommandSpec =
    CommandSpec::new("checkout", "Switch branches or restore working tree files")
        .aliases(&["co"])
        .args("<branch | path>")
        .flags(&[
            FlagSpec::short("-b", "Create and switch to a new branch").arg("<new-branch>"),
            FlagSpec::short("-B", "Create or reset a branch and switch to it").arg("<branch>"),
            FlagSpec::long("--track", "Set upstream tracking for the new branch"),
            FlagSpec::long("--detach", "Check out a commit with a detached HEAD"),
            FlagSpec::both("-f", "--force", "Throw away local modifications"),
            FlagSpec::short("-p", "Interactively select hunks to discard"),
            FlagSpec::both("-q", "--quiet", "Suppress feedback messages"),
            FlagSpec::long("--ours", "Check out stage #2 (ours) for unmerged paths"),
            FlagSpec::long("--theirs", "Check out stage #3 (theirs) for unmerged paths"),
            FlagSpec::long("--orphan", "Create a new branch with no history").arg("<new-branch>"),
        ])
        .examples(&[
            "git checkout -b fix/pty-eof",
            "git checkout main -- Cargo.lock",
            "git checkout --detach HEAD~1",
            "git checkout -p main -- Cargo.toml",
        ]);

const SWITCH: CommandSpec = CommandSpec::new("switch", "Switch to another branch")
    .args("<branch>")
    .flags(&[
        FlagSpec::both("-c", "--create", "Create and switch to a new branch").arg("<new-branch>"),
        FlagSpec::both(
            "-C",
            "--force-create",
            "Create or reset a branch and switch to it",
        )
        .arg("<new-branch>"),
        FlagSpec::both("-d", "--detach", "Switch to a commit with a detached HEAD"),
        FlagSpec::long("--track", "Set upstream tracking for the new branch"),
        FlagSpec::long("--discard-changes", "Throw away local modifications"),
    ])
    .examples(&["git switch -c feat/info-panel", "git switch -"]);

const COMMIT: CommandSpec = CommandSpec::new("commit", "Record changes to the repository")
    .aliases(&["ci"])
    .args("[<pathspec>...]")
    .flags(&[
        FlagSpec::both("-m", "--message", "Use the given commit message")
            .arg("<msg>")
            .repeatable(),
        FlagSpec::both("-a", "--all", "Stage all modified and deleted files first"),
        FlagSpec::long("--amend", "Replace the tip of the current branch"),
        FlagSpec::long("--no-edit", "Reuse the existing commit message"),
        FlagSpec::both("-p", "--patch", "Interactively choose hunks to commit"),
        FlagSpec::both("-s", "--signoff", "Add a Signed-off-by trailer"),
        FlagSpec::long("--fixup", "Create a fixup commit for <commit>").arg("<commit>"),
        FlagSpec::both(
            "-v",
            "--verbose",
            "Show the diff in the commit message editor",
        ),
        FlagSpec::long("--allow-empty", "Allow a commit with no changes"),
    ])
    .examples(&[
        "git commit -m \"fix: handle PTY EOF\"",
        "git commit --amend --no-edit",
        "git commit -a -m \"chore: update lockfile\"",
        "git commit -p",
    ]);

const PUSH: CommandSpec = CommandSpec::new("push", "Update remote refs with local commits")
    .args("[<remote>] [<branch>]")
    .flags(&[
        FlagSpec::both(
            "-u",
            "--set-upstream",
            "Set the upstream for the pushed branch",
        ),
        FlagSpec::long(
            "--force-with-lease",
            "Force push only if the remote is unchanged",
        ),
        FlagSpec::both("-f", "--force", "Force update remote refs (dangerous)"),
        FlagSpec::long("--tags", "Push all tags"),
        FlagSpec::both("-d", "--delete", "Delete the named remote refs"),
        FlagSpec::both("-n", "--dry-run", "Show what would be pushed"),
    ])
    .examples(&[
        "git push -u origin HEAD",
        "git push --force-with-lease",
        "git push --tags",
        "git push -d origin old-branch",
    ]);

const PULL: CommandSpec = CommandSpec::new("pull", "Fetch from a remote and integrate changes")
    .args("[<remote>] [<branch>]")
    .flags(&[
        FlagSpec::both(
            "-r",
            "--rebase",
            "Rebase local commits onto the fetched branch",
        ),
        FlagSpec::long("--ff-only", "Only fast-forward; refuse to merge"),
        FlagSpec::long("--no-rebase", "Merge instead of rebasing"),
        FlagSpec::long(
            "--autostash",
            "Stash local changes before and restore after",
        ),
    ])
    .examples(&["git pull --rebase", "git pull --ff-only origin main"]);

const REBASE: CommandSpec = CommandSpec::new("rebase", "Reapply commits on top of another base")
    .args("[<upstream>]")
    .flags(&[
        FlagSpec::both("-i", "--interactive", "Edit the list of commits to rebase"),
        FlagSpec::long("--continue", "Continue after resolving conflicts"),
        FlagSpec::long("--abort", "Abort and restore the original branch"),
        FlagSpec::long("--skip", "Skip the current patch"),
        FlagSpec::long("--onto", "Rebase onto <newbase> instead of <upstream>").arg("<newbase>"),
        FlagSpec::long("--autosquash", "Apply fixup!/squash! commits automatically"),
        FlagSpec::long(
            "--autostash",
            "Stash local changes before and restore after",
        ),
    ])
    .examples(&[
        "git rebase -i HEAD~3",
        "git rebase --onto main feature~2",
        "git rebase --continue",
        "git rebase --abort",
    ]);

const LOG: CommandSpec = CommandSpec::new("log", "Show commit history")
    .args("[<revision-range>] [-- <path>...]")
    .flags(&[
        FlagSpec::long("--oneline", "Show each commit on a single line"),
        FlagSpec::long("--graph", "Draw the branch graph"),
        FlagSpec::short("-n", "Limit the number of commits").arg("<count>"),
        FlagSpec::both("-p", "--patch", "Show the diff of each commit"),
        FlagSpec::long("--stat", "Show a diffstat for each commit"),
        FlagSpec::long("--author", "Only commits by a matching author").arg("<pattern>"),
        FlagSpec::long("--since", "Only commits newer than <date>").arg("<date>"),
        FlagSpec::short("-S", "Find commits that add or remove <string>").arg("<string>"),
        FlagSpec::long("--follow", "Follow a file across renames"),
        FlagSpec::long("--all", "Show all refs, not just HEAD"),
    ])
    .examples(&[
        "git log --oneline --graph --all",
        "git log -p -- src/main.rs",
        "git log --stat -n 5",
        "git log -S \"build_info_view\"",
    ]);

const DIFF: CommandSpec = CommandSpec::new("diff", "Show changes between commits or the worktree")
    .args("[<commit>] [-- <path>...]")
    .flags(&[
        FlagSpec::long("--staged", "Show staged changes (same as --cached)"),
        FlagSpec::long("--cached", "Show staged changes"),
        FlagSpec::long("--stat", "Show a diffstat instead of a patch"),
        FlagSpec::long("--name-only", "Show only names of changed files"),
        FlagSpec::long("--word-diff", "Show a word-level diff"),
        FlagSpec::long("--check", "Warn about whitespace errors"),
    ])
    .examples(&[
        "git diff --staged",
        "git diff main...HEAD --stat",
        "git diff --name-only HEAD~1",
    ]);

const STASH_PUSH_FLAGS: &[FlagSpec] = &[
    FlagSpec::both("-u", "--include-untracked", "Also stash untracked files"),
    FlagSpec::both("-m", "--message", "Describe the stash entry").arg("<msg>"),
    FlagSpec::both("-p", "--patch", "Interactively choose hunks to stash"),
    FlagSpec::both("-k", "--keep-index", "Keep staged changes in the index"),
];

const STASH: CommandSpec = CommandSpec::new("stash", "Stash away local changes")
    .args("[push | pop | apply | list | show | drop]")
    .flags(STASH_PUSH_FLAGS)
    .subcommands(&[
        CommandSpec::new("push", "Save local changes to a new stash entry")
            .args("[<pathspec>...]")
            .flags(STASH_PUSH_FLAGS)
            .examples(&[
                "git stash push -u -m \"wip: info panel\"",
                "git stash push -p -- src/",
            ]),
        CommandSpec::new("pop", "Apply the latest stash and drop it")
            .args("[<stash>]")
            .examples(&["git stash pop", "git stash pop stash@{1}"]),
        CommandSpec::new("apply", "Apply a stash without dropping it")
            .args("[<stash>]")
            .examples(&["git stash apply", "git stash apply stash@{0}"]),
        CommandSpec::new("list", "List stash entries").examples(&["git stash list"]),
        CommandSpec::new("show", "Show the changes in a stash entry")
            .args("[<stash>]")
            .flags(&[
                FlagSpec::both("-p", "--patch", "Show the stash entry in patch form"),
                FlagSpec::long("--stat", "Show a diffstat summary"),
            ])
            .examples(&["git stash show -p", "git stash show stash@{0}"]),
        CommandSpec::new("drop", "Remove a stash entry")
            .args("[<stash>]")
            .examples(&["git stash drop stash@{0}"]),
    ])
    .examples(&["git stash -u -m \"wip: info panel\"", "git stash pop"]);

const BRANCH: CommandSpec = CommandSpec::new("branch", "List, create, or delete branches")
    .args("[<branch>] [<start-point>]")
    .flags(&[
        FlagSpec::both("-a", "--all", "List local and remote-tracking branches"),
        FlagSpec::both("-d", "--delete", "Delete a fully merged branch"),
        FlagSpec::short("-D", "Force delete a branch"),
        FlagSpec::both("-m", "--move", "Rename a branch"),
        FlagSpec::both("-v", "--verbose", "Show the tip commit of each branch"),
        FlagSpec::long("--merged", "Only branches merged into HEAD"),
        FlagSpec::both("-u", "--set-upstream-to", "Set the upstream of a branch").arg("<upstream>"),
        FlagSpec::long("--show-current", "Print the current branch name"),
    ])
    .examples(&[
        "git branch -vv",
        "git branch -d fix/pty-eof",
        "git branch -a",
        "git branch --show-current",
    ]);

const WORKTREE: CommandSpec = CommandSpec::new("worktree", "Manage multiple working trees")
    .args("<add | list | remove | prune>")
    .subcommands(&[
        CommandSpec::new("add", "Create a new working tree")
            .args("<path> [<commit-ish>]")
            .flags(&[
                FlagSpec::short("-b", "Create a new branch for the worktree").arg("<new-branch>"),
                FlagSpec::long("--detach", "Check out with a detached HEAD"),
            ])
            .examples(&[
                "git worktree add -b feat/x ../repo-feat-x",
                "git worktree add ../hotfix main",
            ]),
        CommandSpec::new("list", "List working trees").examples(&["git worktree list"]),
        CommandSpec::new("remove", "Remove a working tree")
            .args("<worktree>")
            .examples(&["git worktree remove ../hotfix"]),
        CommandSpec::new("prune", "Prune stale worktree metadata")
            .examples(&["git worktree prune"]),
    ])
    .examples(&["git worktree add ../hotfix main", "git worktree list"]);

const BISECT: CommandSpec = CommandSpec::new(
    "bisect",
    "Binary search for the commit that introduced a bug",
)
.args("<start | good | bad | reset | run>")
.subcommands(&[
    CommandSpec::new("start", "Start a bisect session")
        .args("[<bad> [<good>...]]")
        .examples(&["git bisect start HEAD v1.0"]),
    CommandSpec::new("good", "Mark a revision as good")
        .args("[<rev>]")
        .examples(&["git bisect good", "git bisect good v1.0"]),
    CommandSpec::new("bad", "Mark a revision as bad")
        .args("[<rev>]")
        .examples(&["git bisect bad", "git bisect bad HEAD"]),
    CommandSpec::new("skip", "Skip an untestable revision")
        .args("[<rev>]")
        .examples(&["git bisect skip"]),
    CommandSpec::new("reset", "End the bisect session").examples(&["git bisect reset"]),
    CommandSpec::new("run", "Bisect automatically with a test command")
        .args("<cmd> [<args>...]")
        .examples(&["git bisect run cargo test"]),
])
.examples(&["git bisect start HEAD v1.0", "git bisect run cargo test"]);

const CHERRY_PICK: CommandSpec =
    CommandSpec::new("cherry-pick", "Apply the changes of existing commits")
        .args("<commit>...")
        .flags(&[
            FlagSpec::short("-x", "Record the original commit in the message"),
            FlagSpec::both("-n", "--no-commit", "Apply without committing"),
            FlagSpec::long("--continue", "Continue after resolving conflicts"),
            FlagSpec::long("--abort", "Cancel and restore the previous state"),
        ])
        .examples(&["git cherry-pick -x abc1234", "git cherry-pick main~2..main"]);

const RESET: CommandSpec = CommandSpec::new("reset", "Reset HEAD, the index, or the worktree")
    .args("[<commit>] [-- <path>...]")
    .flags(&[
        FlagSpec::long("--soft", "Move HEAD only; keep index and worktree"),
        FlagSpec::long("--mixed", "Reset the index but keep the worktree (default)"),
        FlagSpec::long("--hard", "Discard index and worktree changes (destructive)"),
        FlagSpec::both("-p", "--patch", "Interactively unstage hunks"),
    ])
    .examples(&["git reset --soft HEAD~1", "git reset HEAD -- src/lib.rs"]);

const RESTORE: CommandSpec = CommandSpec::new("restore", "Restore working tree files")
    .args("<pathspec>...")
    .flags(&[
        FlagSpec::both("-S", "--staged", "Restore the index (unstage)"),
        FlagSpec::both("-W", "--worktree", "Restore the working tree (default)"),
        FlagSpec::both("-s", "--source", "Restore from <tree> instead of the index").arg("<tree>"),
        FlagSpec::both("-p", "--patch", "Interactively choose hunks"),
    ])
    .examples(&[
        "git restore --staged src/main.rs",
        "git restore -s main -- Cargo.lock",
    ]);

const MERGE: CommandSpec = CommandSpec::new("merge", "Join two or more histories together")
    .args("<commit>...")
    .flags(&[
        FlagSpec::long("--no-ff", "Always create a merge commit"),
        FlagSpec::long("--ff-only", "Refuse unless a fast-forward is possible"),
        FlagSpec::long(
            "--squash",
            "Squash changes into the index without committing",
        ),
        FlagSpec::long("--abort", "Abort the merge and restore the previous state"),
        FlagSpec::long("--continue", "Conclude the merge after resolving conflicts"),
        FlagSpec::short("-m", "Set the merge commit message").arg("<msg>"),
    ])
    .examples(&["git merge --no-ff feat/info-panel", "git merge --abort"]);

const FETCH: CommandSpec = CommandSpec::new("fetch", "Download objects and refs from a remote")
    .args("[<remote>] [<refspec>...]")
    .flags(&[
        FlagSpec::long("--all", "Fetch all remotes"),
        FlagSpec::both("-p", "--prune", "Remove stale remote-tracking refs"),
        FlagSpec::both("-t", "--tags", "Fetch all tags"),
        FlagSpec::long("--depth", "Limit history to <depth> commits").arg("<depth>"),
    ])
    .examples(&["git fetch --all --prune", "git fetch origin main"]);

const ADD: CommandSpec = CommandSpec::new("add", "Add file contents to the index")
    .args("<pathspec>...")
    .flags(&[
        FlagSpec::both("-p", "--patch", "Interactively choose hunks to stage"),
        FlagSpec::both("-A", "--all", "Stage all changes, including deletions"),
        FlagSpec::both("-u", "--update", "Stage modified and deleted tracked files"),
        FlagSpec::both("-n", "--dry-run", "Show what would be added"),
    ])
    .examples(&["git add -p", "git add -A"]);

const CLONE: CommandSpec = CommandSpec::new("clone", "Clone a repository into a new directory")
    .args("<repository> [<directory>]")
    .flags(&[
        FlagSpec::long("--depth", "Create a shallow clone of <depth> commits").arg("<depth>"),
        FlagSpec::both("-b", "--branch", "Check out <branch> instead of HEAD").arg("<branch>"),
        FlagSpec::long(
            "--recurse-submodules",
            "Initialize submodules after cloning",
        ),
    ])
    .examples(&[
        "git clone --depth 1 https://github.com/rust-lang/rust",
        "git clone -b main --recurse-submodules <repo>",
    ]);
