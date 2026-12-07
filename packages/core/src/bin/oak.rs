use std::io;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let directory = args.next().unwrap_or_else(|| ".".into());
    if args.next().is_some() {
        eprintln!("Usage: oak [directory]");
        return ExitCode::from(2);
    }
    match open_workspace(Path::new(&directory)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oak: {error}");
            ExitCode::FAILURE
        }
    }
}

fn open_workspace(directory: &Path) -> io::Result<()> {
    let workspace = directory.canonicalize().map_err(|error| {
        io::Error::new(error.kind(), format!("{}: {error}", directory.display()))
    })?;
    if !workspace.is_dir() {
        return Err(io::Error::other(format!(
            "not a directory: {}",
            directory.display()
        )));
    }
    let workspace = workspace
        .to_str()
        .ok_or_else(|| io::Error::other("Workspace path must be valid Unicode."))?;

    let launcher = std::env::current_exe()?.canonicalize()?;
    #[cfg(target_os = "macos")]
    if let Some(bundle) = launcher
        .ancestors()
        .nth(3)
        .filter(|path| path.extension().is_some_and(|ext| ext == "app"))
    {
        // Launch Services passes arguments at launch. Oaklet forwards them to its running instance.
        let status = Command::new("/usr/bin/open")
            .args(["-n", "-a"])
            .arg(bundle)
            .args(["--args", "--workspace", workspace])
            .status()?;
        return if status.success() {
            Ok(())
        } else {
            Err(io::Error::other("Could not launch Oaklet.app."))
        };
    }

    let app = launcher
        .with_file_name("oaklet")
        .with_extension(std::env::consts::EXE_EXTENSION);
    let mut command = Command::new(&app);
    command
        .args(["--workspace", workspace])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.spawn().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Could not launch {}: {error}", app.display()),
        )
    })?;
    Ok(())
}
