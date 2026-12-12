//! Copyable command arguments shared by read-only local handoffs.
use std::path::Path;

pub(super) fn path_text(path: &Path) -> Result<String, String> {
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

pub(super) fn shell_arg(value: &str) -> String {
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
