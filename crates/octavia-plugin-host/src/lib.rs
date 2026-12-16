//! Synchronous package inspection and asynchronous sidecar supervision.
//! Run scan and signing on a blocking worker when calling from Tokio.
mod package;
mod supervisor;
pub use package::*;
pub use supervisor::*;

use octavia_sdk::{Event, EventKind, Severity};
use std::time::{SystemTime, UNIX_EPOCH};

fn event(source: String, severity: Severity, payload: serde_json::Value) -> Event {
    Event {
        id: uuid::Uuid::new_v4(),
        ts: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64,
        kind: EventKind::PluginState,
        source,
        severity,
        payload,
    }
}
pub mod wasm;
