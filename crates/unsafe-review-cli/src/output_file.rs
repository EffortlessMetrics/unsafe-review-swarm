//! Stage a complete CLI text artifact next to its destination before
//! replacing a previous run. Never open the old output for truncation.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) fn ensure_parent_dir(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("create {} failed: {err}", parent.display()))?;
    }
    Ok(())
}

fn temporary_sibling(path: &Path, destination: Option<&Path>) -> io::Result<(PathBuf, File)> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // Set permissions at creation time, before writing any content.
        // A partial must respect both its own mode and the final report's.
        // New files still use the caller's umask. Never follow stale links.
        let mut mode = 0o666;
        for target in [Some(path), destination].into_iter().flatten() {
            match target.symlink_metadata() {
                Ok(meta) if meta.is_file() => mode &= meta.permissions().mode(),
                Ok(meta) if !meta.is_file() && !meta.is_dir() && !meta.is_symlink() => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "expected a regular output file",
                    ));
                }
                Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
                _ => {}
            }
        }
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = destination;
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    for _ in 0..64 {
        let id = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!(".unsafe-review-{}-{id}.tmp", std::process::id()));
        if tmp == path || destination == Some(tmp.as_path()) {
            continue;
        }
        match options.open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not reserve a temporary file",
    ))
}

pub(crate) fn replace(path: &Path, contents: &str) -> Result<(), String> {
    replace_with_destination(path, contents, None)
}

pub(crate) fn replace_with_destination(
    path: &Path,
    contents: &str,
    destination: Option<&Path>,
) -> Result<(), String> {
    ensure_parent_dir(path)?;
    let (tmp, mut file) = temporary_sibling(path, destination)
        .map_err(|err| format!("stage {} failed: {err}", path.display()))?;
    let written = file.write_all(contents.as_bytes());
    drop(file);
    if let Err(err) = written.and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write {} failed: {err}", path.display()));
    }
    Ok(())
}
