//! Built-in specs for system package managers: `pacman`, `yay`, `paru`, APT,
//! `dnf`, `apk`, `zypper`, `flatpak`, `nix`, and Omarchy's package helpers.
//!
//! Homebrew lives in [`tools`](super::tools). Package names themselves never
//! appear here; they come from the package catalog.

use crate::info::spec::{CommandSpec, FlagSpec};

/// Options `pacman` and its AUR helpers share, followed by `$extra` ones.
///
/// Several letters change meaning with the operation, so their descriptions
/// name the operation they belong to.
macro_rules! pacman_flags {
    ($($extra:expr),* $(,)?) => {
        &[
            FlagSpec::both("-S", "--sync", "Install or look up repository packages"),
            FlagSpec::both("-R", "--remove", "Remove installed packages"),
            FlagSpec::both("-Q", "--query", "Query installed packages"),
            FlagSpec::both("-U", "--upgrade", "Install a local package file or URL"),
            FlagSpec::both("-F", "--files", "Search which package provides a file"),
            FlagSpec::both("-D", "--database", "Change the install reason of packages"),
            FlagSpec::both("-T", "--deptest", "Print dependencies that are missing"),
            FlagSpec::both("-y", "--refresh", "-S/-F: download fresh package databases")
                .repeatable(),
            FlagSpec::both("-u", "--sysupgrade", "-S: upgrade all packages; -Q: list outdated")
                .repeatable(),
            FlagSpec::both("-s", "--search", "-S/-Q: search; -R: also remove unneeded deps")
                .repeatable(),
            FlagSpec::long("--recursive", "-R: also remove unneeded dependencies"),
            FlagSpec::both("-i", "--info", "-S/-Q: show package details").repeatable(),
            FlagSpec::both("-l", "--list", "-S: list a repository; -Q: list a package's files"),
            FlagSpec::both("-c", "--clean", "-S: clean the cache; -R: remove dependents too")
                .repeatable(),
            FlagSpec::both("-n", "--nosave", "-R: delete config files; -Q: repo packages only"),
            FlagSpec::both("-d", "--deps", "-Q: installed as dependencies; -S/-R: skip dep checks")
                .repeatable(),
            FlagSpec::long("--nodeps", "-S/-R: skip dependency checks").repeatable(),
            FlagSpec::long("--cascade", "-R: also remove packages that depend on them"),
            FlagSpec::long("--native", "-Q: list packages found in the repositories"),
            FlagSpec::both("-e", "--explicit", "-Q: list explicitly installed packages"),
            FlagSpec::both("-m", "--foreign", "-Q: list packages missing from the repositories"),
            FlagSpec::both("-t", "--unrequired", "-Q: list packages nothing depends on")
                .repeatable(),
            FlagSpec::both("-o", "--owns", "-Q: find the package that owns a file"),
            FlagSpec::both("-k", "--check", "-Q: check that package files exist").repeatable(),
            FlagSpec::both("-g", "--groups", "List members of a package group").repeatable(),
            FlagSpec::both("-p", "--print", "-S/-R: only print targets; -Q: query a package file"),
            FlagSpec::both("-q", "--quiet", "Show less information"),
            FlagSpec::both("-w", "--downloadonly", "-S: download without installing"),
            FlagSpec::both("-v", "--verbose", "Show more information"),
            FlagSpec::long("--needed", "Skip packages that are already up to date"),
            FlagSpec::long("--noconfirm", "Do not ask for confirmation"),
            FlagSpec::long("--asdeps", "Mark packages as dependencies"),
            FlagSpec::long("--asexplicit", "Mark packages as explicitly installed"),
            FlagSpec::long("--ignore", "Skip upgrades of <pkg>").arg("<pkg>").repeatable(),
            FlagSpec::long("--overwrite", "Overwrite conflicting files matching <glob>")
                .arg("<glob>")
                .repeatable(),
            FlagSpec::long("--color", "Colorize output (auto|always|never)").arg("<when>"),
            FlagSpec::long("--cachedir", "Use another package cache").arg("<dir>"),
            FlagSpec::long("--config", "Use another configuration file").arg("<file>"),
            FlagSpec::both("-b", "--dbpath", "Use another database location").arg("<path>"),
            FlagSpec::both("-r", "--root", "Use another installation root").arg("<path>"),
            FlagSpec::both("-V", "--version", "Show the version"),
            FlagSpec::both("-h", "--help", "Show help for the operation"),
            $($extra),*
        ]
    };
}

/// `pacman` (Arch Linux).
pub static PACMAN: CommandSpec = CommandSpec::new("pacman", "Manage Arch Linux packages")
    .args("<operation> [<package>...]")
    .flags(pacman_flags![])
    .examples(&[
        "sudo pacman -S ripgrep",
        "sudo pacman -Syu",
        "sudo pacman -Rns ripgrep",
        "pacman -Qi ripgrep",
    ]);

/// `yay` (AUR helper).
pub static YAY: CommandSpec = CommandSpec::new("yay", "Manage Arch repository and AUR packages")
    .args("[<operation>] [<package>...]")
    .flags(pacman_flags![
        FlagSpec::both("-a", "--aur", "Use only the AUR"),
        FlagSpec::both("-N", "--repo", "Use only the repositories"),
        FlagSpec::both("-Y", "--yay", "Run a yay-specific operation"),
        FlagSpec::both("-G", "--getpkgbuild", "Download a package's PKGBUILD"),
        FlagSpec::both("-P", "--show", "Show yay information such as --stats"),
        FlagSpec::both("-B", "--build", "Build a PKGBUILD from a local directory"),
        FlagSpec::both("-W", "--web", "Vote for or unvote AUR packages"),
        FlagSpec::long("--devel", "Check development packages for updates"),
        FlagSpec::long("--cleanafter", "Delete sources after installing"),
        FlagSpec::long("--removemake", "Remove build dependencies after installing"),
        FlagSpec::long("--rebuild", "Build packages even when a build is cached"),
        FlagSpec::long("--editmenu", "Offer to edit PKGBUILDs before building"),
        FlagSpec::long("--sudoloop", "Keep sudo credentials fresh while building"),
    ])
    .examples(&[
        "yay -S visual-studio-code-bin",
        "yay -Syu",
        "yay -Rns ripgrep",
        "yay -Yc",
    ]);

