//! Settings › 检索模型: list, download, delete and switch local embedding models.
//!
//! Downloads run on a background thread: each file goes to `<name>.part` (resumed with an
//! HTTP `Range` request), is checked against the manifest's sha256, then renamed into
//! place, so a model folder never holds a half-written or tampered file. Switching sets
//! `embedding_model`, swaps the provider in the shared vector cache (dropping vectors of
//! the old model) and re-embeds every item on a second database connection, reporting
//! progress. Items stored under another `model_id` are what `items_needing_embedding`
//! returns, so the switch itself is the re-embedding mark.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fuli_embed::{
    DEFAULT_MODEL_ID, LocalEmbedder, ModelFile, ModelManifest, REGISTRY, find_model, model_dir,
};
use fuli_search::{EmbeddingProvider, IdleUnloadVectorCache, sync_embeddings};
use fuli_store::{FuliStore, StoreError, StoreResult};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::embedding::{SETTING_EMBEDDING_MODEL, model_roots};

/// Items re-embedded per pass on the background thread.
const REEMBED_BATCH: usize = 16;

// ---------------------------------------------------------------- plain-language notes

/// (适合谁, 一句话说明) for the model card.
fn plain_notes(id: &str) -> (&'static str, &'static str) {
    match id {
        "granite-embedding-97m-multilingual-r2@int8" => {
            ("大多数人", "默认模型。中文、英文都好用，体积小，查得快。")
        }
        "multilingual-e5-small@int8" => (
            "想换个口味对比效果的人",
            "老牌多语言模型，大小和默认差不多。",
        ),
        "qwen3-embedding-0.6b@int8" => (
            "知识很多、电脑内存充足的人",
            "更准，尤其是长问题和中文；但要 600 多 MB，每次查也慢一些。",
        ),
        _ => ("", ""),
    }
}

/// Gemma-licensed (or any model with extra terms) needs an explicit "我同意".
pub fn needs_consent(m: &ModelManifest) -> bool {
    !m.license_note.is_empty() || m.license.to_ascii_lowercase().contains("gemma")
}

