//! Built-in specs for language toolchains, package managers, and test/lint tools:
//! `uv`, `npm`, `pnpm`, `bun`, `go`, `rustup`, `pip`, `pytest`, and `ruff`.

use crate::info::spec::{CommandSpec, FlagSpec};

/// `uv` (Python package and project manager).
pub static UV: CommandSpec = CommandSpec::new("uv", "Fast Python package and project manager")
    .args("<command> [<args>]")
    .flags(&[
        FlagSpec::both("-n", "--no-cache", "Avoid reading from or writing to cache"),
        FlagSpec::long("--cache-dir", "Path to the cache directory").arg("<dir>"),
        FlagSpec::long("--directory", "Change to <dir> before running").arg("<dir>"),
        FlagSpec::long("--project", "Discover a project in <dir>").arg("<dir>"),
        FlagSpec::long("--config-file", "Path to a uv.toml config file").arg("<path>"),
        FlagSpec::long("--no-config", "Avoid discovering pyproject.toml or uv.toml"),
        FlagSpec::long("--offline", "Disable network access"),
        FlagSpec::long("--managed-python", "Require uv-managed Python versions"),
        FlagSpec::long("--no-managed-python", "Disable uv-managed Python versions"),
        FlagSpec::long("--no-progress", "Hide progress output"),
        FlagSpec::long("--color", "Control colored output (auto|always|never)").arg("<when>"),
        FlagSpec::both("-q", "--quiet", "Use quiet output").repeatable(),
        FlagSpec::both("-v", "--verbose", "Use verbose output").repeatable(),
        FlagSpec::both("-V", "--version", "Display the uv version"),
    ])
    .inherit_flags()
    .subcommands(&[
        CommandSpec::new("run", "Run a command or script in the project environment")
            .args("[<command> [<args>...]]")
            .flags(&[
                FlagSpec::both("-p", "--python", "Python interpreter to use").arg("<python>"),
                FlagSpec::long("--with", "Run with an additional package")
                    .arg("<pkg>")
                    .repeatable(),
                FlagSpec::both("-m", "--module", "Run a Python module"),
                FlagSpec::long("--extra", "Include an optional dependency extra")
                    .arg("<extra>")
                    .repeatable(),
                FlagSpec::long("--all-extras", "Include all optional dependencies"),
                FlagSpec::long("--group", "Include a dependency group")
                    .arg("<group>")
                    .repeatable(),
                FlagSpec::long("--no-dev", "Disable the development dependency group"),
                FlagSpec::long("--only-dev", "Only include the development group"),
                FlagSpec::long("--no-sync", "Avoid syncing the virtual environment"),
                FlagSpec::long("--locked", "Assert that uv.lock remains unchanged"),
                FlagSpec::long("--frozen", "Run without updating uv.lock"),
                FlagSpec::long("--isolated", "Run in an isolated virtual environment"),
                FlagSpec::long("--no-project", "Avoid discovering a project or workspace"),
                FlagSpec::long("--env-file", "Load environment variables from a .env file")
                    .arg("<file>")
                    .repeatable(),
                FlagSpec::long("--package", "Run in a specific workspace package").arg("<pkg>"),
            ])
            .examples(&[
                "uv run pytest",
                "uv run --with ruff ruff check .",
                "uv run -p 3.12 script.py",
                "uv run --env-file .env python -m app",
            ]),
        CommandSpec::new("add", "Add dependencies to the project")
            .args("<package>...")
            .flags(&[
                FlagSpec::long("--dev", "Add to the development dependency group"),
                FlagSpec::long("--group", "Add to a named dependency group").arg("<group>"),
                FlagSpec::long("--optional", "Add to an optional dependency extra").arg("<extra>"),
                FlagSpec::both(
                    "-r",
                    "--requirements",
                    "Add packages from a requirements file",
                )
                .arg("<file>")
                .repeatable(),
                FlagSpec::long("--editable", "Add the dependency as editable"),
                FlagSpec::long("--branch", "Git branch to install when adding from Git")
                    .arg("<branch>"),
                FlagSpec::long("--tag", "Git tag to install when adding from Git").arg("<tag>"),
                FlagSpec::long("--rev", "Git commit to install when adding from Git").arg("<rev>"),
                FlagSpec::long("--no-sync", "Do not sync the environment after adding"),
                FlagSpec::long("--locked", "Assert that uv.lock remains unchanged"),
                FlagSpec::long("--frozen", "Add without updating uv.lock"),
                FlagSpec::long("--package", "Add to a specific workspace package").arg("<pkg>"),
                FlagSpec::long("--script", "Add dependencies to a PEP 723 script").arg("<script>"),
            ])
            .examples(&[
                "uv add httpx pydantic",
                "uv add --dev pytest ruff",
                "uv add --group docs mkdocs",
                "uv add -r requirements.txt",
            ]),
        CommandSpec::new("remove", "Remove dependencies from the project")
            .args("<package>...")
            .flags(&[
                FlagSpec::long("--dev", "Remove from the development dependency group"),
                FlagSpec::long("--group", "Remove from a named dependency group").arg("<group>"),
                FlagSpec::long("--optional", "Remove from an optional extra").arg("<extra>"),
                FlagSpec::long("--no-sync", "Do not sync the environment after removing"),
                FlagSpec::long("--package", "Remove from a specific workspace package")
                    .arg("<pkg>"),
            ])
            .examples(&["uv remove requests", "uv remove --dev flake8"]),
        CommandSpec::new("sync", "Update the project's virtual environment")
            .flags(&[
                FlagSpec::long("--extra", "Include an optional dependency extra")
                    .arg("<extra>")
                    .repeatable(),
                FlagSpec::long("--all-extras", "Include all optional dependencies"),
                FlagSpec::long("--group", "Include a dependency group")
                    .arg("<group>")
                    .repeatable(),
                FlagSpec::long("--all-groups", "Include all dependency groups"),
                FlagSpec::long("--no-dev", "Exclude the development dependency group"),
                FlagSpec::long("--only-dev", "Only install the development group"),
                FlagSpec::long("--locked", "Assert that uv.lock remains unchanged"),
                FlagSpec::long("--frozen", "Sync without updating uv.lock"),
                FlagSpec::long("--inexact", "Keep extraneous packages already installed"),
                FlagSpec::long(
                    "--dry-run",
                    "Show planned changes without modifying the env",
                ),
                FlagSpec::long("--all-packages", "Sync all workspace packages"),
                FlagSpec::long("--package", "Sync a specific workspace package").arg("<pkg>"),
            ])
            .examples(&[
                "uv sync --locked",
                "uv sync --all-extras --all-groups",
                "uv sync --no-dev --frozen",
            ]),
        CommandSpec::new("lock", "Update the project's lockfile")
            .flags(&[
                FlagSpec::long("--check", "Exit non-zero if the lockfile is out of date"),
                FlagSpec::long(
                    "--upgrade",
                    "Allow upgrading all packages to newest versions",
                ),
                FlagSpec::both("-P", "--upgrade-package", "Upgrade a specific package")
                    .arg("<pkg>")
                    .repeatable(),
                FlagSpec::long("--dry-run", "Resolve without writing uv.lock"),
            ])
            .examples(&[
                "uv lock --check",
                "uv lock --upgrade",
                "uv lock --upgrade-package httpx",
            ]),
        CommandSpec::new("init", "Create a new Python project")
            .args("[<path>]")
            .flags(&[
                FlagSpec::long("--app", "Create a project for an application"),
                FlagSpec::long("--lib", "Create a project for a library"),
                FlagSpec::long("--package", "Set up the project as a buildable package"),
                FlagSpec::long("--script", "Create a standalone PEP 723 script"),
                FlagSpec::both("-p", "--python", "Minimum Python version to target")
                    .arg("<python>"),
                FlagSpec::long("--name", "Project name").arg("<name>"),
                FlagSpec::long("--vcs", "Initialize a VCS repository (git|none)").arg("<vcs>"),
            ])
            .examples(&[
                "uv init my-app",
                "uv init --lib my-pkg",
                "uv init --script tool.py",
            ]),
        CommandSpec::new("venv", "Create a virtual environment")
            .args("[<path>]")
            .flags(&[
                FlagSpec::both("-p", "--python", "Python interpreter to use").arg("<python>"),
                FlagSpec::long("--seed", "Install seed packages such as pip"),
                FlagSpec::both("-c", "--clear", "Remove an existing directory at <path>"),
                FlagSpec::long("--prompt", "Alternative shell prompt prefix").arg("<prompt>"),
                FlagSpec::long(
                    "--system-site-packages",
                    "Give access to system site-packages",
                ),
                FlagSpec::long("--no-project", "Avoid discovering a project or workspace"),
            ])
            .examples(&["uv venv", "uv venv -p 3.12 .venv", "uv venv --seed"]),
        CommandSpec::new("pip", "Manage packages with a pip-compatible interface")
            .args("<compile | sync | install | uninstall | freeze | list | show | tree>")
            .subcommands(&[
                CommandSpec::new("install", "Install packages into an environment")
                    .args("<package>...")
                    .flags(&[
                        FlagSpec::both("-r", "--requirement", "Install from a requirements file")
                            .arg("<file>")
                            .repeatable(),
                        FlagSpec::both("-e", "--editable", "Install a project in editable mode")
                            .arg("<path>"),
                        FlagSpec::both("-U", "--upgrade", "Allow upgrading installed packages"),
                        FlagSpec::long("--system", "Install into the system Python environment"),
                        FlagSpec::long("--dry-run", "Show planned installs without applying them"),
                    ])
                    .examples(&["uv pip install -r requirements.txt", "uv pip install -e ."]),
                CommandSpec::new("uninstall", "Uninstall packages from an environment")
                    .args("<package>...")
                    .examples(&["uv pip uninstall requests"]),
                CommandSpec::new("compile", "Compile requirements.in to requirements.txt")
                    .args("<src_file>...")
                    .flags(&[
                        FlagSpec::both("-o", "--output-file", "Write compiled output to <file>")
                            .arg("<file>"),
                        FlagSpec::both("-U", "--upgrade", "Upgrade all packages"),
                        FlagSpec::long("--generate-hashes", "Include package hashes in output"),
                    ])
                    .examples(&["uv pip compile requirements.in -o requirements.txt"]),
                CommandSpec::new("sync", "Sync an environment with a requirements file")
                    .args("<src_file>...")
                    .examples(&["uv pip sync requirements.txt"]),
                CommandSpec::new("freeze", "List installed packages in requirements format")
                    .examples(&["uv pip freeze"]),
                CommandSpec::new("list", "List installed packages in tabular format")
                    .flags(&[FlagSpec::long("--outdated", "List outdated packages")])
                    .examples(&["uv pip list", "uv pip list --outdated"]),
                CommandSpec::new("show", "Show details about installed packages")
                    .args("<package>...")
                    .examples(&["uv pip show httpx"]),
                CommandSpec::new("tree", "Display the dependency tree for an environment")
                    .examples(&["uv pip tree"]),
            ])
            .examples(&[
                "uv pip install -r requirements.txt",
                "uv pip compile requirements.in -o requirements.txt",
            ]),
        CommandSpec::new("tool", "Run and install commands from Python packages")
            .args("<run | install | upgrade | list | uninstall>")
            .subcommands(&[
                CommandSpec::new("run", "Run a command provided by a Python package")
                    .args("<command> [<args>...]")
                    .flags(&[
                        FlagSpec::long("--from", "Package providing the command").arg("<pkg>"),
                        FlagSpec::long("--with", "Include an extra package")
                            .arg("<pkg>")
                            .repeatable(),
                        FlagSpec::both("-p", "--python", "Python interpreter to use")
                            .arg("<python>"),
                    ])
                    .examples(&["uv tool run ruff check .", "uv tool run --from httpie http"]),
                CommandSpec::new("install", "Install commands provided by a Python package")
                    .args("<package>")
                    .flags(&[
                        FlagSpec::both("-p", "--python", "Python interpreter to use")
                            .arg("<python>"),
                        FlagSpec::long("--with", "Include an extra package")
                            .arg("<pkg>")
                            .repeatable(),
                        FlagSpec::long("--force", "Force installation over existing executables"),
                    ])
                    .examples(&["uv tool install ruff", "uv tool install --force pytest"]),
                CommandSpec::new("upgrade", "Upgrade installed tools")
                    .args("[<package>...]")
                    .flags(&[FlagSpec::long("--all", "Upgrade all installed tools")])
                    .examples(&["uv tool upgrade --all", "uv tool upgrade ruff"]),
                CommandSpec::new("list", "List installed tools").examples(&["uv tool list"]),
                CommandSpec::new("uninstall", "Uninstall a tool")
                    .args("<package>")
                    .examples(&["uv tool uninstall ruff"]),
            ])
            .examples(&["uv tool install ruff", "uv tool run pytest"]),
        CommandSpec::new("python", "Manage Python versions and installations")
            .args("<list | install | pin | find | uninstall>")
            .subcommands(&[
                CommandSpec::new("list", "List available Python installations")
                    .flags(&[
                        FlagSpec::long("--only-installed", "Only show installed versions"),
                        FlagSpec::long("--only-downloads", "Only show downloadable versions"),
                    ])
                    .examples(&["uv python list", "uv python list --only-installed"]),
                CommandSpec::new("install", "Download and install Python versions")
                    .args("[<version>...]")
                    .examples(&["uv python install 3.12", "uv python install 3.11 3.12"]),
                CommandSpec::new("pin", "Pin the project to a Python version")
                    .args("<version>")
                    .examples(&["uv python pin 3.12"]),
                CommandSpec::new("find", "Search for a Python installation")
                    .args("[<request>]")
                    .examples(&["uv python find 3.12"]),
                CommandSpec::new("uninstall", "Uninstall Python versions")
                    .args("<version>...")
                    .examples(&["uv python uninstall 3.11"]),
            ])
            .examples(&["uv python install 3.12", "uv python pin 3.12"]),
        CommandSpec::new("build", "Build source distributions and wheels")
            .args("[<src>]")
            .flags(&[
                FlagSpec::long("--sdist", "Build a source distribution"),
                FlagSpec::long("--wheel", "Build a wheel"),
                FlagSpec::both("-o", "--out-dir", "Output directory for built artifacts")
                    .arg("<dir>"),
            ])
            .examples(&["uv build", "uv build --wheel -o dist/"]),
        CommandSpec::new("publish", "Upload distributions to a package index")
            .args("[<files>...]")
            .flags(&[
                FlagSpec::both("-t", "--token", "API token for upload").arg("<token>"),
                FlagSpec::long("--publish-url", "URL of the upload endpoint").arg("<url>"),
                FlagSpec::long("--dry-run", "Validate without uploading"),
            ])
            .examples(&["uv publish", "uv publish --dry-run"]),
        CommandSpec::new("tree", "Display the project's dependency tree")
            .flags(&[
                FlagSpec::both("-d", "--depth", "Maximum display depth").arg("<n>"),
                FlagSpec::long("--invert", "Show reverse dependencies"),
                FlagSpec::long("--package", "Show tree for a specific package").arg("<pkg>"),
            ])
            .examples(&[
                "uv tree",
                "uv tree -d 2",
                "uv tree --invert --package httpx",
            ]),
        CommandSpec::new("export", "Export uv.lock to an alternate format")
            .flags(&[
                FlagSpec::long("--format", "Output format (requirements-txt|pylock)")
                    .arg("<format>"),
                FlagSpec::both("-o", "--output-file", "Write exported data to <file>")
                    .arg("<file>"),
                FlagSpec::long("--no-hashes", "Omit hashes from exported requirements"),
                FlagSpec::long("--no-dev", "Exclude the development dependency group"),
            ])
            .examples(&["uv export --no-hashes -o requirements.txt"]),
        CommandSpec::new("cache", "Manage uv's cache")
            .args("<clean | prune | dir>")
            .subcommands(&[
                CommandSpec::new("clean", "Remove all cache entries")
                    .args("[<package>...]")
                    .examples(&["uv cache clean"]),
                CommandSpec::new("prune", "Remove unreachable cache entries")
                    .flags(&[FlagSpec::long("--ci", "Optimize cache pruning for CI")])
                    .examples(&["uv cache prune", "uv cache prune --ci"]),
                CommandSpec::new("dir", "Show the cache directory path")
                    .examples(&["uv cache dir"]),
            ])
            .examples(&["uv cache prune", "uv cache dir"]),
        CommandSpec::new("self", "Manage the uv executable")
            .args("<update | version>")
            .subcommands(&[
                CommandSpec::new("update", "Update uv to the latest version")
                    .examples(&["uv self update"]),
                CommandSpec::new("version", "Display the uv version")
                    .examples(&["uv self version"]),
            ])
            .examples(&["uv self update"]),
    ])
    .examples(&["uv run pytest", "uv add --dev ruff", "uv sync --locked"]);

