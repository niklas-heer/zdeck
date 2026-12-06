//! Command-line entrypoint for `zdeck`.

mod config;
mod config_write;
// `doctor::run_doctor` scans `std::env::args` itself; the CLI parses arguments up front
// and calls `run_doctor_with_args`, leaving that wrapper unused in this binary.
#[allow(dead_code)]
mod doctor;
mod reactor;
mod settings;
mod theme_watch;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use reactor::Options;
use zdeck_tui::theme::ThemeError;

/// Usage text printed by `zdeck --help`.
const USAGE: &str = "\
zdeck - a flight deck for Zsh

Usage:
  zdeck [options]             Start an interactive session wrapping a persistent Zsh
  zdeck doctor [--json]       Check the environment and optional integrations
  zdeck themes                List the built-in color themes
  zdeck version               Print the version
  zdeck help                  Print this help

Options:
  -l, --login                 Start Zsh as a login shell
      --native                Run plain Zsh with no zdeck hooks (raw passthrough)
      --theme <name|path>     Use a built-in theme or a TOML theme file for this session
      --zsh <path>            Use this Zsh executable instead of `zsh` from PATH
      --config <path>         Read this config file instead of the default
  -V, --version               Print the version
  -h, --help                  Print this help

Examples:
  zdeck --theme tokyo-night   Try a built-in theme without editing the config
  zdeck --theme ./mine.toml   Use a custom theme file
  zdeck doctor --json         Print a machine-readable environment report

Config lives in $XDG_CONFIG_HOME/zdeck/config.toml (default ~/.config/zdeck/config.toml).
Set NO_COLOR to turn colors off, whatever the theme.
";

/// Column width for theme names in `zdeck themes`.
const THEME_NAME_WIDTH: usize = 18;

/// Exit status for command-line usage errors.
const USAGE_ERROR: u8 = 2;

/// Parsed top-level command.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    /// Interactive (or `--native`) session.
    Run(Options),
    /// Environment diagnostics.
    Doctor {
        /// Emit JSON instead of a text table.
        json: bool,
    },
    /// List the built-in themes.
    Themes,
    /// Print the version.
    Version,
    /// Print usage help.
    Help,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(Command::Run(options)) => match check_theme(options.theme.as_deref()) {
            Ok(()) => reactor::run_interactive(&options),
            Err(message) => {
                eprintln!("zdeck: {message}");
                ExitCode::from(USAGE_ERROR)
            }
        },
        Ok(Command::Doctor { json }) => doctor::run_doctor_with_args(json),
        Ok(Command::Themes) => {
            let config_path = config::FileConfig::default_path();
            print!(
                "{}",
                themes_listing(config_path.as_deref(), config::no_color_requested())
            );
            ExitCode::SUCCESS
        }
        Ok(Command::Version) => {
            println!("zdeck {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Ok(Command::Help) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("zdeck: {message} (try `zdeck --help`)");
            ExitCode::from(USAGE_ERROR)
        }
    }
}

/// Parses command-line arguments (without the program name).
fn parse_args(args: &[String]) -> Result<Command, String> {
    let mut iter = args.iter().map(String::as_str);
    let mut options = Options::default();
    let mut first = true;
    while let Some(arg) = iter.next() {
        let at_start = std::mem::replace(&mut first, false);
        match arg {
            "doctor" if at_start => return parse_doctor(iter),
            "themes" if at_start => return no_more(iter, Command::Themes),
            "version" if at_start => return no_more(iter, Command::Version),
            "help" if at_start => return no_more(iter, Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "-h" | "--help" => return Ok(Command::Help),
            "-l" | "--login" => options.login = true,
            "--native" => options.native = true,
            "--zsh" => options.zsh_path = Some(path_value("--zsh", iter.next())?),
            "--config" => options.config_path = Some(path_value("--config", iter.next())?),
            "--theme" => options.theme = Some(theme_value(iter.next())?),
            other => {
                if let Some(value) = other.strip_prefix("--theme=") {
                    options.theme = Some(theme_value(Some(value))?);
                } else if let Some(value) = other.strip_prefix("--zsh=") {
                    options.zsh_path = Some(path_value("--zsh", Some(value))?);
                } else if let Some(value) = other.strip_prefix("--config=") {
                    options.config_path = Some(path_value("--config", Some(value))?);
                } else if other.starts_with('-') {
                    return Err(format!("unknown option '{other}'"));
                } else {
                    return Err(format!("unknown command '{other}'"));
                }
            }
        }
    }
    Ok(Command::Run(options))
}

/// Parses the arguments after `doctor`.
fn parse_doctor<'a>(rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let mut json = false;
    for arg in rest {
        match arg {
            "--json" => json = true,
            other => return Err(format!("unknown doctor argument '{other}'")),
        }
    }
    Ok(Command::Doctor { json })
}