/// `paru` (AUR helper).
pub static PARU: CommandSpec = CommandSpec::new("paru", "Manage Arch repository and AUR packages")
    .args("[<operation>] [<package>...]")
    .flags(pacman_flags![
        FlagSpec::both("-a", "--aur", "Use only the AUR"),
        FlagSpec::long("--repo", "Use only the repositories"),
        FlagSpec::both("-G", "--getpkgbuild", "Download a package's PKGBUILD"),
        FlagSpec::both("-P", "--show", "Show paru information such as --news"),
        FlagSpec::both("-B", "--build", "Build a PKGBUILD from a local directory"),
        FlagSpec::both("-L", "--repoctl", "Manage local package repositories"),
        FlagSpec::long("--devel", "Check development packages for updates"),
        FlagSpec::long("--cleanafter", "Delete sources after installing"),
        FlagSpec::long("--removemake", "Remove build dependencies after installing"),
        FlagSpec::long("--rebuild", "Build packages even when a build is cached"),
        FlagSpec::long("--skipreview", "Do not show PKGBUILDs for review"),
        FlagSpec::long(
            "--bottomup",
            "Show repository results closest to the prompt"
        ),
        FlagSpec::long("--chroot", "Build packages in a chroot"),
        FlagSpec::long("--sudoloop", "Keep sudo credentials fresh while building"),
    ])
    .examples(&[
        "paru -S visual-studio-code-bin",
        "paru -Syu",
        "paru -Rns ripgrep",
        "paru -G ripgrep-git",
    ]);

const APT_YES: FlagSpec = FlagSpec::both("-y", "--yes", "Answer yes to all prompts");
const APT_SIMULATE: FlagSpec = FlagSpec::both("-s", "--simulate", "Only show what would happen");
const APT_DOWNLOAD_ONLY: FlagSpec =
    FlagSpec::both("-d", "--download-only", "Download without installing");
const APT_PURGE: FlagSpec = FlagSpec::long("--purge", "Also delete configuration files");
const APT_AUTO_REMOVE: FlagSpec =
    FlagSpec::long("--auto-remove", "Also remove dependencies no longer needed");
const APT_REINSTALL: FlagSpec =
    FlagSpec::long("--reinstall", "Reinstall packages that are up to date");
const APT_ONLY_UPGRADE: FlagSpec =
    FlagSpec::long("--only-upgrade", "Upgrade installed packages, install none");
const APT_NO_RECOMMENDS: FlagSpec =
    FlagSpec::long("--no-install-recommends", "Skip recommended packages");
const APT_FIX_BROKEN: FlagSpec =
    FlagSpec::both("-f", "--fix-broken", "Try to repair broken dependencies");
const APT_RELEASE: FlagSpec =
    FlagSpec::both("-t", "--target-release", "Prefer packages from <release>").arg("<release>");
const APT_OPTION: FlagSpec = FlagSpec::both("-o", "--option", "Set an APT configuration option")
    .arg("<key=value>")
    .repeatable();

const APT_INSTALL_FLAGS: &[FlagSpec] = &[
    APT_YES,
    APT_SIMULATE,
    APT_DOWNLOAD_ONLY,
    APT_REINSTALL,
    APT_ONLY_UPGRADE,
    APT_NO_RECOMMENDS,
    APT_FIX_BROKEN,
    APT_RELEASE,
];
const APT_REMOVE_FLAGS: &[FlagSpec] = &[APT_YES, APT_SIMULATE, APT_PURGE, APT_AUTO_REMOVE];
const APT_UPGRADE_FLAGS: &[FlagSpec] = &[APT_YES, APT_SIMULATE, APT_DOWNLOAD_ONLY];

