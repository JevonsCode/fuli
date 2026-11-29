//! One loaded model: ONNX Runtime session (CPU only) + tokenizer + pooling.

use std::path::Path;
use std::sync::OnceLock;

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::{AutoDevicePolicy, GraphOptimizationLevel};
use ort::value::Tensor;
use tokenizers::Tokenizer;

use crate::manifest::{ModelManifest, Pooling};

pub type EmbedResult<T> = Result<T, String>;

/// ONNX Runtime allows one environment per process; it is created on the first model
/// load and kept (sessions, which hold the weights, are what gets unloaded).
fn environment() -> EmbedResult<&'static Environment> {
    static ENV: OnceLock<Result<Environment, String>> = OnceLock::new();
    ENV.get_or_init(|| {
        ort::init()
            .with_name("fuli-embed")
            .with_telemetry(false)
            .build()
            .map_err(|e| format!("onnx runtime: {e}"))
    })
    .as_ref()
    .map_err(Clone::clone)
}

pub struct LoadedModel {
    manifest: ModelManifest,
    session: Session,
    tokenizer: Tokenizer,
    inputs: Vec<(String, InputKind)>,
    output_index: usize,
}

/// What to feed each graph input, decided once at load time.
#[derive(Debug, Clone, PartialEq)]
enum InputKind {
    Ids,
    Mask,
    TokenType,
    Position,
    /// Decoder exports (Qwen3) take a KV cache; an empty one (past length 0) means
    /// "encode this text from scratch". Shape with batch = 1 and past = 0.
    EmptyPast(Vec<usize>),
}

fn input_kind(name: &str, shape: Option<&[i64]>) -> EmbedResult<InputKind> {
    Ok(match name {
        "input_ids" => InputKind::Ids,
        "attention_mask" => InputKind::Mask,
        "token_type_ids" => InputKind::TokenType,
        "position_ids" => InputKind::Position,
        n if n.starts_with("past_key_values") => {
            let shape = shape.ok_or_else(|| format!("{n}: no tensor shape"))?;
            let dims = shape
                .iter()
                .enumerate()
                .map(|(i, &d)| match i {
                    0 => Ok(1),
                    2 => Ok(0),
                    _ if d > 0 => Ok(d as usize),
                    _ => Err(format!("{n}: dynamic dim {i}")),
                })
                .collect::<EmbedResult<Vec<usize>>>()?;
            InputKind::EmptyPast(dims)
        }
        other => return Err(format!("unsupported model input {other}")),
    })
}

