//! Local embedding models for FULI recall.
//!
//! - [`manifest`]: which models exist, their files, checksums, pooling, prefixes, license.
//! - [`onnx`]: run one model with ONNX Runtime on the CPU.
//! - [`lazy`]: [`LocalEmbedder`], the on-demand / idle-unload `EmbeddingProvider`.

pub mod lazy;
pub mod manifest;
pub mod onnx;

pub use lazy::{LocalEmbedder, model_dir, verify_files};
pub use manifest::{
    DEFAULT_MODEL_ID, GRANITE_97M_REF_FP32, ModelFile, ModelManifest, Pooling, REGISTRY, find_model,
};