/// `apt` (Debian and Ubuntu).
pub static APT: CommandSpec = CommandSpec::new("apt", "Manage Debian and Ubuntu packages")
    .args("<command> [<package>...]")
    .flags(&[APT_OPTION])
    .inherit_flags()
    .subcommands(&[
        CommandSpec::new("install", "Install packages or local .deb files")
            .args("<package>...")
            .flags(APT_INSTALL_FLAGS)
            .examples(&["sudo apt install ripgrep", "sudo apt install ./app.deb"]),
        CommandSpec::new("remove", "Remove packages, keeping their configuration")
            .args("<installed package>...")
            .flags(APT_REMOVE_FLAGS)
            .examples(&["sudo apt remove ripgrep"]),
        CommandSpec::new("purge", "Remove packages and their configuration")
            .args("<installed package>...")
            .flags(&[APT_YES, APT_SIMULATE, APT_AUTO_REMOVE])
            .examples(&["sudo apt purge ripgrep"]),
        CommandSpec::new("update", "Refresh the list of available packages")
            .examples(&["sudo apt update"]),
        CommandSpec::new("upgrade", "Upgrade packages without removing any")
            .args("[<installed package>...]")
            .flags(APT_UPGRADE_FLAGS)
            .examples(&["sudo apt update && sudo apt upgrade"]),
        CommandSpec::new("full-upgrade", "Upgrade packages, removing some if needed")
            .flags(APT_UPGRADE_FLAGS)
            .examples(&["sudo apt full-upgrade"]),
        CommandSpec::new("autoremove", "Remove dependencies no longer needed")
            .flags(&[APT_YES, APT_SIMULATE, APT_PURGE])
            .examples(&["sudo apt autoremove --purge"]),
        CommandSpec::new("reinstall", "Reinstall packages")
            .args("<installed package>...")
            .flags(&[APT_YES, APT_SIMULATE])
            .examples(&["sudo apt reinstall ripgrep"]),
        CommandSpec::new("search", "Search package names and descriptions")
            .args("<regex>...")
            .flags(&[FlagSpec::both(
                "-n",
                "--names-only",
                "Search only package names",
            )])
            .examples(&["apt search --names-only '^python3-'"]),
        CommandSpec::new("show", "Show package details")
            .args("<package>...")
            .flags(&[FlagSpec::both("-a", "--all-versions", "Show every version")])
            .examples(&["apt show ripgrep"]),
        CommandSpec::new("list", "List packages by status")
            .args("[<glob>...]")
            .flags(&[
                FlagSpec::long("--installed", "Only installed packages"),
                FlagSpec::long("--upgradable", "Only packages with a newer version"),
                FlagSpec::both("-a", "--all-versions", "Show every version"),
            ])
            .examples(&["apt list --upgradable", "apt list --installed"]),
        CommandSpec::new("policy", "Show which version would be installed")
            .args("[<package>...]")
            .examples(&["apt policy ripgrep"]),
        CommandSpec::new("depends", "Show what a package depends on")
            .args("<package>...")
            .examples(&["apt depends ripgrep"]),
        CommandSpec::new("rdepends", "Show what depends on a package")
            .args("<package>...")
            .examples(&["apt rdepends libssl3"]),
        CommandSpec::new("download", "Download a .deb to the current directory")
            .args("<package>...")
            .examples(&["apt download ripgrep"]),
        CommandSpec::new("source", "Download a source package")
            .args("<package>...")
            .examples(&["apt source ripgrep"]),
        CommandSpec::new("edit-sources", "Edit the package source list")
            .examples(&["sudo apt edit-sources"]),
        CommandSpec::new("clean", "Delete downloaded package files").examples(&["sudo apt clean"]),
    ])
    .examples(&[
        "sudo apt install ripgrep",
        "sudo apt update && sudo apt upgrade",
        "apt show ripgrep",
        "apt list --upgradable",
    ]);

/// `apt-get` (scriptable APT front end).
pub static APT_GET: CommandSpec =
    CommandSpec::new("apt-get", "Manage Debian and Ubuntu packages in scripts")
        .args("<command> [<package>...]")
        .flags(&[
            FlagSpec::both("-q", "--quiet", "Print less progress output").repeatable(),
            APT_OPTION,
        ])
        .inherit_flags()
        .subcommands(&[
            CommandSpec::new("install", "Install packages or local .deb files")
                .args("<package>...")
                .flags(APT_INSTALL_FLAGS)
                .examples(&["sudo apt-get install -y --no-install-recommends curl"]),
            CommandSpec::new("remove", "Remove packages, keeping their configuration")
                .args("<installed package>...")
                .flags(APT_REMOVE_FLAGS)
                .examples(&["sudo apt-get remove curl"]),
            CommandSpec::new("purge", "Remove packages and their configuration")
                .args("<installed package>...")
                .flags(&[APT_YES, APT_SIMULATE, APT_AUTO_REMOVE])
                .examples(&["sudo apt-get purge curl"]),
            CommandSpec::new("update", "Refresh the list of available packages")
                .examples(&["sudo apt-get update"]),
            CommandSpec::new("upgrade", "Upgrade packages without removing any")
                .args("[<installed package>...]")
                .flags(APT_UPGRADE_FLAGS)
                .examples(&["sudo apt-get upgrade -y"]),
            CommandSpec::new("dist-upgrade", "Upgrade packages, removing some if needed")
                .flags(APT_UPGRADE_FLAGS)
                .examples(&["sudo apt-get dist-upgrade"]),
            CommandSpec::new("autoremove", "Remove dependencies no longer needed")
                .flags(&[APT_YES, APT_SIMULATE, APT_PURGE])
                .examples(&["sudo apt-get autoremove -y"]),
            CommandSpec::new("build-dep", "Install what a source package needs to build")
                .args("<package>...")
                .flags(&[APT_YES, APT_SIMULATE])
                .examples(&["sudo apt-get build-dep ripgrep"]),
            CommandSpec::new("source", "Download a source package")
                .args("<package>...")
                .flags(&[FlagSpec::both(
                    "-b",
                    "--compile",
                    "Build the package after downloading",
                )])
                .examples(&["apt-get source ripgrep"]),
            CommandSpec::new("download", "Download a .deb to the current directory")
                .args("<package>...")
                .examples(&["apt-get download ripgrep"]),
            CommandSpec::new("check", "Check for broken dependencies")
                .examples(&["sudo apt-get check"]),
            CommandSpec::new("clean", "Delete downloaded package files")
                .examples(&["sudo apt-get clean"]),
            CommandSpec::new("autoclean", "Delete outdated downloaded package files")
                .examples(&["sudo apt-get autoclean"]),
        ])
        .examples(&[
            "sudo apt-get update",
            "sudo apt-get install -y --no-install-recommends curl",
        ]);

const DNF_INSTALLED_SCOPE: FlagSpec = FlagSpec::long("--installed", "Only installed packages");

