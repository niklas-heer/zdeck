//! Recognizes package names being typed for a system package manager.
//!
//! [`detect_package_query`] decides from the command line alone whether the
//! cursor sits on a package name, and which catalog and scope fit. It stays
//! silent whenever the installed or default catalog would be the wrong answer:
//! local package files, other roots or databases, and operations that take
//! files, repositories, or search text. Ordinary completion handles those.
//!
//! Package names and descriptions come from remote repositories, so
//! [`is_safe_package_name`] and [`sanitize_package_description`] vet them
//! before they reach the buffer or the screen.

use crate::assistant::strip_ansi_and_control;
use crate::info::argv::{command_start, read_option};
use crate::info::basename;
use crate::info::complete::expanded_words;
use crate::proto::{
    CursorContext, CursorPositionKind, PackageManager, PackageQuery, PackageScope, ShellNames,
};

/// Longest accepted package name in bytes.
const MAX_PACKAGE_NAME_BYTES: usize = 128;

/// Longest package description in characters, including the ellipsis.
const MAX_DESCRIPTION_CHARS: usize = 160;

/// File extensions of local packages, formulae, and Flatpak bundles.
const PACKAGE_FILE_EXTENSIONS: &[&str] = &[
    ".pkg.tar.zst",
    ".pkg.tar.xz",
    ".pkg.tar.gz",
    ".deb",
    ".rpm",
    ".apk",
    ".rb",
    ".flatpak",
    ".flatpakref",
];

/// Derives the package search for the cursor word, if it is a package name.
///
/// Simple aliases from `names` and precommand wrappers such as `sudo -u root`
/// are resolved first.
///
/// ```
/// use zdeck_core::complete::detect_package_query;
/// use zdeck_core::syntax::cursor_context;
/// use zdeck_core::{PackageManager, PackageScope, ShellNames};
///
/// let line = "sudo pacman -S git rip";
/// let query = detect_package_query(&cursor_context(line, line.len()), &ShellNames::default())
///     .expect("a package position");
/// assert_eq!(query.manager, PackageManager::Pacman);
/// assert_eq!(query.scope, PackageScope::Available);
/// assert_eq!(query.query, "rip");
/// assert_eq!(query.already_selected, ["git"]);
/// ```
#[must_use]
pub fn detect_package_query(ctx: &CursorContext, names: &ShellNames) -> Option<PackageQuery> {
    if ctx.position_kind != CursorPositionKind::SubcommandOrArg
        || !is_package_query(&ctx.current_word)
    {
        return None;
    }
    let (words, cursor) = expanded_words(ctx, names)?;
    let start = command_start(words.get(..cursor)?).filter(|start| !start.redirected)?;
    let family = Family::from_command(basename(words.get(start.index)?))?;
    let args = words.get(start.index.saturating_add(1)..cursor)?;
    let invocation = Invocation::parse(args, family)?;
    if ctx.current_word.starts_with('-') && !invocation.options_ended {
        return None;
    }
    let target = family.target(&invocation)?;
    Some(PackageQuery {
        manager: target.manager,
        scope: target.scope,
        query: ctx.current_word.clone(),
        already_selected: selected_packages(target.packages),
    })
}

/// Returns whether `name` can be inserted into a shell command unquoted.
///
/// Only ASCII letters, digits, and `@._+:/-` are allowed. Names that a package
/// manager would read as an option or a local path are rejected too.
///
/// ```
/// use zdeck_core::complete::is_safe_package_name;
///
/// assert!(is_safe_package_name("extra/gcc-libs"));
/// assert!(!is_safe_package_name("foo;reboot"));
/// assert!(!is_safe_package_name("--overwrite"));
/// ```
#[must_use]
pub fn is_safe_package_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_PACKAGE_NAME_BYTES
        && !name.starts_with(['-', '.', '/'])
        && !name.contains("..")
        && name.bytes().all(is_package_name_byte)
}

