#![allow(clippy::unwrap_used)]
mod wasm_fixture;
use octavia_config::{plan, ConfigDocument};
use octavia_core::{Core, Policy};
use octavia_plugin_host::PluginCatalog;
use octavia_sdk::proto::common::Sample;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};
use tokio::{
    fs,
    sync::mpsc,
    time::{sleep, timeout},
};

const ID: &str = "octavia.storage.sqlite";
fn binary(root: &Path) -> PathBuf {
    root.join("plugins/octavia.storage.sqlite/0.1.0")
        .join(format!(
            "octavia-storage-sqlite{}",
            std::env::consts::EXE_SUFFIX
        ))
}
async fn setup(alarm: bool) -> tempfile::TempDir {
    let (tmp, _) = wasm_fixture::simulator(if alarm { &["alarm"] } else { &[] }).await;
    let target = binary(tmp.path());
    tokio::task::spawn_blocking(move || {
        static BIN: OnceLock<PathBuf> = OnceLock::new();
        let bin = BIN.get_or_init(|| {
            let result = std::process::Command::new(env!("CARGO"))
                .args([
                    "build",
                    "-p",
                    "octavia-storage-sqlite",
                    "--message-format=json-render-diagnostics",
                ])
                .args((!cfg!(debug_assertions)).then_some("--release"))
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            String::from_utf8_lossy(&result.stdout)
                .lines()
                .filter_map(|s| serde_json::from_str::<Value>(s).ok())
                .find_map(|v| v["executable"].as_str().map(PathBuf::from))
                .unwrap()
        });
        let dir = target.parent().unwrap();
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("plugin.json"),
            include_str!("../../storage/sqlite/plugin/plugin.json"),
        )
        .unwrap();
        std::fs::copy(bin, target).unwrap();
    })
    .await
    .unwrap();
    tmp
}
fn doc(devices: usize, points: usize, ms: u64) -> ConfigDocument {
    let devices = (0..devices)
        .map(|d| {
            let points = (0..points)
                .map(|p| {
                    json!({
                        "id":format!("p{}",d*points+p),
                        "name":"p","type":"float","address":"sine(period=10)","scan":"a"
                    })
                })
                .collect::<Vec<_>>();
            json!({"id":format!("d{d}"),"scanGroups":{"a":format!("{ms}ms")},"points":points})
        })
        .collect::<Vec<_>>();
    serde_json::from_value(json!({
        "version":1,"node":{"id":"test"},
        "storage":[{"id":"db","plugin":ID,"retention":"7d"}],
        "channels":[{"id":"ch","driver":"octavia.driver.simulator","devices":devices}]
    }))
    .unwrap()
}
fn empty(d: &ConfigDocument) -> ConfigDocument {
    let mut e = d.clone();
    e.channels.clear();
    e
}
async fn start(root: &Path, d: ConfigDocument) -> Core {
    let plugins = root.join("plugins");
    let catalog =
        tokio::task::spawn_blocking(move || PluginCatalog::scan_with_dev_mode(plugins, true))
            .await
            .unwrap();
    let core = Core::start(
        d,
        catalog,
        root.into(),
        mpsc::channel(100).0,
        Default::default(),
    )
    .await
    .unwrap();
    timeout(Duration::from_secs(15), async {
        while core.history_events(0, i64::MAX).await.is_err() {
            sleep(Duration::from_millis(50)).await
        }
    })
    .await
    .unwrap();
    core
}
async fn drain(core: &Core) {
    timeout(Duration::from_secs(30), async {
        loop {
            sleep(Duration::from_millis(300)).await;
            let s = &core.stats().storage["db"];
            if s.memory_batches == 0
                && s.segments == 0
                && s.cursor > 0
                && s.cursor == s.last_sequence
                && core.history_events(0, i64::MAX).await.is_ok()
            {
                break;
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "storage db did not drain within 30s: {:?}",
            core.stats().storage["db"]
        )
    })
}
async fn stop_scans(core: &mut Core, d: &ConfigDocument) {
    let e = empty(d);
    core.apply(e.clone(), plan(d, &e)).await.unwrap();
    drain(core).await;
}
fn duration(key: &str, default: u64) -> u64 {
    std::env::var(key).map_or(default, |s| s.parse().unwrap())
}
async fn load(seconds: u64, rss: bool) {
    use rand::seq::index::sample;
    let tmp = setup(false).await;
    let d = doc(10, 1000, 1000);
    let e = empty(&d);
    let mut core = start(tmp.path(), e.clone()).await;
    let feed = core.bus.subscribe(100_000, Policy::TryOrCount);
    core.apply(d.clone(), plan(&e, &d)).await.unwrap();
    let ids = sample(&mut rand::thread_rng(), 10000, 100)
        .into_vec()
        .into_iter()
        .map(|i| format!("p{i}"))
        .collect::<Vec<_>>();
    let mut expected = ids
        .iter()
        .map(|id| (core.handle(id).unwrap(), Vec::<Sample>::new()))
        .collect::<HashMap<_, _>>();
    let mut counts = HashMap::<u32, usize>::new();
    let capture = tokio::spawn(async move {
        while let Ok(s) = feed.receiver.recv().await {
            *counts.entry(s.point).or_default() += 1;
            if let Some(rows) = expected.get_mut(&s.point) {
                rows.push(Sample {
                    point: 0,
                    ..s.into()
                })
            }
        }
        assert_eq!(feed.dropped.load(std::sync::atomic::Ordering::Relaxed), 0);
        (counts, expected)
    });
    let mut warm = None;
    let mut peak = 0;
    for i in 1..=seconds {
        sleep(Duration::from_secs(1)).await;
        if rss && i >= 300 {
            let s = core.stats().storage["db"].rss_bytes;
            assert!(s > 0);
            warm.get_or_insert(s);
            peak = peak.max(s);
        }
    }
    if rss {
        let baseline = warm.unwrap();
        eprintln!(
            "M6-08 warm={baseline} peak={peak} growth={} bytes",
            peak - baseline
        );
        assert!(peak - baseline < 10_000_000);
    }
    let map = (0..10000)
        .map(|n| {
            let id = format!("p{n}");
            (id.clone(), core.handle(&id).unwrap())
        })
        .collect::<HashMap<_, _>>();
    stop_scans(&mut core, &d).await;
    let rows = core.history(ids.clone(), 0, i64::MAX, None).await.unwrap();
    core.shutdown().await;
    let (counts, expected) = capture.await.unwrap();
    assert_eq!(counts.len(), 10000);
    let mut actual = HashMap::<u32, Vec<Sample>>::new();
    for row in rows {
        actual
            .entry(map[&row.point_id])
            .or_default()
            .push(row.last.unwrap())
    }
    for id in ids {
        let handle = map[&id];
        let want = &expected[&handle];
        let got = actual.remove(&handle).unwrap_or_default();
        if let Some(i) = (0..want.len().max(got.len())).find(|&i| want.get(i) != got.get(i)) {
            panic!(
                "point {id}: expected {} samples, got {}. First difference at index {i}: expected {:?}, got {:?}",
                want.len(), got.len(), want.get(i), got.get(i)
            );
        }
    }
    assert!(
        actual.is_empty(),
        "unexpected point handles: {:?}",
        actual.keys()
    );
    tokio::task::spawn_blocking(move || verify_load(tmp, counts, map, seconds))
        .await
        .unwrap();
}

fn verify_load(
    tmp: tempfile::TempDir,
    counts: HashMap<u32, usize>,
    map: HashMap<String, u32>,
    seconds: u64,
) {
    let c = rusqlite::Connection::open(tmp.path().join("storage/db/storage.db")).unwrap();
    let sql = "SELECT name FROM sqlite_schema
               WHERE name GLOB 'samples_*' AND type='table' ORDER BY name";
    let tables = c
        .prepare(sql)
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let mut last = HashMap::new();
    let mut seen = HashMap::<u32, usize>::new();
    for table in tables {
        let mut s = c
            .prepare(&format!("SELECT p.point_id,s.ts FROM {table} s JOIN points p ON p.id=s.point ORDER BY s.point,s.ts"))
            .unwrap();
        let mut data = s.query([]).unwrap();
        while let Some(r) = data.next().unwrap() {
            let id: String = r.get(0).unwrap();
            let h = map[&id];
            let ts: i64 = r.get(1).unwrap();
            *seen.entry(h).or_default() += 1;
            if let Some(prev) = last.insert(h, ts) {
                assert!(
                    (1..=1500).contains(&(ts - prev)),
                    "handle {h}: gap {} ms between {prev} and {ts}",
                    ts - prev
                )
            }
        }
    }
    for (id, h) in map {
        let expected = counts[&h];
        let actual = seen.remove(&h).unwrap_or_default();
        assert_eq!(
            actual,
            expected,
            "point {id}: expected {expected} samples, got {actual}, last stored ts {:?}",
            last.get(&h)
        );
        assert!(
            expected + 1 >= seconds as usize,
            "point {id}: only {expected} samples in {seconds}s"
        );
    }
    assert!(
        seen.is_empty(),
        "unexpected stored handles: {:?}",
        seen.keys()
    );
    eprintln!(
        "M6-01 {} samples, 10000 points, 100 raw comparisons",
        counts.values().sum::<usize>()
    );
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ac_m6_01_short() {
    load(5, false).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn ac_m6_01_full() {
    load(duration("OCTAVIA_M6_MINUTES", 30) * 60, false).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn ac_m6_08_rss() {
    load(duration("OCTAVIA_M6_08_MINUTES", 60) * 60, true).await
}

async fn strategy(mode: &str) {
    let tmp = setup(mode == "alarm-only").await;
    let mut d = doc(1, 1, 50);
    let device = &mut d.channels[0].devices[0];
    let point = &mut device.points[0];
    point.address = "const(v=1)".into();
    point.storage = serde_json::from_value(match mode {
        "sample" => json!({"mode":mode,"period":"250ms"}),
        "alarm-only" => {
            device.params.insert(
                "faults".into(),
                json!([{"type":"limit","value":9,"start":"200ms","for":"400ms"}]),
            );
            point.pipeline =
                serde_json::from_value(json!([{"use":"alarm","h":5,"delay":"2s"}])).unwrap();
            json!({"mode":mode})
        }
        _ => json!({"mode":mode}),
    })
    .unwrap();
    let e = empty(&d);
    let mut core = start(tmp.path(), e.clone()).await;
    let feed = core.bus.subscribe(256, Policy::TryOrCount);
    core.apply(d.clone(), plan(&e, &d)).await.unwrap();
    let mut samples = vec![];
    timeout(Duration::from_secs(10), async {
        while samples.len() < 22 {
            samples.push(feed.receiver.recv().await.unwrap())
        }
    })
    .await
    .unwrap();
    stop_scans(&mut core, &d).await;
    while let Ok(s) = feed.receiver.try_recv() {
        samples.push(s)
    }
    let mut prev = false;
    let mut slot = None;
    let expected = samples
        .iter()
        .enumerate()
        .filter(|(i, s)| match mode {
            "on-change" => *i == 0,
            "sample" => slot.replace(s.source_ts / 250) != Some(s.source_ts / 250),
            "alarm-only" => {
                let high = s.value == octavia_sdk::Value::F64(10.);
                std::mem::replace(&mut prev, high) || high
            }
            _ => true,
        })
        .map(|(_, s)| s.source_ts)
        .collect::<Vec<_>>();
    assert!(!expected.is_empty());
    let rows = core
        .history(vec!["p0".into()], 0, i64::MAX, None)
        .await
        .unwrap();
    eprintln!("M6-02 {mode} {}/{}", rows.len(), samples.len());
    assert_eq!(
        rows.into_iter()
            .map(|r| r.last.unwrap().source_ts)
            .collect::<Vec<_>>(),
        expected
    );
    assert!(core.history(vec![], 1, 0, None).await.is_err());
    assert!(core.history_events(1, 0).await.is_err());
    assert!(!core.history_events(0, i64::MAX).await.unwrap().is_empty());
    let mut removed = e.clone();
    removed.storage.clear();
    core.apply(removed.clone(), plan(&e, &removed))
        .await
        .unwrap();
    assert!(core.stats().storage.is_empty());
    assert!(!fs::try_exists(tmp.path().join("wal/db")).await.unwrap());
    assert!(core.history_events(0, 1).await.is_err());
    core.shutdown().await;
}
#[tokio::test]
async fn ac_m6_02_all() {
    strategy("all").await
}
#[tokio::test]
async fn ac_m6_02_change() {
    strategy("on-change").await
}
#[tokio::test]
async fn ac_m6_02_sample() {
    strategy("sample").await
}
#[tokio::test]
async fn ac_m6_02_alarm() {
    strategy("alarm-only").await
}

async fn outage(core: &Core, root: &Path) {
    let pid = core.stats().storage["db"].pid.unwrap();
    #[cfg(unix)]
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    #[cfg(windows)]
    assert!(tokio::process::Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .status()
        .await
        .unwrap()
        .success());
    let bin = binary(root);
    timeout(Duration::from_secs(3), async {
        while fs::rename(&bin, root.join("blocked")).await.is_err() {
            sleep(Duration::from_millis(10)).await
        }
    })
    .await
    .unwrap();
}
async fn restore(root: &Path) {
    fs::rename(root.join("blocked"), binary(root))
        .await
        .unwrap()
}
async fn recover(seconds: u64) {
    let tmp = setup(false).await;
    let d = doc(1, 1, 100);
    let e = empty(&d);
    let mut core = start(tmp.path(), e.clone()).await;
    let feed = core.bus.subscribe(10000, Policy::TryOrCount);
    core.apply(d.clone(), plan(&e, &d)).await.unwrap();
    sleep(Duration::from_secs(1)).await;
    outage(&core, tmp.path()).await;
    sleep(Duration::from_secs(seconds)).await;
    let s = &core.stats().storage["db"];
    assert!(s.segments > 0 && s.spilled_bytes > 0 && s.dropped_samples == 0);
    restore(tmp.path()).await;
    timeout(Duration::from_secs(30), async {
        while core.stats().storage["db"].segments > 0 {
            sleep(Duration::from_millis(100)).await
        }
    })
    .await
    .unwrap();
    stop_scans(&mut core, &d).await;
    let rows = core
        .history(vec!["p0".into()], 0, i64::MAX, None)
        .await
        .unwrap();
    eprintln!(
        "M6-03 {seconds}s outage, {} bytes spilled, {} samples",
        s.spilled_bytes,
        rows.len()
    );
    assert!(rows.len() >= seconds as usize * 9);
    let mut prev = 0;
    for r in rows {
        let sample = feed.receiver.try_recv().unwrap();
        assert!(sample.source_ts > prev);
        prev = sample.source_ts;
        assert_eq!(r.point_id, "p0");
        assert_eq!(
            r.last,
            Some(Sample {
                point: 0,
                ..sample.into()
            })
        )
    }
    assert!(feed.receiver.is_empty());
    core.shutdown().await
}
#[tokio::test]
async fn ac_m6_03_short() {
    recover(20).await
}
#[tokio::test]
#[ignore]
async fn ac_m6_03_full() {
    recover(duration("OCTAVIA_M6_03_SECONDS", 300)).await
}

// Reuse this integration-test executable as a minimal engine child.
#[tokio::test]
#[ignore = "launched by ac_m6_05_crash"]
async fn engine_child() {
    let Some(dir) = std::env::var_os("M6_CHILD") else {
        return;
    };
    let root = PathBuf::from(dir);
    let d = serde_json::from_slice(&fs::read(root.join("config.json")).await.unwrap()).unwrap();
    let core = start(&root, d).await;
    sleep(Duration::from_secs(2)).await;
    let ack = core
        .history(vec!["p0".into()], 0, i64::MAX, None)
        .await
        .unwrap();
    let timestamps = ack
        .iter()
        .map(|r| r.last.as_ref().unwrap().source_ts)
        .collect::<Vec<_>>();
    assert!(!timestamps.is_empty());
    outage(&core, &root).await;
    sleep(Duration::from_secs(2)).await;
    assert!(core.stats().storage["db"].spilled_bytes > 0);
    fs::write(root.join("ack"), serde_json::to_vec(&timestamps).unwrap())
        .await
        .unwrap();
    fs::write(root.join("ready"), []).await.unwrap();
    std::future::pending::<()>().await;
}
#[tokio::test]
async fn ac_m6_05_crash() {
    use prost::Message;
    let tmp = setup(false).await;
    let root = tmp.path();
    let d = doc(1, 1, 50);
    fs::write(root.join("config.json"), serde_json::to_vec(&d).unwrap())
        .await
        .unwrap();
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "engine_child", "--nocapture"])
        .env("M6_CHILD", root)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    timeout(Duration::from_secs(30), async {
        while !fs::try_exists(root.join("ready")).await.unwrap() {
            assert!(child.try_wait().unwrap().is_none());
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    child.kill().await.unwrap();
    restore(root).await;
    let dir = root.join("wal/db");
    let cursor = fs::read_to_string(dir.join("cursor"))
        .await
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert!(cursor > 0);
    let mut expected: Vec<i64> =
        serde_json::from_slice(&fs::read(root.join("ack")).await.unwrap()).unwrap();
    let acked = expected.len();
    let mut files = fs::read_dir(dir).await.unwrap();
    let mut high = cursor;
    while let Some(entry) = files.next_entry().await.unwrap() {
        if !entry.file_name().to_string_lossy().ends_with(".seg") {
            continue;
        }
        let data = fs::read(entry.path()).await.unwrap();
        let mut buf = &data[..];
        while buf.len() >= 8 {
            let n = u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize;
            if buf.len() < 8 + n {
                break;
            }
            let b = octavia_sdk::proto::storage::Batch::decode(&buf[8..8 + n]).unwrap();
            assert!(b.sequence > cursor);
            high = high.max(b.sequence);
            expected.extend(b.samples.into_iter().map(|s| s.sample.unwrap().source_ts));
            buf = &buf[8 + n..];
        }
    }
    assert!(expected.len() > acked);
    let core = start(root, d).await;
    timeout(Duration::from_secs(10), async {
        while core.stats().storage["db"].cursor <= high {
            sleep(Duration::from_millis(100)).await
        }
    })
    .await
    .unwrap();
    let rows = core
        .history(vec!["p0".into()], 0, i64::MAX, None)
        .await
        .unwrap();
    let times = rows
        .iter()
        .map(|r| r.last.as_ref().unwrap().source_ts)
        .collect::<Vec<_>>();
    assert!(times.windows(2).all(|s| s[0] < s[1]));
    assert!(expected.iter().all(|ts| times.binary_search(ts).is_ok()));
    eprintln!(
        "M6-05 {acked} acknowledged, {} replayed, cursor {cursor} through {high}",
        expected.len() - acked
    );
    core.shutdown().await
}

#[tokio::test]
async fn storage_instances_add_reorder_and_remove() {
    let tmp = setup(false).await;
    let mut d = doc(1, 1, 100);
    let mut e = empty(&d);
    e.storage.clear();
    let plugins = tmp.path().join("plugins");
    let catalog =
        tokio::task::spawn_blocking(move || PluginCatalog::scan_with_dev_mode(plugins, true))
            .await
            .unwrap();
    let mut core = Core::start(
        e.clone(),
        catalog,
        tmp.path().into(),
        mpsc::channel(1).0,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(core.history(vec![], 0, 1, None).await.is_err());
    let mut second = d.storage[0].clone();
    second.id = "second".into();
    second
        .params
        .insert("path".into(), json!(tmp.path().join("alternate")));
    second.params.insert("cacheMb".into(), json!(2));
    d.storage.push(second);
    core.apply(d.clone(), plan(&e, &d)).await.unwrap();
    timeout(Duration::from_secs(10), async {
        while core.stats().storage.values().any(|s| s.cursor < 3) {
            sleep(Duration::from_millis(100)).await
        }
    })
    .await
    .unwrap();
    stop_scans(&mut core, &d).await;
    let first = core
        .history(vec!["p0".into()], 0, i64::MAX, None)
        .await
        .unwrap();
    assert!(!first.is_empty());
    let mut both = empty(&d);
    let old = both.clone();
    both.storage.reverse();
    core.apply(both.clone(), plan(&old, &both)).await.unwrap();
    assert_eq!(
        first,
        core.history(vec!["p0".into()], 0, i64::MAX, None)
            .await
            .unwrap()
    );
    assert!(fs::try_exists(tmp.path().join("alternate/storage.db"))
        .await
        .unwrap());
    core.apply(e.clone(), plan(&both, &e)).await.unwrap();
    assert!(core.stats().storage.is_empty());
    core.shutdown().await;
}