/// `dnf` / `dnf5` (Fedora and RHEL).
pub static DNF: CommandSpec = CommandSpec::new("dnf", "Manage Fedora and RHEL packages")
    .aliases(&["dnf5"])
    .args("<command> [<package>...]")
    .flags(&[
        FlagSpec::both("-y", "--assumeyes", "Answer yes to all prompts"),
        FlagSpec::long("--assumeno", "Answer no to all prompts"),
        FlagSpec::both("-q", "--quiet", "Show only relevant output"),
        FlagSpec::long("--refresh", "Refresh repository metadata first"),
        FlagSpec::long("--repo", "Use only repository <id>")
            .arg("<id>")
            .repeatable(),
        FlagSpec::long("--enablerepo", "Temporarily enable repository <id>")
            .arg("<id>")
            .repeatable(),
        FlagSpec::long("--disablerepo", "Temporarily disable repository <id>")
            .arg("<id>")
            .repeatable(),
        FlagSpec::both("-x", "--exclude", "Leave out packages matching <spec>")
            .arg("<spec>")
            .repeatable(),
        FlagSpec::long("--setopt", "Override a configuration option")
            .arg("<option=value>")
            .repeatable(),
        FlagSpec::long("--installroot", "Use another installation root").arg("<path>"),
        FlagSpec::long("--best", "Fail when the newest version cannot be used"),
        FlagSpec::long(
            "--allowerasing",
            "Allow removing packages to resolve conflicts",
        ),
    ])
    .inherit_flags()
    .subcommands(&[
        CommandSpec::new("install", "Install packages")
            .aliases(&["in"])
            .args("<package>...")
            .flags(&[FlagSpec::long(
                "--downloadonly",
                "Download without installing",
            )])
            .examples(&["sudo dnf install ripgrep"]),
        CommandSpec::new("remove", "Remove packages")
            .aliases(&["rm", "erase"])
            .args("<installed package>...")
            .examples(&["sudo dnf remove ripgrep"]),
        CommandSpec::new("upgrade", "Upgrade all or the named packages")
            .aliases(&["up", "update"])
            .args("[<installed package>...]")
            .flags(&[FlagSpec::long("--security", "Only security updates")])
            .examples(&["sudo dnf upgrade --refresh"]),
        CommandSpec::new("reinstall", "Reinstall packages")
            .args("<installed package>...")
            .examples(&["sudo dnf reinstall ripgrep"]),
        CommandSpec::new("downgrade", "Install an older version")
            .args("<installed package>...")
            .examples(&["sudo dnf downgrade ripgrep"]),
        CommandSpec::new("search", "Search package names and summaries")
            .aliases(&["se"])
            .args("<text>...")
            .flags(&[FlagSpec::long(
                "--all",
                "Search descriptions and URLs as well",
            )])
            .examples(&["dnf search ripgrep"]),
        CommandSpec::new("info", "Show package details")
            .aliases(&["if"])
            .args("[<package>...]")
            .flags(&[DNF_INSTALLED_SCOPE])
            .examples(&["dnf info ripgrep"]),
        CommandSpec::new("list", "List packages")
            .aliases(&["ls"])
            .args("[<package>...]")
            .flags(&[
                DNF_INSTALLED_SCOPE,
                FlagSpec::long("--available", "Only packages that can be installed"),
                FlagSpec::long("--upgrades", "Only packages with a newer version"),
            ])
            .examples(&["dnf list --installed"]),
        CommandSpec::new("provides", "Find the package that provides a file")
            .args("<file>...")
            .examples(&["dnf provides /usr/bin/rg"]),
        CommandSpec::new("repoquery", "Query repositories in detail")
            .args("[<package>...]")
            .examples(&["dnf repoquery --requires ripgrep"]),
        CommandSpec::new("repolist", "List configured repositories").examples(&["dnf repolist"]),
        CommandSpec::new("group", "Manage groups of packages").examples(&["dnf group list"]),
        CommandSpec::new("download", "Download packages to the current directory")
            .args("<package>...")
            .examples(&["dnf download ripgrep"]),
        CommandSpec::new("autoremove", "Remove dependencies no longer needed")
            .examples(&["sudo dnf autoremove"]),
        CommandSpec::new("check-update", "List available updates").examples(&["dnf check-update"]),
        CommandSpec::new("history", "Show or undo past transactions")
            .examples(&["dnf history list", "sudo dnf history undo last"]),
        CommandSpec::new("clean", "Delete cached repository data")
            .args("<all | packages | metadata>")
            .examples(&["sudo dnf clean all"]),
        CommandSpec::new("makecache", "Download repository metadata")
            .examples(&["sudo dnf makecache"]),
    ])
    .examples(&[
        "sudo dnf install ripgrep",
        "sudo dnf upgrade --refresh",
        "dnf provides /usr/bin/rg",
    ]);

const APK_SIMULATE: FlagSpec = FlagSpec::both("-s", "--simulate", "Only show what would happen");

