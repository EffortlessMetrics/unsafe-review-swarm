use std::path::{Path, PathBuf};

use tower_lsp_server::ls_types::Uri;

pub(super) fn uri_from_path(path: impl AsRef<Path>) -> Option<Uri> {
    let path = path.as_ref();
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    Uri::from_file_path(path)
}

pub(super) fn uri_to_path(uri: &Uri) -> Option<PathBuf> {
    uri.to_file_path().map(|path| path.to_path_buf())
}

/// Rewrites a client's `file:` URI to the spelling `uri_from_path` produces.
///
/// `Uri` equality is textual, but clients spell the same file differently
/// (`c%3A`, `C:`, unescaped punctuation). Every client document URI must pass
/// through here before it is used as a map key. URIs that do not name an
/// absolute local path are returned unchanged.
pub(super) fn canonical_document_uri(uri: Uri) -> Uri {
    local_document_path(&uri)
        .and_then(uri_from_path)
        .unwrap_or(uri)
}

pub(super) fn local_document_path(uri: &Uri) -> Option<PathBuf> {
    // File-path conversion can discard the authority on Unix, and the
    // query or fragment on every platform. Preserve those document keys.
    if !uri.scheme().as_str().eq_ignore_ascii_case("file")
        || uri
            .authority()
            .is_some_and(|authority| !authority.as_str().is_empty())
        || uri.query().is_some()
        || uri.fragment().is_some()
    {
        return None;
    }
    uri_to_path(uri).filter(|path| path.is_absolute())
}

#[cfg(test)]
mod tests {
    use super::{canonical_document_uri, uri_from_path, uri_to_path};
    use std::path::Path;

    #[test]
    fn uri_from_relative_path_round_trips_to_absolute_path() -> Result<(), String> {
        let relative = Path::new("Cargo.toml");
        let uri = uri_from_path(relative)
            .ok_or_else(|| "relative path should serialize to uri".to_string())?;
        let round_trip =
            uri_to_path(&uri).ok_or_else(|| "uri should convert back to file path".to_string())?;
        assert!(round_trip.is_absolute());
        assert!(round_trip.ends_with(relative));
        Ok(())
    }

    #[test]
    fn uri_from_absolute_path_preserves_path() -> Result<(), String> {
        let absolute = std::env::current_dir()
            .map_err(|error| format!("failed to resolve cwd for test fixture: {error}"))?
            .join("Cargo.toml");
        let uri = uri_from_path(&absolute)
            .ok_or_else(|| "absolute path should serialize to uri".to_string())?;
        let round_trip =
            uri_to_path(&uri).ok_or_else(|| "uri should convert back to file path".to_string())?;
        assert_eq!(round_trip, absolute);
        Ok(())
    }

    #[test]
    fn uri_to_path_decodes_percent_encoded_file_paths() -> Result<(), String> {
        let uri = "file:///workspace/unsafe-review-swarm/path%20with%20spaces.rs";
        let uri: tower_lsp_server::ls_types::Uri = uri
            .parse()
            .map_err(|error| format!("failed to parse test uri '{uri}': {error}"))?;
        let path = uri_to_path(&uri).ok_or_else(|| "file uri should map to path".to_string())?;
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("path with spaces.rs")
        );
        assert!(!path.to_string_lossy().contains("%20"));
        Ok(())
    }

    #[test]
    fn canonical_document_uri_preserves_remote_and_virtual_file_keys()
    -> Result<(), Box<dyn std::error::Error>> {
        let local = uri_from_path(std::env::current_dir()?.join("src/lib.rs")).ok_or("file URI")?;
        for spelling in [
            local
                .as_str()
                .replacen("file:///", "file://editor.example/", 1),
            format!("{}?revision=old", local.as_str()),
            format!("{}#preview", local.as_str()),
        ] {
            let other: tower_lsp_server::ls_types::Uri = spelling.parse()?;
            if other == local || canonical_document_uri(other.clone()) != other {
                return Err(format!("file URI lost its identity: {spelling}").into());
            }
        }
        Ok(())
    }

    #[test]
    fn canonical_document_uri_converges_file_spellings_only()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::current_dir()?.join("a@b +c.rs");
        let canonical = uri_from_path(&path).ok_or("path should serialize to uri")?;
        if canonical_document_uri(canonical.clone()) != canonical {
            return Err("a canonical file URI must remain unchanged".into());
        }
        let unescaped = canonical.as_str().replace("%40", "@").replace("%2B", "+");
        if unescaped == canonical.as_str() {
            return Err("the alternate spelling must differ from the canonical URI".into());
        }
        if canonical_document_uri(unescaped.parse()?) != canonical {
            return Err("equivalent file URI spellings must share a key".into());
        }

        // A different file, another scheme, and a URI with no absolute local
        // path must not be folded into this file's key.
        let sibling = canonical.as_str().replace("%2Bc", "%2Bd").parse()?;
        if canonical_document_uri(sibling) == canonical {
            return Err("different files must have distinct document keys".into());
        }
        for other in ["untitled:Untitled-1", "git:/repo/src/lib.rs", "file:"] {
            let other: tower_lsp_server::ls_types::Uri = other.parse()?;
            if canonical_document_uri(other.clone()) != other {
                return Err("other schemes and relative URIs must keep their identity".into());
            }
        }
        Ok(())
    }
}