/// `npm` (Node.js package manager).
pub static NPM: CommandSpec = CommandSpec::new("npm", "Node.js package manager")
    .args("<command> [<args>]")
    .flags(&[
        FlagSpec::both("-v", "--version", "Print the npm version"),
        FlagSpec::both("-h", "--help", "Show help"),
        FlagSpec::short("-l", "Display full usage info for all commands"),
    ])
    .subcommands(&[
        CommandSpec::new("install", "Install project or package dependencies")
            .aliases(&["i", "add"])
            .args("[<pkg>...]")
            .flags(&[
                FlagSpec::both("-D", "--save-dev", "Save as a devDependency"),
                FlagSpec::both("-P", "--save-prod", "Save as a regular dependency"),
                FlagSpec::both("-O", "--save-optional", "Save as an optionalDependency"),
                FlagSpec::both("-E", "--save-exact", "Pin exact version instead of ^range"),
                FlagSpec::long("--no-save", "Do not update package.json"),
                FlagSpec::both("-g", "--global", "Install globally"),
                FlagSpec::long("--legacy-peer-deps", "Ignore peerDependency conflicts"),
                FlagSpec::long("--ignore-scripts", "Do not run package lifecycle scripts"),
                FlagSpec::long("--omit", "Omit dependency types (dev|optional|peer)")
                    .arg("<type>")
                    .repeatable(),
                FlagSpec::long("--package-lock-only", "Only update package-lock.json"),
                FlagSpec::long("--dry-run", "Report changes without modifying disk"),
                FlagSpec::both("-w", "--workspace", "Run in the named workspace")
                    .arg("<name>")
                    .repeatable(),
                FlagSpec::long("--workspaces", "Run across all configured workspaces"),
            ])
            .examples(&[
                "npm install",
                "npm install -D typescript vitest",
                "npm install -g @biomejs/biome",
                "npm install --dry-run",
            ]),
        CommandSpec::new("ci", "Clean install directly from package-lock.json")
            .flags(&[
                FlagSpec::long("--omit", "Omit dependency types (dev|optional|peer)")
                    .arg("<type>")
                    .repeatable(),
                FlagSpec::long("--ignore-scripts", "Do not run package lifecycle scripts"),
                FlagSpec::long("--no-audit", "Skip audit report submission"),
                FlagSpec::long("--no-fund", "Suppress funding messages"),
                FlagSpec::long("--dry-run", "Report changes without modifying disk"),
                FlagSpec::both("-w", "--workspace", "Run in the named workspace")
                    .arg("<name>")
                    .repeatable(),
                FlagSpec::long("--workspaces", "Run across all configured workspaces"),
            ])
            .examples(&["npm ci", "npm ci --omit=dev", "npm ci --ignore-scripts"]),
        CommandSpec::new("run", "Run a script defined in package.json")
            .aliases(&["run-script"])
            .args("<script> [-- <args>...]")
            .flags(&[
                FlagSpec::long("--if-present", "Do not fail if the script is missing"),
                FlagSpec::long("--silent", "Suppress npm log output"),
                FlagSpec::both("-w", "--workspace", "Run in the named workspace")
                    .arg("<name>")
                    .repeatable(),
                FlagSpec::long("--workspaces", "Run across all configured workspaces"),
                FlagSpec::long("--include-workspace-root", "Also run in the workspace root"),
            ])
            .examples(&[
                "npm run build",
                "npm run test -- --watch",
                "npm run lint --workspaces --if-present",
            ]),
        CommandSpec::new("test", "Run the package's test script")
            .aliases(&["t", "tst"])
            .args("[-- <args>...]")
            .flags(&[
                FlagSpec::long("--ignore-scripts", "Skip lifecycle scripts"),
                FlagSpec::both("-w", "--workspace", "Run in the named workspace")
                    .arg("<name>")
                    .repeatable(),
                FlagSpec::long("--workspaces", "Run across all configured workspaces"),
            ])
            .examples(&["npm test", "npm test -- --coverage"]),
        CommandSpec::new("start", "Run the package's start script")
            .args("[-- <args>...]")
            .examples(&["npm start"]),
        CommandSpec::new("exec", "Run a command from a local or remote npm package")
            .aliases(&["x"])
            .args("-- <pkg> [<args>...]")
            .flags(&[
                FlagSpec::long("--package", "Package to make available")
                    .arg("<pkg>")
                    .repeatable(),
                FlagSpec::both(
                    "-c",
                    "--call",
                    "Run a shell string with package bins on PATH",
                )
                .arg("<cmd>"),
                FlagSpec::both("-y", "--yes", "Suppress installation confirmation prompts"),
            ])
            .examples(&["npm exec -- eslint .", "npm exec -y -- create-vite@latest"]),
        CommandSpec::new(
            "uninstall",
            "Remove packages from node_modules and package.json",
        )
        .aliases(&["rm", "remove", "un"])
        .args("<pkg>...")
        .flags(&[
            FlagSpec::both("-g", "--global", "Uninstall a global package"),
            FlagSpec::long("--no-save", "Do not remove from package.json"),
            FlagSpec::both("-w", "--workspace", "Run in the named workspace")
                .arg("<name>")
                .repeatable(),
        ])
        .examples(&["npm uninstall lodash", "npm uninstall -g http-server"]),
        CommandSpec::new("update", "Update installed packages")
            .aliases(&["up"])
            .args("[<pkg>...]")
            .flags(&[
                FlagSpec::both("-g", "--global", "Update global packages"),
                FlagSpec::long("--save", "Update ranges in package.json"),
                FlagSpec::long("--dry-run", "Show updates without applying them"),
            ])
            .examples(&["npm update", "npm update --dry-run"]),
        CommandSpec::new("init", "Create a package.json file or run a scaffold")
            .aliases(&["create"])
            .args("[<initializer>]")
            .flags(&[
                FlagSpec::both("-y", "--yes", "Accept all default answers"),
                FlagSpec::both("-w", "--workspace", "Create a new workspace package").arg("<path>"),
            ])
            .examples(&["npm init -y", "npm init vite@latest"]),
        CommandSpec::new("audit", "Run a security vulnerability audit")
            .args("[fix | signatures]")
            .flags(&[
                FlagSpec::long("--audit-level", "Minimum severity to fail on").arg("<level>"),
                FlagSpec::long("--json", "Output results as JSON"),
                FlagSpec::long("--dry-run", "Preview audit fixes without changing disk"),
                FlagSpec::both("-f", "--force", "Allow semver-major updates with audit fix"),
                FlagSpec::long("--omit", "Omit dependency types (dev|optional|peer)")
                    .arg("<type>")
                    .repeatable(),
            ])
            .examples(&["npm audit", "npm audit fix --dry-run", "npm audit --json"]),
        CommandSpec::new("outdated", "Check for outdated packages")
            .args("[<pkg>...]")
            .flags(&[
                FlagSpec::both("-a", "--all", "Show all outdated transitive dependencies"),
                FlagSpec::both("-l", "--long", "Show extended information"),
                FlagSpec::long("--json", "Output results as JSON"),
                FlagSpec::both("-g", "--global", "Check global packages"),
            ])
            .examples(&["npm outdated", "npm outdated --json"]),
        CommandSpec::new("ls", "List installed packages")
            .aliases(&["list"])
            .args("[<pkg>...]")
            .flags(&[
                FlagSpec::both("-a", "--all", "Show all nested dependencies"),
                FlagSpec::long("--depth", "Maximum tree depth to display").arg("<n>"),
                FlagSpec::long("--json", "Output results as JSON"),
                FlagSpec::both("-g", "--global", "List globally installed packages"),
                FlagSpec::both("-l", "--long", "Show extended package info"),
            ])
            .examples(&["npm ls --depth 0", "npm ls -g --depth 0", "npm ls react"]),
        CommandSpec::new("publish", "Publish a package to the registry")
            .args("[<tarball | folder>]")
            .flags(&[
                FlagSpec::long("--access", "Package visibility (public|restricted)")
                    .arg("<access>"),
                FlagSpec::long("--tag", "Register package under dist-tag").arg("<tag>"),
                FlagSpec::long("--dry-run", "Simulate publish without uploading"),
                FlagSpec::long("--provenance", "Generate provenance statements in CI"),
                FlagSpec::long("--otp", "One-time password for 2FA").arg("<code>"),
            ])
            .examples(&["npm publish --dry-run", "npm publish --access public"]),
        CommandSpec::new("pack", "Create a tarball from a package")
            .flags(&[
                FlagSpec::long("--dry-run", "List tarball contents without creating it"),
                FlagSpec::long("--json", "Output tarball metadata as JSON"),
                FlagSpec::long("--pack-destination", "Directory to save the tarball").arg("<dir>"),
            ])
            .examples(&["npm pack --dry-run"]),
        CommandSpec::new("cache", "Inspect or clean the npm cache")
            .args("<clean | ls | verify>")
            .subcommands(&[
                CommandSpec::new("clean", "Delete data out of the cache folder")
                    .flags(&[FlagSpec::both(
                        "-f",
                        "--force",
                        "Required to clear the cache",
                    )])
                    .examples(&["npm cache clean --force"]),
                CommandSpec::new("verify", "Verify the contents of the cache folder")
                    .examples(&["npm cache verify"]),
            ])
            .examples(&["npm cache verify", "npm cache clean --force"]),
        CommandSpec::new("version", "Bump a package version and tag in Git")
            .args("<newversion | major | minor | patch | premajor | preminor | prepatch>")
            .flags(&[
                FlagSpec::long("--no-git-tag-version", "Do not create a git commit or tag"),
                FlagSpec::both("-m", "--message", "Commit message template").arg("<msg>"),
            ])
            .examples(&[
                "npm version patch",
                "npm version minor --no-git-tag-version",
            ]),
    ])
    .examples(&["npm ci", "npm run build", "npm install -D typescript"]);

