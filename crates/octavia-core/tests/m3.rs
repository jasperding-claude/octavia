#![allow(clippy::unwrap_used)]
use octavia_config::{parse_value, ConfigDocument, StaticCatalog};
use octavia_core::*;
use octavia_plugin_host::PluginCatalog;
use octavia_sdk::Event;
use serde_json::{json, Value};
use std::{path::PathBuf, sync::OnceLock, time::Duration};
use tokio::{
    sync::mpsc,
    time::{sleep, timeout, Instant},
};
const ID: &str = "octavia.driver.simulator";
fn doc(devices: Vec<Value>) -> ConfigDocument {
    let mut catalog = StaticCatalog::default();
    catalog
        .schemas
        .entry(ID.into())
        .or_default()
        .insert("0.1.0".parse().unwrap(), json!({}));
    parse_value(json!({"version":1,"node":{"id":"node"},"channels":[{"id":"ch","driver":ID,"devices":devices}]}),&catalog).unwrap()
}
fn device(id: &str, n: usize, ms: u64, params: Value) -> Value {
    let points=(0..n).map(|i|json!({"name":format!("p{i}"),"id":format!("{id}_{i}"),"address":"sine(period=3)","type":"float","scan":"a"})).collect::<Vec<_>>();
    json!({"id":id,"params":params,"scanGroups":{"a":format!("{ms}ms")},"points":points})
}
fn setup() -> (tempfile::TempDir, PluginCatalog) {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    let bin = BIN.get_or_init(|| {
        let output = std::process::Command::new(env!("CARGO"))
            .args([
                "build",
                "-p",
                "octavia-driver-simulator",
                "--message-format=json-render-diagnostics",
            ])
            .args((!cfg!(debug_assertions)).then_some("--release"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find_map(|v| {
                v["executable"]
                    .as_str()
                    .filter(|s| s.contains("octavia-driver-simulator"))
                    .map(PathBuf::from)
            })
            .unwrap()
    });
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("plugins");
    let dir = root.join(ID).join("0.1.0");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("plugin.json"),
        include_str!("../../../drivers/simulator/plugin/plugin.json"),
    )
    .unwrap();
    let target = dir.join(bin.file_name().unwrap());
    std::fs::hard_link(bin, &target)
        .or_else(|_| std::fs::copy(bin, target).map(|_| ()))
        .unwrap();
    (tmp, PluginCatalog::scan_with_dev_mode(root, true))
}
async fn start(d: ConfigDocument) -> (Core, mpsc::Receiver<Event>, tempfile::TempDir) {
    let options = Options {
        initial_backoff: Duration::from_millis(50),
        max_backoff: Duration::from_millis(200),
        ..Default::default()
    };
    start_with(d, options).await
}
async fn start_with(
    d: ConfigDocument,
    options: Options,
) -> (Core, mpsc::Receiver<Event>, tempfile::TempDir) {
    let (tmp, catalog) = tokio::task::spawn_blocking(setup).await.unwrap();
    let (tx, rx) = mpsc::channel(1024);
    let core = Core::start(d, catalog, tmp.path().into(), tx, options)
        .await
        .unwrap();
    (core, rx, tmp)
}
async fn poll(mut f: impl FnMut() -> bool) {
    timeout(Duration::from_secs(45), async {
        while !f() {
            sleep(Duration::from_millis(10)).await
        }
    })
    .await
    .unwrap()
}
#[tokio::test]
#[ignore]
async fn ac_m3_09_soak() {
    let secs = std::env::var("OCTAVIA_SOAK_MINUTES").map_or(30, |s| s.parse::<u64>().unwrap()) * 60;
    let ids: Vec<_> = (0..10).map(|i| format!("d{i}")).collect();
    let devices = ids
        .iter()
        .map(|id| device(id, 1000, 1000, json!({})))
        .collect();
    let (c, _rx, _tmp) = start(doc(devices)).await;
    poll(|| {
        let stats = c.stats();
        ids.iter().all(|id| stats[id].total.samples >= 1000)
    })
    .await;
    sleep(Duration::from_millis(400)).await;
    let baseline = c.stats();
    sleep(Duration::from_secs(secs)).await;
    let stats = c.stats();
    let expected = secs * 1000;
    let mut n = 0;
    for id in &ids {
        let count = stats[id].total.samples - baseline[id].total.samples;
        println!(
            "{id} {count} samples, {:.6}% completeness",
            100. * count as f64 / expected as f64
        );
        n += count;
    }
    let fraction = n as f64 / (expected * ids.len() as u64) as f64;
    println!("{n} samples, {:.6}% completeness", fraction * 100.);
    assert!(fraction >= 0.9999);
    c.shutdown().await;
}
fn periods_doc() -> ConfigDocument {
    let mut d = device("d", 3, 100, json!({}));
    d["scanGroups"] = json!({"a":"100ms","b":"1s","c":"10s"});
    d["points"][1]["scan"] = json!("b");
    d["points"][2]["scan"] = json!("c");
    doc(vec![d])
}
#[tokio::test]
#[ignore]
async fn ac_m3_01_periods_full() {
    let secs = std::env::var("OCTAVIA_M3_01_SECONDS").map_or(600, |s| s.parse::<u64>().unwrap());
    let (c, _rx, _tmp) = start(periods_doc()).await;
    poll(|| c.stats()["d"].total.samples >= 3).await;
    // Exclude initial reads and sample between 100 ms ticks.
    sleep(Duration::from_millis(40)).await;
    let baseline = c.stats();
    sleep(Duration::from_secs(secs)).await;
    let stats = c.stats();
    for (name, ms) in [("a", 100), ("b", 1000), ("c", 10000)] {
        let reads = stats["d"].groups[name].reads - baseline["d"].groups[name].reads;
        let elapsed_ms = secs * 1000;
        let diff = (reads * ms).abs_diff(elapsed_ms);
        println!(
            "{ms} ms group {reads} reads, {:.6}% error",
            100. * diff as f64 / elapsed_ms as f64
        );
        assert!(diff * 100 < elapsed_ms, "{ms} ms group");
    }
    c.shutdown().await
}
#[tokio::test]
async fn ac_m3_01_periods() {
    let (c, _rx, _tmp) = start(periods_doc()).await;
    poll(|| c.stats()["d"].groups.len() == 3).await;
    let baseline = c.stats();
    let start = Instant::now();
    poll(|| c.stats()["d"].groups.get("c").is_some_and(|s| s.reads >= 4)).await;
    let stats = c.stats();
    let elapsed = start.elapsed().as_secs_f64();
    for (name, period) in [("a", 0.1), ("b", 1.), ("c", 10.)] {
        let n = elapsed / period;
        let s = &stats["d"].groups[name];
        assert!(
            ((s.reads - baseline["d"].groups[name].reads) as f64 - n).abs() <= (n * 0.02).max(3.),
            "{name} {}",
            s.reads
        );
        assert_eq!(s.failures, 0)
    }
    assert!(c.latest(c.handle("d_0").unwrap()).unwrap().server_ts > 0);
    c.shutdown().await
}
#[tokio::test]
async fn ac_m3_02_batches() {
    let (c, _rx, _tmp) = start(doc(vec![device("d", 2001, 5000, json!({}))])).await;
    poll(|| c.stats()["d"].total.samples >= 2001).await;
    assert_eq!(c.stats()["d"].total.reads, 3);
    c.shutdown().await
}
#[tokio::test]
async fn ac_m3_03_skip() {
    let (c, _rx, _tmp) = start(doc(vec![device(
        "d",
        1,
        30,
        json!({"faults":[{"type":"slow","delay":"180ms","for":"1m"}]}),
    )]))
    .await;
    poll(|| c.stats()["d"].total.reads >= 3).await;
    let s = &c.stats()["d"].total;
    assert!(s.skipped >= 10 && s.p50 >= Duration::from_millis(175));
    c.shutdown().await
}
#[tokio::test]
async fn ac_m3_04_degraded_keeps_last_good_value() {
    let (c, _rx, _tmp) = start(doc(vec![device(
        "d",
        1,
        40,
        json!({"faults":[{"type":"comm","start":"500ms","for":"30s"}]}),
    )]))
    .await;
    let feed = c.bus.subscribe(64, Policy::DropOldest);
    timeout(Duration::from_secs(15), async {
        let mut last_good = None;
        loop {
            let sample = feed.receiver.recv().await.unwrap();
            if sample.quality.is_good() {
                last_good = Some(sample);
                continue;
            }
            let previous = last_good.unwrap();
            assert_eq!(
                sample.quality,
                octavia_sdk::Quality::bad(octavia_sdk::Quality::COMM_FAILURE)
            );
            assert_eq!(sample.value, previous.value);
            assert!(sample.server_ts > previous.server_ts);
            assert_eq!(sample.source_ts, sample.server_ts);
            break;
        }
    })
    .await
    .unwrap();
    c.shutdown().await
}
#[tokio::test]
async fn ac_m3_04_comm_interruption() {
    let (c, mut rx, _tmp) = start_with(
        doc(vec![device(
            "d",
            3,
            40,
            json!({"faults":[{"type":"comm","start":"500ms","for":"30s"}]}),
        )]),
        Options {
            max_backoff: Duration::from_secs(1),
            ..Default::default()
        },
    )
    .await;
    let mut states = vec![];
    let mut online_at = 0;
    timeout(Duration::from_secs(15), async {
        while let Some(e) = rx.recv().await {
            if e.source == "d" {
                if e.payload["state"] == "Online" {
                    online_at = e.ts;
                }
                states.push(e.payload["state"].as_str().unwrap().to_owned());
                if states.last().unwrap() == "Backoff" {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        states,
        ["Connecting", "Online", "Degraded", "Connecting", "Backoff"]
    );
    let start = Instant::now();
    poll(|| {
        (0..3).all(|i| {
            c.latest(c.handle(&format!("d_{i}")).unwrap())
                .is_some_and(|s| {
                    s.quality == octavia_sdk::Quality::bad(octavia_sdk::Quality::COMM_FAILURE)
                })
        })
    })
    .await;
    poll(|| {
        c.stats()["d"].state == State::Online
            && c.latest(c.handle("d_0").unwrap())
                .unwrap()
                .quality
                .is_good()
    })
    .await;
    assert!(start.elapsed() < Duration::from_secs(32));
    assert_eq!(c.stats()["d"].total.failures, 3);
    let recovered = timeout(Duration::from_secs(5), async {
        loop {
            let e = rx.recv().await.unwrap();
            if e.source == "d" && e.payload["state"] == "Online" {
                break e.ts;
            }
        }
    })
    .await
    .unwrap();
    assert!((30_400..=32_500).contains(&(recovered - online_at)));
    c.shutdown().await
}
#[tokio::test]
async fn ac_m3_05_isolation() {
    let mut devices = vec![device(
        "broken",
        1,
        100,
        json!({"faults":[{"type":"comm","for":"1h"}]}),
    )];
    for i in 0..9 {
        devices.push(device(&format!("d{i}"), 2, 150, json!({})))
    }
    let (c, _rx, _tmp) = start(doc(devices)).await;
    poll(|| c.stats().values().filter(|s| s.total.reads >= 12).count() == 9).await;
    let stats = c.stats();
    let broken = &stats["broken"];
    assert!(matches!(broken.state, State::Backoff | State::Connecting));
    assert!(broken.total.last_error.is_some());
    assert_eq!(broken.total.reads, 0);
    for i in 0..9 {
        let s = &stats[&format!("d{i}")].total;
        assert_eq!(s.samples, (s.reads + s.skipped) * 2)
    }
    c.shutdown().await
}
#[tokio::test]
async fn ac_m3_06_backoff() {
    let opts = Options::default();
    for (i, n) in [1., 2., 4., 8., 16., 32., 60., 60.].into_iter().enumerate() {
        let v = opts.retry_delay(i as u32).as_secs_f64();
        assert!((n * 0.8..=n * 1.2).contains(&v))
    }
    let (c, mut rx, _tmp) = start(doc(vec![device(
        "d",
        1,
        50,
        json!({"faults":[{"type":"comm","for":"1m"}]}),
    )]))
    .await;
    let mut times = vec![];
    timeout(Duration::from_secs(15), async {
        while let Some(e) = rx.recv().await {
            if e.payload["state"] == "Backoff" {
                times.push(e.ts);
                if times.len() == 5 {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    for (pair, min) in times.windows(2).zip([40, 80, 160, 160]) {
        assert!(pair[1] - pair[0] >= min - 2)
    }
    c.shutdown().await
}
#[cfg(debug_assertions)]
#[tokio::test]
async fn ac_m3_08_watchdog() {
    let (c, mut rx, _tmp) = start(doc(vec![
        device("d", 1, 40, json!({})),
        device("other", 1, 40, json!({})),
    ]))
    .await;
    poll(|| c.stats().values().all(|s| s.total.samples > 1)).await;
    let stalled = Instant::now();
    c.stall_scan_for_test("d", "a");
    let before = c.stats();
    timeout(Duration::from_secs(20), async {
        loop {
            let e = rx.recv().await.unwrap();
            if e.kind == octavia_sdk::EventKind::System && e.source == "d" {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!((9..15).contains(&stalled.elapsed().as_secs()));
    assert!(c.stats()["other"].total.samples > before["other"].total.samples + 5);
    poll(|| c.stats()["d"].total.samples > before["d"].total.samples + 3).await;
    c.shutdown().await
}
#[tokio::test]
async fn ac_m3_07_simulator() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("values.csv");
    tokio::fs::write(&path, "a,b\n1,25\n").await.unwrap();
    let csv = format!("csv(file={},column=b,speed=2,loop=true)", path.display());
    let addresses = [
        "const(v=1)",
        "sine(amp=2,period=4)",
        "square()",
        "triangle()",
        "sawtooth()",
        "walk(step=3)",
        "lag(target=1)",
        "steps(values=8;2,hold=3)",
        &csv,
        "const(v=2)",
        "const(v=3)",
        "const(v=4)",
        "const(v=5)",
        "const(v=6)",
    ];
    let mut d = device(
        "d",
        addresses.len(),
        50,
        json!({"mode":"subscribe","faults":[
        {"type":"freeze","for":"1m","points":&addresses[1..8]},
        {"type":"limit","for":"1m","points":[addresses[9]],"value":80},
        {"type":"drift","for":"1m","points":[addresses[10]],"rate":2},
        {"type":"quality","for":"1m","points":[addresses[11]],"quality":"bad"},
        {"type":"invalid","for":"1m","points":[addresses[12]],"value":"nan"},
        {"type":"spike","for":"1m","points":[addresses[13]],"magnitude":100},
        {"type":"slow","for":"1m","delay":"20ms"},
        {"type":"comm","start":"2s","for":"1s"}
        ]}),
    );
    for (p, a) in d["points"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .zip(addresses)
    {
        p["address"] = json!(a)
    }
    let (c, _rx, _tmp) = start(doc(vec![d])).await;
    let handle = |n: usize| c.handle(&format!("d_{}", n - 1)).unwrap();
    poll(|| c.latest(handle(14)).is_some()).await;
    let number = |h| match c.latest(handle(h)).unwrap().value {
        octavia_sdk::Value::F64(x) => x,
        _ => panic!(),
    };
    for (h, x) in (1..).zip([1., 0., 1., -1., -1., 0., 0., 8., 25., 81.]) {
        assert_eq!(number(h), x)
    }
    assert!(number(13).is_nan());
    assert!(c.latest(handle(12)).unwrap().quality.is_bad());
    poll(|| number(14) == 6. && number(11) > 3.2).await;
    assert!(c.stats()["d"].total.p50 >= Duration::from_millis(15));
    poll(|| c.stats()["d"].state == State::Backoff).await;
    poll(|| c.stats()["d"].state == State::Online).await;
    c.shutdown().await
}
#[tokio::test]
async fn ac_m3_apply_add_period_params_remove() {
    let other = device("other", 1, 40, json!({}));
    let mut old = doc(vec![other.clone()]);
    let (mut c, mut rx, _tmp) = start(old.clone()).await;
    poll(|| c.stats()["other"].total.samples >= 3).await;
    let stable = c.handle("other_0");
    let mut last = c.stats()["other"].total.samples;
    let mut previous = None;
    let mut removed = None;
    for (n, period, seed) in [
        (1, 200, 0),
        (1, 30, 0),
        (2, 30, 0),
        (1, 30, 1),
        (0, 30, 1),
        (1, 30, 1),
    ] {
        let mut devices = vec![other.clone()];
        if n > 0 {
            devices.push(device("new", n, period, json!({"seed":seed})))
        }
        let new = doc(devices);
        let plan = octavia_config::plan(&old, &new);
        c.apply(new.clone(), plan).await.unwrap();
        old = new;
        assert_eq!(c.handle("other_0"), stable);
        if n > 0 {
            let h = c.handle("new_0").unwrap();
            if let Some(old_h) = previous {
                assert_eq!(h, old_h)
            }
            previous = Some(h);
            let count = c.stats()["new"].total.reads;
            poll(|| c.stats()["new"].total.reads >= count + 3 && c.latest(h).is_some()).await;
            assert_eq!(c.handle("new_1").is_some(), n == 2);
        } else {
            assert!(!c.stats().contains_key("new"));
            removed = previous.take();
            assert!(c.latest(removed.unwrap()).is_none());
        }
        poll(|| c.stats()["other"].total.samples > last).await;
        last = c.stats()["other"].total.samples;
    }
    assert!(c.handle("new_0").unwrap() > removed.unwrap());
    let mut online = 0;
    while let Ok(e) = rx.try_recv() {
        if e.source == "other" && e.payload["state"] == "Online" {
            online += 1
        }
    }
    assert_eq!(online, 1);
    assert_eq!(c.stats()["other"].total.failures, 0);
    c.shutdown().await
}

#[tokio::test]
async fn ac_m3_apply_restart_channel() {
    let mut old = doc(vec![device("left", 1, 50, json!({}))]);
    let mut right = doc(vec![device("right", 1, 50, json!({}))])
        .channels
        .remove(0);
    right.id = "second".into();
    old.channels.push(right);
    let (mut c, mut rx, _tmp) = start(old.clone()).await;
    poll(|| c.stats().values().all(|s| s.total.samples >= 3)).await;
    let count = c.stats()["right"].total.samples;
    let mut updated = old.clone();
    updated.channels[0].params.insert("seed".into(), json!(77));
    let plan = octavia_config::plan(&old, &updated);
    c.apply(updated, plan).await.unwrap();
    poll(|| c.stats()["left"].total.samples >= 2 && c.stats()["right"].total.samples >= count + 2)
        .await;
    let mut online = vec![];
    while let Ok(e) = rx.try_recv() {
        if e.payload["state"] == "Online" {
            online.push(e.source)
        }
    }
    online.sort();
    assert_eq!(online, ["left", "left", "right"]);
    c.shutdown().await;
}

#[tokio::test]
async fn ac_m10_03_scan_restart_requires_progress() {
    let options = Options {
        watchdog_period: Duration::from_millis(50),
        stall_timeout: Duration::from_secs(1),
        ..Default::default()
    };
    let (c, mut rx, _tmp) = start_with(doc(vec![device("d", 1, 40, json!({}))]), options).await;
    poll(|| c.stats()["d"].total.samples > 1).await;
    let stale = Duration::from_millis(500);
    async fn restart(rx: &mut mpsc::Receiver<Event>) -> Event {
        timeout(Duration::from_secs(4), async {
            loop {
                let e = rx.recv().await.unwrap();
                if e.kind == octavia_sdk::EventKind::System
                    && e.source == "d"
                    && e.payload["watchdog"] == "a"
                {
                    return e;
                }
            }
        })
        .await
        .unwrap()
    }

    // A one-shot stall clears when the replacement task starts scanning.
    c.stall_scan_for_test("d", "a");
    poll(|| !c.liveness(stale)).await;
    restart(&mut rx).await;
    let samples = c.stats()["d"].total.samples;
    poll(|| c.stats()["d"].total.samples > samples && c.liveness(stale)).await;

    // A persistent freeze survives replacement, including repeated retries.
    c.stall_scans_for_test();
    let first = restart(&mut rx).await;
    assert!(!c.liveness(stale));
    let second = restart(&mut rx).await;
    assert!(!c.liveness(stale));
    assert!(second.ts - first.ts >= 990);
    c.shutdown().await;
}

#[tokio::test]
async fn ac_m10_03_idle_scan_liveness_without_sinks() {
    let mut idle = device("idle", 1, 5000, json!({}));
    idle["points"][0]["address"] = json!("const(v=1)");
    let (c, _rx, _tmp) = start(doc(vec![idle])).await;
    poll(|| c.stats()["idle"].total.samples > 0).await;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(12) {
        assert_eq!(c.stats()["idle"].state, State::Online);
        assert!(
            c.liveness(Duration::from_secs(2)),
            "idle at {:?}",
            started.elapsed()
        );
        sleep(Duration::from_millis(100)).await;
    }
    assert!(c.stats()["idle"].total.samples >= 3);
    c.shutdown().await;
}
