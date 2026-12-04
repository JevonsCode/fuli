//! Which local embedding model this daemon searches with, and where its files live.
//!
//! The model is never loaded at start: the vector cache carries a `LocalEmbedder` that
//! loads on the first query or indexing pass and is dropped by the same 60 s idle tick
//! that clears cached vectors. Without model files (or without the `local-embed`
//! feature) search stays keyword-only, exactly as before.

use std::path::PathBuf;

use fuli_search::IdleUnloadVectorCache;
use fuli_store::{FuliStore, StoreResult};

/// Settings key holding the chosen model id (see `fuli_embed::REGISTRY`); unset = default.
pub const SETTING_EMBEDDING_MODEL: &str = "embedding_model";
/// Items embedded per maintenance pass, so one pass never holds the store for long.
pub const SYNC_BATCH: usize = 64;

/// Folders searched for `<model folder>/`, first match wins: `FULI_MODELS_DIR`, the data
/// folder's `models/`, then models bundled next to the executable (`../Resources/models`
/// in the macOS app, `models/` beside the binary elsewhere).
pub fn model_roots(store: &FuliStore) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = std::env::var_os("FULI_MODELS_DIR") {
        roots.push(PathBuf::from(dir));
    }
    if let Some(data) = store.db_path().and_then(|p| p.parent()) {
        roots.push(data.join("models"));
    }
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
    {
        roots.push(exe_dir.join("../Resources/models"));
        roots.push(exe_dir.join("models"));
    }
    roots
}

#[cfg(feature = "local-embed")]
pub fn build_vector_cache(store: &FuliStore) -> IdleUnloadVectorCache {
    let chosen = store.get_setting(SETTING_EMBEDDING_MODEL).ok().flatten();
    model_roots(store)
        .iter()
        .find_map(|root| fuli_embed::LocalEmbedder::discover(root, chosen.as_deref()))
        .map(|e| IdleUnloadVectorCache::with_embedder(Box::new(e)))
        .unwrap_or_default()
}

#[cfg(not(feature = "local-embed"))]
pub fn build_vector_cache(_store: &FuliStore) -> IdleUnloadVectorCache {
    IdleUnloadVectorCache::new()
}

/// Embed items that are new, edited, or stored under another model. Loads the model
/// only when something is actually waiting.
pub fn sync_pending(store: &FuliStore, cache: &IdleUnloadVectorCache) -> StoreResult<usize> {
    match cache.embedder() {
        Some(p) => fuli_search::sync_embeddings(store, p.as_ref(), SYNC_BATCH),
        None => Ok(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_model_files_search_stays_keyword_only() {
        let store = FuliStore::open_in_memory().unwrap();
        // A developer machine may have real models installed; this checks the empty case.
        if model_roots(&store).iter().any(|r| r.exists()) {
            return;
        }
        let cache = build_vector_cache(&store);
        assert!(cache.embedder().is_none());
        assert_eq!(cache.stats().embed_model, None);
        assert_eq!(sync_pending(&store, &cache).unwrap(), 0);
    }
}