/// `pnpm` (fast, disk-space efficient Node.js package manager).
pub static PNPM: CommandSpec =
    CommandSpec::new("pnpm", "Fast, disk-space efficient Node.js package manager")
        .args("<command> [<args>]")
        .flags(&[
            FlagSpec::both("-C", "--dir", "Change working directory to <dir>").arg("<dir>"),
            FlagSpec::both("-F", "--filter", "Select workspace packages by pattern")
                .arg("<selector>")
                .repeatable(),
            FlagSpec::both("-r", "--recursive", "Run across every workspace package"),
            FlagSpec::both(
                "-w",
                "--workspace-root",
                "Run in the workspace root package",
            ),
            FlagSpec::long("--offline", "Use only packages already in the local store"),
            FlagSpec::long(
                "--prefer-offline",
                "Skip staleness checks for cached packages",
            ),
            FlagSpec::long("--loglevel", "Log level (debug|info|warn|error)").arg("<level>"),
            FlagSpec::both("-v", "--version", "Print the pnpm version"),
        ])
        .inherit_flags()
        .subcommands(&[
            CommandSpec::new("install", "Install all dependencies for a project")
                .aliases(&["i"])
                .flags(&[
                    FlagSpec::long(
                        "--frozen-lockfile",
                        "Fail if pnpm-lock.yaml needs an update",
                    ),
                    FlagSpec::long("--no-frozen-lockfile", "Allow updating pnpm-lock.yaml"),
                    FlagSpec::both("-P", "--prod", "Install only production dependencies"),
                    FlagSpec::both("-D", "--dev", "Install only devDependencies"),
                    FlagSpec::long("--lockfile-only", "Only update pnpm-lock.yaml"),
                    FlagSpec::long("--ignore-scripts", "Do not run lifecycle scripts"),
                    FlagSpec::long("--shamefully-hoist", "Hoist all dependencies to root"),
                ])
                .examples(&[
                    "pnpm install",
                    "pnpm install --frozen-lockfile",
                    "pnpm install --prod --offline",
                ]),
            CommandSpec::new("add", "Add a package and any packages it depends on")
                .args("<pkg>...")
                .flags(&[
                    FlagSpec::both("-D", "--save-dev", "Save to devDependencies"),
                    FlagSpec::both("-O", "--save-optional", "Save to optionalDependencies"),
                    FlagSpec::long("--save-peer", "Save to peerDependencies"),
                    FlagSpec::both("-E", "--save-exact", "Install exact version"),
                    FlagSpec::both("-g", "--global", "Install globally"),
                    FlagSpec::long("--workspace", "Only add packages found in the workspace"),
                ])
                .examples(&[
                    "pnpm add zod",
                    "pnpm add -D typescript vitest",
                    "pnpm add -F web react",
                    "pnpm add -w -D prettier",
                ]),
            CommandSpec::new(
                "remove",
                "Remove packages from node_modules and package.json",
            )
            .aliases(&["rm", "uninstall", "un"])
            .args("<pkg>...")
            .flags(&[
                FlagSpec::both("-D", "--save-dev", "Only remove from devDependencies"),
                FlagSpec::both("-g", "--global", "Remove a global package"),
            ])
            .examples(&["pnpm remove lodash", "pnpm remove -F web axios"]),
            CommandSpec::new("update", "Update packages to their latest allowed version")
                .aliases(&["up"])
                .args("[<pkg>...]")
                .flags(&[
                    FlagSpec::both("-i", "--interactive", "Choose which packages to update"),
                    FlagSpec::both("-L", "--latest", "Ignore version ranges in package.json"),
                    FlagSpec::both("-g", "--global", "Update global packages"),
                ])
                .examples(&["pnpm update -i", "pnpm update -r --latest"]),
            CommandSpec::new("run", "Run a defined package script")
                .args("<script> [<args>...]")
                .flags(&[
                    FlagSpec::long("--if-present", "Do not fail if the script is missing"),
                    FlagSpec::long("--parallel", "Run scripts in parallel without topo sort"),
                    FlagSpec::long("--stream", "Stream output prefixed by package name"),
                    FlagSpec::long("--no-bail", "Continue running other packages after failure"),
                ])
                .examples(&[
                    "pnpm run build",
                    "pnpm -r run test",
                    "pnpm --filter web run dev",
                ]),
            CommandSpec::new("exec", "Execute a shell command in scope of a project")
                .args("<command> [<args>...]")
                .flags(&[
                    FlagSpec::long("--parallel", "Run across workspaces in parallel"),
                    FlagSpec::long("--shell-mode", "Run the command inside a shell"),
                ])
                .examples(&["pnpm exec tsc --noEmit", "pnpm -r exec rm -rf dist"]),
            CommandSpec::new(
                "dlx",
                "Fetch a package from the registry and run its binary",
            )
            .args("<pkg> [<args>...]")
            .flags(
                &[FlagSpec::long("--package", "Additional package to install")
                    .arg("<pkg>")
                    .repeatable()],
            )
            .examples(&["pnpm dlx create-vite my-app", "pnpm dlx prettier --write ."]),
            CommandSpec::new("test", "Run a package's test script")
                .aliases(&["t"])
                .args("[<args>...]")
                .examples(&["pnpm test", "pnpm --filter core test"]),
            CommandSpec::new("outdated", "Check for outdated packages")
                .args("[<pkg>...]")
                .flags(&[
                    FlagSpec::long("--long", "Show extended package details"),
                    FlagSpec::long("--format", "Output format (table|list|json)").arg("<fmt>"),
                ])
                .examples(&["pnpm outdated", "pnpm -r outdated"]),
            CommandSpec::new("list", "List installed packages")
                .aliases(&["ls"])
                .args("[<pkg>...]")
                .flags(&[
                    FlagSpec::long("--depth", "Maximum display depth").arg("<n>"),
                    FlagSpec::long("--json", "Show information in JSON format"),
                    FlagSpec::both("-P", "--prod", "Show only production dependencies"),
                    FlagSpec::both("-D", "--dev", "Show only devDependencies"),
                    FlagSpec::both("-g", "--global", "List globally installed packages"),
                ])
                .examples(&["pnpm list --depth 0", "pnpm list -r --json"]),
            CommandSpec::new(
                "why",
                "Show all packages that depend on the specified package",
            )
            .args("<pkg>...")
            .flags(&[
                FlagSpec::long("--json", "Output in JSON format"),
                FlagSpec::both("-P", "--prod", "Only check production dependencies"),
                FlagSpec::both("-D", "--dev", "Only check devDependencies"),
            ])
            .examples(&["pnpm why typescript", "pnpm -r why lodash"]),
            CommandSpec::new("audit", "Check for known security issues in dependencies")
                .flags(&[
                    FlagSpec::long("--audit-level", "Minimum severity to report").arg("<level>"),
                    FlagSpec::long("--fix", "Add overrides to fix vulnerabilities"),
                    FlagSpec::long("--json", "Output in JSON format"),
                    FlagSpec::both("-P", "--prod", "Only audit production dependencies"),
                ])
                .examples(&["pnpm audit", "pnpm audit --prod --audit-level high"]),
            CommandSpec::new("publish", "Publish a package to the registry")
                .flags(&[
                    FlagSpec::long("--access", "Package visibility (public|restricted)")
                        .arg("<access>"),
                    FlagSpec::long("--tag", "Publish under the given dist-tag").arg("<tag>"),
                    FlagSpec::long("--dry-run", "Simulate publish without uploading"),
                    FlagSpec::long("--no-git-checks", "Skip clean git tree and branch checks"),
                    FlagSpec::long("--provenance", "Generate provenance statements"),
                ])
                .examples(&["pnpm publish --dry-run", "pnpm -r publish --access public"]),
            CommandSpec::new("store", "Manage the content-addressable pnpm store")
                .args("<path | prune | status>")
                .subcommands(&[
                    CommandSpec::new("path", "Print the path to the active store directory")
                        .examples(&["pnpm store path"]),
                    CommandSpec::new("prune", "Remove unreferenced packages from the store")
                        .examples(&["pnpm store prune"]),
                    CommandSpec::new("status", "Check for modified packages in the store")
                        .examples(&["pnpm store status"]),
                ])
                .examples(&["pnpm store prune", "pnpm store path"]),
            CommandSpec::new("env", "Manage Node.js versions with pnpm")
                .args("<use | add | remove | list>")
                .subcommands(&[
                    CommandSpec::new("use", "Install and activate a Node.js version")
                        .args("<version>")
                        .flags(&[FlagSpec::both("-g", "--global", "Set globally")])
                        .examples(&["pnpm env use --global lts"]),
                    CommandSpec::new("list", "List available or installed Node.js versions")
                        .flags(&[FlagSpec::long("--remote", "List remote Node.js versions")])
                        .examples(&["pnpm env list"]),
                ])
                .examples(&["pnpm env use --global lts"]),
        ])
        .examples(&[
            "pnpm install --frozen-lockfile",
            "pnpm add -D typescript",
            "pnpm --filter web run build",
        ]);

