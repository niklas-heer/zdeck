//! Built-in spec for `cargo`.

use crate::info::spec::{CommandSpec, FlagSpec};

/// Flags shared by most build-like cargo subcommands.
const BUILD_FLAGS: &[FlagSpec] = &[
    FlagSpec::both("-p", "--package", "Operate on the given workspace package")
        .arg("<spec>")
        .repeatable(),
    FlagSpec::long("--workspace", "Operate on all workspace members"),
    FlagSpec::both("-r", "--release", "Build with the release profile"),
    FlagSpec::long(
        "--all-targets",
        "Include lib, bins, tests, benches, and examples",
    ),
    FlagSpec::long("--all-features", "Activate all available features"),
    FlagSpec::both("-F", "--features", "Activate the listed features")
        .arg("<features>")
        .repeatable(),
    FlagSpec::long(
        "--no-default-features",
        "Do not activate the default feature",
    ),
    FlagSpec::long("--target", "Build for the given target triple").arg("<triple>"),
    FlagSpec::long("--lib", "Only the library target"),
    FlagSpec::long("--bin", "Only the named binary").arg("<name>"),
    FlagSpec::long("--example", "Only the named example").arg("<name>"),
    FlagSpec::both("-j", "--jobs", "Number of parallel jobs").arg("<n>"),
    FlagSpec::long("--locked", "Require Cargo.lock to be up to date"),
    FlagSpec::long("--offline", "Run without accessing the network"),
    FlagSpec::both("-q", "--quiet", "Do not print cargo log messages"),
    FlagSpec::both("-v", "--verbose", "Use verbose output").repeatable(),
];

/// `cargo` and its everyday subcommands.
pub static CARGO: CommandSpec = CommandSpec::new("cargo", "Rust package manager and build tool")
    .args("<command> [<args>]")
    .flags(&[
        FlagSpec::both("-V", "--version", "Print version info"),
        FlagSpec::long("--list", "List installed commands"),
        FlagSpec::short("-C", "Change to <dir> before doing anything").arg("<dir>"),
        FlagSpec::short("-Z", "Unstable (nightly-only) flags").arg("<flag>"),
    ])
    .subcommands(&[
        CommandSpec::new("build", "Compile the current package")
            .aliases(&["b"])
            .flags(BUILD_FLAGS)
            .examples(&[
                "cargo build --release",
                "cargo build -p zdeck-core",
                "cargo build --workspace --all-targets",
            ]),
        CommandSpec::new("run", "Build and run a binary of the local package")
            .aliases(&["r"])
            .args("[-- <args>...]")
            .flags(BUILD_FLAGS)
            .examples(&["cargo run --release -- --help", "cargo run --bin zdeck"]),
        CommandSpec::new("test", "Run the tests")
            .aliases(&["t"])
            .args("[<filter>] [-- <test-args>...]")
            .flags(TEST_FLAGS)
            .examples(&[
                "cargo test -p zdeck-core info",
                "cargo test -- --nocapture",
                "cargo test --workspace --all-features",
                "cargo test --doc",
            ]),
        CommandSpec::new("check", "Analyze the package for errors without building")
            .aliases(&["c"])
            .flags(BUILD_FLAGS)
            .examples(&[
                "cargo check --workspace --all-targets",
                "cargo check -p zdeck-core --all-features",
            ]),
        CommandSpec::new("clippy", "Run Clippy lints over the package")
            .args("[-- <lint-flags>...]")
            .flags(CLIPPY_FLAGS)
            .examples(&[
                "cargo clippy --all-targets --all-features -- -D warnings",
                "cargo clippy --fix",
                "cargo clippy --workspace --all-targets -- -D warnings",
            ]),
        CommandSpec::new("fmt", "Format all Rust sources with rustfmt")
            .args("[-- <rustfmt-args>...]")
            .flags(&[
                FlagSpec::long("--all", "Format all packages in the workspace"),
                FlagSpec::long("--check", "Exit non-zero if formatting is needed"),
                FlagSpec::both("-p", "--package", "Format only the given package").arg("<spec>"),
            ])
            .examples(&["cargo fmt --all", "cargo fmt --all -- --check"]),
        CommandSpec::new("add", "Add dependencies to Cargo.toml")
            .args("<crate>[@<version>]...")
            .flags(&[
                FlagSpec::both("-F", "--features", "Enable the listed features").arg("<features>"),
                FlagSpec::long("--dev", "Add as a development dependency"),
                FlagSpec::long("--build", "Add as a build dependency"),
                FlagSpec::long("--optional", "Mark the dependency as optional"),
                FlagSpec::both("-p", "--package", "Add to the given package").arg("<spec>"),
                FlagSpec::long("--no-default-features", "Disable default features"),
            ])
            .examples(&["cargo add serde -F derive", "cargo add --dev proptest"]),
        CommandSpec::new("update", "Update dependencies in Cargo.lock")
            .args("[<spec>...]")
            .flags(&[
                FlagSpec::both("-p", "--package", "Update only the given package").arg("<spec>"),
                FlagSpec::long("--precise", "Update to exactly <version>").arg("<version>"),
                FlagSpec::long("--dry-run", "Show what would be updated"),
            ])
            .examples(&["cargo update", "cargo update -p ratatui"]),
        CommandSpec::new("doc", "Build the package's documentation")
            .aliases(&["d"])
            .flags(&[
                FlagSpec::long("--open", "Open the docs in a browser after building"),
                FlagSpec::long("--no-deps", "Do not build docs for dependencies"),
                FlagSpec::long("--document-private-items", "Include private items"),
                FlagSpec::both("-p", "--package", "Document the given package").arg("<spec>"),
            ])
            .examples(&[
                "cargo doc --no-deps --open",
                "cargo doc -p zdeck-core --no-deps",
            ]),
        CommandSpec::new("bench", "Run the benchmarks")
            .args("[<filter>] [-- <bench-args>...]")
            .flags(BUILD_FLAGS)
            .examples(&["cargo bench -p zdeck-core", "cargo bench --workspace"]),
        CommandSpec::new("clean", "Remove generated build artifacts")
            .flags(&[
                FlagSpec::both("-p", "--package", "Clean only the given package").arg("<spec>"),
                FlagSpec::long("--release", "Only clean the release directory"),
                FlagSpec::long("--doc", "Only clean the documentation directory"),
            ])
            .examples(&["cargo clean", "cargo clean -p zdeck-core"]),
        CommandSpec::new("nextest", "Next-generation test runner (cargo-nextest)")
            .args("<run | list>")
            .subcommands(&[
                CommandSpec::new("run", "Build and run tests with nextest")
                    .args("[<filter>...]")
                    .flags(NEXTEST_RUN_FLAGS)
                    .examples(&[
                        "cargo nextest run --workspace",
                        "cargo nextest run -E 'test(info)'",
                    ]),
                CommandSpec::new("list", "List tests without running them")
                    .flags(BUILD_FLAGS)
                    .examples(&["cargo nextest list --workspace"]),
            ])
            .examples(&["cargo nextest run --workspace"]),
        CommandSpec::new("install", "Install a Rust binary")
            .args("<crate>...")
            .flags(&[
                FlagSpec::long("--locked", "Use the crate's Cargo.lock"),
                FlagSpec::long("--path", "Install from a local path").arg("<path>"),
                FlagSpec::long("--git", "Install from a git repository").arg("<url>"),
                FlagSpec::long("--force", "Overwrite an existing installation"),
            ])
            .examples(&[
                "cargo install --locked cargo-nextest",
                "cargo install --path crates/zdeck-cli",
            ]),
        CommandSpec::new("new", "Create a new cargo package")
            .args("<path>")
            .flags(&[
                FlagSpec::long("--lib", "Create a library package"),
                FlagSpec::long("--bin", "Create a binary package (default)"),
            ])
            .examples(&["cargo new --lib my-crate", "cargo new my-app"]),
    ])
    .examples(&["cargo build --release", "cargo test --workspace"]);

