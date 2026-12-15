//! octavia-engine (PoC): headless edge engine. Loads a JSON config, supervises driver
//! sidecars, scans devices, processes samples through a WebAssembly operator, stores
//! history in SQLite and exposes everything over MCP (Streamable HTTP at /mcp).

mod mcp;

use std::{io::Write, sync::Arc, time::Duration};

use octavia_core::{
    config::Config,
    pipeline, scheduler,
    stats::{proc_usage, Stats},
    storage, supervisor,
};
use serde_json::json;

pub struct Engine {
    pub cfg: Config,
    pub stats: Arc<Stats>,
    pub shared: Arc<pipeline::Shared>,
    pub devices: Vec<Arc<scheduler::Device>>,
    pub sidecars: Vec<(String, Arc<std::sync::atomic::AtomicU32>)>,
    pub started: std::time::Instant,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let path = std::env::args().nth(1).unwrap_or_else(|| "bench/config.json".into());
    let cfg = Config::load(&path)?;
    let stats = Arc::new(Stats::default());

    // Devices and global point handles.
    let mut devices = Vec::new();
    let mut next_handle = 0u32;
    for (i, d) in cfg.devices.iter().enumerate() {
        devices.push(Arc::new(scheduler::Device {
            index: i,
            cfg: d.clone(),
            base_handle: next_handle,
            status: std::sync::Mutex::new(scheduler::DeviceStatus {
                id: d.id.clone(),
                sidecar: d.sidecar.clone(),
                points: d.points.count,
                ..Default::default()
            }),
        }));
        next_handle += d.points.count;
    }
    tracing::info!(devices = devices.len(), points = next_handle, "configuration loaded");

    let shared = Arc::new(pipeline::Shared::new(next_handle as usize));
    let storage_tx = storage::spawn_writer(cfg.sqlite.clone(), cfg.retention_s, stats.clone())?;
    let (batch_tx, batch_rx) = tokio::sync::mpsc::channel(256);
    pipeline::spawn(cfg.processor.clone(), batch_rx, storage_tx, shared.clone(), stats.clone())?;

    let mut sidecars = Vec::new();
    let mut links = std::collections::HashMap::new();
    for sc in &cfg.sidecars {
        let h = supervisor::spawn(sc.clone(), stats.clone());
        links.insert(h.id.clone(), h.link.clone());
        sidecars.push((h.id.clone(), h.pid.clone()));
    }
    let scan = Duration::from_millis(cfg.scan_ms);
    for d in &devices {
        let link = links.get(&d.cfg.sidecar).ok_or_else(|| anyhow::anyhow!("unknown sidecar {}", d.cfg.sidecar))?;
        scheduler::spawn_device(d.clone(), link.clone(), scan, batch_tx.clone(), stats.clone());
    }

    let engine = Arc::new(Engine { cfg: cfg.clone(), stats: stats.clone(), shared, devices, sidecars, started: std::time::Instant::now() });
    spawn_reporter(engine.clone());
    mcp::serve(engine).await
}

pub fn usage_json(engine: &Engine) -> serde_json::Value {
    let me = proc_usage(std::process::id());
    let sidecars: Vec<_> = engine
        .sidecars
        .iter()
        .map(|(id, pid)| {
            let pid = pid.load(std::sync::atomic::Ordering::Relaxed);
            let u = if pid > 0 { proc_usage(pid) } else { None };
            json!({"id": id, "pid": pid, "rss_kb": u.map(|x| x.0), "cpu_ms": u.map(|x| x.1)})
        })
        .collect();
    json!({
        "uptime_s": engine.started.elapsed().as_secs(),
        "engine": {"rss_kb": me.map(|x| x.0), "cpu_ms": me.map(|x| x.1)},
        "sidecars": sidecars,
    })
}

fn spawn_reporter(engine: Arc<Engine>) {
    tokio::spawn(async move {
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&engine.cfg.stats_file).expect("stats file");
        let mut ticker = tokio::time::interval(Duration::from_secs(engine.cfg.stats_every_s));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let snap = engine.stats.snapshot(true);
            let online = engine.devices.iter().filter(|d| d.status.lock().unwrap().online).count();
            let line = json!({
                "ts_ms": octavia_core::now_ms(),
                "usage": usage_json(&engine),
                "devices_online": online,
                "stats": snap,
            });
            let _ = writeln!(file, "{line}");
            tracing::info!(
                "online {}/{} read={} bad={} stored={} e2e_p99={}ms rss={:?}KB",
                online,
                engine.devices.len(),
                snap.samples_read,
                snap.samples_bad,
                snap.samples_stored,
                snap.e2e_latency.p99_ms,
                line["usage"]["engine"]["rss_kb"]
            );
        }
    });
}
