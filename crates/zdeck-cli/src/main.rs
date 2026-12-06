//! Command-line entrypoint for `zdeck`.

mod config;
// `doctor::run_doctor` scans `std::env::args` itself; the CLI parses arguments up front
// and calls `run_doctor_with_args`, leaving that wrapper unused in this binary.
#[allow(dead_code)]
mod doctor;
mod reactor;

use std::path::PathBuf;
use std::process::ExitCode;

use reactor::Options;

/// Usage text printed by `zdeck --help`.
const USAGE: &str = "\
zdeck - a flight deck for Zsh

Usage:
  zdeck [options]          Start an interactive session wrapping a persistent Zsh
  zdeck doctor [--json]    Check the environment and optional integrations
  zdeck version            Print the version
  zdeck help               Print this help

Options:
  -l, --login              Start Zsh as a login shell
      --native             Run plain Zsh with no zdeck hooks (raw passthrough)
      --zsh <path>         Use this Zsh executable instead of `zsh` from PATH
      --config <path>      Read this config file instead of the default
  -V, --version            Print the version
  -h, --help               Print this help
";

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
    /// Print the version.
    Version,
    /// Print usage help.
    Help,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(Command::Run(options)) => reactor::run_interactive(&options),
        Ok(Command::Doctor { json }) => doctor::run_doctor_with_args(json),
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
            "version" if at_start => return no_more(iter, Command::Version),
            "help" if at_start => return no_more(iter, Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "-h" | "--help" => return Ok(Command::Help),
            "-l" | "--login" => options.login = true,
            "--native" => options.native = true,
            "--zsh" => options.zsh_path = Some(path_value("--zsh", iter.next())?),
            "--config" => options.config_path = Some(path_value("--config", iter.next())?),
            other => {
                if let Some(value) = other.strip_prefix("--zsh=") {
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
        };
        assert_eq!(
            parse(&[
                "-l",
                "--native",
                "--zsh",
                "/opt/zsh",
                "--config=/tmp/zdeck.toml"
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
        // Subcommands are only recognized first.
        assert!(parse(&["--login", "doctor"]).is_err());
    }
}