impl LoadedModel {
    /// Load from a folder holding the manifest's two files.
    pub fn load(manifest: &ModelManifest, dir: &Path) -> EmbedResult<Self> {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 4))
            .unwrap_or(2);
        let err = |e: &dyn std::fmt::Display| format!("load {}: {e}", manifest.id);
        // No execution providers are registered, so ONNX Runtime stays on the CPU
        // (no CoreML / DirectML auto-pick).
        let session = Session::builder(environment()?)
            .map_err(|e| err(&e))?
            // ort defaults new sessions to `MaxEfficiency`, which on macOS picks CoreML
            // (measured: Qwen3 then fails on its empty KV cache). Pin the CPU.
            .with_auto_device(AutoDevicePolicy::PreferCPU)
            .map_err(|e| err(&e))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| err(&e))?
            .with_intra_threads(threads)
            .map_err(|e| err(&e))?
            .with_inter_threads(1)
            .map_err(|e| err(&e))?
            .commit_from_file(dir.join(manifest.model_file.name))
            .map_err(|e| err(&e))?;
        let inputs = session
            .inputs()
            .iter()
            .map(|i| {
                let shape = i
                    .dtype()
                    .tensor_shape()
                    .map(|s| s.iter().copied().collect::<Vec<_>>());
                input_kind(i.name(), shape.as_deref()).map(|k| (i.name().to_string(), k))
            })
            .collect::<EmbedResult<Vec<_>>>()?;
        let output_index = session
            .outputs()
            .iter()
            .position(|o| o.name() == "last_hidden_state" || o.name() == "sentence_embedding")
            .unwrap_or(0);
        let mut tokenizer = Tokenizer::from_file(dir.join(manifest.tokenizer_file.name))
            .map_err(|e| format!("tokenizer {}: {e}", manifest.id))?;
        tokenizer
            .with_truncation(Some(tokenizers::TruncationParams {
                max_length: manifest.max_tokens,
                ..Default::default()
            }))
            .map_err(|e| format!("tokenizer truncation: {e}"))?;
        tokenizer.with_padding(None);
        Ok(Self {
            manifest: *manifest,
            session,
            tokenizer,
            inputs,
            output_index,
        })
    }

    pub fn manifest(&self) -> &ModelManifest {
        &self.manifest
    }

    /// Embed `prefix + text` as one L2-normalized vector.
    pub fn embed(&mut self, prefix: &str, text: &str) -> EmbedResult<Vec<f32>> {
        let input = format!("{prefix}{text}");
        let enc = self
            .tokenizer
            .encode(input.as_str(), true)
            .map_err(|e| format!("tokenize: {e}"))?;
        let ids: Vec<i64> = enc.get_ids().iter().map(|&v| i64::from(v)).collect();
        let n = ids.len();
        if n == 0 {
            return Err("empty input".into());
        }
        let mask: Vec<i64> = enc
            .get_attention_mask()
            .iter()
            .map(|&v| i64::from(v))
            .collect();
        let shape = [1usize, n];
        let mut inputs: Vec<(String, ort::value::DynValue)> = Vec::new();
        for (name, kind) in &self.inputs {
            let value = match kind {
                InputKind::EmptyPast(dims) => {
                    Tensor::from_array((dims.clone(), Vec::<f32>::new())).map(Tensor::into_dyn)
                }
                k => {
                    let data: Vec<i64> = match k {
                        InputKind::Ids => ids.clone(),
                        InputKind::Mask => mask.clone(),
                        InputKind::TokenType => vec![0; n],
                        _ => (0..n as i64).collect(),
                    };
                    Tensor::from_array((shape, data)).map(Tensor::into_dyn)
                }
            }
            .map_err(|e| e.to_string())?;
            inputs.push((name.clone(), value));
        }
        let outputs = self.session.run(inputs).map_err(|e| e.to_string())?;
        let (out_shape, data) = outputs[self.output_index]
            .try_extract_tensor::<f32>()
            .map_err(|e| e.to_string())?;
        let dims: Vec<i64> = out_shape.iter().copied().collect();
        let mut v = match dims.as_slice() {
            [1, d] => data[..*d as usize].to_vec(),
            [1, t, d] => {
                let (t, d) = (*t as usize, *d as usize);
                pool(self.manifest.pooling, data, t, d, &mask)
            }
            other => return Err(format!("unexpected output shape {other:?}")),
        };
        l2_normalize(&mut v);
        Ok(v)
    }
}

/// Pool `[tokens, dims]` row-major states into one vector.
pub fn pool(pooling: Pooling, data: &[f32], tokens: usize, dims: usize, mask: &[i64]) -> Vec<f32> {
    let row = |i: usize| &data[i * dims..(i + 1) * dims];
    match pooling {
        Pooling::Cls => row(0).to_vec(),
        Pooling::LastToken => {
            let last = mask.iter().rposition(|&m| m != 0).unwrap_or(tokens - 1);
            row(last.min(tokens - 1)).to_vec()
        }
        Pooling::Mean => {
            let mut sum = vec![0f32; dims];
            let mut count = 0f32;
            for i in 0..tokens {
                if mask.get(i).copied().unwrap_or(1) == 0 {
                    continue;
                }
                for (s, x) in sum.iter_mut().zip(row(i)) {
                    *s += x;
                }
                count += 1.0;
            }
            if count > 0.0 {
                for s in &mut sum {
                    *s /= count;
                }
            }
            sum
        }
    }
}

pub fn l2_normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in v {
            *x /= norm;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_are_mapped_and_kv_cache_starts_empty() {
        assert_eq!(input_kind("input_ids", None), Ok(InputKind::Ids));
        assert_eq!(
            input_kind("past_key_values.0.key", Some(&[-1, 8, -1, 128])),
            Ok(InputKind::EmptyPast(vec![1, 8, 0, 128]))
        );
        assert!(input_kind("past_key_values.0.key", Some(&[-1, -1, -1, 128])).is_err());
        assert!(input_kind("pixel_values", None).is_err());
    }

    #[test]
    fn pooling_picks_the_right_tokens() {
        // 3 tokens x 2 dims; last token is padding.
        let data = [1.0, 0.0, 3.0, 2.0, 9.0, 9.0];
        let mask = [1, 1, 0];
        assert_eq!(pool(Pooling::Cls, &data, 3, 2, &mask), vec![1.0, 0.0]);
        assert_eq!(pool(Pooling::Mean, &data, 3, 2, &mask), vec![2.0, 1.0]);
        assert_eq!(pool(Pooling::LastToken, &data, 3, 2, &mask), vec![3.0, 2.0]);
        let mut v = vec![3.0, 4.0];
        l2_normalize(&mut v);
        assert_eq!(v, vec![0.6, 0.8]);
    }
}
