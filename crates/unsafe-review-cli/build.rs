//! Bake build-time identities for latency receipts.
//!
//! The receipt needs the exact tool source commit and toolchain, but the CLI
//! must not shell out to git or rustc on every run. This script captures both
//! at build time into `UNSAFE_REVIEW_BUILD_COMMIT` and
//! `UNSAFE_REVIEW_BUILD_RUSTC`. Either falls back to `"unknown"` when the
//! information is unavailable (source distribution without `.git`, or an
//! unusual toolchain layout); the receipt records the fallback honestly
//! rather than failing the run.
//!
//! The git directory is resolved through `git rev-parse --absolute-git-dir`
//! rather than assumed at `<workspace>/.git`, so linked worktrees (whose
//! git dir lives under the main checkout) rebuild when their HEAD moves.

use std::path::{Path, PathBuf};
use std::process::Command;

fn watch(path: &Path) {
    println!("cargo:rerun-if-changed={}", path.display());
}

fn watch_head(git_dir: &Path, common_dir: &Path) {
    let head_path = git_dir.join("HEAD");
    watch(&head_path);
    let Ok(head) = std::fs::read_to_string(head_path) else {
        return;
    };
    let Some(branch) = head.trim().strip_prefix("ref: refs/heads/") else {
        return; // Detached HEAD stores the commit directly.
    };
    let loose = common_dir.join("refs/heads").join(branch);
    if loose.is_file() {
        watch(&loose);
    } else {
        // A commit on a packed branch creates a new loose ref without
        // changing either HEAD or packed-refs. Watch for its creation too.
        let packed = common_dir.join("packed-refs");
        if packed.is_file() {
            watch(&packed);
        }
        if let Some(parent) = loose.ancestors().find(|path| path.is_dir()) {
            watch(parent);
        }
    }
}

fn checkout_commit(manifest_dir: &Path) -> Option<String> {
    let output = Command::new("git")
        .args([
            "rev-parse",
            "--absolute-git-dir",
            "--git-common-dir",
            "HEAD",
        ])
        .current_dir(manifest_dir)
        .output()
        .ok()?;
    let stdout = std::str::from_utf8(&output.stdout).ok()?;
    let mut lines = stdout.lines();
    let git_dir = PathBuf::from(lines.next()?);
    // Git can return a relative common directory in a regular checkout
    // and an absolute one in a linked worktree.
    let common_dir = manifest_dir.join(lines.next()?).canonicalize().ok()?;
    watch_head(&git_dir, &common_dir);
    let sha = lines.next()?;
    (output.status.success()
        && matches!(sha.len(), 40 | 64)
        && sha.bytes().all(|b| b.is_ascii_hexdigit()))
    .then(|| sha.to_owned())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default();
    let commit = checkout_commit(Path::new(&manifest_dir)).unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=UNSAFE_REVIEW_BUILD_COMMIT={commit}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let version = Command::new(&rustc)
        .arg("--version")
        .output()
        .ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|line| line.starts_with("rustc "))
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=UNSAFE_REVIEW_BUILD_RUSTC={version}");
}
