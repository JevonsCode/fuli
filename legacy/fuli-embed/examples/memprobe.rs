//! Memory cost of the on-demand model in a resident process (macOS phys_footprint, the
//! number Activity Monitor shows, plus resident size).
//!
//! `cargo run -p fuli-embed --release --example memprobe -- /tmp/jvs-a-models/granite-97m`

use std::time::Duration;

use fuli_embed::{LocalEmbedder, manifest::GRANITE_97M};
use fuli_search::EmbeddingProvider;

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
    println!("{stage:<34} footprint {fp:7.1} MiB   resident {rss:7.1} MiB");
}

fn main() {
    let dir = std::env::args().nth(1).expect("model folder");
    report("start (ort linked, nothing loaded)");
    let e = LocalEmbedder::new(&GRANITE_97M, &dir).expect("model files");
    for cycle in 1..=3 {
        for i in 0..40 {
            e.embed_document(&format!(
                "第 {i} 条：潮池账本每天 04:00 全量备份一次，备份保留 30 天。"
            ))
            .expect("embed");
        }
        report(&format!("cycle {cycle}: loaded, 40 embeds"));
        assert!(e.unload_if_idle(Duration::ZERO));
        std::thread::sleep(Duration::from_millis(300));
        report(&format!("cycle {cycle}: after unload"));
    }
    if std::env::var_os("MEMPROBE_VMMAP").is_some() {
        let out = std::process::Command::new("vmmap")
            .args(["--summary", &std::process::id().to_string()])
            .output()
            .expect("vmmap");
        println!("{}", String::from_utf8_lossy(&out.stdout));
    }
}