/// `apk` (Alpine Linux).
pub static APK: CommandSpec = CommandSpec::new("apk", "Manage Alpine Linux packages")
    .args("<command> [<package>...]")
    .flags(&[
        FlagSpec::both("-q", "--quiet", "Print less information"),
        FlagSpec::both("-v", "--verbose", "Print more information").repeatable(),
        FlagSpec::both("-U", "--update-cache", "Refresh the repository index first"),
        FlagSpec::long("--no-cache", "Do not use or store a local index cache"),
        FlagSpec::both("-X", "--repository", "Also use packages from <repo>")
            .arg("<repo>")
            .repeatable(),
        FlagSpec::both("-p", "--root", "Manage the file system at <root>").arg("<root>"),
        FlagSpec::long(
            "--allow-untrusted",
            "Install packages without a valid signature",
        ),
    ])
    .inherit_flags()
    .subcommands(&[
        CommandSpec::new("add", "Install packages")
            .args("<package>...")
            .flags(&[
                FlagSpec::both("-t", "--virtual", "Group the packages under <name>").arg("<name>"),
                FlagSpec::both(
                    "-u",
                    "--upgrade",
                    "Prefer newer versions of installed packages",
                ),
                FlagSpec::both("-l", "--latest", "Always choose the latest version"),
                APK_SIMULATE,
            ])
            .examples(&[
                "doas apk add ripgrep",
                "apk add --no-cache curl",
                "apk add --no-cache --virtual .build-deps build-base",
            ]),
        CommandSpec::new("del", "Remove packages")
            .args("<installed package>...")
            .flags(&[
                FlagSpec::both("-r", "--rdepends", "Also remove packages that need them"),
                APK_SIMULATE,
            ])
            .examples(&["doas apk del ripgrep"]),
        CommandSpec::new("update", "Refresh the repository indexes").examples(&["doas apk update"]),
        CommandSpec::new("upgrade", "Upgrade installed packages")
            .args("[<installed package>...]")
            .flags(&[
                FlagSpec::both("-a", "--available", "Reset packages to repository versions"),
                FlagSpec::both("-l", "--latest", "Always choose the latest version"),
                APK_SIMULATE,
            ])
            .examples(&["doas apk upgrade --available"]),
        CommandSpec::new("fix", "Repair, reinstall, or upgrade packages")
            .args("[<installed package>...]")
            .flags(&[
                FlagSpec::both("-r", "--reinstall", "Reinstall the packages"),
                APK_SIMULATE,
            ])
            .examples(&["doas apk fix"]),
        CommandSpec::new("search", "Search available packages")
            .args("[<pattern>...]")
            .flags(&[
                FlagSpec::both("-e", "--exact", "Match whole package names"),
                FlagSpec::both("-d", "--description", "Search descriptions as well"),
            ])
            .examples(&["apk search ripgrep"]),
        CommandSpec::new("info", "Show details of installed packages")
            .args("[<package>...]")
            .flags(&[
                FlagSpec::both("-a", "--all", "Show everything known"),
                FlagSpec::both("-L", "--contents", "List the package's files"),
                FlagSpec::both("-R", "--depends", "List what it depends on"),
                FlagSpec::both("-W", "--who-owns", "Find the package that owns a file"),
            ])
            .examples(&["apk info -L ripgrep", "apk info --who-owns /bin/busybox"]),
        CommandSpec::new("policy", "Show available versions and repositories")
            .args("<package>...")
            .examples(&["apk policy ripgrep"]),
        CommandSpec::new("list", "List packages matching a pattern")
            .args("[<pattern>...]")
            .flags(&[
                FlagSpec::both("-I", "--installed", "Only installed packages"),
                FlagSpec::both("-u", "--upgradable", "Only packages with a newer version"),
            ])
            .examples(&["apk list --installed"]),
        CommandSpec::new("dot", "Draw dependencies as a Graphviz graph")
            .args("[<package>...]")
            .examples(&["apk dot ripgrep"]),
        CommandSpec::new("cache", "Manage the local package cache")
            .subcommands(&[
                CommandSpec::new("clean", "Delete outdated cached packages")
                    .examples(&["doas apk cache clean"]),
                CommandSpec::new("download", "Download packages missing from the cache")
                    .examples(&["doas apk cache download"]),
            ])
            .examples(&["doas apk cache clean"]),
    ])
    .examples(&[
        "doas apk add ripgrep",
        "apk add --no-cache curl",
        "doas apk upgrade --available",
    ]);

const ZYPPER_REPO: FlagSpec = FlagSpec::both("-r", "--repo", "Use only repository <alias>")
    .arg("<alias>")
    .repeatable();
const ZYPPER_TYPE: FlagSpec = FlagSpec::both(
    "-t",
    "--type",
    "Package type (package|patch|pattern|product)",
)
.arg("<type>");
const ZYPPER_YES: FlagSpec = FlagSpec::both("-y", "--no-confirm", "Do not ask for confirmation");
const ZYPPER_DRY_RUN: FlagSpec = FlagSpec::both("-D", "--dry-run", "Only show what would happen");

/// `zypper` (openSUSE and SLES).
pub static ZYPPER: CommandSpec = CommandSpec::new("zypper", "Manage openSUSE and SLES packages")
    .args("<command> [<package>...]")
    .flags(&[
        FlagSpec::both(
            "-n",
            "--non-interactive",
            "Use default answers for all prompts",
        ),
        FlagSpec::both("-q", "--quiet", "Print only errors"),
        FlagSpec::both("-v", "--verbose", "Print more information").repeatable(),
        FlagSpec::long("--no-refresh", "Do not refresh repositories first"),
        FlagSpec::both("-R", "--root", "Use another installation root").arg("<dir>"),
    ])
    .subcommands(&[
        CommandSpec::new("install", "Install packages")
            .aliases(&["in"])
            .args("<package>...")
            .flags(&[
                ZYPPER_YES,
                ZYPPER_DRY_RUN,
                ZYPPER_REPO,
                ZYPPER_TYPE,
                FlagSpec::both(
                    "-f",
                    "--force",
                    "Reinstall or change vendor and architecture",
                ),
                FlagSpec::long("--no-recommends", "Skip recommended packages"),
            ])
            .examples(&["sudo zypper install ripgrep"]),
        CommandSpec::new("remove", "Remove packages")
            .aliases(&["rm"])
            .args("<installed package>...")
            .flags(&[
                ZYPPER_YES,
                ZYPPER_DRY_RUN,
                ZYPPER_TYPE,
                FlagSpec::both(
                    "-u",
                    "--clean-deps",
                    "Also remove dependencies no longer needed",
                ),
            ])
            .examples(&["sudo zypper remove --clean-deps ripgrep"]),
        CommandSpec::new("update", "Update installed packages")
            .aliases(&["up"])
            .args("[<installed package>...]")
            .flags(&[ZYPPER_YES, ZYPPER_DRY_RUN, ZYPPER_REPO, ZYPPER_TYPE])
            .examples(&["sudo zypper update"]),
        CommandSpec::new("dist-upgrade", "Upgrade the whole distribution")
            .aliases(&["dup"])
            .flags(&[ZYPPER_YES, ZYPPER_DRY_RUN, ZYPPER_REPO])
            .examples(&["sudo zypper dup"]),
        CommandSpec::new("refresh", "Refresh the repositories")
            .aliases(&["ref"])
            .flags(&[FlagSpec::both(
                "-f",
                "--force",
                "Refresh even when up to date",
            )])
            .examples(&["sudo zypper refresh"]),
        CommandSpec::new("search", "Search for packages")
            .aliases(&["se"])
            .args("[<text>...]")
            .flags(&[
                FlagSpec::both("-i", "--installed-only", "Only installed packages"),
                FlagSpec::both("-s", "--details", "Show every version and repository"),
                FlagSpec::both("-d", "--search-descriptions", "Search descriptions as well"),
                FlagSpec::long("--provides", "Search for what packages provide"),
            ])
            .examples(&["zypper search ripgrep", "zypper se --provides /usr/bin/rg"]),
        CommandSpec::new("info", "Show package details")
            .aliases(&["if"])
            .args("<package>...")
            .flags(&[
                ZYPPER_REPO,
                ZYPPER_TYPE,
                FlagSpec::long("--requires", "Show what the package requires"),
            ])
            .examples(&["zypper info ripgrep"]),
        CommandSpec::new("list-updates", "List available updates")
            .aliases(&["lu"])
            .examples(&["zypper list-updates"]),
        CommandSpec::new("patch", "Install needed patches")
            .flags(&[ZYPPER_YES, ZYPPER_DRY_RUN])
            .examples(&["sudo zypper patch"]),
        CommandSpec::new("repos", "List configured repositories")
            .aliases(&["lr"])
            .examples(&["zypper repos"]),
        CommandSpec::new("addrepo", "Add a repository")
            .aliases(&["ar"])
            .args("<uri> <alias>")
            .examples(&["sudo zypper addrepo https://example.com/repo example"]),
        CommandSpec::new("removerepo", "Remove a repository")
            .aliases(&["rr"])
            .args("<alias>...")
            .examples(&["sudo zypper removerepo example"]),
        CommandSpec::new("addlock", "Keep a package from changing")
            .aliases(&["al"])
            .args("<package>...")
            .examples(&["sudo zypper addlock kernel-default"]),
        CommandSpec::new("clean", "Delete cached repository data").examples(&["sudo zypper clean"]),
    ])
    .examples(&[
        "sudo zypper install ripgrep",
        "sudo zypper dup",
        "zypper search ripgrep",
    ]);