/// Makes a repository-supplied description safe and short enough for one row.
///
/// Removes ANSI escape sequences, control characters, and invisible
/// formatting characters, collapses whitespace, and shortens long text with
/// an ellipsis.
///
/// ```
/// use zdeck_core::complete::sanitize_package_description;
///
/// assert_eq!(sanitize_package_description(" \x1b[31mFast\x1b[0m\n  search "), "Fast search");
/// ```
#[must_use]
pub fn sanitize_package_description(raw: &str) -> String {
    let clean = strip_ansi_and_control(raw);
    let mut out = String::new();
    let mut length = 0_usize;
    for word in clean.split_whitespace() {
        let separator = (!out.is_empty()).then_some(' ');
        for ch in separator.into_iter().chain(word.chars()) {
            if length >= MAX_DESCRIPTION_CHARS {
                out.pop();
                out.truncate(out.trim_end().len());
                out.push('…');
                return out;
            }
            out.push(ch);
            length = length.saturating_add(1);
        }
    }
    out
}

const fn is_package_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'@' | b'.' | b'_' | b'+' | b':' | b'/' | b'-')
}

/// Whether the cursor word can be the start of a package name.
///
/// Version constraints, globs, and paths are left to ordinary completion.
fn is_package_query(word: &str) -> bool {
    word.len() <= MAX_PACKAGE_NAME_BYTES
        && word.bytes().all(is_package_name_byte)
        && !word.contains("..")
        && !is_local_path(word)
}

fn is_local_path(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    word.starts_with(['.', '/', '~'])
        || PACKAGE_FILE_EXTENSIONS
            .iter()
            .any(|extension| lower.ends_with(extension))
}

/// Names among earlier operands, without version constraints or duplicates.
fn selected_packages(operands: &[&str]) -> Vec<String> {
    let mut selected: Vec<String> = Vec::new();
    for operand in operands {
        let name = operand
            .split(['=', '<', '>', '~'])
            .next()
            .unwrap_or_default();
        if is_safe_package_name(name)
            && !is_local_path(operand)
            && !selected.iter().any(|seen| seen == name)
        {
            selected.push(name.to_owned());
        }
    }
    selected
}

/// One option on the package manager's command line.
struct OptionUse<'a> {
    flag: String,
    values: Vec<&'a str>,
    /// Whether it precedes the first operand, where `zypper` expects global options.
    leading: bool,
}

/// Words between the package manager and the cursor, split into operands
/// (including the subcommand) and options.
struct Invocation<'a> {
    operands: Vec<&'a str>,
    options: Vec<OptionUse<'a>>,
    /// Whether `--` ended option parsing.
    options_ended: bool,
}

impl<'a> Invocation<'a> {
    /// Returns `None` when the cursor word is an option's value.
    fn parse(args: &'a [String], family: Family) -> Option<Self> {
        let mut parsed = Self {
            operands: Vec::new(),
            options: Vec::new(),
            options_ended: false,
        };
        let mut pending = 0_usize;
        for word in args {
            if pending > 0 {
                pending = pending.saturating_sub(1);
                if let Some(option) = parsed.options.last_mut() {
                    option.values.push(word);
                }
            } else if parsed.options_ended || !word.starts_with('-') || word == "-" {
                parsed.operands.push(word);
            } else if word == "--" {
                parsed.options_ended = true;
            } else {
                let subcommand = parsed.operands.first().copied();
                let options = &mut parsed.options;
                pending = read_option(
                    word,
                    |flag| family.option_values(subcommand, flag),
                    |flag, value| {
                        options.push(OptionUse {
                            flag: flag.to_owned(),
                            values: value.into_iter().collect(),
                            leading: subcommand.is_none(),
                        });
                    },
                );
            }
        }
        (pending == 0).then_some(parsed)
    }

    fn has(&self, flags: &[&str]) -> bool {
        self.options
            .iter()
            .any(|option| flags.contains(&option.flag.as_str()))
    }

    /// Whether any value of `flags` satisfies `test`.
    fn any_value(&self, flags: &[&str], test: impl Fn(&str) -> bool) -> bool {
        self.options
            .iter()
            .filter(|option| flags.contains(&option.flag.as_str()))
            .any(|option| option.values.iter().any(|value| test(value)))
    }