/// Rejects trailing arguments after a command that takes none.
fn no_more<'a>(
    mut rest: impl Iterator<Item = &'a str>,
    command: Command,
) -> Result<Command, String> {
    rest.next().map_or(Ok(command), |extra| {
        Err(format!("unexpected argument '{extra}'"))
    })
}

/// Validates the value of a path option.
fn path_value(flag: &str, value: Option<&str>) -> Result<PathBuf, String> {
    match value {
        Some(value) if !value.is_empty() => Ok(PathBuf::from(value)),
        _ => Err(format!("{flag} requires a path")),
    }
}

/// Validates the value of `--theme`.
fn theme_value(value: Option<&str>) -> Result<String, String> {
    match value {
        Some(value) if !value.is_empty() => Ok(value.to_owned()),
        _ => Err("--theme requires a theme name or a path to a theme file".to_owned()),
    }
}

/// Checks that a `--theme` value names a built-in preset or a readable, valid theme file.
///
/// A bad config-file theme falls back to the default quietly, but a theme typed on the
/// command line is a direct request, so a typo is reported instead of ignored.
fn check_theme(theme: Option<&str>) -> Result<(), String> {
    let Some(spec) = theme else {
        return Ok(());
    };
    match zdeck_tui::Theme::try_resolve(Some(spec), false) {
        Ok(_) => Ok(()),
        // A bare word that is neither a preset nor a file is most likely a typo'd name.
        Err(ThemeError::Io { .. }) if !looks_like_path(spec) => Err(format!(
            "unknown theme '{spec}'; run `zdeck themes` to list the built-in themes"
        )),
        Err(err) => Err(format!("--theme '{spec}': {err}")),
    }
}

/// Returns `true` when a `--theme` value reads as a file path rather than a preset name.
fn looks_like_path(spec: &str) -> bool {
    spec.contains(std::path::MAIN_SEPARATOR)
        || spec.contains('/')
        || Path::new(spec)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
}

/// One-line description of a built-in theme preset.
fn theme_description(name: &str) -> &'static str {
    match name {
        "default" => "Your terminal's own ANSI colors (alias: ansi)",
        "catppuccin-mocha" => "Soft pastels on a dark mocha base",
        "tokyo-night" => "Cool blues and purples after dark",
        "gruvbox-dark" => "Warm, retro earth tones on a dark background",
        _ => "Built-in theme",
    }
}