const FLATPAK_USER: FlagSpec = FlagSpec::long("--user", "Use the per-user installation");
const FLATPAK_SYSTEM: FlagSpec = FlagSpec::long("--system", "Use the system-wide installation");
const FLATPAK_YES: FlagSpec = FlagSpec::both("-y", "--assumeyes", "Answer yes to all prompts");
const FLATPAK_APP: FlagSpec = FlagSpec::long("--app", "Only applications");
const FLATPAK_RUNTIME: FlagSpec = FlagSpec::long("--runtime", "Only runtimes");
const FLATPAK_FILESYSTEM: FlagSpec = FlagSpec::long("--filesystem", "Allow access to <path>")
    .arg("<path>")
    .repeatable();
const FLATPAK_ENV: FlagSpec = FlagSpec::long("--env", "Set an environment variable")
    .arg("<name=value>")
    .repeatable();

/// `flatpak` (sandboxed desktop applications).
pub static FLATPAK: CommandSpec =
    CommandSpec::new("flatpak", "Install and run sandboxed applications")
        .args("<command> [<application>...]")
        .flags(&[FlagSpec::both("-v", "--verbose", "Show debug information").repeatable()])
        .inherit_flags()
        .subcommands(&[
            CommandSpec::new("install", "Install applications or runtimes")
                .args("[<remote>] <application>...")
                .flags(&[
                    FLATPAK_USER,
                    FLATPAK_SYSTEM,
                    FLATPAK_YES,
                    FLATPAK_APP,
                    FLATPAK_RUNTIME,
                    FlagSpec::long("--reinstall", "Uninstall first if already installed"),
                    FlagSpec::long("--or-update", "Update when already installed"),
                ])
                .examples(&["flatpak install flathub org.mozilla.firefox"]),
            CommandSpec::new("uninstall", "Remove applications or runtimes")
                .aliases(&["remove"])
                .args("[<installed application>...]")
                .flags(&[
                    FLATPAK_USER,
                    FLATPAK_SYSTEM,
                    FLATPAK_YES,
                    FLATPAK_APP,
                    FLATPAK_RUNTIME,
                    FlagSpec::long("--unused", "Remove everything no longer needed"),
                    FlagSpec::long("--delete-data", "Also delete application data"),
                    FlagSpec::long("--all", "Remove everything"),
                ])
                .examples(&[
                    "flatpak uninstall org.mozilla.firefox",
                    "flatpak uninstall --unused",
                ]),
            CommandSpec::new("update", "Update applications and runtimes")
                .args("[<installed application>...]")
                .flags(&[
                    FLATPAK_USER,
                    FLATPAK_SYSTEM,
                    FLATPAK_YES,
                    FLATPAK_APP,
                    FLATPAK_RUNTIME,
                    FlagSpec::long("--no-deploy", "Download without installing"),
                ])
                .examples(&["flatpak update"]),
            CommandSpec::new("run", "Run an application")
                .args("<installed application> [<args>...]")
                .flags(&[
                    FlagSpec::long("--command", "Run <command> inside the sandbox")
                        .arg("<command>"),
                    FlagSpec::long("--branch", "Use a specific branch").arg("<branch>"),
                    FlagSpec::both("-d", "--devel", "Use the development runtime"),
                    FLATPAK_FILESYSTEM,
                    FLATPAK_ENV,
                ])
                .examples(&[
                    "flatpak run org.mozilla.firefox",
                    "flatpak run --command=sh org.mozilla.firefox",
                ]),
            CommandSpec::new("list", "List installed applications and runtimes")
                .flags(&[
                    FLATPAK_USER,
                    FLATPAK_SYSTEM,
                    FLATPAK_APP,
                    FLATPAK_RUNTIME,
                    FlagSpec::both("-d", "--show-details", "Show more columns"),
                    FlagSpec::long("--columns", "Choose the columns to show")
                        .arg("<field,...>"),
                ])
                .examples(&["flatpak list --app"]),
            CommandSpec::new("search", "Search for applications")
                .args("<text>")
                .examples(&["flatpak search firefox"]),
            CommandSpec::new("info", "Show details of an installed application")
                .args("<installed application> [<branch>]")
                .flags(&[
                    FLATPAK_USER,
                    FLATPAK_SYSTEM,
                    FlagSpec::both("-M", "--show-permissions", "Show the sandbox permissions"),
                    FlagSpec::both("-r", "--show-ref", "Show the full reference"),
                ])
                .examples(&["flatpak info --show-permissions org.mozilla.firefox"]),
            CommandSpec::new("override", "Change an application's permissions")
                .args("[<installed application>]")
                .flags(&[
                    FLATPAK_USER,
                    FLATPAK_SYSTEM,
                    FLATPAK_FILESYSTEM,
                    FLATPAK_ENV,
                    FlagSpec::long("--reset", "Remove existing overrides"),
                    FlagSpec::long("--show", "Show existing overrides"),
                ])
                .examples(&["flatpak override --user --filesystem=home org.mozilla.firefox"]),
            CommandSpec::new("ps", "List running applications").examples(&["flatpak ps"]),
            CommandSpec::new("kill", "Stop a running application")
                .args("<application>")
                .examples(&["flatpak kill org.mozilla.firefox"]),
            CommandSpec::new("history", "Show installs, updates, and removals")
                .examples(&["flatpak history"]),
            CommandSpec::new("repair", "Repair an installation")
                .flags(&[
                    FLATPAK_USER,
                    FLATPAK_SYSTEM,
                    FlagSpec::long("--dry-run", "Only report problems"),
                ])
                .examples(&["flatpak repair --user"]),
            CommandSpec::new("remotes", "List configured remotes")
                .examples(&["flatpak remotes --show-details"]),
            CommandSpec::new("remote-add", "Add a remote repository")
                .args("<name> <location>")
                .flags(&[
                    FLATPAK_USER,
                    FLATPAK_SYSTEM,
                    FlagSpec::long("--if-not-exists", "Do nothing when it already exists"),
                ])
                .examples(&[
                    "flatpak remote-add --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo",
                ]),
            CommandSpec::new("remote-delete", "Remove a remote repository")
                .args("<name>")
                .flags(&[FLATPAK_USER, FLATPAK_SYSTEM])
                .examples(&["flatpak remote-delete flathub"]),
            CommandSpec::new("remote-ls", "List what a remote offers")
                .args("[<remote>]")
                .flags(&[
                    FLATPAK_APP,
                    FLATPAK_RUNTIME,
                    FlagSpec::long("--updates", "Only available updates"),
                ])
                .examples(&["flatpak remote-ls --app flathub"]),
            CommandSpec::new("remote-info", "Show details of a remote application")
                .args("<remote> <application>")
                .flags(&[FlagSpec::long("--log", "Show the application's history")])
                .examples(&["flatpak remote-info flathub org.mozilla.firefox"]),
        ])
        .examples(&[
            "flatpak install flathub org.mozilla.firefox",
            "flatpak run org.mozilla.firefox",
            "flatpak update",
        ]);