/// `bun` (JavaScript/TypeScript runtime, package manager, bundler, and test runner).
pub static BUN: CommandSpec = CommandSpec::new(
    "bun",
    "Fast JavaScript/TypeScript runtime, package manager, bundler, and test runner",
)
.args("<command | script> [<args>...]")
.flags(&[
    FlagSpec::long("--watch", "Automatically restart on file change"),
    FlagSpec::long("--hot", "Enable hot reload in the runtime or test runner"),
    FlagSpec::long("--env-file", "Load environment variables from a file")
        .arg("<file>")
        .repeatable(),
    FlagSpec::long("--cwd", "Set the working directory").arg("<dir>"),
    FlagSpec::both("-b", "--bun", "Force scripts to use Bun instead of Node.js"),
    FlagSpec::both("-F", "--filter", "Run in matching workspace packages")
        .arg("<pattern>")
        .repeatable(),
    FlagSpec::long("--smol", "Use less memory with more frequent GC"),
    FlagSpec::long("--silent", "Do not print the script command"),
    FlagSpec::both("-v", "--version", "Print the Bun version"),
])
.subcommands(&[
    CommandSpec::new("run", "Execute a script file or package.json script")
        .args("<script> [<args>...]")
        .flags(&[
            FlagSpec::long("--watch", "Restart automatically on file changes"),
            FlagSpec::long("--hot", "Reload changed modules without restarting"),
            FlagSpec::both("-b", "--bun", "Force running with Bun instead of Node.js"),
            FlagSpec::both("-F", "--filter", "Run in matching workspace packages")
                .arg("<pattern>")
                .repeatable(),
            FlagSpec::long("--workspaces", "Run across all workspace packages"),
            FlagSpec::long("--parallel", "Run multiple scripts concurrently"),
            FlagSpec::long("--sequential", "Run multiple scripts sequentially"),
            FlagSpec::long("--if-present", "Exit 0 if the script does not exist"),
            FlagSpec::long("--silent", "Suppress printing the script command"),
        ])
        .examples(&[
            "bun run dev",
            "bun run --watch src/index.ts",
            "bun run --filter '*' build",
        ]),
    CommandSpec::new("test", "Run unit tests with Bun")
        .args("[<pattern>...]")
        .flags(&[
            FlagSpec::long("--watch", "Re-run tests when files change"),
            FlagSpec::both("-t", "--test-name-pattern", "Run only tests matching regex")
                .arg("<regex>"),
            FlagSpec::both("-u", "--update-snapshots", "Update snapshot files"),
            FlagSpec::long("--coverage", "Generate a coverage report"),
            FlagSpec::long("--bail", "Stop after <n> failures").arg("<n>"),
            FlagSpec::long("--timeout", "Per-test timeout in milliseconds").arg("<ms>"),
            FlagSpec::long("--only-failures", "Hide passing tests in output"),
            FlagSpec::long("--concurrent", "Run tests concurrently"),
            FlagSpec::long("--rerun-each", "Re-run each test file <n> times").arg("<n>"),
        ])
        .examples(&[
            "bun test",
            "bun test --watch",
            "bun test -t 'auth' --coverage",
        ]),
    CommandSpec::new("install", "Install dependencies for package.json")
        .aliases(&["i"])
        .flags(&[
            FlagSpec::long("--frozen-lockfile", "Disallow changes to the lockfile"),
            FlagSpec::both("-p", "--production", "Do not install devDependencies"),
            FlagSpec::long("--dry-run", "Show what would be installed without writing"),
            FlagSpec::long("--offline", "Only resolve and install from local cache"),
            FlagSpec::long("--ignore-scripts", "Skip package lifecycle scripts"),
            FlagSpec::both("-f", "--force", "Reinstall all dependencies from registry"),
            FlagSpec::long("--no-save", "Do not update package.json or lockfile"),
        ])
        .examples(&["bun install", "bun install --frozen-lockfile"]),
    CommandSpec::new("add", "Add a dependency to package.json and install it")
        .aliases(&["a"])
        .args("<package>...")
        .flags(&[
            FlagSpec::both("-d", "--dev", "Add to devDependencies"),
            FlagSpec::long("--optional", "Add to optionalDependencies"),
            FlagSpec::long("--peer", "Add to peerDependencies"),
            FlagSpec::both("-E", "--exact", "Pin the exact version instead of ^range"),
            FlagSpec::both("-g", "--global", "Install globally"),
            FlagSpec::both("-F", "--filter", "Add to matching workspace packages")
                .arg("<pattern>")
                .repeatable(),
            FlagSpec::long("--dry-run", "Preview changes without installing"),
        ])
        .examples(&[
            "bun add zod",
            "bun add -d typescript @types/bun",
            "bun add -E react",
        ]),
    CommandSpec::new("remove", "Remove a dependency from package.json")
        .aliases(&["rm"])
        .args("<package>...")
        .flags(&[
            FlagSpec::both("-g", "--global", "Remove a global package"),
            FlagSpec::both("-F", "--filter", "Remove from matching workspace packages")
                .arg("<pattern>")
                .repeatable(),
        ])
        .examples(&["bun remove lodash"]),
    CommandSpec::new("update", "Update outdated dependencies")
        .args("[<package>...]")
        .flags(&[
            FlagSpec::long("--latest", "Update to latest versions ignoring ranges"),
            FlagSpec::both(
                "-i",
                "--interactive",
                "Interactively choose packages to update",
            ),
        ])
        .examples(&["bun update", "bun update --interactive"]),
    CommandSpec::new("build", "Bundle TypeScript and JavaScript files")
        .args("<entrypoint>...")
        .flags(&[
            FlagSpec::long("--outdir", "Directory to write bundled outputs").arg("<dir>"),
            FlagSpec::long("--outfile", "Write single bundle to <file>").arg("<file>"),
            FlagSpec::long("--target", "Execution target (browser|bun|node)").arg("<target>"),
            FlagSpec::long("--minify", "Minify bundled output"),
            FlagSpec::long(
                "--sourcemap",
                "Sourcemap mode (linked|inline|external|none)",
            )
            .arg("<mode>"),
            FlagSpec::long("--compile", "Compile into a standalone executable"),
            FlagSpec::long("--splitting", "Enable code splitting"),
            FlagSpec::long("--watch", "Rebuild automatically on file change"),
            FlagSpec::long("--production", "Set NODE_ENV=production and minify"),
        ])
        .examples(&[
            "bun build src/index.ts --outdir dist --minify",
            "bun build src/cli.ts --compile --outfile my-cli",
        ]),
    CommandSpec::new("x", "Execute a package binary, installing it if needed")
        .args("<pkg> [<args>...]")
        .flags(&[FlagSpec::both(
            "-b",
            "--bun",
            "Force execution with Bun runtime",
        )])
        .examples(&["bun x prettier --write .", "bun x create-next-app"]),
    CommandSpec::new("init", "Scaffold an empty Bun project")
        .flags(&[
            FlagSpec::both("-y", "--yes", "Accept default options"),
            FlagSpec::long("--minimal", "Create a minimal project"),
            FlagSpec::long("--react", "Initialize a React project"),
        ])
        .examples(&["bun init -y"]),
    CommandSpec::new("create", "Create a new project from a template")
        .aliases(&["c"])
        .args("<template> [<dest>]")
        .examples(&["bun create vite my-app"]),
    CommandSpec::new(
        "outdated",
        "Display latest versions of outdated dependencies",
    )
    .flags(&[FlagSpec::both(
        "-r",
        "--recursive",
        "Check all workspace packages",
    )])
    .examples(&["bun outdated"]),
    CommandSpec::new("pm", "Additional package management utilities")
        .args("<cache | ls | hash | untrusted | trust>")
        .subcommands(&[
            CommandSpec::new("cache", "Print or clear the global module cache")
                .args("[rm]")
                .examples(&["bun pm cache", "bun pm cache rm"]),
            CommandSpec::new("ls", "List installed dependencies")
                .flags(&[FlagSpec::long("--all", "List all transitive dependencies")])
                .examples(&["bun pm ls", "bun pm ls --all"]),
            CommandSpec::new("untrusted", "Print packages with blocked lifecycle scripts")
                .examples(&["bun pm untrusted"]),
        ])
        .examples(&["bun pm ls", "bun pm cache"]),
    CommandSpec::new("upgrade", "Upgrade Bun to the latest version")
        .flags(&[FlagSpec::long(
            "--canary",
            "Upgrade to the latest canary build",
        )])
        .examples(&["bun upgrade"]),
])
.examples(&["bun run dev", "bun test --watch", "bun add -d typescript"]);

