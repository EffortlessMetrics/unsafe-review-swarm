//! CLI crate smoke: proves the product shell can call review-ownership discovery via
//! `unsafe_review_core::routing` until a dedicated subcommand exists (issue #2320 PR 2).

use std::fs;
use unsafe_review_core::routing::{
    OwnershipSource, load_ownership_catalog, resolve_path_review_ownership,
};

#[test]
fn ownership_routing_core_surface_from_cli_crate() -> Result<(), String> {
    let root = std::env::temp_dir().join(format!(
        "unsafe-review-cli-ownership-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join(".github")).map_err(|err| err.to_string())?;
    fs::write(root.join(".github/CODEOWNERS"), "src/** @cli-owner\n")
        .map_err(|err| err.to_string())?;
    let catalog = load_ownership_catalog(&root)?;
    let resolved = resolve_path_review_ownership(&catalog, "src/main.rs")?;
    assert_eq!(resolved.source, OwnershipSource::Codeowners);
    assert_eq!(resolved.owners.len(), 1);
    assert_eq!(resolved.owners[0].identity, "@cli-owner");
    Ok(())
}
