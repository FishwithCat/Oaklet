use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let directory = args.next().unwrap_or_else(|| ".".into());
    if args.next().is_some() {
        eprintln!("Usage: oak-tui [directory]");
        return ExitCode::from(2);
    }
    match oaklet_lib::tui::run(PathBuf::from(directory)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oak-tui: {error}");
            ExitCode::FAILURE
        }
    }
}
