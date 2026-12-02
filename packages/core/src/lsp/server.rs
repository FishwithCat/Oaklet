//! Locating and invoking the language server for one language.

use std::path::{Path, PathBuf};

use super::Language;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ServerCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl ServerCommand {
    pub(super) fn project_relative(&self) -> bool {
        self.program.is_relative() && self.program.components().count() > 1
    }

    pub(super) fn resolve(mut self) -> Option<Self> {
        if !self.project_relative() {
            self.program = find_program(&self.program)?;
        }
        Some(self)
    }
}

/// Get the configured command, including any `OAKLET_LSP_<LANGUAGE>` override.
pub(crate) fn command(language: Language) -> Option<ServerCommand> {
    if let Some(raw) = std::env::var_os(format!("OAKLET_LSP_{}", language.env_suffix())) {
        return parse(&raw.to_string_lossy());
    }
    let (program, args) = language.default_command();
    Some(ServerCommand {
        program: PathBuf::from(program),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
    })
}

fn parse(raw: &str) -> Option<ServerCommand> {
    let mut parts = raw.split_whitespace();
    let program = parts.next()?;
    Some(ServerCommand {
        program: PathBuf::from(program),
        args: parts.map(str::to_owned).collect(),
    })
}

fn executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    metadata.is_file()
}

pub(crate) fn find_program(program: impl AsRef<Path>) -> Option<PathBuf> {
    let program = program.as_ref();
    if program.is_absolute() || program.components().count() > 1 {
        return candidates(program)
            .into_iter()
            .find(|path| executable(path));
    }
    let path = crate::shell_env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        for candidate in candidates(&directory.join(program)) {
            if executable(&candidate) {
                return std::path::absolute(candidate).ok();
            }
        }
    }
    None
}

fn candidates(program: &Path) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let mut paths = vec![program.to_path_buf()];
        if program.extension().is_none() {
            for extension in ["exe", "cmd", "bat"] {
                paths.push(program.with_extension(extension));
            }
        }
        paths
    }
    #[cfg(not(windows))]
    {
        vec![program.to_path_buf()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_override_is_split() {
        let command = parse("gopls -remote=auto").unwrap();
        assert_eq!(command.program, PathBuf::from("gopls"));
        assert_eq!(command.args, vec!["-remote=auto"]);
        assert!(parse("   ").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn finds_only_executable_files() {
        use std::os::unix::fs::PermissionsExt;

        let root = crate::tools::test_support::temp_root("lsp-executable");
        let program = root.join("server");
        std::fs::write(&program, "").unwrap();
        assert!(find_program(&program).is_none());

        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(find_program(&program), Some(program));
        std::fs::remove_dir_all(root).unwrap();
    }
}
