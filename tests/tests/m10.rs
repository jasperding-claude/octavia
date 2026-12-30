#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use octavia_config::{CommitInfo, ConfigStore};
use std::{path::Path, time::Duration};
use tokio::{
    net::UnixDatagram,
    process::{Child, Command},
    time::{timeout, Instant},
};

use octavia_tests::bin;

mod wasm_fixture;

fn config() -> serde_json::Value {
    serde_json::json!({
        "version": 1,
        "node": {"id": "watchdog-test"},
        "channels": [{
            "id": "sim",
            "driver": "octavia.driver.simulator",
            "devices": [
                {
                    "id": "healthy",
                    "scanGroups": {"fast": "200ms"},
                    "points": [{
                        "id": "healthy-point", "name": "Healthy", "address": "const(v=1)",
                        "type": "float", "scan": "fast"
                    }]
                },
                {
                    "id": "broken",
                    "params": {"faults": [{"type": "comm", "for": "1h"}]},
                    "scanGroups": {"fast": "200ms"},
                    "points": [{
                        "id": "broken-point", "name": "Broken", "address": "const(v=2)",
                        "type": "float", "scan": "fast"
                    }]
                }
            ]
        }]
    })
}

async fn write_config(root: &Path) {
    let mut store = ConfigStore::open(&root.join("config")).unwrap();
    let doc = serde_json::from_value(config()).unwrap();
    store.commit(doc, None, CommitInfo::default()).unwrap();
}

async fn notification(socket: &UnixDatagram, expected: &[u8], wait: Duration) -> bool {
    let mut data = [0; 128];
    let end = Instant::now() + wait;
    while Instant::now() < end {
        let remaining = end.saturating_duration_since(Instant::now());
        if let Ok(Ok(size)) = timeout(remaining, socket.recv(&mut data)).await {
            if &data[..size] == expected {
                return true;
            }
        } else {
            break;
        }
    }
    false
}

async fn start(root: &Path, notify: &Path, stall_after: Option<u64>, watchdog_usec: u64) -> Child {
    let mut command = Command::new(bin("octavia-engine").await);
    command
        .args(["run", "--data-dir"])
        .arg(root)
        .args(["--listen", "127.0.0.1:0", "--dev-mode"])
        .env("NOTIFY_SOCKET", notify)
        .env("WATCHDOG_USEC", watchdog_usec.to_string())
        .kill_on_drop(true);
    if let Some(seconds) = stall_after {
        command.args(["--test-stall-after", &seconds.to_string()]);
    }
    command.spawn().unwrap()
}

#[tokio::test]
async fn ac_m10_03_notify_socket_liveness_gate_process() {
    let root = tempfile::tempdir().unwrap();
    let (plugins, _) = wasm_fixture::simulator(&[]).await;
    tokio::fs::rename(plugins.path().join("plugins"), root.path().join("plugins"))
        .await
        .unwrap();
    write_config(root.path()).await;

    let notify_path = root.path().join("notify-healthy.sock");
    let receiver = UnixDatagram::bind(&notify_path).unwrap();
    let mut child = start(root.path(), &notify_path, None, 2_000_000).await;
    assert!(notification(&receiver, b"READY=1", Duration::from_secs(10)).await);

    let end = Instant::now() + Duration::from_secs(10);
    let mut watchdogs = 0;
    let mut data = [0; 128];
    while Instant::now() < end {
        let remaining = end.saturating_duration_since(Instant::now());
        if let Ok(Ok(size)) = timeout(remaining, receiver.recv(&mut data)).await {
            if &data[..size] == b"WATCHDOG=1" {
                watchdogs += 1;
            }
        } else {
            break;
        }
    }
    assert!(watchdogs >= 7, "only received {watchdogs} watchdog pulses");
    child.kill().await.unwrap();

    let notify_path = root.path().join("notify-stall.sock");
    let receiver = UnixDatagram::bind(&notify_path).unwrap();
    let mut child = start(root.path(), &notify_path, Some(3), 2_000_000).await;
    assert!(notification(&receiver, b"READY=1", Duration::from_secs(10)).await);
    assert!(notification(&receiver, b"WATCHDOG=1", Duration::from_secs(5)).await);

    let end = Instant::now() + Duration::from_secs(7);
    let mut last = Instant::now();
    let mut data = [0; 128];
    while Instant::now() < end {
        let remaining = end.saturating_duration_since(Instant::now());
        if let Ok(Ok(size)) = timeout(remaining, receiver.recv(&mut data)).await {
            if &data[..size] == b"WATCHDOG=1" {
                last = Instant::now();
            }
        } else {
            break;
        }
    }
    assert!(last.elapsed() >= Duration::from_secs(2));
    child.kill().await.unwrap();
}

#[tokio::test]
async fn ac_m10_03_production_watchdog_stays_silent_across_restart() {
    let root = tempfile::tempdir().unwrap();
    let (plugins, _) = wasm_fixture::simulator(&[]).await;
    tokio::fs::rename(plugins.path().join("plugins"), root.path().join("plugins"))
        .await
        .unwrap();
    write_config(root.path()).await;
    let notify_path = root.path().join("notify.sock");
    let receiver = UnixDatagram::bind(&notify_path).unwrap();
    // Production unit setting: WatchdogSec=15 (notify every 3.75 s, stale after 3.75 s).
    let mut child = start(root.path(), &notify_path, Some(3), 15_000_000).await;
    assert!(notification(&receiver, b"READY=1", Duration::from_secs(10)).await);
    let ready = Instant::now();
    let end = ready + Duration::from_secs(25);
    let mut pulses = Vec::new();
    while notification(
        &receiver,
        b"WATCHDOG=1",
        end.saturating_duration_since(Instant::now()),
    )
    .await
    {
        pulses.push(ready.elapsed());
    }
    assert!(child.try_wait().unwrap().is_none());
    child.kill().await.unwrap();
    eprintln!("WATCHDOG offsets from READY: {pulses:?}");
    assert!(pulses.iter().any(|&t| t < Duration::from_secs(3)));
    // Allow one stale window plus one notification interval after the freeze.
    assert!(pulses
        .iter()
        .all(|&t| t < Duration::from_millis(3000 + 3750 + 3750)));
}
