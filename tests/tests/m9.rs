#![allow(clippy::unwrap_used)]
mod wasm_fixture;
use octavia_config::ConfigDocument;
use octavia_core::{Core, Policy};
use octavia_plugin_host::PluginCatalog;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};
use tokio::{
    fs,
    sync::mpsc,
    time::{sleep, timeout},
};

const ID: &str = "octavia.sink.mqtt";
fn binary(root: &Path) -> PathBuf {
    root.join("plugins/octavia.sink.mqtt/0.1.0")
        .join(format!("octavia-sink-mqtt{}", std::env::consts::EXE_SUFFIX))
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
                    "octavia-sink-mqtt",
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
            include_str!("../../sinks/mqtt/plugin/plugin.json"),
        )
        .unwrap();
        std::fs::copy(bin, target).unwrap();
    })
    .await
    .unwrap();
    tmp
}
async fn free_addr() -> std::net::SocketAddr {
    tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
}
async fn broker(
    preferred: Option<std::net::SocketAddr>,
    tls: Option<rumqttd::TlsConfig>,
) -> (
    std::net::SocketAddr,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    use rumqttd::*;
    loop {
        let addr = match preferred {
            Some(addr) => addr,
            None => free_addr().await,
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (failed_tx, failed_rx) = tokio::sync::oneshot::channel();
        let server_tls = tls.clone();
        let job = tokio::task::spawn_blocking(move || {
            let router = Router::new(
                0,
                RouterConfig {
                    max_connections: 32,
                    max_outgoing_packet_count: 100,
                    max_segment_size: 10240,
                    max_segment_count: 10,
                    ..Default::default()
                },
            );
            let mut server = Server::new(
                ServerSettings {
                    name: "m9".into(),
                    listen: addr,
                    tls: server_tls,
                    next_connection_delay_ms: 0,
                    connections: ConnectionSettings {
                        connection_timeout_ms: 1000,
                        max_payload_size: 4096,
                        max_inflight_count: 32,
                        dynamic_filters: true,
                        auth: None,
                        external_auth: None,
                    },
                },
                router.spawn(),
                protocol::v4::V4,
            );
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    tokio::select! {
                        _ = rx => {},
                        result = server.start(LinkType::Remote) => {
                            let _ = failed_tx.send(result.map_err(|error| format!("{error:?}")));
                        }
                    }
                })
        });
        tokio::select! {
            result = timeout(Duration::from_secs(15), async {
                while tokio::net::TcpStream::connect(addr).await.is_err() {
                    sleep(Duration::from_millis(30)).await;
                }
            }) => {
                result.unwrap();
                return (addr, tx, job);
            }
            result = failed_rx => {
                let _ = job.await;
                if preferred.is_some() {
                    panic!("broker failed to bind {addr}: {result:?}");
                }
            }
        }
    }
}
use rumqttc::{AsyncClient, Event, EventLoop, MqttOptions, Packet, Publish, QoS};
use std::net::SocketAddr;
fn doc(addr: SocketAddr) -> Value {
    json!({"version":1,"node":{"id":"test"},"sinks":[{"id":"out","plugin":ID,"params":{"broker":format!("tcp://{addr}"),"topics":{"point":true}}}],
"channels":[{"id":"ch","driver":"octavia.driver.simulator","devices":[{"id":"d","scanGroups":{"a":"1s"},"points":[{"id":"p","name":"Pressure","unit":"bar","type":"float","address":"const(v=1)","scan":"a"}]}]}]})
}
async fn start(root: &Path, d: Value) -> Core {
    let path = root.join("plugins");
    let catalog =
        tokio::task::spawn_blocking(move || PluginCatalog::scan_with_dev_mode(path, true))
            .await
            .unwrap();
    let cfg: ConfigDocument = serde_json::from_value(d).unwrap();
    Core::start(
        cfg,
        catalog,
        root.into(),
        mpsc::channel(100).0,
        Default::default(),
    )
    .await
    .unwrap()
}
struct Reader(AsyncClient, EventLoop);
async fn subscribe(addr: SocketAddr) -> Reader {
    subscribe_qos(addr, QoS::AtLeastOnce).await
}
async fn subscribe_qos(addr: SocketAddr, qos: QoS) -> Reader {
    let (c, mut el) = AsyncClient::new(
        MqttOptions::new(
            uuid::Uuid::new_v4().to_string(),
            addr.ip().to_string(),
            addr.port(),
        ),
        10,
    );
    c.subscribe("octavia/test/#", qos).await.unwrap();
    while !matches!(el.poll().await.unwrap(), Event::Incoming(Packet::SubAck(_))) {}
    Reader(c, el)
}
impl Reader {
    async fn get(&mut self, topic: &str) -> (Publish, Value) {
        let _client = &self.0;
        timeout(Duration::from_secs(25), async {
            loop {
                if let Event::Incoming(Packet::Publish(m)) = self.1.poll().await.unwrap() {
                    if m.topic == format!("octavia/test/{topic}") {
                        let v = serde_json::from_slice(&m.payload).unwrap();
                        return (m, v);
                    }
                }
            }
        })
        .await
        .unwrap()
    }
}
#[tokio::test]
async fn ac_m9_01() {
    let tmp = setup(false).await;
    let (addr, _stop, _job) = broker(None, None).await;
    let mut reader = subscribe(addr).await;
    let mut d = doc(addr);
    d["channels"][0]["devices"][0]["params"] = json!({"faults":[{"type":"invalid","value":"nan"}]});
    let core = start(tmp.path(), d).await;
    let (m, v) = reader.get("d").await;
    assert_eq!(m.qos, QoS::AtLeastOnce);
    let ts = v["ts"].as_i64().unwrap();
    let mut point = json!({"ts":ts,"id":"p","name":"Pressure","unit":"bar","value":null,"quality":"good","qualityCode":0});
    assert_eq!(
        v,
        json!({"ts":ts,"points":[point],"device":"d","node":"test"})
    );
    point["node"] = json!("test");
    point["device"] = json!("d");
    assert_eq!(reader.get("d/p").await.1, point);
    core.shutdown().await;
}
#[tokio::test]
#[ignore = "subprocess for M9-02"]
async fn engine_child() {
    let Some(root) = std::env::var_os("M9_CHILD") else {
        return;
    };
    let root = PathBuf::from(root);
    let d = serde_json::from_slice(&fs::read(root.join("config.json")).await.unwrap()).unwrap();
    let _core = start(&root, d).await;
    std::future::pending::<()>().await
}
#[tokio::test]
async fn ac_m9_02() {
    let tmp = setup(false).await;
    let (addr, _stop, _job) = broker(None, None).await;
    let mut reader = subscribe_qos(addr, QoS::AtMostOnce).await;
    let mut d = doc(addr);
    let p = &mut d["sinks"][0]["params"];
    p["qos"] = json!(0);
    p["retain"] = json!(true);
    p["fields"] = json!({"name":false,"unit":false});
    fs::write(tmp.path().join("config.json"), d.to_string())
        .await
        .unwrap();
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "engine_child", "--nocapture"])
        .env("M9_CHILD", tmp.path())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    assert_eq!(reader.get("status").await.1, json!({"online":true}));
    let (m, v) = reader.get("d/p").await;
    assert_eq!(m.qos, QoS::AtMostOnce);
    assert!(v.get("name").is_none() && v.get("unit").is_none());
    let mut late = subscribe_qos(addr, QoS::AtMostOnce).await;
    assert!(late.get("d/p").await.0.retain);
    child.kill().await.unwrap();
    assert_eq!(reader.get("status").await.1, json!({"online":false}));
}
async fn recovery(seconds: u64) {
    let tmp = setup(false).await;
    let (addr, stop, job) = broker(None, None).await;
    let mut reader = subscribe(addr).await;
    let core = start(tmp.path(), doc(addr)).await;
    reader.get("d/p").await;
    // Allow the last warm-up PUBACK to reach the publisher before
    // cutting the connection. A lost ACK legitimately causes replay.
    timeout(Duration::from_secs(5), async {
        while core.stats().sinks["out"].health["queueEntries"] != 0
            || core.stats().sinks["out"].health["connected"] != true
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let feed = core
        .bus
        .subscribe(seconds as usize + 60, Policy::DropOldest);
    stop.send(()).unwrap();
    job.await.unwrap();
    sleep(Duration::from_secs(seconds)).await;
    let mut expected = vec![];
    while let Ok(s) = feed.receiver.try_recv() {
        expected.push(s.source_ts)
    }
    assert!(expected.len() >= seconds as usize - 1);
    let (replay_addr, _stop, _job) = broker(Some(addr), None).await;
    assert_eq!(replay_addr, addr);
    let mut reader = subscribe(addr).await;
    let mut received = vec![];
    let mut skipped = 0;
    while received.len() < expected.len() {
        let ts = reader.get("d/p").await.1["ts"].as_i64().unwrap();
        // QoS 1 may replay one unacknowledged publish from just before the cut.
        if received.is_empty() && ts < expected[0] {
            skipped += 1;
            assert!(skipped <= 1, "multiple pre-outage samples replayed");
            continue;
        }
        received.push(ts);
    }
    assert_eq!(received, expected);
    assert!(reader.get("d/p").await.1["ts"].as_i64().unwrap() > expected[expected.len() - 1]);
    eprintln!(
        "M9-04 outage {seconds}s, collected {}, replayed {}, skipped {skipped} pre-outage",
        expected.len(),
        received.len()
    );
    core.shutdown().await;
}
#[tokio::test]
async fn ac_m9_04_short() {
    recovery(20).await
}
#[tokio::test]
#[ignore = "five minute outage"]
async fn ac_m9_04() {
    recovery(
        std::env::var("OCTAVIA_M9_04_SECONDS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(300),
    )
    .await
}
#[tokio::test]
async fn ac_m9_05() {
    let tmp = setup(true).await;
    let (addr, _stop, _job) = broker(None, None).await;
    let mut reader = subscribe(addr).await;
    let mut d = doc(addr);
    let dev = &mut d["channels"][0]["devices"][0];
    dev["scanGroups"]["a"] = json!("100ms");
    dev["params"] = json!({"faults":[{"type":"limit","value":9,"start":"200ms","for":"2s"}]});
    dev["points"][0]["pipeline"] = json!([{"use":"alarm","h":5}]);
    let core = start(tmp.path(), d).await;
    let v = loop {
        let (_, v) = reader.get("events").await;
        if v["kind"] == "alarm" {
            break v;
        }
    };
    assert_eq!(v.as_object().unwrap().len(), 6);
    assert_eq!(v["source"], "p");
    assert_eq!(v["payload"]["action"], "transition");
    assert!(v["ts"].is_i64() && v["severity"].is_string() && v["id"].is_string());
    core.shutdown().await;
}
async fn tls(mosquitto: bool) {
    use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
    if mosquitto
        && tokio::process::Command::new("mosquitto")
            .arg("-h")
            .output()
            .await
            .is_err()
    {
        eprintln!("M9-03 Mosquitto skipped: mosquitto missing from PATH");
        return;
    }
    let tmp = setup(false).await;
    let root = tmp.path();
    let mut params = CertificateParams::default();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params
        .distinguished_name
        .push(DnType::CommonName, "test root");
    let ca = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
    fs::write(root.join("ca.pem"), ca.pem()).await.unwrap();
    for name in ["client", "server"] {
        let key = KeyPair::generate().unwrap();
        let mut p = CertificateParams::new(vec!["127.0.0.1".into()]).unwrap();
        p.distinguished_name.push(DnType::CommonName, name);
        fs::write(
            root.join(format!("{name}.pem")),
            p.signed_by(&key, &ca).unwrap().pem(),
        )
        .await
        .unwrap();
        fs::write(root.join(format!("{name}.key")), key.serialize_pem())
            .await
            .unwrap();
    }
    let mut child = None;
    let (addr, _server) = if mosquitto {
        let user = if std::env::var("USER").as_deref() == Ok("root") {
            "user root\n"
        } else {
            ""
        };
        let mut listening_addr = None;
        let mut last_error = String::new();
        for _ in 0..5 {
            let addr = free_addr().await;
            let cfg = root.join("mosquitto.conf");
            fs::write(&cfg,format!("{user}listener {} 127.0.0.1\nallow_anonymous true\nrequire_certificate true\ncafile ca.pem\ncertfile server.pem\nkeyfile server.key\n",addr.port())).await.unwrap();
            let mut process = tokio::process::Command::new("mosquitto")
                .current_dir(root)
                .arg("-c")
                .arg(cfg)
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            // Drain stderr continuously (a full pipe would block mosquitto) and keep the
            // tail for the failure message.
            let stderr_tail = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
            if let Some(mut stderr) = process.stderr.take() {
                let tail = stderr_tail.clone();
                tokio::spawn(async move {
                    use tokio::io::AsyncReadExt;
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = stderr.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        let mut t = tail.lock().unwrap();
                        t.push_str(&String::from_utf8_lossy(&buf[..n]));
                        let excess = t.len().saturating_sub(4096);
                        if excess > 0 {
                            let cut = (excess..t.len())
                                .find(|&i| t.is_char_boundary(i))
                                .unwrap_or(0);
                            t.drain(..cut);
                        }
                    }
                });
            }
            let listening = timeout(Duration::from_secs(15), async {
                loop {
                    if process.try_wait().unwrap().is_some() {
                        return false;
                    }
                    if tokio::net::TcpStream::connect(addr).await.is_ok() {
                        return true;
                    }
                    sleep(Duration::from_millis(30)).await;
                }
            })
            .await
            .unwrap_or(false);
            if listening {
                child = Some(process);
                listening_addr = Some(addr);
                break;
            }
            // Keep mosquitto's own explanation for the failure message.
            let _ = process.kill().await;
            sleep(Duration::from_millis(100)).await;
            last_error = stderr_tail.lock().unwrap().clone();
        }
        let addr = listening_addr.unwrap_or_else(|| {
            panic!(
                "mosquitto did not start listening after several ports; last stderr:\n{last_error}"
            )
        });
        (addr, None)
    } else {
        let path = |s: &str| root.join(s).to_string_lossy().into_owned();
        let (addr, stop, job) = broker(
            None,
            Some(rumqttd::TlsConfig::Rustls {
                capath: Some(path("ca.pem")),
                certpath: path("server.pem"),
                keypath: path("server.key"),
            }),
        )
        .await;
        (addr, Some((stop, job)))
    };
    for valid in [true, false] {
        let mut d = doc(addr);
        let p = &mut d["sinks"][0]["params"];
        p["broker"] = json!(format!("tls://{addr}"));
        p["ca"] = json!(root.join("ca.pem"));
        if valid {
            p["clientCert"] = json!(root.join("client.pem"));
            p["clientKey"] = json!(root.join("client.key"));
        }
        let core = start(root, d).await;
        for _ in 0..100 {
            let h = &core.stats().sinks["out"].health;
            if h["connected"] == true || h["lastError"].as_str().is_some_and(|s| !s.is_empty()) {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let h = &core.stats().sinks["out"].health;
        assert_eq!(h["connected"], valid, "{h}");
        if !valid {
            assert!(!h["lastError"].as_str().unwrap().is_empty());
            assert!(core
                .recent_events(Some(octavia_sdk::EventKind::Buffer))
                .iter()
                .any(|e| e.source == "out" && e.payload["lastError"] == h["lastError"]));
        }
        core.shutdown().await;
    }
    if let Some(mut child) = child {
        child.kill().await.unwrap()
    }
}
#[tokio::test]
async fn ac_m9_03_tls() {
    tls(false).await
}
#[tokio::test]
async fn ac_m9_03_mosquitto() {
    tls(true).await
}

#[tokio::test]
async fn ac_m9_02_apply_and_clean_shutdown() {
    let tmp = setup(false).await;
    let (addr, _stop, _job) = broker(None, None).await;
    let mut reader = subscribe(addr).await;
    let mut d = doc(addr);
    d["channels"][0]["devices"][0]["points"][0]["storage"] = json!({"mode":"alarm-only"});
    let enabled: ConfigDocument = serde_json::from_value(d.clone()).unwrap();
    d["sinks"] = json!([]);
    let disabled: ConfigDocument = serde_json::from_value(d.clone()).unwrap();
    let mut core = start(tmp.path(), d).await;
    core.apply(enabled.clone(), octavia_config::plan(&disabled, &enabled))
        .await
        .unwrap();
    assert_eq!(reader.get("status").await.1, json!({"online":true}));
    assert_eq!(reader.get("d/p").await.1["value"], json!(1.0));
    assert_eq!(core.stats().sinks.len(), 1);
    core.apply(disabled.clone(), octavia_config::plan(&enabled, &disabled))
        .await
        .unwrap();
    assert!(core.stats().sinks.is_empty());
    assert_eq!(reader.get("status").await.1, json!({"online":false}));
    core.shutdown().await;
}
