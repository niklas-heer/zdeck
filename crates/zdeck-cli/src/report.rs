//! Noninteractive reports may be piped to a reader that stops early.
use std::io::{self, Write};
use std::process::ExitCode;

pub fn write(text: &str) -> ExitCode {
    let mut out = io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("zdeck: cannot write output: {err}");
            ExitCode::FAILURE
        }
    }
}
