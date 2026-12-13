# Project overview

`zdeck project` prints a summary of the project in the current directory. It shows how to get started, which tool versions the project pins, the Git state, the project's tasks, and which commands to run for setup, checks, tests and development.

```sh
zdeck project          # readable overview
zdeck project --json   # the same facts as one line of JSON
```

Inside zdeck, press F4 and search for `overview` to browse tasks alongside project facts. See [the workspace guide](workspace.md).

The command works in a terminal and in pipes. It uses colors only when standard output is a terminal and `NO_COLOR` is unset.

## What it shows

| Section | Source |
| --- | --- |
| Name and summary | `Cargo.toml`, `package.json` or `pyproject.toml` name, else the directory name. The summary is the first prose line of the README. |
| Languages | Manifests in the project root, such as `Cargo.toml`, `go.mod`, `package.json` and `pyproject.toml`. |
| Git | Branch, ahead/behind counts, and staged, modified and untracked file counts. |
| Getting started | Shell lines from README sections named like *Getting started*, *Install*, *Usage*, *Development* or *Build*. |
| Toolchain | `mise.toml`, `.tool-versions`, `rust-toolchain(.toml)`, `.nvmrc`, `.node-version`, `.python-version`, `.ruby-version`, `go.mod`, `Cargo.toml` `rust-version`, `package.json` `engines` and `packageManager`, and `pyproject.toml` `requires-python`. |
| Recommended | One command each for setup, check, test, dev and build (see below). |
| Tasks | The same tasks as the `Alt-T` picker, grouped by runner (`mise run`, `just`, `make`, `npm run` and so on) and by workspace member. |
| Recent runs here | Your last five runs inside the project. Shown only when `local_history = true`. |

The project root is the nearest parent directory that holds `.git`. Without one, the current directory is the root. Tasks come from the current directory, like `Alt-T`.

## How recommendations are chosen

zdeck prefers a real task from the current directory. A task named `test` or `tests` becomes the test recommendation. `check`, `ci`, `verify` or `lint` becomes the check recommendation. `dev`, `start`, `serve` or `watch` becomes the dev recommendation, and `build` the build recommendation. `setup`, `bootstrap`, `install` or `deps` becomes the setup recommendation.

When no task matches, zdeck falls back to a fixed command for the detected ecosystem. Examples are `cargo test`, `go test ./...`, `pnpm test` (only when `package.json` has a `test` script), `uv run pytest` and `mise install`.

## Safety

`zdeck project` runs nothing from the project.

- It reads only a fixed list of file names in the project root. Each read is capped (64 KiB for manifests, 128 KiB for the README). Symlinks, FIFOs and devices are skipped, so a repository cannot point the overview at a file such as `~/.aws/credentials`.
- Tasks come from the static task parsers used by `Alt-T`. Repository plugins never run.
- Git state comes from the same `git status` call as the status bar. That call disables repository hooks and `core.fsmonitor`.
- Every displayed string is stripped of control and invisible characters and shortened. README steps and pinned versions that look like secrets (for example `export API_TOKEN=...`) are dropped. A recent run that looks like it holds a secret is shown as `(hidden: may contain a secret)`, and its JSON `command` is `null`.
- README steps are text to read. zdeck never turns them into commands. The overview suggests `less README.md` to read the full file.

## JSON output

`zdeck project --json` prints one object:

```json
{
  "root": "/home/me/src/app",
  "name": "app",
  "languages": ["Rust"],
  "pins": [{"tool": "rust", "version": "1.85", "source": "rust-toolchain.toml"}],
  "readme": {"file": "README.md", "title": "App", "summary": "...", "steps": ["mise install"]},
  "git": {"branch": "main", "detached": false, "staged": 0, "unstaged": 2, "untracked": 1, "ahead": 0, "behind": 0},
  "recommendations": [{"kind": "test", "command": "mise run test", "reason": "mise run task: Run tests"}],
  "tasks": {"total": 12, "truncated": false, "groups": [{"workspace": null, "runner": "mise run", "tasks": [{"command": "mise run test", "name": "test", "description": "Run tests"}]}]},
  "history": null
}
```

`git` is `null` outside a Git work tree. `readme` is `null` when no README was found. `history` is `null` when local history is off, and an empty list when no saved run belongs to this project.