fn plain_license(m: &ModelManifest) -> String {
    match m.license {
        "Apache-2.0" | "MIT" => format!("{}，可以自由使用", m.license),
        other if needs_consent(m) => format!("{other}，下载前需要你同意它的使用条款"),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------- download jobs

#[derive(Debug, Clone, PartialEq)]
pub enum JobState {
    Running,
    Done,
    Failed(String),
    Cancelled,
}

pub struct Job {
    pub done: AtomicU64,
    pub total: u64,
    pub cancel: AtomicBool,
    pub state: Mutex<JobState>,
}

impl Job {
    pub fn new(total: u64) -> Self {
        Self {
            done: AtomicU64::new(0),
            total,
            cancel: AtomicBool::new(false),
            state: Mutex::new(JobState::Running),
        }
    }

    fn state(&self) -> JobState {
        self.state
            .lock()
            .map(|s| s.clone())
            .unwrap_or(JobState::Running)
    }

    fn json(&self) -> Value {
        let (state, error) = match self.state() {
            JobState::Running => ("running", None),
            JobState::Done => ("done", None),
            JobState::Failed(e) => ("failed", Some(e)),
            JobState::Cancelled => ("cancelled", None),
        };
        json!({
            "state": state,
            "done": self.done.load(Ordering::Relaxed),
            "total": self.total,
            "error": error,
        })
    }
}

static JOBS: Mutex<Option<HashMap<String, Arc<Job>>>> = Mutex::new(None);

fn job(id: &str) -> Option<Arc<Job>> {
    JOBS.lock().ok()?.as_ref()?.get(id).cloned()
}

#[derive(Debug, PartialEq)]
pub enum DownloadError {
    Cancelled,
    Failed(String),
}

impl From<std::io::Error> for DownloadError {
    fn from(e: std::io::Error) -> Self {
        DownloadError::Failed(format!("写文件出错：{e}"))
    }
}

fn http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into()
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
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

/// Fetch one file into `dir`, resuming `<name>.part`. Verified before the rename.
fn download_file(
    agent: &ureq::Agent,
    dir: &Path,
    f: &ModelFile,
    job: &Job,
    base_done: u64,
) -> Result<(), DownloadError> {
    let target = dir.join(f.name);
    if fs::metadata(&target).is_ok_and(|m| m.len() == f.bytes) {
        job.done.store(base_done + f.bytes, Ordering::Relaxed);
        return Ok(());
    }
    let part = dir.join(format!("{}.part", f.name));
    let mut have = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if have > f.bytes {
        fs::remove_file(&part)?;
        have = 0;
    }
    if have < f.bytes {
        let mut req = agent.get(f.url);
        if have > 0 {
            req = req.header("Range", format!("bytes={have}-"));
        }
        let resp = req
            .call()
            .map_err(|e| DownloadError::Failed(format!("连不上下载地址：{e}")))?;
        let status = resp.status().as_u16();
        let mut out = match status {
            206 => OpenOptions::new().append(true).open(&part)?,
            200 => {
                have = 0;
                fs::File::create(&part)?
            }
            416 if have == f.bytes => OpenOptions::new().append(true).open(&part)?,
            _ => return Err(DownloadError::Failed(format!("下载地址返回 {status}"))),
        };
        let mut reader = resp.into_body().into_reader();
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            if job.cancel.load(Ordering::Relaxed) {
                out.flush()?;
                return Err(DownloadError::Cancelled);
            }
            let n = reader
                .read(&mut buf)
                .map_err(|e| DownloadError::Failed(format!("下载中断：{e}")))?;
            if n == 0 {
                break;
            }
            have += n as u64;
            if have > f.bytes {
                drop(out);
                let _ = fs::remove_file(&part);
                return Err(DownloadError::Failed(format!("{} 比预期的大", f.name)));
            }
            out.write_all(&buf[..n])?;
            job.done.store(base_done + have, Ordering::Relaxed);
        }
        out.flush()?;
        out.sync_all()?;
    }
    if have != f.bytes {
        return Err(DownloadError::Failed(format!(
            "{} 没下完，可以再点一次继续",
            f.name
        )));
    }
    if sha256_file(&part)? != f.sha256 {
        let _ = fs::remove_file(&part);
        return Err(DownloadError::Failed(format!(
            "{} 校验没通过，已删除，请重新下载",
            f.name
        )));
    }
    fs::rename(&part, &target)?;
    Ok(())
}

/// Download every file of `m` into `dir`. Safe to call again after a failure or cancel.
pub fn download_model(dir: &Path, m: &ModelManifest, job: &Job) -> Result<(), DownloadError> {
    fs::create_dir_all(dir)?;
    let agent = http_agent();
    let mut base = 0;
    for f in [m.model_file, m.tokenizer_file] {
        download_file(&agent, dir, &f, job, base)?;
        base += f.bytes;
    }
    job.done.store(job.total, Ordering::Relaxed);
    Ok(())
}

fn data_models_root(store: &FuliStore) -> StoreResult<PathBuf> {
    store
        .db_path()
        .and_then(|p| p.parent())
        .map(|d| d.join("models"))
        .ok_or_else(|| StoreError::InvalidInput("没有数据目录，不能下载模型".into()))
}

fn spawn_download(dir: PathBuf, m: &'static ModelManifest) -> Arc<Job> {
    let j = Arc::new(Job::new(m.download_bytes()));
    if let Ok(mut jobs) = JOBS.lock() {
        jobs.get_or_insert_with(HashMap::new)
            .insert(m.id.to_string(), j.clone());
    }
    let worker = j.clone();
    std::thread::Builder::new()
        .name("fuli-model-download".into())
        .spawn(move || {
            let result = download_model(&dir, m, &worker);
            if let Ok(mut s) = worker.state.lock() {
                *s = match result {
                    Ok(()) => JobState::Done,
                    Err(DownloadError::Cancelled) => JobState::Cancelled,
                    Err(DownloadError::Failed(e)) => JobState::Failed(e),
                };
            }
        })
        .ok();
    j
}

// ---------------------------------------------------------------- re-embedding

pub struct Reembed {
    pub model: String,
    pub done: AtomicUsize,
    pub total: AtomicUsize,
    pub finished: AtomicBool,
    pub cancel: AtomicBool,
    /// The cache was told to reload once after finishing.
    acknowledged: AtomicBool,
}

static REEMBED: Mutex<Option<Arc<Reembed>>> = Mutex::new(None);

fn count(store: &FuliStore, sql: &str, model: &str) -> StoreResult<usize> {
    let n: i64 = if sql.contains("?1") {
        store.connection().query_row(sql, [model], |r| r.get(0))?
    } else {
        store.connection().query_row(sql, [], |r| r.get(0))?
    };
    Ok(n.max(0) as usize)
}

/// (items still waiting for `model`, all active items).
pub fn embedding_progress(store: &FuliStore, model: &str) -> StoreResult<(usize, usize)> {
    let pending = count(
        store,
        "SELECT COUNT(*) FROM kb_items i LEFT JOIN kb_embeddings e ON e.item_id = i.id
         WHERE i.status != 'deprecated'
           AND (e.item_id IS NULL OR e.model_id != ?1 OR e.updated_at < i.updated_at)",
        model,
    )?;
    let total = count(
        store,
        "SELECT COUNT(*) FROM kb_items WHERE status != 'deprecated'",
        model,
    )?;
    Ok((pending, total))
}

/// Re-embed everything for `provider` on its own connection to `db`.
pub fn run_reembed(db: &Path, provider: &dyn EmbeddingProvider, r: &Reembed) -> StoreResult<()> {
    let store = FuliStore::open_path(db)?;
    loop {
        let (pending, total) = embedding_progress(&store, provider.model_id())?;
        r.total.store(total, Ordering::Relaxed);
        r.done.store(total - pending.min(total), Ordering::Relaxed);
        if pending == 0 || r.cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        // Nothing written means the model cannot embed right now; stop instead of spinning.
        if sync_embeddings(&store, provider, REEMBED_BATCH)? == 0 {
            return Ok(());
        }
    }
}

fn start_reembed(store: &FuliStore, provider: Arc<dyn EmbeddingProvider>) -> StoreResult<()> {
    let model = provider.model_id().to_string();
    let (pending, total) = embedding_progress(store, &model)?;
    let r = Arc::new(Reembed {
        model,
        done: AtomicUsize::new(total - pending.min(total)),
        total: AtomicUsize::new(total),
        finished: AtomicBool::new(pending == 0),
        cancel: AtomicBool::new(false),
        acknowledged: AtomicBool::new(false),
    });
    if let Ok(mut slot) = REEMBED.lock()
        && let Some(old) = slot.replace(r.clone())
    {
        old.cancel.store(true, Ordering::Relaxed);
    }
    let Some(db) = store.db_path().map(Path::to_path_buf) else {
        // In-memory store: the daemon's own maintenance tick embeds instead.
        r.finished.store(true, Ordering::Relaxed);
        return Ok(());
    };
    if pending == 0 {
        return Ok(());
    }
    std::thread::Builder::new()
        .name("fuli-reembed".into())
        .spawn(move || {
            if let Err(e) = run_reembed(&db, provider.as_ref(), &r) {
                eprintln!("fuli-context: re-embedding stopped: {e}");
            }
            r.finished.store(true, Ordering::Relaxed);
        })
        .map_err(|e| StoreError::InvalidInput(format!("启动重新整理失败：{e}")))?;
    Ok(())
}

fn reembed_json(cache: &IdleUnloadVectorCache) -> Value {
    let Some(r) = REEMBED.lock().ok().and_then(|s| s.clone()) else {
        return Value::Null;
    };
    let finished = r.finished.load(Ordering::Relaxed);
    if finished && !r.acknowledged.swap(true, Ordering::Relaxed) {
        // New vectors are in the database now; let the next search load them.
        cache.invalidate();
    }
    json!({
        "model": r.model,
        "done": r.done.load(Ordering::Relaxed),
        "total": r.total.load(Ordering::Relaxed),
        "running": !finished,
    })
}

/// Make `provider` the active model: remember it, swap it into the cache, re-embed.
pub fn activate(
    store: &FuliStore,
    cache: &IdleUnloadVectorCache,
    provider: Box<dyn EmbeddingProvider>,
) -> StoreResult<()> {
    store.set_setting(SETTING_EMBEDDING_MODEL, provider.model_id())?;
    cache.set_embedder(Some(provider));
    match cache.embedder() {
        Some(p) => start_reembed(store, p),
        None => Ok(()),
    }
}

// ---------------------------------------------------------------- listing

fn installed_dir(store: &FuliStore, m: &ModelManifest) -> Option<PathBuf> {
    model_roots(store)
        .iter()
        .map(|root| model_dir(root, m))
        .find(|dir| LocalEmbedder::new(m, dir).is_some())
}

fn chosen_model(store: &FuliStore) -> String {
    store
        .get_setting(SETTING_EMBEDDING_MODEL)
        .ok()
        .flatten()
        .unwrap_or_else(|| DEFAULT_MODEL_ID.to_string())
}

fn list(store: &FuliStore, cache: &IdleUnloadVectorCache) -> StoreResult<Value> {
    let active = cache.embedder().map(|e| e.model_id().to_string());
    let chosen = chosen_model(store);
    let data_root = data_models_root(store).ok();
    let models: Vec<Value> = REGISTRY
        .iter()
        .map(|m| {
            let dir = installed_dir(store, m);
            let (fit, note) = plain_notes(m.id);
            json!({
                "id": m.id,
                "name": m.display_name,
                "bytes": m.download_bytes(),
                "license": m.license,
                "license_plain": plain_license(m),
                "license_note": m.license_note,
                "needs_consent": needs_consent(m),
                "fit_for": fit,
                "note": note,
                "is_default": m.id == DEFAULT_MODEL_ID,
                "installed": dir.is_some(),
                // Only models in FULI's own data folder can be deleted from here.
                "deletable": dir.as_ref().zip(data_root.as_ref()).is_some_and(|(d, r)| d.starts_with(r)),
                "current": active.as_deref() == Some(m.id),
                "chosen": chosen == m.id,
                "download": job(m.id).map(|j| j.json()),
            })
        })
        .collect();
    Ok(json!({
        "models": models,
        "active": active,
        "reembed": reembed_json(cache),
    }))
}

fn manifest_from(payload: &Value) -> StoreResult<&'static ModelManifest> {
    let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
    find_model(id).ok_or_else(|| StoreError::InvalidInput("没有这个模型".into()))
}