const NIX_PROFILE: FlagSpec = FlagSpec::long("--profile", "Use another profile").arg("<path>");
const NIX_ALL: FlagSpec = FlagSpec::long("--all", "Match every package in the profile");
const NIX_REGEX: FlagSpec = FlagSpec::long("--regex", "Match packages by <pattern>")
    .arg("<pattern>")
    .repeatable();

/// `nix` (unified command-line interface).
pub static NIX: CommandSpec = CommandSpec::new("nix", "Build, run, and manage Nix packages")
    .args("<command> [<installable>...]")
    .flags(&[
        FlagSpec::both("-v", "--verbose", "Show more log output").repeatable(),
        FlagSpec::both("-L", "--print-build-logs", "Print full build logs"),
        FlagSpec::long("--extra-experimental-features", "Also enable <features>").arg("<features>"),
        FlagSpec::long("--offline", "Do not use the network"),
        FlagSpec::long("--refresh", "Consider downloaded files out of date"),
        FlagSpec::long(
            "--impure",
            "Allow access to mutable paths and the environment",
        ),
    ])
    .inherit_flags()
    .subcommands(&[
        CommandSpec::new("profile", "Manage packages in your profile")
            .subcommands(&[
                CommandSpec::new("add", "Install packages into the profile")
                    .aliases(&["install"])
                    .args("<installable>...")
                    .flags(&[NIX_PROFILE])
                    .examples(&["nix profile add nixpkgs#ripgrep"]),
                CommandSpec::new("remove", "Remove packages from the profile")
                    .args("<installed package>...")
                    .flags(&[NIX_PROFILE, NIX_ALL, NIX_REGEX])
                    .examples(&["nix profile remove ripgrep"]),
                CommandSpec::new("upgrade", "Upgrade packages in the profile")
                    .args("<installed package>...")
                    .flags(&[NIX_PROFILE, NIX_ALL, NIX_REGEX])
                    .examples(&["nix profile upgrade --all"]),
                CommandSpec::new("list", "List installed packages")
                    .flags(&[NIX_PROFILE, FlagSpec::long("--json", "Print JSON")])
                    .examples(&["nix profile list"]),
                CommandSpec::new("history", "Show all versions of the profile")
                    .flags(&[NIX_PROFILE])
                    .examples(&["nix profile history"]),
                CommandSpec::new("rollback", "Return to the previous version")
                    .flags(&[
                        NIX_PROFILE,
                        FlagSpec::long("--to", "Return to <version>").arg("<version>"),
                    ])
                    .examples(&["nix profile rollback"]),
                CommandSpec::new("diff-closures", "Compare profile versions")
                    .flags(&[NIX_PROFILE])
                    .examples(&["nix profile diff-closures"]),
                CommandSpec::new("wipe-history", "Delete old profile versions")
                    .flags(&[
                        NIX_PROFILE,
                        FlagSpec::long("--older-than", "Keep versions newer than <age>")
                            .arg("<age>"),
                    ])
                    .examples(&["nix profile wipe-history --older-than 30d"]),
            ])
            .examples(&["nix profile list", "nix profile upgrade --all"]),
        CommandSpec::new("run", "Run a package without installing it")
            .args("[<installable>] [-- <args>...]")
            .examples(&["nix run nixpkgs#hello", "nix run . -- --help"]),
        CommandSpec::new("shell", "Start a shell with packages available")
            .args("<installable>...")
            .flags(&[
                FlagSpec::both("-c", "--command", "Run <command> instead of a shell")
                    .arg("<command>"),
            ])
            .examples(&["nix shell nixpkgs#ripgrep nixpkgs#fd"]),
        CommandSpec::new("develop", "Enter a development environment")
            .args("[<installable>]")
            .flags(&[
                FlagSpec::both("-c", "--command", "Run <command> instead of a shell")
                    .arg("<command>"),
            ])
            .examples(&["nix develop", "nix develop -c cargo test"]),
        CommandSpec::new("build", "Build a package")
            .args("[<installable>...]")
            .flags(&[
                FlagSpec::both("-o", "--out-link", "Name the result link <path>").arg("<path>"),
                FlagSpec::long("--no-link", "Do not create a result link"),
            ])
            .examples(&["nix build", "nix build .#packages.x86_64-linux.default"]),
        CommandSpec::new("search", "Search for packages")
            .args("<installable> <regex>...")
            .examples(&["nix search nixpkgs ripgrep"]),
        CommandSpec::new("flake", "Manage flakes")
            .subcommands(&[
                CommandSpec::new("update", "Update flake lock file inputs")
                    .args("[<input>...]")
                    .examples(&["nix flake update"]),
                CommandSpec::new("lock", "Create missing lock file entries")
                    .examples(&["nix flake lock"]),
                CommandSpec::new("show", "Show what a flake provides")
                    .args("[<flake>]")
                    .examples(&["nix flake show"]),
                CommandSpec::new("metadata", "Show a flake's source and inputs")
                    .args("[<flake>]")
                    .examples(&["nix flake metadata"]),
                CommandSpec::new("check", "Evaluate a flake and run its tests")
                    .args("[<flake>]")
                    .examples(&["nix flake check"]),
                CommandSpec::new("init", "Create a flake here from a template")
                    .flags(
                        &[FlagSpec::both("-t", "--template", "Use <template>").arg("<template>")],
                    )
                    .examples(&["nix flake init -t templates#rust"]),
            ])
            .examples(&["nix flake update", "nix flake show"]),
        CommandSpec::new("eval", "Evaluate a Nix expression")
            .args("[<installable>]")
            .flags(&[
                FlagSpec::long("--expr", "Evaluate <expr>").arg("<expr>"),
                FlagSpec::long("--json", "Print JSON"),
                FlagSpec::long("--raw", "Print strings without quotes"),
            ])
            .examples(&["nix eval --expr '1 + 1'"]),
        CommandSpec::new("repl", "Start an interactive Nix session").examples(&["nix repl"]),
        CommandSpec::new("fmt", "Format Nix files with the flake's formatter")
            .examples(&["nix fmt"]),
        CommandSpec::new("log", "Show the build log of a package")
            .args("<installable>...")
            .examples(&["nix log nixpkgs#hello"]),
        CommandSpec::new("store", "Manage the Nix store")
            .subcommands(&[
                CommandSpec::new("gc", "Delete unreachable store paths")
                    .flags(&[FlagSpec::long("--dry-run", "Only show what would happen")])
                    .examples(&["nix store gc"]),
                CommandSpec::new("optimise", "Replace identical files with hard links")
                    .examples(&["nix store optimise"]),
            ])
            .examples(&["nix store gc"]),
    ])
    .examples(&[
        "nix run nixpkgs#hello",
        "nix shell nixpkgs#ripgrep nixpkgs#fd",
        "nix profile add nixpkgs#ripgrep",
        "nix flake update",
    ]);