/// Build flags shared by `go build`, `go run`, `go install`, and `go test`.
const GO_BUILD_FLAGS: &[FlagSpec] = &[
    FlagSpec::long("-race", "Enable data race detection"),
    FlagSpec::long("-tags", "Comma-separated list of extra build tags").arg("<tags>"),
    FlagSpec::long("-ldflags", "Arguments to pass to go tool link").arg("<flags>"),
    FlagSpec::long("-gcflags", "Arguments to pass to go tool compile").arg("<flags>"),
    FlagSpec::long("-trimpath", "Remove file system paths from compiled binary"),
    FlagSpec::long("-mod", "Module download mode (readonly|vendor|mod)").arg("<mode>"),
    FlagSpec::short("-v", "Print the names of packages as they are compiled"),
    FlagSpec::short("-x", "Print the commands as they execute"),
    FlagSpec::short("-n", "Print the commands but do not run them"),
    FlagSpec::short("-a", "Force rebuilding of packages already up to date"),
    FlagSpec::short("-p", "Number of parallel build programs").arg("<n>"),
    FlagSpec::long(
        "-work",
        "Print temporary work directory and do not delete it",
    ),
    FlagSpec::long("-buildmode", "Build mode to use").arg("<mode>"),
];

/// `go` (Go toolchain).
pub static GO: CommandSpec = CommandSpec::new("go", "Manage, build, and test Go source code")
    .args("<command> [<args>]")
    .subcommands(&[
        CommandSpec::new("build", "Compile packages and dependencies")
            .args("[<packages>]")
            .flags(&[
                FlagSpec::short("-o", "Write the resulting binary or object to <path>")
                    .arg("<path>"),
                FlagSpec::long("-race", "Enable data race detection"),
                FlagSpec::long("-tags", "Comma-separated list of extra build tags").arg("<tags>"),
                FlagSpec::long("-ldflags", "Arguments to pass to go tool link").arg("<flags>"),
                FlagSpec::long("-gcflags", "Arguments to pass to go tool compile").arg("<flags>"),
                FlagSpec::long("-trimpath", "Remove file system paths from compiled binary"),
                FlagSpec::long("-mod", "Module download mode (readonly|vendor|mod)").arg("<mode>"),
                FlagSpec::long("-buildmode", "Build mode to use").arg("<mode>"),
                FlagSpec::short("-v", "Print package names as they are compiled"),
                FlagSpec::short("-x", "Print commands as they execute"),
                FlagSpec::short("-a", "Force rebuilding all packages"),
                FlagSpec::short("-p", "Number of parallel build programs").arg("<n>"),
                FlagSpec::long("-json", "Emit build output and failures in JSON"),
            ])
            .examples(&[
                "go build ./...",
                "go build -o bin/app ./cmd/app",
                "go build -trimpath -ldflags '-s -w' ./cmd/app",
            ]),
        CommandSpec::new("run", "Compile and run a Go program")
            .args("<package | files...> [<args>...]")
            .flags(GO_BUILD_FLAGS)
            .examples(&["go run .", "go run -race ./cmd/server"]),
        CommandSpec::new("test", "Run unit tests, benchmarks, and fuzz tests")
            .args("[<packages>]")
            .flags(&[
                FlagSpec::short("-v", "Log all tests as they are run"),
                FlagSpec::long("-run", "Run only tests and examples matching <regexp>")
                    .arg("<regexp>"),
                FlagSpec::long("-skip", "Skip tests and benchmarks matching <regexp>")
                    .arg("<regexp>"),
                FlagSpec::long("-race", "Enable data race detection"),
                FlagSpec::long("-count", "Run each test and benchmark <n> times").arg("<n>"),
                FlagSpec::long("-bench", "Run benchmarks matching <regexp>").arg("<regexp>"),
                FlagSpec::long("-benchmem", "Print memory allocation stats for benchmarks"),
                FlagSpec::long("-benchtime", "Run each benchmark for duration <d>").arg("<d>"),
                FlagSpec::long("-cover", "Enable coverage analysis"),
                FlagSpec::long("-coverprofile", "Write coverage profile to <file>").arg("<file>"),
                FlagSpec::long("-covermode", "Coverage mode (set|count|atomic)").arg("<mode>"),
                FlagSpec::long(
                    "-failfast",
                    "Do not start new tests after the first failure",
                ),
                FlagSpec::long(
                    "-short",
                    "Tell long-running tests to shorten their run time",
                ),
                FlagSpec::long("-timeout", "Panic if test binary runs longer than <d>").arg("<d>"),
                FlagSpec::long("-fuzz", "Run fuzz test matching <regexp>").arg("<regexp>"),
                FlagSpec::long("-fuzztime", "Run fuzzing for duration <d>").arg("<d>"),
                FlagSpec::long("-json", "Log verbose output and test results as JSON"),
                FlagSpec::long("-tags", "Comma-separated list of build tags").arg("<tags>"),
                FlagSpec::long("-vet", "Configure go vet during test (off|all|list)").arg("<list>"),
                FlagSpec::long("-parallel", "Maximum parallel t.Parallel tests").arg("<n>"),
                FlagSpec::long("-shuffle", "Randomize test order (off|on|<seed>)").arg("<mode>"),
            ])
            .examples(&[
                "go test ./...",
                "go test -v -race -run TestAuth ./internal/auth",
                "go test -count=1 -coverprofile=cover.out ./...",
                "go test -bench=. -benchmem ./...",
            ]),
        CommandSpec::new("mod", "Module maintenance")
            .args("<init | tidy | download | vendor | verify | graph | why | edit>")
            .subcommands(&[
                CommandSpec::new("init", "Initialize a new go.mod in the current directory")
                    .args("[<module-path>]")
                    .examples(&["go mod init github.com/user/project"]),
                CommandSpec::new("tidy", "Add missing and remove unused modules")
                    .flags(&[
                        FlagSpec::short("-v", "Print removed modules"),
                        FlagSpec::long("-diff", "Print diff instead of modifying files"),
                    ])
                    .examples(&["go mod tidy", "go mod tidy -diff"]),
                CommandSpec::new("download", "Download modules to local cache")
                    .flags(&[FlagSpec::long(
                        "-json",
                        "Print JSON objects describing downloads",
                    )])
                    .examples(&["go mod download"]),
                CommandSpec::new("vendor", "Make vendored copy of dependencies")
                    .examples(&["go mod vendor"]),
                CommandSpec::new("verify", "Verify dependencies have expected content")
                    .examples(&["go mod verify"]),
                CommandSpec::new("graph", "Print module requirement graph")
                    .examples(&["go mod graph"]),
                CommandSpec::new("why", "Explain why packages or modules are needed")
                    .args("<packages>...")
                    .flags(&[FlagSpec::short("-m", "Treat arguments as modules")])
                    .examples(&["go mod why -m golang.org/x/sync"]),
                CommandSpec::new("edit", "Edit go.mod from tools or scripts")
                    .flags(&[
                        FlagSpec::long("-replace", "Add a replace directive")
                            .arg("<old=new>")
                            .repeatable(),
                        FlagSpec::long("-dropreplace", "Drop a replace directive")
                            .arg("<old>")
                            .repeatable(),
                        FlagSpec::long("-go", "Set the expected Go version").arg("<version>"),
                        FlagSpec::long("-json", "Print go.mod in JSON format"),
                    ])
                    .examples(&["go mod edit -json"]),
            ])
            .examples(&["go mod tidy", "go mod init github.com/user/app"]),
        CommandSpec::new("get", "Add or update dependencies in go.mod")
            .args("<pkg>[@<version>]...")
            .flags(&[
                FlagSpec::short("-u", "Update modules providing dependencies"),
                FlagSpec::short("-t", "Also update modules needed to build tests"),
                FlagSpec::short("-v", "Enable verbose progress output"),
            ])
            .examples(&["go get github.com/spf13/cobra@latest", "go get -u ./..."]),
        CommandSpec::new("install", "Compile and install packages and binaries")
            .args("<pkg>[@<version>]...")
            .flags(GO_BUILD_FLAGS)
            .examples(&["go install golang.org/x/tools/gopls@latest"]),
        CommandSpec::new("vet", "Report likely mistakes in packages")
            .args("[<packages>]")
            .flags(&[
                FlagSpec::long("-json", "Emit analysis diagnostics as JSON"),
                FlagSpec::long("-tags", "Comma-separated list of build tags").arg("<tags>"),
            ])
            .examples(&["go vet ./..."]),
        CommandSpec::new("fmt", "Reformat package sources with gofmt")
            .args("[<packages>]")
            .examples(&["go fmt ./..."]),
        CommandSpec::new("doc", "Show documentation for a package or symbol")
            .args("[<pkg>] [<symbol>]")
            .flags(&[
                FlagSpec::long("-all", "Show all documentation for the package"),
                FlagSpec::long("-src", "Show the full source code for the symbol"),
                FlagSpec::short("-u", "Show unexported symbols too"),
            ])
            .examples(&["go doc fmt.Println", "go doc -src io.Reader"]),
        CommandSpec::new("env", "Print or modify Go environment information")
            .args("[<var>...]")
            .flags(&[
                FlagSpec::short("-w", "Change default setting of environment variables"),
                FlagSpec::short("-u", "Unset default setting of environment variables"),
                FlagSpec::long("-json", "Print environment in JSON format"),
            ])
            .examples(&["go env", "go env GOPATH GOMODCACHE", "go env -json"]),
        CommandSpec::new("list", "List packages or modules")
            .args("[<packages>]")
            .flags(&[
                FlagSpec::short("-m", "List modules instead of packages"),
                FlagSpec::short("-u", "Add info about available module upgrades"),
                FlagSpec::short("-f", "Alternate format using Go template").arg("<template>"),
                FlagSpec::long("-json", "Print package data in JSON format"),
                FlagSpec::long("-deps", "Iterate over dependencies too"),
            ])
            .examples(&["go list ./...", "go list -m -u all"]),
        CommandSpec::new("generate", "Generate Go files by processing //go:generate")
            .args("[<packages>]")
            .flags(&[
                FlagSpec::short("-v", "Print names of packages and files processed"),
                FlagSpec::short("-x", "Print commands as they are executed"),
                FlagSpec::short("-n", "Print commands without executing them"),
                FlagSpec::long("-run", "Only run directives matching <regexp>").arg("<regexp>"),
            ])
            .examples(&["go generate ./..."]),
        CommandSpec::new("work", "Workspace maintenance (go.work)")
            .args("<init | use | sync | edit>")
            .subcommands(&[
                CommandSpec::new("init", "Initialize and write a new go.work file")
                    .args("[<moddir>...]")
                    .examples(&["go work init ./app ./lib"]),
                CommandSpec::new("use", "Add modules to go.work")
                    .args("<moddir>...")
                    .flags(&[FlagSpec::short("-r", "Search directories recursively")])
                    .examples(&["go work use ./pkg"]),
                CommandSpec::new("sync", "Sync workspace build list back to modules")
                    .examples(&["go work sync"]),
            ])
            .examples(&["go work init ./app ./lib"]),
        CommandSpec::new("clean", "Remove object files and cached files")
            .flags(&[
                FlagSpec::long("-cache", "Remove the entire go build cache"),
                FlagSpec::long(
                    "-testcache",
                    "Expire all test results in the go build cache",
                ),
                FlagSpec::long("-modcache", "Remove the entire module download cache"),
                FlagSpec::short("-n", "Print remove commands without executing them"),
            ])
            .examples(&["go clean -testcache", "go clean -modcache"]),
        CommandSpec::new("version", "Print Go version")
            .args("[<file>...]")
            .flags(&[FlagSpec::short("-m", "Print embedded module version info")])
            .examples(&["go version", "go version -m ./bin/app"]),
    ])
    .examples(&["go test -race ./...", "go build ./...", "go mod tidy"]);

