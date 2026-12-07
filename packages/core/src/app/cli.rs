use std::io::{self, ErrorKind};
use std::os::unix::fs::symlink;
use std::path::Path;

use tauri::{AppHandle, Manager};

#[tauri::command]
pub(crate) fn install_cli(app: AppHandle) -> Result<(), String> {
    let launcher = app
        .path()
        .resource_dir()
        .map_err(|error| error.to_string())?
        .join("../MacOS/oak");
    if !launcher.is_file() {
        return Err("Open the installed Oaklet.app to install the shell command.".into());
    }
    let link = app
        .path()
        .home_dir()
        .map_err(|error| error.to_string())?
        .join(".local/bin/oak");
    // shortcut: the link targets this bundle path, reinstall it if the app moves.
    let launcher = launcher.canonicalize().map_err(|error| error.to_string())?;
    install_link(&launcher, &link)
        .map_err(|error| format!("Could not install {}: {error}", link.display()))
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
                "Move or remove the existing command before installing.",
            ))
        }
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_idempotently_without_replacing_an_existing_command() {
        let root = crate::tools::test_support::temp_root("cli");
        let launcher = root.join("Oaklet Test.app/Contents/MacOS/oak");
        let link = root.join(".local/bin/oak");
        install_link(&launcher, &link).unwrap();
        install_link(&launcher, &link).unwrap();
        assert_eq!(std::fs::read_link(&link).unwrap(), launcher);

        std::fs::remove_file(&link).unwrap();
        std::fs::write(&link, "existing command").unwrap();
        assert_eq!(
            install_link(&launcher, &link).unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read_to_string(link).unwrap(), "existing command");
        std::fs::remove_dir_all(root).unwrap();
    }
}