const TEST_FLAGS: &[FlagSpec] = &[
    FlagSpec::both("-p", "--package", "Test the given workspace package").arg("<spec>"),
    FlagSpec::long("--workspace", "Test all workspace members"),
    FlagSpec::long(
        "--all-targets",
        "Test lib, bins, tests, benches, and examples",
    ),
    FlagSpec::long("--all-features", "Activate all available features"),
    FlagSpec::both("-F", "--features", "Activate the listed features")
        .arg("<features>")
        .repeatable(),
    FlagSpec::long("--doc", "Test only the library's documentation"),
    FlagSpec::long("--lib", "Test only the library"),
    FlagSpec::long("--test", "Test only the named integration test").arg("<name>"),
    FlagSpec::long("--no-run", "Compile but do not run the tests"),
    FlagSpec::long("--no-fail-fast", "Run all tests regardless of failure"),
    FlagSpec::both("-r", "--release", "Test with the release profile"),
    FlagSpec::long("--nocapture", "Show test stdout (pass after --)"),
];

const CLIPPY_FLAGS: &[FlagSpec] = &[
    FlagSpec::long(
        "--all-targets",
        "Lint lib, bins, tests, benches, and examples",
    ),
    FlagSpec::long("--all-features", "Activate all available features"),
    FlagSpec::long("--workspace", "Lint all workspace members"),
    FlagSpec::both("-p", "--package", "Lint the given workspace package").arg("<spec>"),
    FlagSpec::long("--fix", "Automatically apply lint suggestions"),
    FlagSpec::long("--allow-dirty", "Allow --fix with uncommitted changes"),
    FlagSpec::long(
        "--no-deps",
        "Only lint the selected packages, not dependencies",
    ),
    FlagSpec::short("-D", "Deny a lint (pass after --), e.g. -D warnings").arg("<lint>"),
    FlagSpec::short("-W", "Warn on a lint (pass after --)").arg("<lint>"),
    FlagSpec::short("-A", "Allow a lint (pass after --)").arg("<lint>"),
];

const NEXTEST_RUN_FLAGS: &[FlagSpec] = &[
    FlagSpec::both("-p", "--package", "Test the given workspace package").arg("<spec>"),
    FlagSpec::long("--workspace", "Test all workspace members"),
    FlagSpec::both(
        "-E",
        "--filterset",
        "Select tests with a filterset expression",
    )
    .arg("<expr>"),
    FlagSpec::long("--no-fail-fast", "Keep running after a failure"),
    FlagSpec::long("--retries", "Retry failing tests <n> times").arg("<n>"),
    FlagSpec::long("--profile", "Use the named nextest profile").arg("<name>"),
    FlagSpec::long("--all-features", "Activate all available features"),
];