/// `rustup` (Rust toolchain installer and manager).
pub static RUSTUP: CommandSpec =
    CommandSpec::new("rustup", "Manage Rust toolchains, targets, and components")
        .args("[+<toolchain>] <command> [<args>]")
        .flags(&[
            FlagSpec::both("-v", "--verbose", "Enable verbose output"),
            FlagSpec::both("-q", "--quiet", "Disable progress output"),
            FlagSpec::both("-V", "--version", "Print rustup version"),
        ])
        .inherit_flags()
        .subcommands(&[
            CommandSpec::new("update", "Update Rust toolchains and rustup")
                .args("[<toolchain>...]")
                .flags(&[
                    FlagSpec::long("--no-self-update", "Do not perform self update"),
                    FlagSpec::long("--force", "Force an update even if components are missing"),
                ])
                .examples(&["rustup update", "rustup update stable"]),
            CommandSpec::new("toolchain", "Install, uninstall, or list toolchains")
                .args("<list | install | uninstall | link>")
                .subcommands(&[
                    CommandSpec::new("list", "List installed toolchains")
                        .flags(&[FlagSpec::both("-v", "--verbose", "Show toolchain paths")])
                        .examples(&["rustup toolchain list"]),
                    CommandSpec::new("install", "Install or update a toolchain")
                        .args("<toolchain>...")
                        .flags(&[
                            FlagSpec::long("--profile", "Profile (minimal|default|complete)")
                                .arg("<profile>"),
                            FlagSpec::both("-c", "--component", "Add a component on install")
                                .arg("<name>")
                                .repeatable(),
                            FlagSpec::both("-t", "--target", "Add a target on install")
                                .arg("<triple>")
                                .repeatable(),
                        ])
                        .examples(&[
                            "rustup toolchain install nightly",
                            "rustup toolchain install 1.85.0 --profile minimal",
                        ]),
                    CommandSpec::new("uninstall", "Uninstall a toolchain")
                        .args("<toolchain>...")
                        .examples(&["rustup toolchain uninstall nightly"]),
                ])
                .examples(&["rustup toolchain list", "rustup toolchain install nightly"]),
            CommandSpec::new("default", "Set the default toolchain")
                .args("[<toolchain>]")
                .examples(&["rustup default stable", "rustup default nightly"]),
            CommandSpec::new("show", "Show active and installed toolchains")
                .subcommands(&[
                    CommandSpec::new("active-toolchain", "Show the active toolchain")
                        .examples(&["rustup show active-toolchain"]),
                    CommandSpec::new("home", "Display the computed value of RUSTUP_HOME")
                        .examples(&["rustup show home"]),
                ])
                .examples(&["rustup show", "rustup show active-toolchain"]),
            CommandSpec::new("target", "Modify a toolchain's supported targets")
                .args("<list | add | remove>")
                .subcommands(&[
                    CommandSpec::new("list", "List installed and available targets")
                        .flags(&[FlagSpec::long("--installed", "List only installed targets")])
                        .examples(&["rustup target list --installed"]),
                    CommandSpec::new("add", "Add a target to a Rust toolchain")
                        .args("<target>...")
                        .flags(
                            &[FlagSpec::long("--toolchain", "Toolchain to modify").arg("<name>")],
                        )
                        .examples(&["rustup target add wasm32-unknown-unknown"]),
                    CommandSpec::new("remove", "Remove a target from a Rust toolchain")
                        .args("<target>...")
                        .examples(&["rustup target remove wasm32-unknown-unknown"]),
                ])
                .examples(&[
                    "rustup target add x86_64-unknown-linux-musl",
                    "rustup target list --installed",
                ]),
            CommandSpec::new("component", "Modify a toolchain's installed components")
                .args("<list | add | remove>")
                .subcommands(&[
                    CommandSpec::new("list", "List installed and available components")
                        .flags(&[FlagSpec::long(
                            "--installed",
                            "List only installed components",
                        )])
                        .examples(&["rustup component list --installed"]),
                    CommandSpec::new("add", "Add a component to a Rust toolchain")
                        .args("<component>...")
                        .flags(
                            &[FlagSpec::long("--toolchain", "Toolchain to modify").arg("<name>")],
                        )
                        .examples(&["rustup component add clippy rustfmt rust-analyzer"]),
                    CommandSpec::new("remove", "Remove a component from a Rust toolchain")
                        .args("<component>...")
                        .examples(&["rustup component remove rust-docs"]),
                ])
                .examples(&["rustup component add clippy rustfmt"]),
            CommandSpec::new("override", "Modify directory toolchain overrides")
                .args("<list | set | unset>")
                .subcommands(&[
                    CommandSpec::new("list", "List directory toolchain overrides")
                        .examples(&["rustup override list"]),
                    CommandSpec::new("set", "Set the override toolchain for a directory")
                        .args("<toolchain>")
                        .examples(&["rustup override set nightly"]),
                    CommandSpec::new("unset", "Remove the override toolchain for a directory")
                        .flags(&[FlagSpec::long(
                            "--nonexistent",
                            "Remove overrides for missing dirs",
                        )])
                        .examples(&["rustup override unset"]),
                ])
                .examples(&["rustup override set nightly", "rustup override unset"]),
            CommandSpec::new("run", "Run a command with a specific toolchain")
                .args("<toolchain> <command> [<args>...]")
                .examples(&["rustup run nightly cargo test"]),
            CommandSpec::new("which", "Display which binary will run for a command")
                .args("<command>")
                .flags(&[FlagSpec::long("--toolchain", "Toolchain to inspect").arg("<name>")])
                .examples(&["rustup which cargo", "rustup which rustc"]),
            CommandSpec::new("doc", "Open documentation for the current toolchain")
                .flags(&[
                    FlagSpec::long("--book", "Open The Rust Programming Language book"),
                    FlagSpec::long("--std", "Open standard library API documentation"),
                    FlagSpec::long("--cargo", "Open The Cargo Book"),
                    FlagSpec::long("--path", "Print the path instead of opening a browser"),
                ])
                .examples(&["rustup doc --std", "rustup doc --book"]),
            CommandSpec::new("check", "Check for updates to toolchains and rustup")
                .examples(&["rustup check"]),
            CommandSpec::new("self", "Modify the rustup installation")
                .args("<update | uninstall>")
                .subcommands(&[
                    CommandSpec::new("update", "Download and install updates to rustup")
                        .examples(&["rustup self update"]),
                    CommandSpec::new("uninstall", "Uninstall rustup and all toolchains")
                        .examples(&["rustup self uninstall"]),
                ])
                .examples(&["rustup self update"]),
        ])
        .examples(&[
            "rustup update",
            "rustup component add clippy rustfmt",
            "rustup target add wasm32-unknown-unknown",
        ]);

