//! Built-in specs for native build systems: `cmake` and `ninja`.

use crate::info::spec::{CommandSpec, FlagSpec};

/// `cmake` (cross-platform build system generator).
pub static CMAKE: CommandSpec =
    CommandSpec::new("cmake", "Configure, build, and install CMake projects")
        .args("[<options>] [-S <src> -B <build> | --build <dir> | --install <dir>]")
        .flags(&[
            FlagSpec::short("-S", "Path to the source directory").arg("<dir>"),
            FlagSpec::short("-B", "Path to the build directory").arg("<dir>"),
            FlagSpec::short("-G", "Specify a build system generator (e.g. Ninja)")
                .arg("<generator>"),
            FlagSpec::short("-D", "Create or update a CMake cache entry")
                .arg("<var>=<value>")
                .repeatable(),
            FlagSpec::short("-U", "Remove matching entries from CMake cache")
                .arg("<glob>")
                .repeatable(),
            FlagSpec::short("-C", "Pre-load a script to populate the cache").arg("<file>"),
            FlagSpec::short("-T", "Specify toolset name").arg("<toolset>"),
            FlagSpec::short("-A", "Specify platform name").arg("<platform>"),
            FlagSpec::long("--toolchain", "Specify a CMake toolchain file").arg("<file>"),
            FlagSpec::long("--install-prefix", "Specify CMAKE_INSTALL_PREFIX").arg("<dir>"),
            FlagSpec::long("--preset", "Use a configure, build, or workflow preset")
                .arg("<preset>"),
            FlagSpec::long("--list-presets", "List available CMake presets"),
            FlagSpec::long(
                "--fresh",
                "Configure a fresh build tree, removing cached state",
            ),
            FlagSpec::long("--build", "Build an existing CMake binary directory").arg("<dir>"),
            FlagSpec::long("--install", "Install an existing CMake binary directory").arg("<dir>"),
            FlagSpec::long("--workflow", "Run a CMake workflow preset"),
            FlagSpec::both(
                "-j",
                "--parallel",
                "Build or install in parallel with <n> jobs",
            )
            .arg("<n>"),
            FlagSpec::both(
                "-t",
                "--target",
                "Build <target> instead of default targets",
            )
            .arg("<target>")
            .repeatable(),
            FlagSpec::long(
                "--config",
                "Choose configuration for multi-config generators",
            )
            .arg("<cfg>"),
            FlagSpec::long("--clean-first", "Build the clean target first"),
            FlagSpec::long("--prefix", "Override install prefix during --install").arg("<dir>"),
            FlagSpec::long("--component", "Install only the named component")
                .arg("<comp>")
                .repeatable(),
            FlagSpec::long("--strip", "Strip binaries during --install"),
            FlagSpec::both("-v", "--verbose", "Enable verbose build or install output"),
            FlagSpec::long(
                "--log-level",
                "Message verbosity (ERROR|WARNING|NOTICE|STATUS|VERBOSE|DEBUG)",
            )
            .arg("<level>"),
            FlagSpec::short("-L", "List non-advanced cached variables"),
            FlagSpec::short("-E", "Run a CMake cross-platform command mode tool").arg("<cmd>"),
            FlagSpec::short("-P", "Process a CMake script file").arg("<file>"),
        ])
        .examples(&[
            "cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release",
            "cmake --build build -j 8",
            "cmake --install build --prefix /usr/local",
            "cmake --preset default",
        ]);

/// `ninja` (fast, small build system).
pub static NINJA: CommandSpec = CommandSpec::new("ninja", "Small, fast build system")
    .args("[<target>...]")
    .flags(&[
        FlagSpec::short("-C", "Change to <dir> before doing anything else").arg("<dir>"),
        FlagSpec::short("-f", "Specify input build file (default: build.ninja)").arg("<file>"),
        FlagSpec::short("-j", "Run <n> jobs in parallel (0 for infinity)").arg("<n>"),
        FlagSpec::short("-k", "Keep going until <n> jobs fail (0 for infinity)").arg("<n>"),
        FlagSpec::short("-l", "Do not start new jobs if load average exceeds <n>").arg("<n>"),
        FlagSpec::short("-n", "Dry run without executing commands"),
        FlagSpec::both("-v", "--verbose", "Show all command lines while building"),
        FlagSpec::long("--quiet", "Suppress progress status lines"),
        FlagSpec::short("-d", "Enable a debugging mode (-d list to inspect)")
            .arg("<mode>")
            .repeatable(),
        FlagSpec::short("-t", "Run a ninja subtool (-t list to inspect)").arg("<tool>"),
        FlagSpec::short("-w", "Adjust warnings (-w list to inspect)")
            .arg("<flag>")
            .repeatable(),
        FlagSpec::long("--version", "Print ninja version"),
    ])
    .examples(&[
        "ninja -C build",
        "ninja -C build -j 8 -v",
        "ninja -C build -n test",
        "ninja -C build -t compdb",
    ]);
