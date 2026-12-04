//! `LocalEmbedder`: an [`EmbeddingProvider`] that loads its model on the first embed and
//! drops it again after an idle period, so a resident process pays for the model only
//! while recall is actually happening.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use fuli_search::EmbeddingProvider;
use sha2::{Digest, Sha256};

use crate::manifest::{ModelFile, ModelManifest, find_model};
use crate::onnx::{EmbedResult, LoadedModel};

pub struct LocalEmbedder {
    manifest: ModelManifest,
    dir: PathBuf,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    model: Option<LoadedModel>,
    last_used: Option<Instant>,
    verified: bool,
    /// A load that failed is not retried in this process (avoids re-reading 100 MB per query).
    failed: Option<String>,
    warned: bool,
}

/// Folder a model lives in under the models root, e.g. `models/granite-embedding-97m-multilingual-r2_int8`.
pub fn model_dir(models_root: &Path, manifest: &ModelManifest) -> PathBuf {
    models_root.join(manifest.id.replace(['@', '/'], "_"))
}

fn file_ok(dir: &Path, f: &ModelFile) -> bool {
    std::fs::metadata(dir.join(f.name)).is_ok_and(|m| m.len() == f.bytes)
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Check both files against the manifest's sha256.
pub fn verify_files(manifest: &ModelManifest, dir: &Path) -> EmbedResult<()> {
    for f in [manifest.model_file, manifest.tokenizer_file] {
        let got = sha256_file(&dir.join(f.name)).map_err(|e| format!("{}: {e}", f.name))?;
        if got != f.sha256 {
            return Err(format!("{} checksum mismatch", f.name));
        }
    }
    Ok(())
}

impl LocalEmbedder {
    /// `dir` must hold the manifest's files with the right sizes; nothing is loaded yet.
    pub fn new(manifest: &ModelManifest, dir: impl Into<PathBuf>) -> Option<Self> {
        let dir = dir.into();
        (file_ok(&dir, &manifest.model_file) && file_ok(&dir, &manifest.tokenizer_file)).then(
            || Self {
                manifest: *manifest,
                dir,
                state: Mutex::default(),
            },
        )
    }

    /// The model `model_id` (or the default) if its files are installed under `models_root`.
    pub fn discover(models_root: &Path, model_id: Option<&str>) -> Option<Self> {
        let manifest = find_model(model_id.unwrap_or(crate::DEFAULT_MODEL_ID))?;
        Self::new(manifest, model_dir(models_root, manifest))
    }

    pub fn manifest(&self) -> &ModelManifest {
        &self.manifest
    }

    fn with_model(&self, prefix: &str, text: &str) -> Option<Vec<f32>> {
        let mut st = self.state.lock().ok()?;
        if st.failed.is_some() {
            return None;
        }
        if st.model.is_none() {
            let loaded = (if st.verified {
                Ok(())
            } else {
                verify_files(&self.manifest, &self.dir)
            })
            .and_then(|()| LoadedModel::load(&self.manifest, &self.dir));
            match loaded {
                Ok(m) => {
                    st.verified = true;
                    st.model = Some(m);
                }
                Err(e) => {
                    eprintln!("fuli-embed: {e}");
                    st.failed = Some(e);
                    return None;
                }
            }
        }
        st.last_used = Some(Instant::now());
        match st.model.as_mut()?.embed(prefix, text) {
            Ok(v) => Some(v),
            Err(e) => {
                // Keyword search still answers; report once per process.
                if !st.warned {
                    eprintln!("fuli-embed {}: {e}", self.manifest.id);
                    st.warned = true;
                }
                None
            }
        }
    }

    /// Why the model could not be used, if it failed to load.
    pub fn load_error(&self) -> Option<String> {
        self.state.lock().ok()?.failed.clone()
    }
}

impl EmbeddingProvider for LocalEmbedder {
    fn model_id(&self) -> &str {
        self.manifest.id
    }

    fn embed_query(&self, query: &str) -> Option<Vec<f32>> {
        self.with_model(self.manifest.query_prefix, query)
    }

    fn embed_document(&self, text: &str) -> Option<Vec<f32>> {
        self.with_model(self.manifest.document_prefix, text)
    }

    fn unload_if_idle(&self, ttl: Duration) -> bool {
        let Ok(mut st) = self.state.lock() else {
            return false;
        };
        if st.model.is_some() && st.last_used.is_none_or(|t| t.elapsed() >= ttl) {
            st.model = None;
            st.last_used = None;
            return true;
        }
        false
    }

    fn is_loaded(&self) -> bool {
        self.state.lock().is_ok_and(|s| s.model.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::GRANITE_97M;

    #[test]
    fn missing_or_wrong_size_files_mean_no_provider() {
        let root = std::env::temp_dir().join(format!("fuli-embed-{}", std::process::id()));
        let dir = model_dir(&root, &GRANITE_97M);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(LocalEmbedder::discover(&root, None).is_none());
        std::fs::write(dir.join(GRANITE_97M.model_file.name), b"short").unwrap();
        std::fs::write(dir.join(GRANITE_97M.tokenizer_file.name), b"short").unwrap();
        assert!(LocalEmbedder::discover(&root, None).is_none());
        assert!(verify_files(&GRANITE_97M, &dir).is_err());
        assert!(LocalEmbedder::discover(&root, Some("no-such-model")).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