/// `pip` / `pip3` (Python package installer).
pub static PIP: CommandSpec = CommandSpec::new("pip", "Install and manage Python packages")
    .aliases(&["pip3"])
    .args("<command> [<args>]")
    .flags(&[
        FlagSpec::both("-v", "--verbose", "Give more output (repeatable)").repeatable(),
        FlagSpec::both("-q", "--quiet", "Give less output (repeatable)").repeatable(),
        FlagSpec::long("--no-cache-dir", "Disable the pip download cache"),
        FlagSpec::long("--no-input", "Disable prompting for input"),
        FlagSpec::long("--timeout", "Socket timeout in seconds").arg("<sec>"),
        FlagSpec::long("--retries", "Maximum connection retry attempts").arg("<n>"),
        FlagSpec::long("--proxy", "Proxy URL to use").arg("<proxy>"),
        FlagSpec::long("--disable-pip-version-check", "Skip PyPI version checks"),
        FlagSpec::both("-V", "--version", "Show pip version and exit"),
    ])
    .inherit_flags()
    .subcommands(&[
        CommandSpec::new("install", "Install packages from PyPI, VCS, or local paths")
            .args("<package>...")
            .flags(&[
                FlagSpec::both("-r", "--requirement", "Install from a requirements file")
                    .arg("<file>")
                    .repeatable(),
                FlagSpec::both("-c", "--constraint", "Constrain versions using a file")
                    .arg("<file>")
                    .repeatable(),
                FlagSpec::both("-e", "--editable", "Install a project in editable mode")
                    .arg("<path>"),
                FlagSpec::both("-U", "--upgrade", "Upgrade specified packages to newest"),
                FlagSpec::long("--force-reinstall", "Reinstall packages even if up to date"),
                FlagSpec::long("--no-deps", "Do not install package dependencies"),
                FlagSpec::long(
                    "--dry-run",
                    "Show what would be installed without changing disk",
                ),
                FlagSpec::long("--user", "Install to the Python user site directory"),
                FlagSpec::both("-t", "--target", "Install packages into <dir>").arg("<dir>"),
                FlagSpec::long("--no-build-isolation", "Disable build isolation"),
                FlagSpec::long(
                    "--break-system-packages",
                    "Allow modifying an EXTERNALLY-MANAGED env",
                ),
                FlagSpec::both("-i", "--index-url", "Base URL of the Python package index")
                    .arg("<url>"),
                FlagSpec::long("--extra-index-url", "Extra package index URL")
                    .arg("<url>")
                    .repeatable(),
            ])
            .examples(&[
                "pip install -r requirements.txt",
                "pip install -e '.[dev]'",
                "pip install -U pytest ruff",
            ]),
        CommandSpec::new("uninstall", "Uninstall packages")
            .args("<package>...")
            .flags(&[
                FlagSpec::both("-y", "--yes", "Do not ask for confirmation"),
                FlagSpec::both("-r", "--requirement", "Uninstall packages listed in <file>")
                    .arg("<file>")
                    .repeatable(),
            ])
            .examples(&["pip uninstall -y requests"]),
        CommandSpec::new("list", "List installed packages")
            .flags(&[
                FlagSpec::both("-o", "--outdated", "List outdated packages"),
                FlagSpec::both("-u", "--uptodate", "List up-to-date packages"),
                FlagSpec::both("-e", "--editable", "List editable projects"),
                FlagSpec::long("--format", "Output format (columns|freeze|json)").arg("<format>"),
            ])
            .examples(&["pip list", "pip list --outdated", "pip list --format json"]),
        CommandSpec::new("show", "Show information about installed packages")
            .args("<package>...")
            .flags(&[FlagSpec::both(
                "-f",
                "--files",
                "Show full list of installed files",
            )])
            .examples(&["pip show requests"]),
        CommandSpec::new("freeze", "Output installed packages in requirements format")
            .flags(&[FlagSpec::both(
                "-l",
                "--local",
                "Only output virtualenv-local packages",
            )])
            .examples(&["pip freeze > requirements.txt"]),
        CommandSpec::new(
            "check",
            "Verify installed packages have compatible dependencies",
        )
        .examples(&["pip check"]),
        CommandSpec::new("download", "Download packages without installing")
            .args("<package>...")
            .flags(&[
                FlagSpec::both("-d", "--dest", "Download packages into <dir>").arg("<dir>"),
                FlagSpec::both("-r", "--requirement", "Download from a requirements file")
                    .arg("<file>")
                    .repeatable(),
            ])
            .examples(&["pip download -d wheels/ -r requirements.txt"]),
        CommandSpec::new("cache", "Inspect and manage pip's wheel cache")
            .args("<dir | info | list | remove | purge>")
            .subcommands(&[
                CommandSpec::new("info", "Show information about the cache")
                    .examples(&["pip cache info"]),
                CommandSpec::new("purge", "Remove all items from the wheel cache")
                    .examples(&["pip cache purge"]),
                CommandSpec::new("dir", "Show the cache directory").examples(&["pip cache dir"]),
            ])
            .examples(&["pip cache info", "pip cache purge"]),
    ])
    .examples(&["pip install -r requirements.txt", "pip list --outdated"]);

