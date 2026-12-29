use std::fs;
use std::path::PathBuf;
use unsafe_review_core::{OwnershipSource, load_ownership_catalog, resolve_path_review_ownership};

#[test]
fn ownership_product_e2e_disposable_repo_agent_packet_path() -> Result<(), String> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let temp = std::env::temp_dir().join(format!(
        "unsafe-review-product-ownership-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&temp);
    fs::create_dir_all(temp.join(".github")).map_err(|err| err.to_string())?;
    fs::write(temp.join(".github/CODEOWNERS"), "agent/** @agent-routing\n")
        .map_err(|err| err.to_string())?;
    fs::create_dir_all(temp.join("agent/packets")).map_err(|err| err.to_string())?;
    fs::write(temp.join("agent/packets/stop.json"), "{}").map_err(|err| err.to_string())?;

    let catalog = load_ownership_catalog(&temp)?;
    let resolved = resolve_path_review_ownership(&catalog, "agent/packets/stop.json")?;
    assert_eq!(resolved.source, OwnershipSource::Codeowners);
    assert_eq!(resolved.owners[0].identity, "@agent-routing");

    // Workspace catalog remains loadable for integration smoke.
    let _workspace = load_ownership_catalog(&root)?;
    Ok(())
}
