#![allow(clippy::unwrap_used)]
use octavia_config::Step;
use octavia_core::pipeline::Pipeline;
use octavia_plugin_host::{
    wasm::{Limits, Module},
    PluginCatalog,
};
use octavia_sdk::{Event, EventKind, Quality, Sample, Severity, Value};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

fn build() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../processors");
        assert!(Command::new(env!("CARGO"))
            .current_dir(&root)
            .args([
                "build",
                "--workspace",
                "--release",
                "--target",
                "wasm32-wasip2",
                "--target-dir",
                "target"
            ])
            .status()
            .unwrap()
            .success());
        root
    })
}
fn install(root: &Path, name: &str, module: &str, version: &str) -> PathBuf {
    let dir = root.join(format!("octavia.processor.{name}/{version}"));
    fs::create_dir_all(&dir).unwrap();
    let manifest = fs::read_to_string(build().join(name).join("plugin.json")).unwrap();
    fs::write(
        dir.join("plugin.json"),
        manifest.replace("\"0.1.0\"", &format!("\"{version}\"")),
    )
    .unwrap();
    let file = |s: &str| format!("{}.wasm", s.replace('-', "_"));
    fs::copy(
        build()
            .join("target/wasm32-wasip2/release")
            .join(file(module)),
        dir.join(file(name)),
    )
    .unwrap();
    dir
}
struct Fixture {
    root: tempfile::TempDir,
    p: Pipeline,
    events: mpsc::UnboundedReceiver<Event>,
}
impl Fixture {
    async fn new() -> Self {
        tokio::task::spawn_blocking(|| {
            let root = tempfile::tempdir().unwrap();
            for name in [
                "scale",
                "null-filter",
                "spike",
                "smooth",
                "deadband",
                "range",
                "alarm",
                "freeze",
                "expr",
                "round",
            ] {
                install(root.path(), name, name, "0.1.0");
            }
            let catalog = PluginCatalog::scan_with_dev_mode(root.path(), true);
            assert_eq!(catalog.plugins.len(), 10, "{:?}", catalog.events);
            let (tx, events) = mpsc::unbounded_channel();
            Self {
                root,
                p: Pipeline::new(
                    Arc::new(catalog),
                    2,
                    Limits {
                        fuel: 5_000_000,
                        ..Default::default()
                    },
                    tx,
                ),
                events,
            }
        })
        .await
        .unwrap()
    }
    async fn config(&self, steps: serde_json::Value) {
        self.p
            .configure(
                "d".into(),
                vec![(1, serde_json::from_value(steps).unwrap())],
                Default::default(),
            )
            .await
            .unwrap()
    }
    async fn one(&self, x: f64) -> Sample {
        self.p
            .process("d", vec![sample(1, x)])
            .await
            .unwrap()
            .remove(0)
    }
    async fn reload(&self, name: &str, module: &str) {
        let (root, n, m) = (
            self.root.path().to_owned(),
            name.to_owned(),
            module.to_owned(),
        );
        let path = tokio::task::spawn_blocking(move || install(&root, &n, &m, "0.2.0"))
            .await
            .unwrap();
        self.p
            .reload_operator(&format!("octavia.processor.{name}"), path)
            .await
            .unwrap()
    }
}
fn sample(point: u32, x: f64) -> Sample {
    Sample {
        point,
        source_ts: 0,
        server_ts: 0,
        value: Value::F64(x),
        quality: Quality::good(),
        flags: 0,
    }
}
fn five() -> serde_json::Value {
    json!([{"use":"scale","k":2},{"use":"null-filter","mode":"drop"},{"use":"spike","max_jump":6},{"use":"smooth","mode":"mean","window":2},{"use":"deadband","absolute":0}])
}
#[tokio::test]
async fn ac_m4_02_sequence() {
    let f = Fixture::new().await;
    f.config(five()).await;
    let result =
        f.p.process(
            "d",
            [1., f64::NAN, 3., 12., 3.].map(|x| sample(1, x)).to_vec(),
        )
        .await
        .unwrap();
    assert_eq!(result.len(), 3);
    for (s, y) in result.iter().zip([2., 4., 6.]) {
        let Value::F64(x) = s.value else { panic!() };
        assert!((x - y).abs() < 1e-9)
    }
    assert_eq!(result[2].quality, Quality::uncertain(Quality::SPIKE));
}
#[tokio::test]
async fn ac_m4_03_override() {
    let f = Fixture::new().await;
    for k in [2, 3] {
        let points=serde_json::from_value(json!([[1,[{"use":"tpl/t","overrides":[{"use":"scale","k":4}]}]],[2,[{"use":"tpl/t"}]]])).unwrap();
        f.p.configure(
            "d".into(),
            points,
            serde_json::from_value(json!({"t":[{"use":"scale","k":k,"b":1}]})).unwrap(),
        )
        .await
        .unwrap();
        let out =
            f.p.process("d", vec![sample(1, 1.), sample(2, 1.)])
                .await
                .unwrap();
        assert_eq!(out[0].value, Value::F64(4.));
        assert_eq!(out[1].value, Value::F64(f64::from(k + 1)));
    }
}
#[tokio::test]
async fn ac_m4_04_quality() {
    let f = Fixture::new().await;
    f.config(json!([{"use":"range","min":0,"max":2,"clamp":true},{"use":"alarm","h":2}]))
        .await;
    let mut bad = sample(1, 9.);
    bad.quality = Quality::bad(1);
    let out =
        f.p.process("d", vec![bad.clone(), sample(1, 3.)])
            .await
            .unwrap();
    assert_eq!(out[0], bad);
    assert_eq!(out[1].quality, Quality::uncertain(4));
    assert_eq!(out[1].flags, 4);
}
#[tokio::test]
async fn ac_m4_05_fuel() {
    let mut f = Fixture::new().await;
    f.config(json!([{"use":"scale","k":2}])).await;
    f.reload("scale", "runaway").await;
    for _ in 0..5 {
        let s = f.one(3.).await;
        assert_eq!(s.value, Value::F64(3.));
        assert_eq!(s.quality, Quality::uncertain(8))
    }
    assert_eq!(f.one(3.).await.value, Value::F64(6.));
    let event = f.events.try_recv().unwrap();
    assert_eq!(
        (event.kind, event.severity),
        (EventKind::PluginState, Severity::Major)
    );
    assert_eq!(f.p.stats("d")["octavia.processor.scale"].failures, 5);
}
#[tokio::test]
async fn ac_m4_06_memory() {
    let mut f = Fixture::new().await;
    let root = f.root.path().to_owned();
    tokio::task::spawn_blocking(move || {
        // Replace the scale binary before the first resolution, with no fallback.
        let path = install(&root, "scale", "hungry", "0.1.0");
        let mut guest = Module::load(path.join("scale.wasm"), Limits::default())
            .unwrap()
            .instantiate()
            .unwrap();
        assert!(guest.process(&[]).is_err());
        assert!(guest.describe().is_ok());
    })
    .await
    .unwrap();
    f.config(json!([{"use":"scale","k":3},{"use":"round","decimals":0}]))
        .await;
    for _ in 0..5 {
        let s = f.one(1.2).await;
        assert_eq!(s.value, Value::F64(1.));
        assert_eq!(s.quality, Quality::uncertain(Quality::OPERATOR_ERROR));
    }
    assert_eq!(f.events.try_recv().unwrap().payload["disabled"], true);
    assert_eq!(f.one(1.2).await.quality, Quality::good());
}
#[tokio::test]
async fn ac_m4_07_reload() {
    let f = Fixture::new().await;
    f.config(json!([{"use":"smooth","mode":"mean","window":2}]))
        .await;
    assert_eq!(f.one(2.).await.value, Value::F64(2.));
    let collect = async {
        for x in 3..=12 {
            assert_eq!(f.one(x as f64).await.value, Value::F64(x as f64 - 0.5));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::join!(collect, f.reload("smooth", "smooth"));
    assert_eq!(f.one(14.).await.value, Value::F64(13.));
}
#[tokio::test]
#[ignore = "release benchmark"]
async fn ac_m4_08_latency() {
    let f = Fixture::new().await;
    let steps: Vec<Step> = serde_json::from_value(five()).unwrap();
    for d in 0..10 {
        f.p.configure(
            d.to_string(),
            (0..1000).map(|i| (d * 1000 + i, steps.clone())).collect(),
            Default::default(),
        )
        .await
        .unwrap();
    }
    let mut times = vec![];
    for n in 0..1100 {
        let d = n % 10;
        let batch = (0..1000)
            .map(|i| sample(d * 1000 + i, f64::from(n / 10 % 4)))
            .collect();
        let start = Instant::now();
        let _ = f.p.process(&d.to_string(), batch).await.unwrap();
        if n >= 100 {
            times.push(start.elapsed())
        }
    }
    for d in 0..10 {
        let stats = f.p.stats(&d.to_string());
        assert_eq!(stats.len(), 5);
        assert!(stats.values().all(|s| s.reads == 110 && s.failures == 0));
    }
    times.sort();
    println!("p50 {:?} p99 {:?}", times[499], times[989]);
    assert!(times[989] <= Duration::from_millis(1));
}

#[test]
fn ac_m4_01_component_exports_and_batch_budget() {
    for (op, params) in [
        ("scale", json!({"k":1})),
        ("null_filter", json!({"mode":"bad"})),
        ("expr", json!({"expr":"sin(x)+sqrt(abs(x))"})),
        ("spike", json!({"window":3})),
        ("smooth", json!({"mode":"median","window":3})),
        ("deadband", json!({"percent":1})),
        ("round", json!({"decimals":2})),
        ("alarm", json!({"h":5})),
        ("freeze", json!({"duration_ms":20})),
        ("range", json!({"min":0,"max":10})),
    ] {
        let module = Module::load(
            build().join(format!("target/wasm32-wasip2/release/{op}.wasm")),
            Limits::default(),
        )
        .unwrap();
        let mut guest = module.instantiate().unwrap();
        let desc: serde_json::Value = serde_json::from_str(&guest.describe().unwrap()).unwrap();
        assert_eq!(
            desc["id"],
            format!("octavia.processor.{}", op.replace('_', "-"))
        );
        assert!(guest.configure(1, "{}").is_err());
        let params = params.to_string();
        let batch: Vec<_> = (0..10_000)
            .map(|point| {
                guest.configure(point, &params).unwrap();
                octavia_plugin_host::wasm::Sample {
                    point,
                    ts: 0,
                    value: 1.,
                    quality: 0,
                }
            })
            .collect();
        assert_eq!(guest.process(&batch).unwrap().len(), batch.len());
        let state = guest.snapshot().unwrap();
        guest.restore(&state).unwrap();
    }
}

#[tokio::test]
async fn ac_m4_03_core_apply_and_delivery() {
    use octavia_config::{parse_value, plan, StaticCatalog};
    use octavia_core::{Core, Policy};
    let (tmp, catalog) = tokio::task::spawn_blocking(|| {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("plugins");
        install(&root, "scale", "scale", "0.1.0");
        let driver = root.join("octavia.driver.simulator/0.1.0");
        fs::create_dir_all(&driver).unwrap();
        fs::write(
            driver.join("plugin.json"),
            include_str!("../../drivers/simulator/plugin/plugin.json"),
        )
        .unwrap();
        let output = Command::new(env!("CARGO"))
            .args([
                "build",
                "-p",
                "octavia-driver-simulator",
                "--message-format=json",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let bin = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find_map(|v| v["executable"].as_str().map(PathBuf::from))
            .unwrap();
        fs::copy(&bin, driver.join(bin.file_name().unwrap())).unwrap();
        (tmp, PluginCatalog::scan_with_dev_mode(root, true))
    })
    .await
    .unwrap();
    let doc = |k| {
        let mut schemas = StaticCatalog::default();
        for plugin in &catalog.plugins {
            schemas
                .schemas
                .entry(plugin.manifest.id.clone())
                .or_default()
                .insert(plugin.manifest.version.clone(), json!({}));
        }
        parse_value(json!({"version":1,"node":{"id":"node"},"pipelineTemplates":{"t":[{"use":"scale","k":k}]},
"channels":[{"id":"ch","driver":"octavia.driver.simulator","devices":[{"id":"d","scanGroups":{"a":"30ms"},"points":[
{"id":"a","name":"a","type":"float","address":"const(v=2)","scan":"a","pipeline":[{"use":"tpl/t"}]},
{"id":"b","name":"b","type":"float","address":"const(v=3)","scan":"a","pipeline":[{"use":"tpl/t"}]}]}]}]}),&schemas).unwrap()
    };
    let (first, second) = (doc(2), doc(3));
    let changes = plan(&first, &second);
    let (tx, _rx) = mpsc::channel(20);
    let mut core = Core::start(first, catalog, tmp.path().into(), tx, Default::default())
        .await
        .unwrap();
    let feed = core.bus.subscribe(64, Policy::DropOldest);
    let a = core.handle("a").unwrap();
    let b = core.handle("b").unwrap();
    for (factor, update) in [(2., None), (3., Some(changes))] {
        if let Some(changes) = update {
            core.apply(second.clone(), changes).await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let s = feed.receiver.recv().await.unwrap();
                if s.point == b
                    && s.value == Value::F64(3. * factor)
                    && core
                        .latest(a)
                        .is_some_and(|s| s.value == Value::F64(2. * factor))
                {
                    break;
                }
            }
        })
        .await
        .unwrap();
    }
    assert!(core.stats()["d"].operators["octavia.processor.scale"].reads >= 2);
    core.shutdown().await;
}
