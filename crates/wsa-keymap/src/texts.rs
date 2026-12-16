// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The language of the overlay's texts (`WN::Text` in the C++, whose strings were the process's). The
//! app installs its catalog once at start-up with [`set_catalog`]; until then the editor is English.

use std::sync::{Arc, PoisonError, RwLock};
use wsa_lang::{Catalog, English};

/// Gives the catalog of the interface language in use.
pub type CatalogSource = fn() -> Arc<Catalog<'static>>;

static SOURCE: RwLock<Option<CatalogSource>> = RwLock::new(None);

/// Installs the interface language's catalog, asked each time the editor opens (`None`: English).
pub fn set_catalog(source: Option<CatalogSource>) {
    *SOURCE.write().unwrap_or_else(PoisonError::into_inner) = source;
}

pub(crate) fn catalog() -> Arc<Catalog<'static>> {
    let source = *SOURCE.read().unwrap_or_else(PoisonError::into_inner);
    source.map_or_else(
        || Arc::new(Catalog::english_only(English::builtin())),
        |catalog| catalog(),
    )
}