/// Builds the text printed by `zdeck themes`.
///
/// `config_path` is the default config file location, if one can be derived, and
/// `no_color` reports whether `NO_COLOR` is set.
fn themes_listing(config_path: Option<&Path>, no_color: bool) -> String {
    let mut out = String::from("Built-in themes:\n\n");
    for name in zdeck_tui::Theme::available_presets() {
        // `ansi` is an alias of `default`; its line already says so.
        if *name == "ansi" {
            continue;
        }
        // Writing into a `String` cannot fail.
        let _ = writeln!(
            out,
            "  {name:<THEME_NAME_WIDTH$} {}",
            theme_description(name)
        );
    }
    let config = config_path.map_or_else(
        || "~/.config/zdeck/config.toml".to_owned(),
        |path| path.display().to_string(),
    );
    let _ = write!(
        out,
        "\n\
Try one for a session:  zdeck --theme tokyo-night
Make it the default:    add `theme = \"tokyo-night\"` to {config}
Use your own theme:     zdeck --theme /path/to/theme.toml
"
    );
    if no_color {
        out.push_str("\nNO_COLOR is set, so zdeck shows no colors whatever the theme.\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        let owned: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        parse_args(&owned)
    }

    #[test]
    fn no_arguments_runs_the_deck() {
        assert_eq!(parse(&[]), Ok(Command::Run(Options::default())));
    }

    #[test]
    fn session_flags_combine() {
        let expected = Options {
            login: true,
            native: true,
            zsh_path: Some(PathBuf::from("/opt/zsh")),
            config_path: Some(PathBuf::from("/tmp/zdeck.toml")),
            theme: Some("gruvbox-dark".to_owned()),
        };
        assert_eq!(
            parse(&[
                "-l",
                "--native",
                "--zsh",
                "/opt/zsh",
                "--config=/tmp/zdeck.toml",
                "--theme",
                "gruvbox-dark",
            ]),
            Ok(Command::Run(expected))
        );
        assert_eq!(
            parse(&["--login", "--zsh=/opt/zsh"]),
            Ok(Command::Run(Options {
                login: true,
                zsh_path: Some(PathBuf::from("/opt/zsh")),
                ..Options::default()
            }))
        );
    }

    #[test]
    fn subcommands_and_info_flags() {
        assert_eq!(parse(&["doctor"]), Ok(Command::Doctor { json: false }));
        assert_eq!(
            parse(&["doctor", "--json"]),
            Ok(Command::Doctor { json: true })
        );
        assert_eq!(parse(&["themes"]), Ok(Command::Themes));
        assert_eq!(parse(&["version"]), Ok(Command::Version));
        assert_eq!(parse(&["-V"]), Ok(Command::Version));
        assert_eq!(parse(&["--login", "--version"]), Ok(Command::Version));
        assert_eq!(parse(&["help"]), Ok(Command::Help));
        assert_eq!(parse(&["-h"]), Ok(Command::Help));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse(&["--bogus"]).is_err());
        assert!(parse(&["bogus"]).is_err());
        assert!(parse(&["--zsh"]).is_err());
        assert!(parse(&["--config="]).is_err());
        assert!(parse(&["doctor", "--xml"]).is_err());
        assert!(parse(&["version", "extra"]).is_err());
        assert!(parse(&["themes", "--json"]).is_err());
        assert!(parse(&["--theme"]).is_err());
        assert!(parse(&["--theme="]).is_err());
        // Subcommands are only recognized first.
        assert!(parse(&["--login", "doctor"]).is_err());
        assert!(parse(&["--login", "themes"]).is_err());
    }

    #[test]
    fn theme_flag_accepts_both_spellings() {
        let expect = |theme: &str| {
            Ok(Command::Run(Options {
                theme: Some(theme.to_owned()),
                ..Options::default()
            }))
        };
        assert_eq!(parse(&["--theme", "tokyo-night"]), expect("tokyo-night"));
        assert_eq!(
            parse(&["--theme=catppuccin-mocha"]),
            expect("catppuccin-mocha")
        );
        assert_eq!(
            parse(&["--theme=/path/to/custom.toml"]),
            expect("/path/to/custom.toml")
        );
        // The last occurrence wins, like the other value options.
        assert_eq!(
            parse(&["--theme", "default", "--theme=gruvbox-dark"]),
            expect("gruvbox-dark")
        );
    }

    #[test]
    fn check_theme_accepts_presets_and_rejects_unknown_names() {
        assert_eq!(check_theme(None), Ok(()));
        for name in zdeck_tui::Theme::available_presets() {
            assert_eq!(check_theme(Some(name)), Ok(()), "{name}");
        }
        let err = check_theme(Some("no-such-theme-xyz")).expect_err("unknown theme");
        assert!(err.contains("unknown theme 'no-such-theme-xyz'"), "{err}");
        assert!(err.contains("zdeck themes"), "{err}");
        let err = check_theme(Some("/no/such/dir/theme.toml")).expect_err("missing file");
        assert!(err.contains("/no/such/dir/theme.toml"), "{err}");
        assert!(!err.contains("unknown theme"), "{err}");
    }

    #[test]
    fn themes_listing_describes_every_preset() {
        let text = themes_listing(Some(Path::new("/cfg/zdeck/config.toml")), false);
        for name in zdeck_tui::Theme::available_presets() {
            assert!(text.contains(name), "missing {name}: {text}");
        }
        assert!(text.contains("--theme"), "{text}");
        assert!(text.contains("/cfg/zdeck/config.toml"), "{text}");
        assert!(!text.contains("NO_COLOR"), "{text}");
        assert!(themes_listing(None, true).contains("NO_COLOR is set"));
    }
}
