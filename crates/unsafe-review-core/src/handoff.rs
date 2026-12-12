//! Copyable command arguments shared by read-only local handoffs.
use std::path::Path;

/// Express a path in the CLI's native shell without lossy conversion.
pub fn path_text(path: &Path) -> Result<String, String> {
    let text = path.to_str().ok_or_else(|| {
        format!(
            "cannot represent this path in a command: {}",
            path.display()
        )
    })?;
    if cfg!(windows) {
        // canonicalize adds the Windows extended-path prefix. Normal drive/UNC
        // spelling is copyable in PowerShell and accepted by Git and the CLI.
        let text = text.strip_prefix(r"\\?\").unwrap_or(text);
        if let Some(unc) = text.strip_prefix("UNC\\") {
            Ok(format!("//{}", unc.replace('\\', "/")))
        } else {
            Ok(text.replace('\\', "/"))
        }
    } else {
        Ok(text.to_string())
    }
}

/// Quote one literal argument for the native shell (PowerShell on Windows).
pub fn shell_arg(value: &str) -> String {
    if !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-' | b':')
        })
    {
        value.to_string()
    } else if cfg!(windows) {
        format!("'{}'", value.replace('\'', "''"))
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

/// The CLI only accepts local selectors for individual card lookups.
/// Never advertise an ambient lookup for an explicit commit pair.
pub(crate) fn context_prefix(set: &crate::ChangeSet) -> Option<String> {
    use crate::ChangeScopeKind;
    if !matches!(
        set.scope,
        ChangeScopeKind::Staged | ChangeScopeKind::Unstaged | ChangeScopeKind::Worktree
    ) {
        return None;
    }
    let root = shell_arg(&path_text(&set.root).ok()?);
    Some(format!(
        "unsafe-review context --root {root} --{} --changeset {}",
        set.scope.as_str(),
        set.digest
    ))
}
