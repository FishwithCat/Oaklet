use std::path::{Path, PathBuf};

/// The user's home directory, used when no Tauri app handle is available.
pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Base directory for Oaklet's database, spill files and other user data.
///
/// Mirrors Tauri's `app_data_dir` for headless runs. `OAKLET_HOME` overrides it
/// for tests and portable setups.
pub(crate) fn app_data_dir() -> PathBuf {
    if let Some(root) = std::env::var_os("OAKLET_HOME") {
        return PathBuf::from(root);
    }
    #[cfg(target_os = "macos")]
    {
        home_dir()
            .unwrap_or_default()
            .join("Library")
            .join("Application Support")
            .join("com.oaklet.desktop")
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(|| home_dir().map(|home| home.join("AppData").join("Roaming")))
            .unwrap_or_default()
            .join("com.oaklet.desktop")
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| home_dir().map(|home| home.join(".local").join("share")))
            .unwrap_or_default()
            .join("com.oaklet.desktop")
    }
}

/// Base directory for Oaklet's settings file, matching `app_config_dir`.
pub(crate) fn app_config_dir() -> PathBuf {
    if std::env::var_os("OAKLET_HOME").is_some() {
        return app_data_dir();
    }
    #[cfg(target_os = "macos")]
    {
        app_data_dir()
    }
    #[cfg(target_os = "windows")]
    {
        app_data_dir()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home_dir().map(|home| home.join(".config")))
            .unwrap_or_default()
            .join("com.oaklet.desktop")
    }
}

pub(crate) fn workspace_identity(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(comparable(&path.to_string_lossy()))
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

pub(crate) fn display_path(path: &Path) -> String {
    without_verbatim_prefix(&path.to_string_lossy())
}

pub(crate) fn relative_text(path: &Path) -> String {
    #[cfg(windows)]
    {
        path.to_string_lossy().replace('\\', "/")
    }
    #[cfg(not(windows))]
    {
        path.to_string_lossy().into_owned()
    }
}

pub(crate) fn process_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(without_verbatim_prefix(&path.to_string_lossy()))
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

pub(crate) fn same_workspace(a: &Path, b: &Path) -> bool {
    workspace_identity(a) == workspace_identity(b)
}

pub(crate) fn is_inside(root: &Path, path: &Path) -> bool {
    #[cfg(windows)]
    {
        comparable_path(path).starts_with(comparable_path(root))
    }
    #[cfg(not(windows))]
    {
        path.starts_with(root)
    }
}

pub(crate) fn strip_workspace(root: &Path, path: &Path) -> Option<PathBuf> {
    if let Ok(rest) = path.strip_prefix(root) {
        return Some(rest.to_path_buf());
    }
    let depth = root.components().count();
    let mut root_components = root.components();
    let mut path_components = path.components();
    for _ in 0..depth {
        if !same_component(root_components.next()?, path_components.next()?) {
            return None;
        }
    }
    Some(path_components.as_path().to_path_buf())
}

#[cfg(windows)]
fn comparable_path(path: &Path) -> PathBuf {
    PathBuf::from(comparable(&path.to_string_lossy()))
}

#[cfg(windows)]
fn comparable(text: &str) -> String {
    without_verbatim_prefix(text)
        .to_lowercase()
        .replace('\\', "/")
}

fn without_verbatim_prefix(text: &str) -> String {
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    text.to_string()
}

fn same_component(expected: std::path::Component<'_>, actual: std::path::Component<'_>) -> bool {
    #[cfg(windows)]
    {
        expected.as_os_str().to_string_lossy().to_lowercase()
            == actual.as_os_str().to_string_lossy().to_lowercase()
    }
    #[cfg(not(windows))]
    {
        expected == actual
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{display_path, relative_text, same_workspace, strip_workspace, workspace_identity};

    #[test]
    fn identity_is_stable_for_the_same_directory() {
        let root = crate::tools::test_support::temp_root("paths-identity");
        assert_eq!(
            workspace_identity(&root),
            workspace_identity(&root.canonicalize().unwrap())
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[cfg(windows)]
    #[test]
    fn identity_ignores_case_and_separators_on_windows() {
        assert_eq!(
            workspace_identity(Path::new(r"C:\Work\Project")),
            workspace_identity(Path::new("c:/work/project"))
        );
        assert_eq!(
            workspace_identity(Path::new(r"\\?\C:\Work\Project")),
            workspace_identity(Path::new(r"C:\Work\PROJECT"))
        );
        assert_ne!(
            workspace_identity(Path::new(r"C:\a")),
            workspace_identity(Path::new(r"C:\b"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn display_drops_the_verbatim_prefix() {
        assert_eq!(
            display_path(Path::new(r"\\?\C:\Work\Project")),
            r"C:\Work\Project"
        );
        assert_eq!(
            display_path(Path::new(r"\\?\UNC\server\share\project")),
            r"\\server\share\project"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn display_keeps_posix_paths_unchanged() {
        assert_eq!(display_path(Path::new("/work/project")), "/work/project");
    }

    #[cfg(unix)]
    #[test]
    fn relative_text_keeps_a_backslash_that_belongs_to_a_name() {
        assert_eq!(relative_text(Path::new("src/main.rs")), "src/main.rs");
        assert_eq!(relative_text(Path::new("a\\b.txt")), "a\\b.txt");
        assert_eq!(relative_text(Path::new("src/a\\b.txt")), "src/a\\b.txt");
    }

    #[cfg(windows)]
    #[test]
    fn relative_text_writes_forward_slashes_on_windows() {
        assert_eq!(relative_text(Path::new(r"src\main.rs")), "src/main.rs");
        assert_eq!(relative_text(Path::new("src/main.rs")), "src/main.rs");
    }

    #[test]
    fn workspace_paths_match_themselves() {
        assert!(same_workspace(
            Path::new("/work/project"),
            Path::new("/work/project")
        ));
        assert!(!same_workspace(
            Path::new("/work/project"),
            Path::new("/work/other")
        ));
    }

    #[test]
    fn stripping_the_workspace_keeps_the_remainder() {
        assert_eq!(
            strip_workspace(
                Path::new("/work/project"),
                Path::new("/work/project/src/a.rs")
            ),
            Some(std::path::PathBuf::from("src/a.rs"))
        );
        assert_eq!(
            strip_workspace(Path::new("/work/project"), Path::new("/work/other/a.rs")),
            None
        );
    }
}
