//! Locating and invoking the language server for one language.

use std::path::{Path, PathBuf};

use super::Language;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ServerCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// Resolve the server for a language. `OAKLET_LSP_<LANGUAGE>` overrides the
/// command line, which tests and unusual installs use.
pub(crate) fn command(language: Language) -> Option<ServerCommand> {
    if let Some(raw) = std::env::var_os(format!("OAKLET_LSP_{}", language.env_suffix())) {
        return parse(&raw.to_string_lossy());
    }
    let (program, args) = language.default_command();
    Some(ServerCommand {
        program: find_program(program)?,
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

pub(crate) fn available() -> bool {
    Language::ALL
        .into_iter()
        .any(|language| command(language).is_some())
}

pub(crate) fn find_program(program: &str) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.components().count() > 1 {
        return path.is_file().then(|| path.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        for candidate in candidates(&directory, program) {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn candidates(directory: &Path, program: &str) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let mut names = vec![program.to_owned()];
        if Path::new(program).extension().is_none() {
            for extension in ["exe", "cmd", "bat"] {
                names.push(format!("{program}.{extension}"));
            }
        }
        names.into_iter().map(|name| directory.join(name)).collect()
    }
    #[cfg(not(windows))]
    {
        vec![directory.join(program)]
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
}
