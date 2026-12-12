//! Git may run a configured clean or process driver while checking a
//! tracked file, even for a name-only diff. Keep those programs out of
//! local review. Built-in text and line-ending conversion stays enabled.
use super::{git_command, git_listing};
use std::collections::BTreeSet;
use std::path::Path;

/// Command-local configuration for one working comparison. Read key names
/// only, once for the name, count and optional binary queries combined.
pub(super) fn driver_overrides(root: &Path) -> Result<Vec<String>, String> {
    let keys = git_listing(
        git_command(root).args(["config", "--null", "--name-only", "--list"]),
        "read Git filter names",
    )?;
    let mut drivers = BTreeSet::new();
    for key in keys.split(|&byte| byte == 0) {
        if !key.starts_with(b"filter.") {
            continue;
        }
        let key =
            std::str::from_utf8(key).map_err(|err| format!("non-UTF-8 Git filter name: {err}"))?;
        // Split from the right. The case-sensitive driver name can contain dots.
        if let Some((driver, "clean" | "process" | "required")) = key.rsplit_once('.') {
            if driver.len() <= "filter.".len() || driver.contains(['=', '\n', '\r']) {
                return Err("cannot isolate Git filter with an unsupported name".into());
            }
            drivers.insert(driver);
        }
    }
    let mut overrides = Vec::with_capacity(drivers.len() * 6);
    for driver in drivers {
        for setting in ["clean=", "process=", "required=false"] {
            overrides.push("-c".into());
            overrides.push(format!("{driver}.{setting}"));
        }
    }
    Ok(overrides)
}