    /// Last option of any listed group, as that group's value.
    fn last_of<T: Copy>(&self, groups: &[(&[&str], T)]) -> Option<T> {
        self.options.iter().rev().find_map(|option| {
            groups
                .iter()
                .find(|(flags, _)| flags.contains(&option.flag.as_str()))
                .map(|(_, value)| *value)
        })
    }
}

/// Catalog slice for the cursor word plus the operands typed before it.
struct Target<'i, 'a> {
    manager: PackageManager,
    scope: PackageScope,
    packages: &'i [&'a str],
}

/// Package manager front ends that share a command-line grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Brew,
    /// `pacman` and the AUR helpers built around its options.
    Arch(PackageManager),
    /// `omarchy pkg ...`.
    Omarchy,
    /// A standalone `omarchy-pkg-*` helper, which takes only packages.
    OmarchyHelper(PackageScope),
    Apt,
    /// `apt-cache` reuses short options that mean something else to `apt-get`.
    AptCache,
    Dnf,
    Apk,
    Zypper,
    Flatpak,
    Nix,
}

impl Family {
    fn from_command(name: &str) -> Option<Self> {
        Some(match name {
            "brew" => Self::Brew,
            "pacman" => Self::Arch(PackageManager::Pacman),
            "yay" => Self::Arch(PackageManager::Yay),
            "paru" => Self::Arch(PackageManager::Paru),
            "omarchy" => Self::Omarchy,
            "omarchy-pkg-add" | "omarchy-pkg-missing" | "omarchy-pkg-present" => {
                Self::OmarchyHelper(PackageScope::Available)
            }
            "omarchy-pkg-aur-add" => Self::OmarchyHelper(PackageScope::AurOnly),
            "omarchy-pkg-drop" => Self::OmarchyHelper(PackageScope::Installed),
            "apt" | "apt-get" | "apt-mark" | "nala" => Self::Apt,
            "apt-cache" => Self::AptCache,
            "dnf" | "dnf5" => Self::Dnf,
            "apk" => Self::Apk,
            "zypper" => Self::Zypper,
            "flatpak" => Self::Flatpak,
            "nix" => Self::Nix,
            _ => return None,
        })
    }

    /// Number of words `flag` consumes when no value is attached to it.
    fn option_values(self, subcommand: Option<&str>, flag: &str) -> usize {
        let takes_value = match self {
            Self::Brew => BREW_VALUE_OPTIONS.contains(&flag),
            Self::Arch(_) => ARCH_VALUE_OPTIONS.contains(&flag),
            Self::Omarchy | Self::OmarchyHelper(_) => false,
            Self::Apt => {
                APT_VALUE_OPTIONS.contains(&flag)
                    || (flag == "-a" && matches!(subcommand, Some("source" | "build-dep")))
            }
            Self::AptCache => APT_CACHE_VALUE_OPTIONS.contains(&flag),
            Self::Dnf => DNF_VALUE_OPTIONS.contains(&flag),
            Self::Apk => APK_VALUE_OPTIONS.contains(&flag),
            Self::Zypper => {
                let options = if subcommand.is_none() {
                    ZYPPER_GLOBAL_VALUE_OPTIONS
                } else {
                    ZYPPER_COMMAND_VALUE_OPTIONS
                };
                options.contains(&flag)
            }
            // `flatpak install --runtime` is a switch; `run --runtime` names one.
            Self::Flatpak => {
                FLATPAK_VALUE_OPTIONS.contains(&flag)
                    || (flag == "--runtime" && subcommand == Some("run"))
            }
            Self::Nix => {
                if NIX_PAIR_OPTIONS.contains(&flag) {
                    return 2;
                }
                NIX_VALUE_OPTIONS.contains(&flag)
            }
        };
        usize::from(takes_value)
    }

