//! Real-model A/B on the 37-item recall world: lexical vs each local model (hybrid).
//!
//! Needs the model files on disk, so it is `#[ignore]`d by default:
//! `FULI_AB_MODELS=/tmp/jvs-a-models cargo test -p fuli-embed --release --test embed_ab -- --ignored --nocapture`
//! Folder layout under `FULI_AB_MODELS`: `granite-97m/`, `e5-small/`, `qwen3-0.6b/`, each
//! with the manifest's model + tokenizer file (granite may also hold the fp32 `model.onnx`).

use std::path::PathBuf;
use std::time::Instant;

use fuli_embed::{
    GRANITE_97M_REF_FP32, LocalEmbedder, ModelManifest, manifest::GRANITE_97M,
    manifest::MULTILINGUAL_E5_SMALL, manifest::QWEN3_EMBEDDING_06B,
};
use fuli_search::{EmbeddingProvider, cosine_similarity};

#[path = "../../fuli-search/tests/support/recall_world.rs"]
mod recall_world;
use recall_world::{SuiteReport, World, print_reports, run_suite};

fn models_root() -> Option<PathBuf> {
    std::env::var_os("FULI_AB_MODELS").map(PathBuf::from)
}

fn embedder(m: &ModelManifest, sub: &str) -> Option<LocalEmbedder> {
    let e = LocalEmbedder::new(m, models_root()?.join(sub));
    if e.is_none() {
        eprintln!("skip {}: files missing under {sub}/", m.id);
    }
    e
}

#[test]
#[ignore = "needs local model files (FULI_AB_MODELS)"]
fn lexical_vs_local_models() {
    let mut reports: Vec<SuiteReport> = vec![run_suite("lexical", None)];
    for (m, sub) in [
        (&GRANITE_97M, "granite-97m"),
        (&MULTILINGUAL_E5_SMALL, "e5-small"),
        (&QWEN3_EMBEDDING_06B, "qwen3-0.6b"),
    ] {
        let Some(e) = embedder(m, sub) else { continue };
        let t = Instant::now();
        if e.embed_query("预热").is_none() {
            eprintln!("skip {}: {:?}", m.id, e.load_error());
            continue;
        }
        println!(
            "{}: load + first embed {:.0} ms",
            m.id,
            t.elapsed().as_secs_f64() * 1000.0
        );
        reports.push(run_suite(m.id, Some(&e)));
    }
    print_reports(&reports);
}

/// The shipped granite int8 file was quantized for x86 (AVX2). On this machine, compare
/// its vectors with the fp32 reference over every item and query of the eval world.
#[test]
#[ignore = "needs local model files (FULI_AB_MODELS)"]
fn granite_int8_matches_fp32_on_this_cpu() {
    let (Some(q8), Some(f32_ref)) = (
        embedder(&GRANITE_97M, "granite-97m"),
        embedder(&GRANITE_97M_REF_FP32, "granite-97m"),
    ) else {
        return;
    };
    let world = World::seed(false);
    let mut texts: Vec<String> = world
        .store
        .list_kb_items(None, None)
        .unwrap()
        .into_iter()
        .map(|i| format!("{}\n{}", i.title, i.body))
        .collect();
    texts.extend(recall_world::REGULAR_CASES.iter().map(|c| c.1.to_string()));
    texts.extend(
        recall_world::NO_SHARED_WORD_CASES
            .iter()
            .map(|c| c.1.to_string()),
    );

    let (mut t_q8, mut t_f32) = (0.0, 0.0);
    let mut sims = Vec::new();
    for t in &texts {
        let a0 = Instant::now();
        let a = q8.embed_document(t).unwrap();
        t_q8 += a0.elapsed().as_secs_f64();
        let b0 = Instant::now();
        let b = f32_ref.embed_document(t).unwrap();
        t_f32 += b0.elapsed().as_secs_f64();
        sims.push(cosine_similarity(&a, &b));
    }
    sims.sort_by(f64::total_cmp);
    let mean = sims.iter().sum::<f64>() / sims.len() as f64;
    let n = texts.len() as f64;
    println!(
        "granite int8 vs fp32 on {} ({} texts): cosine mean {mean:.4}, min {:.4}; \
         avg embed int8 {:.1} ms, fp32 {:.1} ms",
        std::env::consts::ARCH,
        texts.len(),
        sims[0],
        t_q8 * 1000.0 / n,
        t_f32 * 1000.0 / n,
    );
    assert!(mean > 0.95, "int8 drifted from fp32: mean cosine {mean:.4}");
    let fp32_report = run_suite("granite fp32", Some(&f32_ref));
    let q8_report = run_suite("granite int8", Some(&q8));
    print_reports(&[q8_report, fp32_report]);
}
