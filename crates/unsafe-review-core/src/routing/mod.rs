//! Read-only review routing helpers (human owner discovery, escalation evidence).

pub mod review_ownership;

pub use review_ownership::{
    EscalationState, OwnerKind, OwnerScope, OwnershipApplicability, OwnershipCatalog,
    OwnershipLimitation, OwnershipSource, ReviewOwner, ReviewOwnership, ReviewSubject,
    load_ownership_catalog, resolve_path_review_ownership,
};
