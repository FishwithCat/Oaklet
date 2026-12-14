use std::io::{self, ErrorKind};
use std::os::unix::fs::symlink;
use std::path::Path;

use tauri::{AppHandle, Manager};

/// Shell commands the app installs side by side.
const COMMANDS: [&str; 2] = ["oak", "oak-tui"];

#[tauri::command]
pub(crate) fn install_cli(app: AppHandle) -> Result<(), String> {
    let binaries = app
        .path()
        .resource_dir()
        .map_err(|error| error.to_string())?
        .join("../MacOS");
    let link_dir = app
        .path()
        .home_dir()
        .map_err(|error| error.to_string())?
        .join(".local/bin");
    install_commands(&binaries, &link_dir)
        .map_err(|error| format!("Could not install the Oaklet commands: {error}"))
}

fn install_commands(binaries: &Path, link_dir: &Path) -> io::Result<()> {
    for name in COMMANDS {
        let launcher = binaries.join(name);
        if !launcher.is_file() {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "Open the installed Oaklet.app to install the shell commands.",
            ));
        }
        // shortcut: the link targets this bundle path, reinstall it if the app moves.
        let launcher = launcher.canonicalize()?;
        install_link(&launcher, &link_dir.join(name))?;
    }
    Ok(())
}

fn install_link(launcher: &Path, link: &Path) -> io::Result<()> {
    if let Some(dir) = link.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match symlink(launcher, link) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            if std::fs::read_link(link).is_ok_and(|target| target == launcher) {
                return Ok(());
            }
            Err(io::Error::new(
                ErrorKind::AlreadyExists,
                format!(
                    "Move or remove the existing command at {} before installing.",
                    link.display()
                ),
            ))
        }
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn binaries(root: &Path) -> PathBuf {
        let binaries = root.join("Oaklet Test.app/Contents/MacOS");
        std::fs::create_dir_all(&binaries).unwrap();
        for name in COMMANDS {
            std::fs::write(binaries.join(name), name).unwrap();
        }
        binaries
    }

    #[test]
    fn installs_both_commands_idempotently() {
        let root = crate::tools::test_support::temp_root("cli");
        let binaries = binaries(&root);
        let link_dir = root.join(".local/bin");
        install_commands(&binaries, &link_dir).unwrap();
        install_commands(&binaries, &link_dir).unwrap();
        for name in COMMANDS {
            assert_eq!(
                std::fs::read_link(link_dir.join(name)).unwrap(),
                binaries.join(name).canonicalize().unwrap()
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refuses_to_replace_an_existing_command() {
        let root = crate::tools::test_support::temp_root("cli-existing");
        let binaries = binaries(&root);
        let link_dir = root.join(".local/bin");
        std::fs::create_dir_all(&link_dir).unwrap();
        std::fs::write(link_dir.join("oak-tui"), "existing command").unwrap();
        assert_eq!(
            install_commands(&binaries, &link_dir).unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        assert_eq!(
            std::fs::read_to_string(link_dir.join("oak-tui")).unwrap(),
            "existing command"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
