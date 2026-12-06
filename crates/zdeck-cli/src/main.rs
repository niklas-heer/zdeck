//! Command-line entrypoint for `zdeck`.

use std::process::ExitCode;

use zdeck_core::DeckState;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version" | "-V" | "version") => {
            println!("zdeck {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--help" | "-h" | "help") | None => {
            let state = DeckState::new();
            println!(
                "zdeck {} ({:?} bootstrap)\nUsage: zdeck [--version | --help]",
                env!("CARGO_PKG_VERSION"),
                state.mode(),
            );
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("zdeck: unknown argument '{other}' (try --help)");
            ExitCode::FAILURE
        }
    }
}
