//! Sidecar supervision: start each driver process, connect its gRPC endpoint,
//! restart it with exponential backoff when it exits, and publish the current
//! client (with a generation number) to the device tasks.

use std::{
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use tokio::{process::Command, sync::watch};
use tonic::transport::Channel;

use crate::{config::SidecarConfig, driver::driver_client::DriverClient, stats::Stats};

/// Current connection to a sidecar. `generation` increases on every (re)start,
/// so device tasks know when they must re-open their sessions.
#[derive(Clone)]
pub struct Link {
    pub generation: u64,
    pub client: DriverClient<Channel>,
}

pub struct SidecarHandle {
    pub id: String,
    pub link: watch::Receiver<Option<Link>>,
    pub pid: Arc<AtomicU32>,
}

pub fn spawn(cfg: SidecarConfig, stats: Arc<Stats>) -> SidecarHandle {
    let (tx, rx) = watch::channel(None);
    let pid = Arc::new(AtomicU32::new(0));
    let pid2 = pid.clone();
    let id = cfg.id.clone();
    tokio::spawn(async move {
        let mut generation = 0u64;
        let mut backoff = Duration::from_millis(500);
        loop {
            generation += 1;
            let started = Instant::now();
            let mut child = match Command::new(&cfg.program).args(&cfg.args).kill_on_drop(true).spawn() {
                Ok(c) => c,
                Err(e) => {
                    tracing::error!(sidecar = %cfg.id, "spawn failed: {e}");
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(10));
                    continue;
                }
            };
            pid2.store(child.id().unwrap_or(0), Ordering::Relaxed);
            tracing::info!(sidecar = %cfg.id, generation, pid = child.id(), "sidecar started");

            // Connect, retrying while the process boots (up to 15 s).
            let mut connected = None;
            for _ in 0..150 {
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
                if let Ok(c) = DriverClient::connect(cfg.endpoint.clone()).await {
                    connected = Some(c);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if let Some(client) = connected {
                let _ = tx.send(Some(Link { generation, client }));
                tracing::info!(sidecar = %cfg.id, generation, "sidecar connected");
            } else {
                tracing::warn!(sidecar = %cfg.id, "sidecar did not become reachable");
                let _ = child.start_kill();
            }

            let status = child.wait().await;
            let _ = tx.send(None);
            pid2.store(0, Ordering::Relaxed);
            stats.sidecar_restarts.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(sidecar = %cfg.id, "sidecar exited: {status:?}; restarting in {backoff:?}");
            if started.elapsed() > Duration::from_secs(60) {
                backoff = Duration::from_millis(500);
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(10));
        }
    });
    SidecarHandle { id, link: rx, pid }
}