    /// Resolves the operation, or `None` when it takes no known packages.
    fn target<'i, 'a>(self, invocation: &'i Invocation<'a>) -> Option<Target<'i, 'a>> {
        if self.uses_other_database(invocation) {
            return None;
        }
        let (manager, scope, skip) = match self {
            Self::Brew => (PackageManager::Brew, brew_scope(invocation)?, 1),
            Self::Arch(manager) => (manager, arch_scope(manager, invocation)?, 0),
            Self::Omarchy => {
                let (scope, skip) = omarchy_scope(&invocation.operands)?;
                (PackageManager::OmarchyPkg, scope, skip)
            }
            Self::OmarchyHelper(scope) => (PackageManager::OmarchyPkg, scope, 0),
            Self::Apt | Self::AptCache => (PackageManager::Apt, apt_scope(invocation)?, 1),
            Self::Dnf => (PackageManager::Dnf, dnf_scope(invocation)?, 1),
            Self::Apk => (PackageManager::Apk, apk_scope(invocation)?, 1),
            Self::Zypper => (PackageManager::Zypper, zypper_scope(invocation)?, 1),
            Self::Flatpak => {
                let (scope, skip) = flatpak_scope(invocation)?;
                (PackageManager::Flatpak, scope, skip)
            }
            Self::Nix => match invocation.operands.as_slice() {
                ["profile", "upgrade" | "remove", ..] => {
                    (PackageManager::NixProfile, PackageScope::Installed, 2)
                }
                _ => return None,
            },
        };
        Some(Target {
            manager,
            scope,
            packages: invocation.operands.get(skip..)?,
        })
    }

    /// Whether options point at a root, database, or configuration other than
    /// the one whose catalog is searched.
    fn uses_other_database(self, invocation: &Invocation<'_>) -> bool {
        match self {
            Self::Brew | Self::Omarchy | Self::OmarchyHelper(_) => false,
            Self::Arch(_) => {
                invocation.has(&["-b", "--dbpath", "-r", "--root", "--sysroot", "--config"])
            }
            Self::Apt => apt_overrides_directories(invocation),
            Self::AptCache => {
                apt_overrides_directories(invocation)
                    || invocation.has(&["-p", "--pkg-cache", "-s", "--src-cache"])
            }
            Self::Dnf => {
                invocation.has(&["--installroot", "--use-host-config", "-c", "--config"])
                    || invocation.any_value(&["--setopt"], |value| {
                        value.starts_with("installroot=") || value.starts_with("reposdir=")
                    })
            }
            Self::Apk => invocation.has(&["-p", "--root", "--repositories-file"]),
            // `-R` after the subcommand means something else, but staying
            // silent there is safer than completing against the wrong root.
            Self::Zypper => {
                invocation.has(&[
                    "-R",
                    "--root",
                    "--installroot",
                    "--config",
                    "--reposd-dir",
                    "--solv-cache-dir",
                ]) || invocation
                    .options
                    .iter()
                    .any(|option| option.leading && matches!(option.flag.as_str(), "-c" | "-D"))
            }
            Self::Flatpak => invocation.has(&["--installation"]),
            Self::Nix => invocation.has(&["--profile", "--store"]),
        }
    }
}

const BREW_VALUE_OPTIONS: &[&str] = &[
    "--cc",
    "--env",
    "--bottle-arch",
    "--bottle-tag",
    "--os",
    "--arch",
    "--days",
    "--category",
    "--only",
    "--except",
    "--only-cops",
    "--except-cops",
    "--tap",
    "--language",
    "--appdir",
    "--appimagedir",
    "--keyboard-layoutdir",
    "--colorpickerdir",
    "--prefpanedir",
    "--qlplugindir",
    "--mdimporterdir",
    "--dictionarydir",
    "--fontdir",
    "--servicedir",
    "--input-methoddir",
    "--internet-plugindir",
    "--audio-unit-plugindir",
    "--vst-plugindir",
    "--vst3-plugindir",
    "--screen-saverdir",
];

