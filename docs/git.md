# Git actions and inspection

Press **F4** (or **Alt-K**), search for `branches` or `git`, and press **Enter** to open the Git picker. Every row puts an editable `git` command at your prompt. Nothing runs until you review the command and press **Enter** again at the prompt.

## What you can do

The Git picker covers four groups of actions for the repository containing your current directory:

| Group | Commands staged | When shown |
| --- | --- | --- |
| Interactive hunks | `git add -p`, `git restore --staged -p` | Tracked files have unstaged or staged changes. Hunk unstaging requires at least one commit. |
| Per-file changes | `git add -p -- ':(literal)<path>'`, `git add -- ':(literal)<path>'`, `git restore --staged -- ':(literal)<path>'`, `git rm --cached -- ':(literal)<path>'`, `git diff ...` | Up to 12 changed paths, relative to your current directory. |
| Branches | `git switch -- <branch>`, `git switch -`, `git switch -c `, `git branch -m `, `git switch --track -- <remote>`, `git branch -d -- <branch>`, `git branch -vv`, `git log --oneline -n 10 <branch> --` | Local branches, recent untracked remote branches, and merged local branches. |
| Commits | `git log -n 10 --oneline --decorate`, `git show --stat HEAD` | Any repository with at least one commit. |

Wide terminals show a side preview for the highlighted row. File actions show the diff hunks, branch overviews show upstream tracking and merge status, and switch rows show recent commits on that branch.

## Staging and unstaging

- **Interactive hunk staging (`git add -p`).** Use the top-level `git add -p` row to walk through every unstaged hunk in the repository. Pick a file's `git add -p -- ':(literal)<path>'` row to stage hunks for that file alone.
- **Interactive hunk unstaging (`git restore --staged -p`).** Unstage parts of the index hunk by hunk without touching the working tree.
- **Per-path stage and unstage.** Modified tracked files offer hunk staging, full-file staging, and diff inspection. Untracked files offer full-file staging and a `--no-index` diff preview. Staged files offer unstaging and a staged diff.
- **Renames and unborn repositories.** Unstaging a staged rename includes both the old and new literal pathspecs so both sides unstage together. Before the first commit, unstaging uses `git rm --cached` instead of `git restore --staged`.
- **Merge conflicts.** Conflicted files offer a diff preview and `git add -- ':(literal)<path>'` to mark the file resolved after you edit it. The picker never suggests discarding your edits with `--ours`, `--theirs`, or `git restore` on the working tree.

## Branch switching and management

- **Switch to a local branch (`git switch -- <branch>`).** Switching never adds `-f`, `--force`, or `--discard-changes`. If uncommitted changes conflict with the target branch, Git stops and keeps your edits. When your working tree is dirty, the preview includes a reminder.
- **Switch back (`git switch -`).** Shown only when Git's previous branch (`@{-1}`) resolves to a live local branch. That branch must differ from your current branch and must not be checked out in another worktree.
- **Create or rename a branch (`git switch -c `, `git branch -m `).** Pressing Enter places the command at the prompt with a trailing space so you can type the new name. Pressing Enter again without typing a name makes Git report a missing name and change nothing. Rename is hidden while `HEAD` is detached.
- **Track a remote branch (`git switch --track -- <remote>/<branch>`).** Shown for up to three recent remote branches that have no local branch of the same name. Symbolic remote pointers such as `origin/HEAD` are skipped.
- **Delete merged branches (`git branch -d -- <branch>`).** Shown only for local branches already merged into `HEAD` and not checked out in any worktree. Protected names (`main`, `master`, `trunk`, `develop`, `dev`, `production`, `prod`, `release`) are never offered, and the picker never emits `-D`.
- **Linked worktrees.** Branches checked out in another worktree appear in the overview with a `[worktree]` marker and keep read-only `git log` inspection. `git switch` and `git branch -d` are skipped for them.

## Safety and discovery limits

Opening the Git picker only reads repository metadata. It never mutates the index, working tree, refs, or Git config.

- **Prompt review before execution.** Every row replaces your draft in the editor buffer. You can inspect arguments, edit flags, read X-Ray warnings, or undo with `Ctrl-_` before pressing **Enter** again.
- **Literal pathspecs.** Every pathspec command passes `--` followed by `':(literal)<path>'`, shell-quoted for Bash and Zsh. Paths with spaces, quotes, leading dashes, globs (`*`, `?`, `[id]`), or magic prefixes (`:(exclude)foo`, `:!bar`) still match that exact file, even from subdirectories.
- **Validated branch arguments.** Branch names are checked before building commands. Names with leading `-`, revision operators (`..`, `@{`, `:`, `~`, `^`, `*`, `?`, `[`), whitespace, `.lock` suffixes, or invisible characters are skipped. Local log commands append `--` so a branch name cannot collide with a file path.
- **Hardened read-only discovery.** Discovery runs `git` with `--no-pager`, `--no-optional-locks`, and `GIT_TERMINAL_PROMPT=0`. Config overrides disable `core.fsmonitor`, `core.untrackedCache`, `core.hooksPath`, `diff.external`, `log.showSignature`, `status.submoduleSummary`, and untrusted bare repositories. Diff and show calls also pass `--no-ext-diff --no-textconv`.
- **Sensitive files and output redaction.** Paths matching credential patterns (such as `.env` or `.pem`) show `[sensitive diff hidden]` and are never offered for `git add` or `git add -p`. If a sensitive file is already staged, the picker still offers to unstage it while keeping its preview hidden. Untracked previews read only confined regular files (skipping symlinks, FIFOs, binaries, and oversized files). They also strip terminal escape and bidi characters and redact secret lines and PEM blocks.
- **Bounded work.** Discovery enforces an 800 ms per-call timeout and a 1.8 s total budget. Each preview is capped at 60 lines and 4 KiB. Each section has its own limit, so a busy working tree never hides branch or commit actions.
