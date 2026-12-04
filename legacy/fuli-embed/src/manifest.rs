//! Registry of local embedding models FULI knows how to run.
//!
//! Each entry says where its files come from (with sha256), how to turn token states
//! into one vector (pooling), which text prefixes the model was trained with, and its
//! license. A model is used only when all its files are on disk and verified; switching
//! models re-embeds every item because vectors are stored per `model_id`.

/// How token states become one sentence vector. Output is always L2-normalized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pooling {
    /// First token (`[CLS]`).
    Cls,
    /// Mean of non-padding tokens.
    Mean,
    /// Last non-padding token (decoder models such as Qwen3-Embedding).
    LastToken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFile {
    /// File name inside the model's folder.
    pub name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelManifest {
    /// Stored with every vector (`kb_embeddings.model_id`).
    pub id: &'static str,
    pub display_name: &'static str,
    pub license: &'static str,
    /// Shown before download when the license has terms beyond a plain open license.
    pub license_note: &'static str,
    pub model_file: ModelFile,
    pub tokenizer_file: ModelFile,
    pub dims: usize,
    pub pooling: Pooling,
    pub query_prefix: &'static str,
    pub document_prefix: &'static str,
    pub max_tokens: usize,
}

impl ModelManifest {
    pub fn download_bytes(&self) -> u64 {
        self.model_file.bytes + self.tokenizer_file.bytes
    }
}

/// The model FULI uses when the user has not picked another one.
pub const DEFAULT_MODEL_ID: &str = GRANITE_97M.id;

pub const GRANITE_97M: ModelManifest = ModelManifest {
    id: "granite-embedding-97m-multilingual-r2@int8",
    display_name: "IBM Granite Embedding 97M multilingual r2",
    license: "Apache-2.0",
    license_note: "",
    model_file: ModelFile {
        name: "model_quint8_avx2.onnx",
        url: "https://huggingface.co/ibm-granite/granite-embedding-97m-multilingual-r2/resolve/835ad14087e140460703cf0fae09f97d469d65c2/onnx/model_quint8_avx2.onnx",
        sha256: "a6022dd8220ea6f6595562a1328ee216f4a94faa55362f2f4747c80f1e78772e",
        bytes: 98_247_878,
    },
    tokenizer_file: ModelFile {
        name: "tokenizer.json",
        url: "https://huggingface.co/ibm-granite/granite-embedding-97m-multilingual-r2/resolve/835ad14087e140460703cf0fae09f97d469d65c2/tokenizer.json",
        sha256: "4f2842d568e2724370aec203652a42ac783c7937f8347a1a2cc7506d71f1582f",
        bytes: 25_301_672,
    },
    dims: 384,
    pooling: Pooling::Cls,
    query_prefix: "",
    document_prefix: "",
    max_tokens: 512,
};

/// Full-precision granite (390 MB). Not offered by default; it is the reference the int8
/// file is checked against on each CPU architecture (`tests/embed_ab.rs`).
pub const GRANITE_97M_REF_FP32: ModelManifest = ModelManifest {
    id: "granite-embedding-97m-multilingual-r2@fp32",
    model_file: ModelFile {
        name: "model.onnx",
        url: "https://huggingface.co/ibm-granite/granite-embedding-97m-multilingual-r2/resolve/835ad14087e140460703cf0fae09f97d469d65c2/onnx/model.onnx",
        sha256: "68e592b160673d30250824c1116bc6ab33f70efb22b97c9e1d7ce1e69c1c9d70",
        bytes: 390_004_608,
    },
    ..GRANITE_97M
};

pub const MULTILINGUAL_E5_SMALL: ModelManifest = ModelManifest {
    id: "multilingual-e5-small@int8",
    display_name: "multilingual-e5-small",
    license: "MIT",
    license_note: "",
    model_file: ModelFile {
        name: "model_int8.onnx",
        url: "https://huggingface.co/Xenova/multilingual-e5-small/resolve/main/onnx/model_int8.onnx",
        sha256: "4d24e2bc01a447951524466ef533e52944bf48509e6552810bcee1a2711cb02c",
        bytes: 118_054_593,
    },
    tokenizer_file: ModelFile {
        name: "tokenizer.json",
        url: "https://huggingface.co/Xenova/multilingual-e5-small/resolve/main/tokenizer.json",
        sha256: "0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39",
        bytes: 17_082_730,
    },
    dims: 384,
    pooling: Pooling::Mean,
    query_prefix: "query: ",
    document_prefix: "passage: ",
    max_tokens: 512,
};

pub const QWEN3_EMBEDDING_06B: ModelManifest = ModelManifest {
    id: "qwen3-embedding-0.6b@int8",
    display_name: "Qwen3-Embedding-0.6B",
    license: "Apache-2.0",
    license_note: "",
    model_file: ModelFile {
        name: "model_int8.onnx",
        url: "https://huggingface.co/onnx-community/Qwen3-Embedding-0.6B-ONNX/resolve/main/onnx/model_int8.onnx",
        sha256: "6d0ea863f78b4a84afa3c7fcba1ec341572b5e28121aef77b7092b1dfdf679c7",
        bytes: 613_527_539,
    },
    tokenizer_file: ModelFile {
        name: "tokenizer.json",
        url: "https://huggingface.co/onnx-community/Qwen3-Embedding-0.6B-ONNX/resolve/main/tokenizer.json",
        sha256: "def76fb086971c7867b829c23a26261e38d9d74e02139253b38aeb9df8b4b50a",
        bytes: 11_423_705,
    },
    dims: 1024,
    pooling: Pooling::LastToken,
    query_prefix: "Instruct: Given a question, retrieve notes that answer it\nQuery:",
    document_prefix: "",
    max_tokens: 512,
};

/// Every model FULI can download and run. The first entry is the default.
pub const REGISTRY: &[ModelManifest] = &[GRANITE_97M, MULTILINGUAL_E5_SMALL, QWEN3_EMBEDDING_06B];

pub fn find_model(id: &str) -> Option<&'static ModelManifest> {
    REGISTRY.iter().find(|m| m.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_entries_are_complete_and_unique() {
        assert_eq!(REGISTRY[0].id, DEFAULT_MODEL_ID);
        let mut ids = std::collections::HashSet::new();
        for m in REGISTRY {
            assert!(ids.insert(m.id), "duplicate id {}", m.id);
            for f in [m.model_file, m.tokenizer_file] {
                assert!(f.url.starts_with("https://huggingface.co/"), "{}", f.url);
                assert!(f.url.ends_with(f.name), "{} vs {}", f.url, f.name);
                assert_eq!(f.sha256.len(), 64);
                assert!(f.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
                assert!(f.bytes > 0);
            }
            assert!(m.dims > 0 && m.max_tokens > 0);
            assert!(!m.license.is_empty());
        }
        assert_eq!(find_model("multilingual-e5-small@int8").unwrap().dims, 384);
        assert!(find_model("jina-embeddings-v3").is_none());
    }
}