fn brew_scope(invocation: &Invocation<'_>) -> Option<PackageScope> {
    /// Package type requested with `--formula` or `--cask`.
    #[derive(Clone, Copy)]
    enum Only {
        Formulae,
        Casks,
    }
    let only = invocation.last_of(&[
        (&["--formula", "--formulae"], Only::Formulae),
        (&["--cask", "--casks"], Only::Casks),
    ]);
    match *invocation.operands.first()? {
        // `brew desc --search` takes text instead of a package.
        "desc" if invocation.has(&["-s", "--search", "-n", "--name", "--description"]) => None,
        "install" | "info" | "abv" | "home" | "homepage" | "deps" | "uses" | "fetch" | "desc"
        | "audit" | "cat" | "edit" => Some(match only {
            Some(Only::Formulae) => PackageScope::Formulae,
            Some(Only::Casks) => PackageScope::Casks,
            None => PackageScope::Available,
        }),
        "uninstall" | "remove" | "rm" | "upgrade" | "reinstall" | "link" | "ln" | "unlink"
        | "pin" | "unpin" | "list" | "ls" => Some(match only {
            Some(Only::Formulae) => PackageScope::InstalledFormulae,
            Some(Only::Casks) => PackageScope::InstalledCasks,
            None => PackageScope::Installed,
        }),
        "untap" => Some(PackageScope::Taps),
        _ => None,
    }
}

/// Value options of `pacman`, `yay`, and `paru`.
const ARCH_VALUE_OPTIONS: &[&str] = &[
    // pacman
    "-b",
    "--dbpath",
    "-r",
    "--root",
    "--sysroot",
    "--arch",
    "--ask",
    "--assume-installed",
    "--cachedir",
    "--color",
    "--config",
    "--gpgdir",
    "--hookdir",
    "--ignore",
    "--ignoregroup",
    "--logfile",
    "--overwrite",
    "--print-format",
    // yay and paru
    "--answerclean",
    "--answerdiff",
    "--answeredit",
    "--answerupgrade",
    "--aurrpcurl",
    "--aururl",
    "--batflags",
    "--builddir",
    "--chrootflags",
    "--clonedir",
    "--completioninterval",
    "--develsuffixes",
    "--editor",
    "--editorflags",
    "--fm",
    "--fmflags",
    "--git",
    "--gitflags",
    "--gpg",
    "--gpgflags",
    "--ignoredevel",
    "--limit",
    "--makepkg",
    "--makepkgconf",
    "--mflags",
    "--pacman",
    "--pacman-conf",
    "--requestsplitn",
    "--searchby",
    "--sortby",
    "--sudo",
    "--sudoflags",
];

/// Scope of a `pacman`-style operation, which is spelled as an option.
fn arch_scope(manager: PackageManager, invocation: &Invocation<'_>) -> Option<PackageScope> {
    let mut operation = None;
    for option in &invocation.options {
        let letter = match option.flag.as_str() {
            "-S" | "--sync" => 'S',
            "-R" | "--remove" => 'R',
            "-Q" | "--query" => 'Q',
            // Repository selection in the AUR helpers, not an operation.
            "-N" if manager != PackageManager::Pacman => continue,
            "--upgrade" | "--files" | "--database" | "--deptest" | "--version" | "--help"
            | "-h" | "--yay" | "--build" | "--show" | "--getpkgbuild" | "--web" | "--repoctl"
            | "--chrootctl" => return None,
            flag if is_uppercase_short(flag) => return None,
            _ => continue,
        };
        if operation.is_some_and(|seen| seen != letter) {
            return None;
        }
        operation = Some(letter);
    }
    match operation? {
        'S' => {
            let other_operands = [
                "-s", "--search", "-l", "--list", "-g", "--groups", "-c", "--clean",
            ];
            if invocation.has(&other_operands) {
                return None;
            }
            if manager == PackageManager::Pacman {
                return Some(PackageScope::Available);
            }
            let only = invocation.last_of(&[
                (&["-a", "--aur"], PackageScope::AurOnly),
                (&["-N", "--repo"], PackageScope::Available),
            ]);
            Some(only.unwrap_or(PackageScope::RepoAndAur))
        }
        'Q' => {
            let other_operands = [
                "-s", "--search", "-o", "--owns", "-p", "--file", "-g", "--groups",
            ];
            (!invocation.has(&other_operands)).then_some(PackageScope::Installed)
        }
        _ => Some(PackageScope::Installed),
    }
}

fn is_uppercase_short(flag: &str) -> bool {
    flag.strip_prefix('-')
        .is_some_and(|rest| rest.starts_with(|ch: char| ch.is_ascii_uppercase()))
}

