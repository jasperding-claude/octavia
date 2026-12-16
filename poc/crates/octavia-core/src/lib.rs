//! Octavia engine core (PoC): configuration, sidecar supervision, scan scheduling,
//! WebAssembly processing pipeline, SQLite history and runtime statistics.

pub mod config;
pub mod pipeline;
pub mod scheduler;
pub mod stats;
pub mod storage;
pub mod supervisor;
pub mod wasm;

pub use octavia_proto::driver;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}
