//! Daemon-shaped memory check: the store, the shared vector cache with the local model,
//! one indexing pass + one hybrid search, then the daemon's 60 s idle unload (checked on
//! the same 15 s tick). Reports macOS phys_footprint and runs `footprint` at each stage.
//!
//! `cargo run -p fuli-embed --release --example daemon_memprobe -- <copy of fuli.db> <models root>`
//! It writes vectors into the database, so pass a copy, e.g.
//! `sqlite3 'file:fuli.db?mode=ro' ".backup /tmp/probe.db"`.

use std::time::{Duration, Instant};

use fuli_embed::LocalEmbedder;
use fuli_search::{
    IdleUnloadVectorCache, SearchOptions, search_knowledge_with_cache, sync_embeddings,
};
use fuli_store::FuliStore;

#[cfg(target_os = "macos")]
fn mem() -> (f64, f64) {
    unsafe {
        let mut info: libc::rusage_info_v2 = std::mem::zeroed();
        let ptr = (&mut info as *mut libc::rusage_info_v2).cast::<libc::rusage_info_t>();
        libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, ptr);
        let mib = |b: u64| b as f64 / 1024.0 / 1024.0;
        (mib(info.ri_phys_footprint), mib(info.ri_resident_size))
    }
}

#[cfg(not(target_os = "macos"))]
fn mem() -> (f64, f64) {
    (0.0, 0.0)
}

fn report(stage: &str) {
    let (fp, rss) = mem();
    println!("{stage:<40} footprint {fp:7.1} MiB   resident {rss:7.1} MiB");
    if cfg!(target_os = "macos") {
        let pid = std::process::id().to_string();
        if let Ok(out) = std::process::Command::new("footprint").arg(&pid).output() {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text
                .lines()
                .filter(|l| l.contains("Footprint:") || l.contains("phys_footprint"))
            {
                println!("    footprint(1): {}", line.trim());
            }
        }
        if std::env::var_os("MEMPROBE_VMMAP").is_some()
            && let Ok(out) = std::process::Command::new("vmmap")
                .args(["--summary", &pid])
                .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines().filter(|l| {
                l.starts_with("Physical footprint")
                    || l.starts_with("MALLOC_")
                    || l.starts_with("DefaultMallocZone")
                    || l.starts_with("TOTAL")
            }) {
                println!("    vmmap: {line}");
            }
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let db = args.next().expect("path to fuli.db");
    let models_root = args.next().expect("models root folder");
    let store = FuliStore::open_path(&db).expect("open database copy");
    let cache = LocalEmbedder::discover(std::path::Path::new(&models_root), None)
        .map(|e| IdleUnloadVectorCache::with_embedder(Box::new(e)))
        .expect("model files");
    report("before model load (store + cache)");

    let t = Instant::now();
    let p = cache.embedder().unwrap();
    let written = sync_embeddings(&store, p.as_ref(), 64).unwrap();
    let agent = store
        .list_agents(false)
        .ok()
        .and_then(|a| a.into_iter().next())
        .map(|a| a.id);
    let opts = SearchOptions {
        query: "怎么备份数据库".into(),
        agent_id: agent,
        ..Default::default()
    };
    let hits = search_knowledge_with_cache(&store, &opts, None, Some(&cache))
        .map(|r| r.hits.len())
        .unwrap_or(0);
    println!(
        "embedded {written} items, search returned {hits} hits in {:?}",
        t.elapsed()
    );
    report("model loaded (after embed + search)");

    // The daemon's ticker: evict_if_idle(60 s) every 15 s.
    let ttl = Duration::from_secs(60);
    let idle_from = Instant::now();
    loop {
        std::thread::sleep(Duration::from_secs(15));
        let freed = cache.evict_if_idle(ttl);
        if freed || idle_from.elapsed() > Duration::from_secs(120) {
            println!(
                "unloaded after {:?} idle (freed={freed})",
                idle_from.elapsed()
            );
            break;
        }
    }
    std::thread::sleep(Duration::from_millis(500));
    report("after 60 s idle unload");
}