/// `omarchy` (Omarchy desktop commands; package helpers only).
pub static OMARCHY: CommandSpec = CommandSpec::new("omarchy", "Run Omarchy commands")
    .args("<command> [<args>...]")
    .subcommands(&[CommandSpec::new("pkg", "Manage packages")
        .args("<command> [<package>...]")
        .subcommands(&[
            CommandSpec::new("add", "Install Arch packages if they are missing")
                .args("<package>...")
                .examples(&["omarchy pkg add ripgrep"]),
            CommandSpec::new("drop", "Remove packages if they are installed")
                .args("<installed package>...")
                .examples(&["omarchy pkg drop ripgrep"]),
            CommandSpec::new("install", "Pick Arch and OPR packages to install")
                .examples(&["omarchy pkg install"]),
            CommandSpec::new("remove", "Pick installed packages to remove")
                .examples(&["omarchy pkg remove"]),
            CommandSpec::new("aur", "Manage AUR packages")
                .subcommands(&[
                    CommandSpec::new("add", "Install AUR packages if they are missing")
                        .args("<package>...")
                        .examples(&["omarchy pkg aur add visual-studio-code-bin"]),
                    CommandSpec::new("install", "Pick AUR packages to install")
                        .examples(&["omarchy pkg aur install"]),
                    CommandSpec::new("accessible", "Check whether the AUR is available")
                        .examples(&["omarchy pkg aur accessible"]),
                ])
                .examples(&["omarchy pkg aur install"]),
            CommandSpec::new("missing", "Succeed if any named package is missing")
                .args("<package>...")
                .examples(&["omarchy pkg missing ripgrep"]),
            CommandSpec::new("present", "Succeed if all named packages are installed")
                .args("<package>...")
                .examples(&["omarchy pkg present ripgrep"]),
        ])
        .examples(&["omarchy pkg add ripgrep", "omarchy pkg install"])])
    .examples(&["omarchy pkg add ripgrep", "omarchy pkg aur install"]);