pub fn handle(
    store: &FuliStore,
    cache: &IdleUnloadVectorCache,
    action: &str,
    payload: &Value,
) -> Option<StoreResult<Value>> {
    let result = match action {
        "embedding_models" => list(store, cache),
        "embedding_model_download" => (|| {
            let m = manifest_from(payload)?;
            if needs_consent(m)
                && payload.get("agree_license").and_then(Value::as_bool) != Some(true)
            {
                return Err(StoreError::InvalidInput(
                    "这个模型要先同意它的使用条款".into(),
                ));
            }
            if job(m.id).is_some_and(|j| j.state() == JobState::Running) {
                return list(store, cache);
            }
            let dir = model_dir(&data_models_root(store)?, m);
            spawn_download(dir, m);
            list(store, cache)
        })(),
        "embedding_model_cancel" => (|| {
            let m = manifest_from(payload)?;
            if let Some(j) = job(m.id) {
                j.cancel.store(true, Ordering::Relaxed);
            }
            list(store, cache)
        })(),
        "embedding_model_delete" => (|| {
            let m = manifest_from(payload)?;
            if cache.embedder().is_some_and(|e| e.model_id() == m.id) {
                return Err(StoreError::InvalidInput(
                    "正在用这个模型，先换成别的再删".into(),
                ));
            }
            if let Some(j) = job(m.id) {
                j.cancel.store(true, Ordering::Relaxed);
            }
            let dir = model_dir(&data_models_root(store)?, m);
            if dir.exists() {
                fs::remove_dir_all(&dir)?;
            }
            if let Ok(mut jobs) = JOBS.lock()
                && let Some(map) = jobs.as_mut()
            {
                map.remove(m.id);
            }
            list(store, cache)
        })(),
        "embedding_model_use" => (|| {
            let m = manifest_from(payload)?;
            let dir = installed_dir(store, m)
                .ok_or_else(|| StoreError::InvalidInput("这个模型还没下载".into()))?;
            let embedder = LocalEmbedder::new(m, &dir)
                .ok_or_else(|| StoreError::InvalidInput("模型文件不完整，请重新下载".into()))?;
            activate(store, cache, Box::new(embedder))?;
            list(store, cache)
        })(),
        _ => return None,
    };
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::net::TcpListener;

    /// Serves `/model.onnx` and `/tokenizer.json`, honoring `Range: bytes=N-`.
    fn fixture_server(
        model: Vec<u8>,
        tok: Vec<u8>,
    ) -> (String, Arc<AtomicUsize>, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let (h, rg) = (hits.clone(), ranges.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                h.fetch_add(1, Ordering::SeqCst);
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut range_from = None;
                let mut request = String::new();
                let _ = reader.read_line(&mut request);
                let body = if request.contains("/tokenizer.json") {
                    &tok
                } else {
                    &model
                };
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("range: bytes=") {
                        rg.lock().unwrap().push(v.trim().to_string());
                        range_from = v.trim().trim_end_matches('-').parse::<usize>().ok();
                    }
                }
                let (status, slice) = match range_from {
                    Some(from) if from < body.len() => ("206 Partial Content", &body[from..]),
                    Some(_) => ("416 Range Not Satisfiable", &body[0..0]),
                    None => ("200 OK", &body[..]),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    slice.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(slice);
            }
        });
        (format!("http://{addr}"), hits, ranges)
    }

    fn sha_hex(b: &[u8]) -> String {
        Sha256::digest(b)
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect()
    }

    fn leak(s: String) -> &'static str {
        Box::leak(s.into_boxed_str())
    }

    fn manifest(base: &str, model: &[u8], tok: &[u8], model_sha: Option<String>) -> ModelManifest {
        let file = |name: &'static str, body: &[u8], sha: String| ModelFile {
            name,
            url: leak(format!("{base}/{name}")),
            sha256: leak(sha),
            bytes: body.len() as u64,
        };
        ModelManifest {
            id: "test-model@int8",
            model_file: file(
                "model.onnx",
                model,
                model_sha.unwrap_or_else(|| sha_hex(model)),
            ),
            tokenizer_file: file("tokenizer.json", tok, sha_hex(tok)),
            ..fuli_embed::manifest::GRANITE_97M
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fuli-models-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn download_resumes_verifies_and_renames() {
        let body: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
        let (base, _, ranges) = fixture_server(body.clone(), body[..1000].to_vec());
        let m = manifest(&base, &body, &body[..1000], None);
        let dir = temp_dir("resume");
        // A previous attempt stopped half way.
        fs::write(dir.join("model.onnx.part"), &body[..300_000]).unwrap();
        let job = Job::new(m.download_bytes());
        download_model(&dir, &m, &job).unwrap();
        assert_eq!(fs::read(dir.join("model.onnx")).unwrap(), body);
        assert_eq!(fs::read(dir.join("tokenizer.json")).unwrap(), &body[..1000]);
        assert!(!dir.join("model.onnx.part").exists());
        assert_eq!(ranges.lock().unwrap().as_slice(), ["300000-"]);
        assert_eq!(job.done.load(Ordering::Relaxed), job.total);
        // Installed now: the embedder accepts the folder (sizes match).
        assert!(LocalEmbedder::new(&m, &dir).is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn checksum_mismatch_is_rejected_and_nothing_is_installed() {
        let body = b"not the model you are looking for".to_vec();
        let (base, _, _) = fixture_server(body.clone(), b"tok".to_vec());
        let m = manifest(&base, &body, b"tok", Some("0".repeat(64)));
        let dir = temp_dir("sha");
        let job = Job::new(m.download_bytes());
        let err = download_model(&dir, &m, &job).unwrap_err();
        assert!(
            matches!(&err, DownloadError::Failed(e) if e.contains("校验没通过")),
            "{err:?}"
        );
        assert!(!dir.join("model.onnx").exists());
        assert!(!dir.join("model.onnx.part").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_keeps_the_partial_file_for_later() {
        let body = vec![7u8; 600_000];
        let (base, _, _) = fixture_server(body.clone(), b"tok".to_vec());
        let m = manifest(&base, &body, b"tok", None);
        let dir = temp_dir("cancel");
        let job = Job::new(m.download_bytes());
        job.cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            download_model(&dir, &m, &job),
            Err(DownloadError::Cancelled)
        );
        assert!(!dir.join("model.onnx").exists());
        assert!(dir.join("model.onnx.part").exists());
        let job = Job::new(m.download_bytes());
        download_model(&dir, &m, &job).unwrap();
        assert_eq!(fs::read(dir.join("model.onnx")).unwrap(), body);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gemma_style_licenses_need_consent() {
        let mut m = fuli_embed::manifest::GRANITE_97M;
        assert!(!needs_consent(&m));
        m.license = "Gemma Terms of Use";
        assert!(needs_consent(&m));
        assert!(plain_license(&m).contains("同意"));
        let mut n = fuli_embed::manifest::GRANITE_97M;
        n.license_note = "额外条款";
        assert!(needs_consent(&n));
    }

    struct Fake(&'static str);
    impl EmbeddingProvider for Fake {
        fn model_id(&self) -> &str {
            self.0
        }
        fn embed_query(&self, q: &str) -> Option<Vec<f32>> {
            Some(vec![q.len() as f32, 1.0])
        }
    }

    #[test]
    fn switching_marks_every_item_for_re_embedding_and_reports_progress() {
        use fuli_domain::{KbItemStatus, KbItemType};
        let dir = temp_dir("switch");
        let db = dir.join("fuli.db");
        let store = FuliStore::open_path(&db).unwrap();
        let agent = store.create_agent("测试", "", "zh-CN", "").unwrap();
        let kb = store.primary_kb_for_agent(&agent.id).unwrap().unwrap();
        for i in 0..40 {
            store
                .upsert_kb_item(fuli_store::UpsertKbItemInput {
                    id: None,
                    kb_id: kb.id.clone(),
                    stable_key: None,
                    item_type: KbItemType::Fact,
                    status: KbItemStatus::Confirmed,
                    lang: "zh-CN".into(),
                    translation_of_id: None,
                    title: format!("第 {i} 条"),
                    body: "备份每天一次".into(),
                    context_summary: String::new(),
                    aliases: vec![],
                    evidence: json!({}),
                    change_reason: "seed".into(),
                    changed_by: "test".into(),
                })
                .unwrap();
        }
        let cache = IdleUnloadVectorCache::with_embedder(Box::new(Fake("old-model")));
        assert_eq!(
            sync_embeddings(&store, &Fake("old-model"), 100).unwrap(),
            40
        );
        assert_eq!(embedding_progress(&store, "old-model").unwrap(), (0, 40));
        // Every vector belongs to the old model, so all 40 wait for the new one.
        assert_eq!(embedding_progress(&store, "new-model").unwrap(), (40, 40));

        activate(&store, &cache, Box::new(Fake("new-model"))).unwrap();
        assert_eq!(
            store
                .get_setting(SETTING_EMBEDDING_MODEL)
                .unwrap()
                .as_deref(),
            Some("new-model")
        );
        assert_eq!(cache.stats().embed_model.as_deref(), Some("new-model"));
        let mut status = Value::Null;
        for _ in 0..200 {
            status = list(&store, &cache).unwrap()["reembed"].clone();
            if status["running"] == json!(false) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(status["model"], "new-model");
        assert_eq!(status["running"], json!(false));
        assert_eq!(
            (status["done"].as_u64(), status["total"].as_u64()),
            (Some(40), Some(40))
        );
        assert_eq!(embedding_progress(&store, "new-model").unwrap(), (0, 40));
        drop(store);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn actions_list_and_guard_downloads() {
        let store = FuliStore::open_in_memory().unwrap();
        let cache = IdleUnloadVectorCache::new();
        let v = handle(&store, &cache, "embedding_models", &json!({}))
            .unwrap()
            .unwrap();
        let models = v["models"].as_array().unwrap();
        assert_eq!(models.len(), REGISTRY.len());
        assert!(
            models
                .iter()
                .all(|m| m["note"].as_str().is_some_and(|s| !s.is_empty()))
        );
        assert_eq!(models[0]["is_default"], json!(true));
        // Unknown model, and no data folder for an in-memory store.
        assert!(
            handle(
                &store,
                &cache,
                "embedding_model_download",
                &json!({"id": "nope"})
            )
            .unwrap()
            .is_err()
        );
        let err = handle(
            &store,
            &cache,
            "embedding_model_download",
            &json!({"id": DEFAULT_MODEL_ID}),
        )
        .unwrap()
        .unwrap_err();
        assert!(err.to_string().contains("数据目录"));
        assert!(
            handle(
                &store,
                &cache,
                "embedding_model_use",
                &json!({"id": "nope"})
            )
            .unwrap()
            .is_err()
        );
        assert!(handle(&store, &cache, "something_else", &json!({})).is_none());
    }
}