/// Scope of `omarchy pkg ...` and how many operands name the subcommand.
fn omarchy_scope(operands: &[&str]) -> Option<(PackageScope, usize)> {
    match operands {
        ["pkg", "aur", "add", ..] => Some((PackageScope::AurOnly, 3)),
        ["pkg", "add" | "missing" | "present", ..] => Some((PackageScope::Available, 2)),
        ["pkg", "drop", ..] => Some((PackageScope::Installed, 2)),
        _ => None,
    }
}

const APT_VALUE_OPTIONS: &[&str] = &[
    "-o",
    "--option",
    "-c",
    "--config-file",
    "-t",
    "--target-release",
    "--default-release",
    "-P",
    "--build-profiles",
    "--host-architecture",
    "--with-source",
    "--solver",
    "--planner",
];

const APT_CACHE_VALUE_OPTIONS: &[&str] = &[
    "-o",
    "--option",
    "-c",
    "--config-file",
    "-p",
    "--pkg-cache",
    "-s",
    "--src-cache",
    "--with-source",
];

fn apt_scope(invocation: &Invocation<'_>) -> Option<PackageScope> {
    match *invocation.operands.first()? {
        "install" | "show" | "policy" | "depends" | "rdepends" | "download" | "source"
        | "madison" => Some(PackageScope::Available),
        "remove" | "purge" | "reinstall" | "upgrade" | "hold" | "unhold" | "autoremove" => {
            Some(PackageScope::Installed)
        }
        _ => None,
    }
}

/// Whether APT reads another configuration file or directory tree
/// (`-o Dir::State=...`, `-o RootDir=...`).
fn apt_overrides_directories(invocation: &Invocation<'_>) -> bool {
    invocation.has(&["-c", "--config-file"])
        || invocation.any_value(&["-o", "--option"], |value| {
            let key = value
                .split('=')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            key == "dir" || key == "rootdir" || key.starts_with("dir::")
        })
}

const DNF_VALUE_OPTIONS: &[&str] = &[
    "-c",
    "--config",
    "-d",
    "--debuglevel",
    "-e",
    "--errorlevel",
    "-x",
    "--exclude",
    "--excludepkgs",
    "--installroot",
    "--setopt",
    "--repo",
    "--repoid",
    "--from-repo",
    "--enablerepo",
    "--disablerepo",
    "--enable-repo",
    "--disable-repo",
    "--repofrompath",
    "--enableplugin",
    "--disableplugin",
    "--enable-plugin",
    "--disable-plugin",
    "--releasever",
    "--forcearch",
    "--arch",
    "--archlist",
    "--destdir",
    "--downloaddir",
    "--comment",
    "--color",
    "--rpmverbosity",
    "--advisory",
    "--advisories",
    "--bz",
    "--bzs",
    "--cve",
    "--cves",
    "--sec-severity",
    "--secseverity",
    "--queryformat",
];

fn dnf_scope(invocation: &Invocation<'_>) -> Option<PackageScope> {
    match *invocation.operands.first()? {
        "install" | "in" | "info" | "if" | "download" => Some(PackageScope::Available),
        "remove" | "rm" | "erase" | "upgrade" | "update" | "up" | "reinstall" | "downgrade" => {
            Some(PackageScope::Installed)
        }
        _ => None,
    }
}

const APK_VALUE_OPTIONS: &[&str] = &[
    "-p",
    "--root",
    "-X",
    "--repository",
    "-t",
    "--virtual",
    "--arch",
    "--cache-dir",
    "--cache-max-age",
    "--keys-dir",
    "--progress-fd",
    "--repositories-file",
    "--timeout",
    "--wait",
];

fn apk_scope(invocation: &Invocation<'_>) -> Option<PackageScope> {
    match *invocation.operands.first()? {
        // `apk info --who-owns` takes files.
        "info" if invocation.has(&["-W", "--who-owns"]) => None,
        "add" | "info" | "policy" | "dot" => Some(PackageScope::Available),
        "del" | "upgrade" | "fix" => Some(PackageScope::Installed),
        _ => None,
    }
}

