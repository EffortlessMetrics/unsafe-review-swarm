//! Product crate smoke: disposable-repo CODEOWNERS resolution via core `routing` (not agent packets).

use std::fs;
use unsafe_review_core::routing::{
    OwnershipSource, load_ownership_catalog, resolve_path_review_ownership,
};

#[test]
fn ownership_disposable_repo_codeowners_resolution() -> Result<(), String> {
    let temp = std::env::temp_dir().join(format!(
        "unsafe-review-product-ownership-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&temp);
    fs::create_dir_all(temp.join(".github")).map_err(|err| err.to_string())?;
    fs::write(
        temp.join(".github/CODEOWNERS"),
        "src/** @product-owner\n",
    )
    .map_err(|err| err.to_string())?;

    let catalog = load_ownership_catalog(&temp)?;
    let resolved = resolve_path_review_ownership(&catalog, "src/lib.rs")?;
    assert_eq!(resolved.source, OwnershipSource::Codeowners);
    assert_eq!(resolved.owners[0].identity, "@product-owner");
    Ok(())
}