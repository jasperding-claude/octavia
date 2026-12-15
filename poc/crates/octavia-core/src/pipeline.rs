//! Processing stage: runs the WebAssembly operator over each batch, updates the
//! latest-value cache and forwards changed samples to storage. It runs on its own
//! OS thread so operator CPU time never stalls the async runtime.

use std::{
    sync::{atomic::Ordering::Relaxed, mpsc as std_mpsc, Arc, Mutex, RwLock},
    time::Instant,
};

use serde::Serialize;
use tokio::sync::mpsc;

use crate::{config::ProcessorConfig, scheduler::Batch, stats::Stats, storage::Row, wasm};

#[derive(Clone, Copy, Serialize, Debug, Default)]
pub struct Latest {
    pub value: f64,
    pub ts_ms: i64,
    pub quality: u32,
}

/// A newly loaded operator that fails this many batches in a row is rolled back.
const ROLLBACK_AFTER_ERRORS: u32 = 5;

pub struct Shared {
    pub latest: RwLock<Vec<Latest>>,
    /// Set by the MCP tool `processor_reload`; picked up before the next batch.
    pub reload_request: Mutex<Option<String>>,
    pub reload_result: Mutex<String>,
    pub operator_version: Mutex<(u32, String)>,
}

impl Shared {
    pub fn new(points: usize) -> Self {
        Self {
            latest: RwLock::new(vec![Latest { value: f64::NAN, ts_ms: 0, quality: 2 }; points]),
            reload_request: Mutex::new(None),
            reload_result: Mutex::new(String::new()),
            operator_version: Mutex::new((0, String::new())),
        }
    }
}

pub fn spawn(
    cfg: ProcessorConfig,
    mut rx: mpsc::Receiver<Batch>,
    storage: std_mpsc::SyncSender<Vec<Row>>,
    shared: Arc<Shared>,
    stats: Arc<Stats>,
) -> anyhow::Result<()> {
    let engine = wasm::engine();
    let mut op = wasm::Operator::load(&engine, &cfg.wasm, cfg.scale, cfg.offset, cfg.deadband, cfg.fuel_per_batch)?;
    *shared.operator_version.lock().unwrap() = (op.version, op.path.clone());
    std::thread::Builder::new().name("pipeline".into()).spawn(move || {
        // Previous operator kept after a hot swap, for automatic rollback.
        let mut previous: Option<wasm::Operator> = None;
        let mut consecutive_errors = 0u32;
        while let Some(mut batch) = rx.blocking_recv() {
            if let Some(path) = shared.reload_request.lock().unwrap().take() {
                let t = Instant::now();
                let msg = match wasm::Operator::load(&engine, &path, cfg.scale, cfg.offset, cfg.deadband, cfg.fuel_per_batch) {
                    Ok(new_op) => {
                        let msg = format!("switched {} v{} -> {} v{} in {:?}", op.path, op.version, new_op.path, new_op.version, t.elapsed());
                        previous = Some(std::mem::replace(&mut op, new_op));
                        consecutive_errors = 0;
                        *shared.operator_version.lock().unwrap() = (op.version, op.path.clone());
                        stats.processor_reloads.fetch_add(1, Relaxed);
                        msg
                    }
                    Err(e) => format!("reload failed, kept v{}: {e:#}", op.version),
                };
                tracing::info!("{msg}");
                *shared.reload_result.lock().unwrap() = msg;
            }

            let t = Instant::now();
            let changed = match op.run(&mut batch.samples) {
                Ok(c) => {
                    consecutive_errors = 0;
                    c
                }
                Err(e) => {
                    // Sandbox fault: pass the batch through unprocessed, never crash.
                    stats.processor_errors.fetch_add(1, Relaxed);
                    consecutive_errors += 1;
                    tracing::warn!("operator error: {e:#}");
                    if consecutive_errors >= ROLLBACK_AFTER_ERRORS {
                        if let Some(prev) = previous.take() {
                            let msg = format!("auto-rollback: {} v{} failed {consecutive_errors} batches in a row, restored {} v{}", op.path, op.version, prev.path, prev.version);
                            tracing::warn!("{msg}");
                            op = prev;
                            *shared.operator_version.lock().unwrap() = (op.version, op.path.clone());
                            *shared.reload_result.lock().unwrap() = msg;
                            consecutive_errors = 0;
                        }
                    }
                    vec![true; batch.samples.len()]
                }
            };
            stats.process_us.lock().unwrap().record(t.elapsed().as_micros() as u64).ok();

            let mut rows = Vec::new();
            {
                let mut latest = shared.latest.write().unwrap();
                for (s, ch) in batch.samples.iter().zip(&changed) {
                    if let Some(l) = latest.get_mut(s.handle as usize) {
                        *l = Latest { value: s.value, ts_ms: s.source_ts_ms, quality: s.quality };
                    }
                    if *ch {
                        rows.push(Row { handle: s.handle, ts_ms: s.source_ts_ms, value: s.value, quality: s.quality });
                    }
                }
            }
            stats.samples_changed.fetch_add(rows.len() as u64, Relaxed);
            if !rows.is_empty() && storage.try_send(rows).is_err() {
                stats.batches_dropped.fetch_add(1, Relaxed);
            }
            stats.e2e_latency_us.lock().unwrap().record(batch.tick.elapsed().as_micros() as u64).ok();
        }
    })?;
    Ok(())
}