/// `zypper` options that take a value before the subcommand.
const ZYPPER_GLOBAL_VALUE_OPTIONS: &[&str] = &[
    "-c",
    "--config",
    "-R",
    "--root",
    "--installroot",
    "-D",
    "--reposd-dir",
    "-C",
    "--cache-dir",
    "--raw-cache-dir",
    "--solv-cache-dir",
    "--pkg-cache-dir",
    "-s",
    "--table-style",
    "-p",
    "--plus-repo",
    "--plus-content",
    "--releasever",
    "--userdata",
];

/// `zypper` options that take a value after the subcommand.
const ZYPPER_COMMAND_VALUE_OPTIONS: &[&str] = &[
    "--root",
    "--installroot",
    "-r",
    "--repo",
    "-t",
    "--type",
    "--from",
    "--download",
];

fn zypper_scope(invocation: &Invocation<'_>) -> Option<PackageScope> {
    // Patterns, patches, and products are not in the package catalog.
    if invocation.any_value(&["-t", "--type"], |kind| kind != "package") {
        return None;
    }
    match *invocation.operands.first()? {
        "install" | "in" | "info" | "if" => Some(PackageScope::Available),
        "remove" | "rm" | "update" | "up" => Some(PackageScope::Installed),
        _ => None,
    }
}

const FLATPAK_VALUE_OPTIONS: &[&str] = &[
    "--installation",
    "--arch",
    "--branch",
    "--command",
    "--commit",
    "--cwd",
    "--runtime-version",
    "--runtime-commit",
    "--subpath",
    "--sideload-repo",
    "--gpg-file",
    "--share",
    "--unshare",
    "--socket",
    "--nosocket",
    "--device",
    "--nodevice",
    "--allow",
    "--disallow",
    "--filesystem",
    "--nofilesystem",
    "--env",
    "--env-fd",
    "--unset-env",
    "--own-name",
    "--talk-name",
    "--no-talk-name",
    "--system-own-name",
    "--system-talk-name",
    "--system-no-talk-name",
    "--add-policy",
    "--remove-policy",
    "--persist",
    "--usb",
    "--nousb",
    "--parent-pid",
    "--instance-id-fd",
    "--app-path",
    "--usr-path",
];

/// Scope of a `flatpak` command and how many operands precede its packages.
fn flatpak_scope(invocation: &Invocation<'_>) -> Option<(PackageScope, usize)> {
    let (subcommand, operands) = invocation.operands.split_first()?;
    match *subcommand {
        // These read a bundle or reference file instead of an application ID.
        "install" if invocation.has(&["--from", "--bundle", "--image"]) => None,
        // `flatpak install [REMOTE] REF...`: application IDs contain dots.
        "install" => {
            let has_remote = operands.first().is_some_and(|first| !first.contains('.'));
            let skip = if has_remote { 2 } else { 1 };
            Some((PackageScope::Available, skip))
        }
        // `flatpak remote-info REMOTE REF`.
        "remote-info" => (operands.len() == 1).then_some((PackageScope::Available, 2)),
        "uninstall" | "remove" | "update" => Some((PackageScope::Installed, 1)),
        // Later words are a branch or the application's own arguments.
        "run" | "info" | "override" => operands.is_empty().then_some((PackageScope::Installed, 1)),
        _ => None,
    }
}

/// `nix` options that take two values.
const NIX_PAIR_OPTIONS: &[&str] = &[
    "--option",
    "--override-input",
    "--override-flake",
    "--arg",
    "--argstr",
    "--arg-from-file",
];

const NIX_VALUE_OPTIONS: &[&str] = &[
    "--arg-from-stdin",
    "--profile",
    "--regex",
    "--store",
    "--eval-store",
    "--extra-experimental-features",
    "--experimental-features",
    "-I",
    "--include",
    "-f",
    "--file",
    "--expr",
    "--inputs-from",
    "--log-format",
    "-j",
    "--max-jobs",
    "--cores",
    "--builders",
    "--substituters",
    "--extra-substituters",
    "--reference-lock-file",
    "--output-lock-file",
    "--priority",
    "--timeout",
    "--max-silent-time",
];
