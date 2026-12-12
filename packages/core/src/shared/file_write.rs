use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Replace or create a text file through a same-directory staging file.
///
/// The destination is untouched until the staging file is fully written and
/// synced, then published with one rename (replace) or hard link (create), so
/// a failed write cannot truncate the previous contents.
pub(crate) fn write_atomic(path: &Path, content: &str, create: bool) -> Result<(), String> {
    write_checked(path, content, create, None)
}

pub(crate) fn write_checked(
    path: &Path,
    content: &str,
    create: bool,
    expected: Option<&[u8]>,
) -> Result<(), String> {
    write_staged(path, content, create, expected, None)
}

pub(crate) fn write_staged(
    path: &Path,
    content: &str,
    create: bool,
    expected: Option<&[u8]>,
    permissions: Option<std::fs::Permissions>,
) -> Result<(), String> {
    if expected.is_none()
        && let Some(parent) = path.parent()
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create parent directory: {error}"))?;
    }
    let existing = std::fs::metadata(path)
        .ok()
        .filter(|metadata| metadata.is_file());
    if existing
        .as_ref()
        .is_some_and(|metadata| metadata.permissions().readonly())
    {
        return Err("file is read-only".into());
    }
    let (temp, mut file) = create_staging_file(path, existing.is_some() || permissions.is_some())?;
    let staged = (|| {
        file.write_all(content.as_bytes())?;
        if let Some(mode) = permissions.or_else(|| existing.map(|m| m.permissions())) {
            file.set_permissions(mode)?;
        }
        file.sync_all()?;
        Ok::<(), std::io::Error>(())
    })();
    drop(file);
    if let Err(error) = staged {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("cannot write temporary file: {error}"));
    }
    if let Some(original) = expected
        && std::fs::read(path).as_deref().ok() != Some(original)
    {
        let _ = std::fs::remove_file(&temp);
        return Err("File changed on disk. Read it again before editing.".into());
    }
    let published = if create {
        std::fs::hard_link(&temp, path).map(|()| {
            let _ = std::fs::remove_file(&temp);
        })
    } else {
        std::fs::rename(&temp, path)
    };
    if let Err(error) = published {
        let _ = std::fs::remove_file(&temp);
        return Err(format!(
            "cannot {} file: {error}",
            if create { "create" } else { "replace" },
        ));
    }
    Ok(())
}

fn create_staging_file(path: &Path, replacing: bool) -> Result<(PathBuf, std::fs::File), String> {
    #[cfg(not(unix))]
    let _ = replacing;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    // Keep the staging name well below NAME_MAX even for long source names.
    let stem: String = name.chars().take(32).collect();
    for _ in 0..100 {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".{stem}.{}.{counter}.tmp", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // Existing modes are restored after the write; new files keep the
            // process umask so replacement does not silently change permissions.
            options.mode(if replacing { 0o600 } else { 0o666 });
        }
        match options.open(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("cannot create temporary file: {error}")),
        }
    }
    Err("cannot create a unique temporary file".into())
}
