use std::sync::{
    atomic::{AtomicU64, Ordering::Relaxed},
    Mutex,
};

use hdrhistogram::Histogram;
use serde::Serialize;

/// Engine-wide counters. Cheap atomics on the hot path; histograms behind a mutex
/// that is taken once per batch.
pub struct Stats {
    pub cycles: AtomicU64,
    pub cycles_skipped: AtomicU64,
    pub read_errors: AtomicU64,
    pub samples_read: AtomicU64,
    pub samples_bad: AtomicU64,
    pub samples_changed: AtomicU64,
    pub samples_stored: AtomicU64,
    pub batches_dropped: AtomicU64,
    pub processor_errors: AtomicU64,
    pub processor_reloads: AtomicU64,
    pub sidecar_restarts: AtomicU64,
    pub read_latency_us: Mutex<Histogram<u64>>,
    pub e2e_latency_us: Mutex<Histogram<u64>>,
    pub process_us: Mutex<Histogram<u64>>,
}

impl Default for Stats {
    fn default() -> Self {
        let h = || Mutex::new(Histogram::new_with_bounds(1, 60_000_000, 3).unwrap());
        Self {
            cycles: 0.into(),
            cycles_skipped: 0.into(),
            read_errors: 0.into(),
            samples_read: 0.into(),
            samples_bad: 0.into(),
            samples_changed: 0.into(),
            samples_stored: 0.into(),
            batches_dropped: 0.into(),
            processor_errors: 0.into(),
            processor_reloads: 0.into(),
            sidecar_restarts: 0.into(),
            read_latency_us: h(),
            e2e_latency_us: h(),
            process_us: h(),
        }
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Percentiles {
    pub p50_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
    pub count: u64,
}

fn pct(h: &Mutex<Histogram<u64>>, reset: bool) -> Percentiles {
    let mut h = h.lock().unwrap();
    let p = Percentiles {
        p50_ms: h.value_at_quantile(0.5) as f64 / 1000.0,
        p99_ms: h.value_at_quantile(0.99) as f64 / 1000.0,
        max_ms: h.max() as f64 / 1000.0,
        count: h.len(),
    };
    if reset {
        h.reset();
    }
    p
}

#[derive(Serialize, Clone, Debug)]
pub struct Snapshot {
    pub cycles: u64,
    pub cycles_skipped: u64,
    pub read_errors: u64,
    pub samples_read: u64,
    pub samples_bad: u64,
    pub samples_changed: u64,
    pub samples_stored: u64,
    pub batches_dropped: u64,
    pub processor_errors: u64,
    pub processor_reloads: u64,
    pub sidecar_restarts: u64,
    pub read_latency: Percentiles,
    pub e2e_latency: Percentiles,
    pub process_time: Percentiles,
}

impl Stats {
    /// `reset` clears the histograms so each report covers one interval.
    pub fn snapshot(&self, reset: bool) -> Snapshot {
        Snapshot {
            cycles: self.cycles.load(Relaxed),
            cycles_skipped: self.cycles_skipped.load(Relaxed),
            read_errors: self.read_errors.load(Relaxed),
            samples_read: self.samples_read.load(Relaxed),
            samples_bad: self.samples_bad.load(Relaxed),
            samples_changed: self.samples_changed.load(Relaxed),
            samples_stored: self.samples_stored.load(Relaxed),
            batches_dropped: self.batches_dropped.load(Relaxed),
            processor_errors: self.processor_errors.load(Relaxed),
            processor_reloads: self.processor_reloads.load(Relaxed),
            sidecar_restarts: self.sidecar_restarts.load(Relaxed),
            read_latency: pct(&self.read_latency_us, reset),
            e2e_latency: pct(&self.e2e_latency_us, reset),
            process_time: pct(&self.process_us, reset),
        }
    }
}

/// Resident memory (KiB) and cumulative CPU time (ms) of a process, from /proc.
pub fn proc_usage(pid: u32) -> Option<(u64, u64)> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let rss = status
        .lines()
        .find(|l| l.starts_with("VmRSS:"))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 2..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    let ticks: u64 = f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?;
    Some((rss, ticks * 10)) // CLK_TCK = 100 on Linux
}