/// `pytest` (Python testing framework).
pub static PYTEST: CommandSpec = CommandSpec::new("pytest", "Run Python test suites")
    .args("[<file_or_dir>...]")
    .flags(&[
        FlagSpec::short(
            "-k",
            "Only run tests matching the given substring expression",
        )
        .arg("<expr>"),
        FlagSpec::short("-m", "Only run tests matching the given mark expression").arg("<mark>"),
        FlagSpec::both(
            "-x",
            "--exitfirst",
            "Exit instantly on first error or failed test",
        ),
        FlagSpec::long("--maxfail", "Exit after <n> failures or errors").arg("<n>"),
        FlagSpec::both("-v", "--verbose", "Increase verbosity").repeatable(),
        FlagSpec::both("-q", "--quiet", "Decrease verbosity").repeatable(),
        FlagSpec::short("-s", "Disable output capturing (shortcut for --capture=no)"),
        FlagSpec::long("--capture", "Per-test capturing method (fd|sys|no|tee-sys)")
            .arg("<method>"),
        FlagSpec::long(
            "--tb",
            "Traceback print mode (auto|long|short|line|native|no)",
        )
        .arg("<style>"),
        FlagSpec::both("-l", "--showlocals", "Show local variables in tracebacks"),
        FlagSpec::long(
            "--last-failed",
            "Rerun only the tests that failed last time",
        ),
        FlagSpec::long(
            "--failed-first",
            "Run all tests, but run last failures first",
        ),
        FlagSpec::long(
            "--stepwise",
            "Exit on test failure and continue from there next time",
        ),
        FlagSpec::long("--pdb", "Start the interactive Python debugger on errors"),
        FlagSpec::long("--durations", "Show the <n> slowest setup/test durations").arg("<n>"),
        FlagSpec::short("-r", "Show extra test summary info (f|E|s|x|X|p|P|a|A)").arg("<chars>"),
        FlagSpec::long("--collect-only", "Only collect tests, do not execute them"),
        FlagSpec::long(
            "--strict-markers",
            "Markers not registered in config raise errors",
        ),
        FlagSpec::short("-W", "Set Python warning filter")
            .arg("<filter>")
            .repeatable(),
        FlagSpec::short("-c", "Load configuration from <file>").arg("<file>"),
        FlagSpec::both("-o", "--override-ini", "Override an ini config option")
            .arg("<option=value>")
            .repeatable(),
        FlagSpec::long("--ignore", "Ignore path during collection")
            .arg("<path>")
            .repeatable(),
        FlagSpec::long("--junitxml", "Create a JUnit-XML style report file").arg("<path>"),
    ])
    .examples(&[
        "pytest -v -k 'auth'",
        "pytest -x --tb=short",
        "pytest --last-failed -s",
        "pytest --durations=10 tests/",
    ]);

/// `ruff` (fast Python linter and formatter).
pub static RUFF: CommandSpec =
    CommandSpec::new("ruff", "Extremely fast Python linter and formatter")
        .args("<command> [<path>...]")
        .flags(&[
            FlagSpec::long("--config", "Path to a pyproject.toml or ruff.toml file").arg("<path>"),
            FlagSpec::long("--isolated", "Ignore all configuration files"),
            FlagSpec::both("-q", "--quiet", "Print diagnostics, but nothing else"),
            FlagSpec::both("-v", "--verbose", "Enable verbose logging"),
        ])
        .inherit_flags()
        .subcommands(&[
            CommandSpec::new("check", "Run Ruff linter on the given files or directories")
                .args("[<path>...]")
                .flags(&[
                    FlagSpec::long("--fix", "Apply fixes to resolve lint violations"),
                    FlagSpec::long("--unsafe-fixes", "Include fixes that may alter behavior"),
                    FlagSpec::long("--diff", "Show a diff of fixes without modifying files"),
                    FlagSpec::both("-w", "--watch", "Run in watch mode and re-lint on changes"),
                    FlagSpec::long("--select", "Comma-separated list of rule codes to enable")
                        .arg("<rules>")
                        .repeatable(),
                    FlagSpec::long("--extend-select", "Additional rule codes to enable")
                        .arg("<rules>")
                        .repeatable(),
                    FlagSpec::long("--ignore", "Comma-separated list of rule codes to disable")
                        .arg("<rules>")
                        .repeatable(),
                    FlagSpec::long(
                        "--output-format",
                        "Output format (full|concise|json|github|gitlab)",
                    )
                    .arg("<format>"),
                    FlagSpec::long("--statistics", "Show counts for every rule with violations"),
                    FlagSpec::long(
                        "--show-fixes",
                        "Show an enumeration of all fixed violations",
                    ),
                    FlagSpec::long("--no-cache", "Disable cache reads"),
                    FlagSpec::long("--target-version", "Minimum Python version (e.g. py312)")
                        .arg("<ver>"),
                    FlagSpec::long("--line-length", "Set the line-length limit").arg("<n>"),
                ])
                .examples(&[
                    "ruff check .",
                    "ruff check --fix src/",
                    "ruff check --select I --fix .",
                    "ruff check --output-format json .",
                ]),
            CommandSpec::new(
                "format",
                "Run the Ruff formatter on the given files or directories",
            )
            .args("[<path>...]")
            .flags(&[
                FlagSpec::long("--check", "Exit non-zero if any files would be reformatted"),
                FlagSpec::long("--diff", "Print a diff without writing formatted files"),
                FlagSpec::long("--line-length", "Set the line-length limit").arg("<n>"),
                FlagSpec::long("--target-version", "Minimum Python version (e.g. py312)")
                    .arg("<ver>"),
                FlagSpec::long("--no-cache", "Disable cache reads"),
            ])
            .examples(&[
                "ruff format .",
                "ruff format --check .",
                "ruff format --diff src/",
            ]),
            CommandSpec::new("rule", "Explain a lint rule by code")
                .args("<rule> | --all")
                .flags(&[FlagSpec::long("--all", "Explain all lint rules")])
                .examples(&["ruff rule E501", "ruff rule F401"]),
            CommandSpec::new("linter", "List all supported upstream linters")
                .examples(&["ruff linter"]),
            CommandSpec::new(
                "clean",
                "Clear any caches in the current directory and subdirectories",
            )
            .examples(&["ruff clean"]),
            CommandSpec::new("server", "Run the Ruff language server (LSP)")
                .examples(&["ruff server"]),
            CommandSpec::new("version", "Display Ruff's version").examples(&["ruff version"]),
        ])
        .examples(&["ruff check --fix .", "ruff format --check ."]);
