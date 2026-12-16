//! One task per device: on every scan tick, read all points of the device through its
//! sidecar and hand the batch to the pipeline. A slow or failed device never blocks
//! another device.

use std::{
    sync::{atomic::Ordering::Relaxed, Arc, Mutex},
    time::{Duration, Instant},
};

use serde::Serialize;
use tokio::sync::{mpsc, watch};

use crate::{
    config::DeviceConfig,
    driver::{ConnectRequest, PointRef, ReadBatchRequest, Sample},
    stats::Stats,
    supervisor::Link,
};

pub struct Batch {
    pub device: usize,
    pub tick: Instant,
    pub samples: Vec<Sample>,
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct DeviceStatus {
    pub id: String,
    pub sidecar: String,
    pub points: u32,
    pub online: bool,
    pub last_error: String,
    pub cycles: u64,
    pub errors: u64,
}

pub struct Device {
    pub index: usize,
    pub cfg: DeviceConfig,
    /// Global handle of the first point; point i has handle `base_handle + i`.
    pub base_handle: u32,
    pub status: Mutex<DeviceStatus>,
}

impl Device {
    pub fn point_refs(&self) -> Vec<PointRef> {
        let p = &self.cfg.points;
        (0..p.count)
            .map(|i| PointRef {
                handle: self.base_handle + i,
                address: (p.start + i * p.step).to_string(),
                data_type: p.data_type.clone(),
                name: format!("{}_{:04}", p.prefix, i),
            })
            .collect()
    }
}

pub fn spawn_device(
    device: Arc<Device>,
    mut link: watch::Receiver<Option<Link>>,
    scan: Duration,
    out: mpsc::Sender<Batch>,
    stats: Arc<Stats>,
) {
    tokio::spawn(async move {
        let points = device.point_refs();
        let mut session_gen = 0u64;
        let mut ticker = tokio::time::interval(scan);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let tick = Instant::now();
            stats.cycles.fetch_add(1, Relaxed);
            let current = link.borrow_and_update().clone();
            let Some(Link { generation, mut client }) = current else {
                stats.cycles_skipped.fetch_add(1, Relaxed);
                set_status(&device, false, "sidecar not running");
                continue;
            };
            if session_gen != generation {
                let req = ConnectRequest {
                    device_id: device.cfg.id.clone(),
                    params_json: device.cfg.params.to_string(),
                };
                match client.open_session(req).await {
                    Ok(_) => session_gen = generation,
                    Err(e) => {
                        stats.read_errors.fetch_add(1, Relaxed);
                        set_status(&device, false, &format!("open_session: {}", e.message()));
                        continue;
                    }
                }
            }
            let req = ReadBatchRequest { device_id: device.cfg.id.clone(), points: points.clone() };
            let result = tokio::time::timeout(scan.mul_f32(0.9), client.read_batch(req)).await;
            stats.read_latency_us.lock().unwrap().record(tick.elapsed().as_micros() as u64).ok();
            match result {
                Err(_) => {
                    stats.read_errors.fetch_add(1, Relaxed);
                    set_status(&device, false, "read timeout");
                }
                Ok(Err(e)) => {
                    stats.read_errors.fetch_add(1, Relaxed);
                    session_gen = 0;
                    set_status(&device, false, &format!("grpc: {}", e.message()));
                }
                Ok(Ok(reply)) => {
                    let reply = reply.into_inner();
                    let n = reply.samples.len() as u64;
                    let bad = reply.samples.iter().filter(|s| s.quality >= 2).count() as u64;
                    stats.samples_read.fetch_add(n, Relaxed);
                    stats.samples_bad.fetch_add(bad, Relaxed);
                    if reply.error.is_empty() {
                        set_status(&device, true, "");
                    } else {
                        stats.read_errors.fetch_add(1, Relaxed);
                        set_status(&device, bad < n, &reply.error);
                    }
                    let batch = Batch { device: device.index, tick, samples: reply.samples };
                    if out.try_send(batch).is_err() {
                        stats.batches_dropped.fetch_add(1, Relaxed);
                    }
                }
            }
        }
    });
}

fn set_status(device: &Device, online: bool, err: &str) {
    let mut s = device.status.lock().unwrap();
    s.online = online;
    s.cycles += 1;
    if !err.is_empty() {
        s.errors += 1;
        s.last_error = err.to_string();
    }
}
