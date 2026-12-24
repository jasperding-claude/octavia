#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used)]

use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    fs,
    net::{TcpListener, TcpStream},
    process::Command,
    time::{sleep, timeout},
};

fn config(points: usize) -> Value {
    let mut devices = Vec::new();
    for d in 0..10 {
        let mut group = Vec::with_capacity(points);
        for p in 0..points {
            let id = format!("p{d}_{p}");
            group.push(json!({
                "id": id, "name": id, "type": "float",
                "address": "const(v=1)", "scan": "fast"
            }));
        }
        devices.push(json!({
            "id": format!("dev{d}"), "scanGroups": {"fast": "1s"}, "points": group
        }));
    }
    json!({
        "version": 1, "node": {"id": "memory"},
        "channels": [{"id": "sim", "driver": "octavia.driver.simulator", "devices": devices}],
        "storage": [{"id": "db", "plugin": "octavia.storage.sqlite", "retention": "1d"}]
    })
}

async fn rss(pid: u32) -> u64 {
    let status = fs::read_to_string(format!("/proc/{pid}/status"))
        .await
        .unwrap();
    let line = status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .unwrap();
    line.trim()
        .strip_suffix(" kB")
        .unwrap()
        .parse::<u64>()
        .unwrap()
        * 1024
}

async fn cli(bin: &Path, dir: &Path, url: &str, args: &[&str]) -> Value {
    let output = Command::new(bin.join("octavia"))
        .current_dir(dir)
        .env_remove("OCTAVIA_TOKEN")
        .args(["--data-dir", ".", "--url", url, "--json"])
        .args(args)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

async fn measure(bin: PathBuf, points: usize, warmup: u64, settle: u64) -> (u64, u64) {
    let temp = tokio::task::spawn_blocking(tempfile::tempdir)
        .await
        .unwrap()
        .unwrap();
    let dir = temp.path();
    for (id, manifest) in [
        (
            "octavia.driver.simulator",
            include_str!("../../drivers/simulator/plugin/plugin.json"),
        ),
        (
            "octavia.storage.sqlite",
            include_str!("../../storage/sqlite/plugin/plugin.json"),
        ),
    ] {
        let plugin = dir.join("plugins").join(id).join("0.1.0");
        fs::create_dir_all(&plugin).await.unwrap();
        fs::write(plugin.join("plugin.json"), manifest)
            .await
            .unwrap();
        let name = id.replace('.', "-");
        fs::copy(bin.join(&name), plugin.join(name)).await.unwrap();
    }
    fs::write(dir.join("config.json"), config(points).to_string())
        .await
        .unwrap();
    let addr = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let mut child = Command::new(bin.join("octavia-engine"))
        .current_dir(dir)
        .args(["run", "--dev-mode", "--data-dir"])
        .arg(dir)
        .args(["--listen", &addr.to_string()])
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let pid = child.id().unwrap();
    timeout(Duration::from_secs(15), async {
        while TcpStream::connect(addr).await.is_err() {
            assert!(child.try_wait().unwrap().is_none());
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let url = format!("http://{addr}/mcp");
    let apply = async |base: u64| {
        let result = cli(
            &bin,
            dir,
            &url,
            &[
                "config",
                "apply",
                "-f",
                "config.json",
                "--base-version",
                &base.to_string(),
            ],
        )
        .await;
        assert_eq!(result["version"], base + 1);
    };
    // The built-in empty configuration is version 1.
    apply(1).await;
    sleep(Duration::from_secs(warmup)).await;
    let baseline = rss(pid).await;
    println!("engine baseline RSS = {baseline} bytes");
    for base in 2..=7 {
        apply(base).await;
    }
    println!("engine after-applies RSS = {} bytes", rss(pid).await);
    // The CLI maps status to node.health.
    let mut health = Value::Null;
    for _ in 0..60 {
        health = cli(&bin, dir, &url, &["status"]).await;
    }
    sleep(Duration::from_secs(settle)).await;
    let end = rss(pid).await;
    println!(
        "engine final RSS = {end} bytes, SQLite RSS = {} bytes",
        health["stats"]["storage"]["db"]["rss_bytes"]
    );
    child.kill().await.unwrap();
    tokio::task::spawn_blocking(move || temp.close())
        .await
        .unwrap()
        .unwrap();
    let devices = health["stats"]["devices"].as_object().unwrap();
    assert_eq!(devices.len(), 10);
    assert!(devices
        .values()
        .all(|d| d["total"]["samples"].as_u64().unwrap() >= points as u64));
    assert!(health["stats"]["storage"]["db"]["cursor"].as_u64().unwrap() > 0);
    (baseline, end)
}

#[tokio::test]
async fn ac_m10_06_short() {
    let engine = octavia_tests::bin("octavia-engine").await;
    let (before, after) = measure(engine.parent().unwrap().to_owned(), 1, 1, 1).await;
    assert!(before > 0 && after > 0);
}

#[tokio::test]
#[ignore = "10,000 points, 60s warmup and 15s settling"]
async fn ac_m10_06_engine_memory_does_not_accumulate() {
    let seconds = |key, default| std::env::var(key).map_or(default, |s| s.parse().unwrap());
    let bin = match std::env::var_os("OCTAVIA_M10_BIN_DIR") {
        Some(path) => fs::canonicalize(path).await.unwrap(),
        None => octavia_tests::release_bin_dir().await,
    };
    let (baseline, end) = measure(
        bin,
        1000,
        seconds("M10_WARMUP_SECONDS", 60),
        seconds("M10_SETTLE_SECONDS", 15),
    )
    .await;
    assert!(
        end <= 80_000_000 && end <= baseline + 15_000_000,
        "baseline={baseline}, final={end}"
    );
}
