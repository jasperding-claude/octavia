#![allow(clippy::unwrap_used)]
use octavia_plugin_host::{PluginCatalog, SidecarSupervisor, State, SupervisorConfig};
use octavia_sdk::{
    proto::{
        common::Empty,
        driver::{driver_client::DriverClient, *},
    },
    Quality, Sample, Value,
};
use octavia_tests::bin;
use serde_json::{json, Value as Json};
use std::time::Duration;
use tokio::{
    fs,
    process::Command,
    time::{sleep, timeout},
};
type Client = DriverClient<tonic::transport::Channel>;
const CONFIG: &str = include_str!("../../drivers/host/default.json");
async fn package(name: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp
        .path()
        .join(format!("plugins/octavia.driver.{name}/0.1.0"));
    fs::create_dir_all(&dir).await.unwrap();
    fs::copy(
        format!("../drivers/{name}/plugin/plugin.json"),
        dir.join("plugin.json"),
    )
    .await
    .unwrap();
    let exe = bin(&format!("octavia-driver-{name}")).await;
    fs::copy(&exe, dir.join(exe.file_name().unwrap()))
        .await
        .unwrap();
    tmp
}
async fn start(name: &str) -> (tempfile::TempDir, SidecarSupervisor, Client) {
    let tmp = package(name).await;
    let dir = tmp.path().join("plugins");
    let plugin = tokio::task::spawn_blocking(move || {
        PluginCatalog::scan_with_dev_mode(dir, true)
            .plugins
            .pop()
            .unwrap()
    })
    .await
    .unwrap();
    let s = SidecarSupervisor::start(
        plugin,
        name.into(),
        tmp.path(),
        SupervisorConfig {
            sample_interval: Duration::from_secs(1),
            ..Default::default()
        },
        tokio::sync::mpsc::unbounded_channel().0,
    )
    .await
    .unwrap();
    timeout(
        Duration::from_secs(20),
        s.state().wait_for(|v| *v == State::Ready),
    )
    .await
    .unwrap()
    .unwrap();
    let c = DriverClient::new(s.channel().unwrap());
    (tmp, s, c)
}
async fn open(c: &mut Client, id: &str, j: Json) {
    c.open_session(ConnectRequest {
        device_id: id.into(),
        params_json: j.to_string(),
    })
    .await
    .unwrap();
}
fn point(address: &str, t: &str) -> PointRef {
    PointRef {
        address: address.into(),
        data_type: t.into(),
        length: (t == "string").then_some(3),
        ..Default::default()
    }
}
fn batch(id: &str, mut points: Vec<PointRef>) -> ReadBatchRequest {
    for (i, p) in points.iter_mut().enumerate() {
        p.handle = i as u32
    }
    ReadBatchRequest {
        device_id: id.into(),
        period_ms: 5000,
        points,
    }
}
async fn read(c: &mut Client, r: ReadBatchRequest) -> Vec<Sample> {
    let mut samples = c
        .read_batch(r)
        .await
        .unwrap()
        .into_inner()
        .samples
        .into_iter()
        .map(|v| Sample::try_from(v).unwrap())
        .collect::<Vec<_>>();
    samples.sort_by_key(|s| s.point);
    samples
}
fn host(names: &[&str]) -> ReadBatchRequest {
    batch("host", names.iter().map(|n| point(n, "")).collect())
}
async fn overhead(minutes: u64) {
    let (_tmp, s, mut c) = start("host").await;
    open(&mut c, "host", json!({})).await;
    let doc: Json = serde_json::from_str(CONFIG).unwrap();
    let r = batch(
        "host",
        doc["channels"][0]["devices"][0]["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| point(p["address"].as_str().unwrap(), ""))
            .collect(),
    );
    let mut cpu = 0.;
    let mut rss = 0;
    let mut private = None;
    let mut ticks = tokio::time::interval(Duration::from_secs(1));
    ticks.tick().await;
    for i in 0..minutes * 60 {
        if i % 5 == 0 {
            assert_eq!(read(&mut c, r.clone()).await.len(), r.points.len())
        }
        ticks.tick().await;
        let m = s.metrics().pop().unwrap();
        cpu += m.cpu_percent;
        rss = rss.max(m.rss_bytes);
        private = private.max(m.private_bytes);
    }
    s.stop().await;
    cpu /= (minutes * 60) as f32;
    let measured = format!("M8-15 CPU {cpu}% peak RSS {rss} bytes peak private_bytes {private:?}");
    eprintln!("{measured}");
    if let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY") {
        use tokio::io::AsyncWriteExt;
        let mut summary = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .await
            .unwrap();
        summary
            .write_all(format!("{measured}\n").as_bytes())
            .await
            .unwrap();
        summary.flush().await.unwrap();
    }
    #[cfg(windows)]
    let memory = private.unwrap_or_else(|| panic!("Windows private_bytes unavailable: {measured}"));
    #[cfg(not(windows))]
    let memory = rss;
    assert!(cpu < 1.0, "expected CPU < 1%: {measured}");
    assert!(memory < 20_000_000, "expected memory < 20 MB: {measured}");
}
#[tokio::test]
async fn ac_m8_15_short() {
    overhead(1).await
}
#[tokio::test]
#[ignore]
async fn ac_m8_15_long() {
    overhead(
        std::env::var("OCTAVIA_M8_15_MINUTES")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(60),
    )
    .await
}
#[tokio::test]
async fn ac_m8_13() {
    let (_tmp, s, mut c) = start("host").await;
    open(&mut c, "host", json!({})).await;
    let v = read(
        &mut c,
        host(&["temp.nonexistent-test-sensor", "uptime", "mem.total"]),
    )
    .await;
    assert_eq!(v[0].quality, Quality::bad(Quality::INVALID_VALUE));
    assert!(v[1..].iter().all(|v| v.quality.is_good()));
    assert!(c.health(Empty {}).await.unwrap().into_inner().healthy);
    s.stop().await
}
mod slave {
    use std::sync::{Arc, Mutex};
    use tokio_modbus::prelude::*;
    #[derive(Clone, Default)]
    pub struct Sim(pub Arc<Mutex<Memory>>);
    #[derive(Default)]
    pub struct Memory {
        pub words: Vec<u16>,
        pub coils: Vec<bool>,
        pub requests: usize,
    }
    impl tokio_modbus::server::Service for Sim {
        type Request = SlaveRequest<'static>;
        type Response = Response;
        type Exception = ExceptionCode;
        type Future = std::future::Ready<Result<Response, ExceptionCode>>;
        fn call(&self, r: Self::Request) -> Self::Future {
            let mut m = self.0.lock().unwrap();
            m.requests += 1;
            std::future::ready(Ok(match r.request {
                Request::ReadCoils(a, n) => {
                    Response::ReadCoils(m.coils[a as usize..(a + n) as usize].to_vec())
                }
                Request::ReadDiscreteInputs(_, n) => {
                    Response::ReadDiscreteInputs(vec![true; n as usize])
                }
                Request::ReadInputRegisters(_, n) => {
                    Response::ReadInputRegisters(vec![r.slave as u16; n as usize])
                }
                Request::ReadHoldingRegisters(a, n) => {
                    let Some(v) = m.words.get(a as usize..a as usize + n as usize) else {
                        return std::future::ready(Err(ExceptionCode::IllegalDataAddress));
                    };
                    Response::ReadHoldingRegisters(v.to_vec())
                }
                Request::WriteSingleRegister(a, v) => {
                    m.words[a as usize] = v;
                    Response::WriteSingleRegister(a, v)
                }
                Request::WriteSingleCoil(a, v) => {
                    m.coils[a as usize] = v;
                    Response::WriteSingleCoil(a, v)
                }
                Request::WriteMultipleRegisters(a, w) => {
                    m.words[a as usize..a as usize + w.len()].copy_from_slice(&w);
                    Response::WriteMultipleRegisters(a, w.len() as u16)
                }
                Request::WriteMultipleCoils(a, w) => {
                    m.coils[a as usize..a as usize + w.len()].copy_from_slice(&w);
                    Response::WriteMultipleCoils(a, w.len() as u16)
                }
                _ => return std::future::ready(Err(ExceptionCode::IllegalFunction)),
            }))
        }
    }
}
#[tokio::test]
async fn ac_m8_02() {
    let (_tmp, s, mut c) = start("modbus").await;
    let sock = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = sock.local_addr().unwrap().port();
    let sim = slave::Sim::default();
    let mem = sim.0.clone();
    mem.lock().unwrap().words = vec![0; 64];
    mem.lock().unwrap().coils = vec![false; 8];
    tokio::spawn(async move {
        tokio_modbus::server::tcp::Server::new(sock)
            .serve(
                &|stream, _| std::future::ready(Ok(Some((sim.clone(), stream)))),
                |_| {},
            )
            .await
            .unwrap()
    });
    open(&mut c,"d",json!({"mode":"tcp","host":"127.0.0.1","port":port,"write":true,"wordOrder":"little","unitId":3})).await;
    c.write(WriteRequest {
        device_id: "d".into(),
        point: Some(point("00002", "bool")),
        value: Some(Value::Str("[true,false,true]".into()).into()),
    })
    .await
    .unwrap();
    assert_eq!(&mem.lock().unwrap().coils[1..4], &[true, false, true]);
    let mut points = vec![];
    let mut expected = vec![];
    for (a, t, v) in [
        ("00001", "bool", Value::Bool(true)),
        ("40001", "int16", Value::I64(-1)),
        ("40002", "uint16", Value::I64(65535)),
        ("40003", "int32", Value::I64(-120000)),
        ("40005", "uint32", Value::I64(100000)),
        ("40007", "float32", Value::F64(1.25)),
        ("40009", "float64", Value::F64(-1.125)),
        ("40013", "int64", Value::I64(-8888888888)),
        ("40017", "uint64", Value::I64(8888888888)),
        ("40021", "string", Value::Str("abc".into())),
    ] {
        let p = point(a, t);
        c.write(WriteRequest {
            device_id: "d".into(),
            point: Some(p.clone()),
            value: Some(v.clone().into()),
        })
        .await
        .unwrap();
        points.push(p);
        expected.push(v);
    }
    assert_eq!(&mem.lock().unwrap().words[6..8], &[0, 0x3fa0]);
    points.extend([
        point("10001", "bool"),
        point("30001", "uint16"),
        point("400001.3", "bool"),
    ]);
    expected.extend([Value::Bool(true), Value::I64(3), Value::Bool(true)]);
    let before = mem.lock().unwrap().requests;
    let result = read(&mut c, batch("d", points)).await;
    assert_eq!(
        result.into_iter().map(|v| v.value).collect::<Vec<_>>(),
        expected
    );
    assert_eq!(mem.lock().unwrap().requests, before + 4);
    let counts: Json =
        serde_json::from_str(&c.health(Empty {}).await.unwrap().into_inner().message).unwrap();
    assert_eq!(counts["d"], before + 4);
    assert_eq!(
        read(&mut c, batch("d", vec![point("40100", "int16")])).await[0].quality,
        Quality::bad(Quality::CONFIG_ERROR)
    );
    s.stop().await
}
#[cfg(target_os = "linux")]
#[tokio::test]
async fn ac_m8_03() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut pair = match Command::new("socat")
        .args(["-d", "-d", "pty,raw,echo=0", "pty,raw,echo=0"])
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skip M8-03: socat missing");
            return;
        }
        Err(e) => panic!("{e}"),
    };
    let mut lines = BufReader::new(pair.stderr.take().unwrap()).lines();
    let mut paths = vec![];
    while paths.len() < 2 {
        if let Some((_, p)) = lines
            .next_line()
            .await
            .unwrap()
            .unwrap()
            .split_once("PTY is ")
        {
            paths.push(p.to_string())
        }
    }
    let (_tmp, s, mut c) = start("modbus").await;
    let server = tokio_modbus::server::rtu::Server::new_from_path(&paths[0], 9600).unwrap();
    let sim = slave::Sim::default();
    let mem = sim.0.clone();
    tokio::spawn(server.serve_forever(sim));
    let mut tasks = vec![];
    for unit in 1..=3 {
        let id = format!("d{unit}");
        open(
            &mut c,
            &id,
            json!({"mode":"rtu","port":paths[1],"unitId":unit,"interFrameMs":3}),
        )
        .await;
        let mut client = c.clone();
        tasks.push(tokio::spawn(async move {
            for _ in 0..10 {
                let v = read(&mut client, batch(&id, vec![point("30001", "uint16")])).await;
                assert_eq!(v[0].value, Value::I64(unit))
            }
        }));
    }
    for task in tasks {
        task.await.unwrap()
    }
    assert_eq!(mem.lock().unwrap().requests, 30);
    s.stop().await
}
#[cfg(not(target_os = "linux"))]
#[test]
fn ac_m8_03() {
    eprintln!("skip M8-03: Linux socat only")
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
                    name: "m8".into(),
                    listen: addr,
                    tls: None,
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
#[tokio::test]
async fn ac_m8_07() {
    use rumqttc::*;
    let tmp = package("mqtt-sub").await;
    let dir = tmp.path().join("plugins");
    let catalog = tokio::task::spawn_blocking(move || PluginCatalog::scan_with_dev_mode(dir, true))
        .await
        .unwrap();
    let (addr, stop, job) = broker(None).await;
    let mut stop = Some(stop);
    let mut job = Some(job);
    let points = [
        "a/+#$.temp",
        "b#$.press.values[1]",
        "c#$[?name=='temp'].value",
        "d#$",
    ]
    .iter()
    .enumerate()
    .map(|(i, a)| json!({"id":format!("p{i}"),"name":"v","type":"float","address":a,"scan":"a"}))
    .collect::<Vec<_>>();
    let doc=serde_json::from_value(json!({"version":1,"node":{"id":"test"},"channels":[{"id":"ch","driver":"octavia.driver.mqtt-sub","params":{"broker":format!("tcp://{addr}"),"clientId":"m8"},"devices":[{"id":"d","params":{"mode":"subscribe"},"scanGroups":{"a":"1s"},"points":points}]}]})).unwrap();
    let core = octavia_core::Core::start(
        doc,
        catalog,
        tmp.path().into(),
        tokio::sync::mpsc::channel(100).0,
        Default::default(),
    )
    .await
    .unwrap();
    let latest = |i| core.latest(core.handle(&format!("p{i}")).unwrap());
    for n in 0..2 {
        if n > 0 {
            let (broker_addr, next_stop, next_job) = broker(Some(addr)).await;
            assert_eq!(broker_addr, addr);
            stop = Some(next_stop);
            job = Some(next_job);
        }
        let (pubsub, mut events) =
            AsyncClient::new(MqttOptions::new("publisher", "127.0.0.1", addr.port()), 32);
        let worker = tokio::spawn(async move { while events.poll().await.is_ok() {} });
        let target = 21.5 + n as f64;
        timeout(Duration::from_secs(20), async {
            loop {
                for (topic, payload) in [
                    ("a/x", json!({"temp":target})),
                    ("b", json!({"press":{"values":[1,2,3]}})),
                    ("c", json!([{"name":"temp","value":12,"ts":42}])),
                    ("d", json!(21.5)),
                ] {
                    pubsub
                        .publish(topic, QoS::AtLeastOnce, false, payload.to_string())
                        .await
                        .unwrap()
                }
                sleep(Duration::from_millis(150)).await;
                if [
                    Value::F64(target),
                    Value::I64(2),
                    Value::I64(12),
                    Value::F64(21.5),
                ]
                .iter()
                .enumerate()
                .all(|(i, v)| latest(i).is_some_and(|s| s.quality.is_good() && s.value == *v))
                {
                    break;
                }
            }
        })
        .await
        .unwrap();
        stop.take().unwrap().send(()).unwrap();
        job.take().unwrap().await.unwrap();
        worker.abort();
        if n == 0 {
            timeout(Duration::from_secs(10), async {
                while !latest(0).unwrap().quality.is_bad() {
                    sleep(Duration::from_millis(50)).await
                }
            })
            .await
            .unwrap();
        }
    }
    core.shutdown().await
}
fn number(s: &Sample) -> f64 {
    assert!(s.quality.is_good());
    match s.value {
        Value::F64(v) => v,
        Value::I64(v) => v as f64,
        _ => panic!(),
    }
}
fn compare(name: &str, got: f64, reference: f64, scale: f64) {
    let err = 100. * (got - reference).abs() / scale;
    eprintln!("M8-11 {name} driver {got} reference {reference} error {err:.3}%");
    assert!(err < 5.)
}
#[cfg(target_os = "linux")]
#[tokio::test]
async fn ac_m8_11() {
    async fn cpu() -> (u64, u64) {
        let p = fs::read_to_string("/proc/stat").await.unwrap();
        let v: Vec<u64> = p
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .skip(1)
            .take(8)
            .map(|s| s.parse().unwrap())
            .collect();
        (v[0] + v[1] + v[2] + v[5] + v[6], v.iter().sum())
    }
    let (_tmp, s, mut c) = start("host").await;
    open(&mut c, "host", json!({})).await;
    let r = host(&[
        "cpu.usage",
        "mem.total",
        "mem.used",
        "disk./.total",
        "disk./.used",
        "net.lo.rx_bps",
        "host.source",
    ]);
    let first = read(&mut c, r.clone()).await;
    assert!(first[5].quality.is_bad());
    let a = cpu().await;
    let bytes = || async {
        fs::read_to_string("/sys/class/net/lo/statistics/rx_bytes")
            .await
            .unwrap()
            .trim()
            .parse::<u64>()
            .unwrap()
    };
    let start_bytes = bytes().await;
    let instant = std::time::Instant::now();
    let sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    for _ in 0..100 {
        sock.send_to(&[1; 1024], sock.local_addr().unwrap())
            .await
            .unwrap();
    }
    sleep(Duration::from_secs(2)).await;
    let v = read(&mut c, r).await;
    let b = cpu().await;
    let rate = (bytes().await - start_bytes) as f64 / instant.elapsed().as_secs_f64();
    compare("lo", number(&v[5]), rate, rate);
    let sys = fs::read_to_string("/proc/meminfo").await.unwrap();
    let mem = |key: &str| {
        sys.lines()
            .find(|l| l.starts_with(key))
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<f64>()
            .unwrap()
            * 1024.
    };
    let total = mem("MemTotal:");
    let used = total - mem("MemAvailable:");
    if v[6].value == Value::Str("host".into()) {
        compare("mem.total", number(&v[1]), total, total);
        compare("mem.used", number(&v[2]), used, used);
        compare(
            "cpu",
            number(&v[0]),
            100. * (b.0 - a.0) as f64 / (b.1 - a.1) as f64,
            100.,
        );
    }
    let stat = tokio::task::spawn_blocking(|| nix::sys::statvfs::statvfs("/").unwrap())
        .await
        .unwrap();
    let capacity = (stat.blocks() * stat.fragment_size()) as f64;
    let used = capacity - (stat.blocks_available() * stat.fragment_size()) as f64;
    compare("disk.total", number(&v[3]), capacity, capacity);
    compare("disk.used", number(&v[4]), used, used);
    s.stop().await
}
#[cfg(windows)]
#[tokio::test]
async fn ac_m8_11() {
    let (_tmp, s, mut c) = start("host").await;
    open(&mut c, "host", json!({})).await;
    let result=Command::new("powershell").args(["-NoProfile","-Command","$os=Get-CimInstance Win32_OperatingSystem; $d=Get-CimInstance Win32_LogicalDisk | Where-Object DeviceID -eq 'C:'; @($os.TotalVisibleMemorySize,$os.FreePhysicalMemory,$d.Size,$d.FreeSpace) | ConvertTo-Json"]).output().await.unwrap();
    let vals: Vec<f64> = serde_json::from_slice(&result.stdout).unwrap();
    let v = read(
        &mut c,
        host(&["mem.total", "mem.used", r"disk.C:\.total", r"disk.C:\.used"]),
    )
    .await;
    for (i, n) in [
        vals[0] * 1024.,
        (vals[0] - vals[1]) * 1024.,
        vals[2],
        vals[2] - vals[3],
    ]
    .into_iter()
    .enumerate()
    {
        compare("CIM", number(&v[i]), n, n)
    }
    s.stop().await
}
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore]
async fn ac_m8_12_docker() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = bin("octavia-driver-host").await;
    let name = format!("m8-{}", uuid::Uuid::new_v4());
    let result = Command::new("docker")
        .args([
            "run",
            "--rm",
            "-d",
            "--name",
            &name,
            "--cpus=1",
            "--memory=512m",
            "-v",
            &format!("{}:/driver:ro", exe.display()),
            "-v",
            &format!("{}:/ipc", tmp.path().display()),
            "ubuntu:24.04",
            "/driver",
            "--listen",
            "/ipc/host.sock",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let test = timeout(Duration::from_secs(15), async {
        loop {
            if let Ok(ch) =
                octavia_sdk::sidecar::connect_channel(tmp.path().join("host.sock")).await
            {
                let mut c = Client::new(ch);
                open(&mut c, "host", json!({})).await;
                let r = host(&["mem.total", "cpu.usage", "host.source"]);
                read(&mut c, r.clone()).await;
                sleep(Duration::from_secs(1)).await;
                break read(&mut c, r).await;
            }
            sleep(Duration::from_millis(100)).await
        }
    })
    .await;
    Command::new("docker")
        .args(["kill", &name])
        .output()
        .await
        .unwrap();
    let v = test.unwrap();
    assert_eq!(number(&v[0]), 536870912.);
    assert!((0.0..=105.).contains(&number(&v[1])));
    assert_ne!(v[2].value, Value::Str("host".into()))
}
#[tokio::test]
async fn ac_m8_14() {
    use rmcp::{
        transport::{
            streamable_http_client::StreamableHttpClientTransportConfig,
            StreamableHttpClientTransport,
        },
        ServiceExt,
    };
    let tmp = package("host").await;
    let (addr, _engine) = loop {
        let addr = free_addr().await;
        let mut engine = Command::new(bin("octavia-engine").await)
            .current_dir(tmp.path())
            .args([
                "run",
                "--listen",
                &addr.to_string(),
                "--dev-mode",
                "--data-dir",
                ".",
            ])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let listening = timeout(Duration::from_secs(15), async {
            loop {
                if engine.try_wait().unwrap().is_some() {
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
            break (addr, engine);
        }
    };
    let url = format!("http://{addr}/mcp");
    let cli = bin("octavia").await;
    let run = |args: &'static str| {
        let mut cmd = Command::new(&cli);
        cmd.current_dir(tmp.path())
            .env_remove("OCTAVIA_TOKEN")
            .args(["--data-dir", ".", "--url", &url, "--json"])
            .args(args.split_whitespace());
        async move {
            let out = cmd.output().await.unwrap();
            assert!(
                out.status.success(),
                "{args} {}",
                String::from_utf8_lossy(&out.stderr)
            );
            serde_json::from_slice::<Json>(&out.stdout).unwrap()
        }
    };
    let token = fs::read_to_string(tmp.path().join("admin.token"))
        .await
        .unwrap();
    let client = ()
        .serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token),
        ))
        .await
        .unwrap();
    for present in [true, false] {
        let mut doc: Json = serde_json::from_str(CONFIG).unwrap();
        if !present {
            doc["version"] = json!(2);
            doc["channels"] = json!([])
        }
        fs::write(tmp.path().join("cfg.yaml"), doc.to_string())
            .await
            .unwrap();
        run("config apply -f cfg.yaml").await;
        let list = run("device list").await;
        assert_eq!(
            list.as_array().unwrap().iter().any(|d| d["id"] == "host"),
            present,
            "{list}"
        );
        assert_eq!(
            client
                .list_all_resources()
                .await
                .unwrap()
                .iter()
                .any(|r| r.uri == "octavia://devices/host/live"),
            present
        );
    }
    let health = run("status").await;
    for k in ["cpu", "rss", "diskFree"] {
        assert!(health["engine"][k].is_number(), "{health}")
    }
}

#[path = "../../drivers/opcua/src/fixture.rs"]
mod ua_fixture;

fn ua_batch() -> ReadBatchRequest {
    let mut r = batch("ua", vec![point("nsu=urn:octavia:test;i=1", "int16")]);
    r.period_ms = 100;
    r
}
async fn ua_next(stream: &mut tonic::Streaming<SampleBatch>) -> Sample {
    let b = timeout(Duration::from_secs(5), stream.message())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    Sample::try_from(b.samples.into_iter().next().unwrap()).unwrap()
}
async fn ua_write(c: &mut Client, x: f64) -> Result<(), tonic::Status> {
    c.write(WriteRequest {
        device_id: "ua".into(),
        point: Some(point("ns=2;i=1", "int16")),
        value: Some(Value::F64(x).into()),
    })
    .await
    .map(|_| ())
}
async fn ua_roundtrip(c: &mut Client) {
    let mut stream = c.subscribe(ua_batch()).await.unwrap().into_inner();
    let first = ua_next(&mut stream).await;
    assert!(first.quality.is_good() && first.source_ts > 0);
    ua_write(c, 123.).await.unwrap();
    assert_eq!(read(c, ua_batch()).await[0].value, Value::I64(123));
    let changed = ua_next(&mut stream).await;
    assert_eq!(changed.value, Value::I64(123));
    assert!(changed.quality.is_good());
}
async fn ua_case(secure: bool) {
    let (tmp, s, mut c) = start("opcua").await;
    let server = ua_fixture::Server::start(&tmp.path().join("server"), 0, 42, 16).await;
    let pki = tmp.path().join("client");
    let mut j = json!({"endpoint":server.url(),"pkiDir":pki,"mode":"subscribe","securityPolicy":"None","securityMode":"None","auth":"anonymous"});
    if secure {
        j["securityPolicy"] = json!("Basic256Sha256");
        j["securityMode"] = json!("SignAndEncrypt");
        j["auth"] = json!({"username":"sample1","password":"sample1pwd"});
        let request = |params: &Json| ConnectRequest {
            device_id: "ua".into(),
            params_json: params.to_string(),
        };
        let e = c.open_session(request(&j)).await.unwrap_err();
        assert!(e.message().contains("rejected"), "{e:?}");
        let cert = fs::read_dir(pki.join("rejected"))
            .await
            .unwrap()
            .next_entry()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            fs::read(cert.path()).await.unwrap(),
            fs::read(tmp.path().join("server/own/cert.der"))
                .await
                .unwrap()
        );
        fs::create_dir_all(pki.join("trusted")).await.unwrap();
        fs::rename(cert.path(), pki.join("trusted").join(cert.file_name()))
            .await
            .unwrap();
        let mut wrong = j.clone();
        wrong["auth"]["password"] = json!("wrong");
        assert_eq!(
            c.open_session(request(&wrong)).await.unwrap_err().code(),
            tonic::Code::Unauthenticated
        );
    }
    open(&mut c, "ua", j).await;
    let values = read(
        &mut c,
        batch(
            "ua",
            (1..=15)
                .chain([999])
                .map(|i| point(&format!("ns=2;i={i}"), ""))
                .collect(),
        ),
    )
    .await;
    let expected = [
        Value::I64(42),
        Value::Bool(true),
        Value::I64(-1),
        Value::I64(2),
        Value::I64(3),
        Value::I64(-4),
        Value::I64(5),
        Value::I64(-6),
        Value::I64(7),
        Value::F64(1.5),
        Value::F64(2.5),
        Value::Str("hello".into()),
        Value::Str("text".into()),
        Value::I64(1577836800000),
    ];
    for (s, v) in values.iter().zip(expected) {
        assert_eq!(s.value, v);
        assert!(s.quality.is_good())
    }
    assert_eq!(values[14].quality, Quality::bad(Quality::INVALID_VALUE));
    assert_eq!(values[15].quality, Quality::bad(Quality::CONFIG_ERROR));
    assert_eq!(
        ua_write(&mut c, 32768.).await.unwrap_err().code(),
        tonic::Code::InvalidArgument
    );
    let mut changing = ua_batch();
    changing.points[0] = point("ns=2;i=16", "uint32");
    changing.period_ms = 200;
    let mut changes = c.subscribe(changing).await.unwrap().into_inner();
    let old = ua_next(&mut changes).await;
    let new = ua_next(&mut changes).await;
    assert_ne!(old.value, new.value);
    assert!(old.source_ts < new.source_ts);
    ua_roundtrip(&mut c).await;
    drop(changes);
    c.close_session(DeviceRef {
        device_id: "ua".into(),
    })
    .await
    .unwrap();
    server.stop().await;
    s.stop().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac_m8_05_opcua_none() {
    ua_case(false).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac_m8_05_opcua_secure_reject_trust_login() {
    ua_case(true).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac_m8_06_opcua_restart() {
    let (tmp, s, mut c) = start("opcua").await;
    let dir = tmp.path().join("server");
    let server = ua_fixture::Server::start(&dir, 0, 42, 15).await;
    let port = server.port;
    open(
        &mut c,
        "ua",
        json!({"endpoint":server.url(),"mode":"subscribe","pkiDir":tmp.path().join("client"),"securityPolicy":"Basic256Sha256","securityMode":"SignAndEncrypt","trustServer":true}),
    )
    .await;
    let mut stream = c.subscribe(ua_batch()).await.unwrap().into_inner();
    assert_eq!(ua_next(&mut stream).await.value, Value::I64(42));
    let start = std::time::Instant::now();
    let server = timeout(Duration::from_secs(10), async {
        server.stop().await;
        assert_eq!(
            ua_next(&mut stream).await.quality,
            Quality::bad(Quality::COMM_FAILURE)
        );
        let server = ua_fixture::Server::start(&dir, port, 77, 15).await;
        loop {
            let sample = ua_next(&mut stream).await;
            if sample.quality.is_good() {
                assert_eq!(sample.value, Value::I64(77));
                break;
            }
        }
        server
    })
    .await
    .unwrap();
    eprintln!("OPC UA recovery {:?}", start.elapsed());
    ua_write(&mut c, 55.).await.unwrap();
    assert_eq!(ua_next(&mut stream).await.value, Value::I64(55));
    drop(stream);
    c.close_session(DeviceRef {
        device_id: "ua".into(),
    })
    .await
    .unwrap();
    server.stop().await;
    s.stop().await;
}
#[cfg(target_os = "linux")]
#[tokio::test]
async fn ac_m8_05_opcua_open62541() {
    let Some(exe) = std::env::var_os("OCTAVIA_TEST_OPEN62541") else {
        eprintln!("skip open62541 interop without the Linux fixture");
        return;
    };
    let (_addr, url, _server) = loop {
        let addr = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap()
            .local_addr()
            .unwrap();
        let url = format!("opc.tcp://{addr}/");
        let mut server = Command::new(&exe)
            .arg(&url)
            .stdout(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let ready = timeout(Duration::from_secs(5), async {
            loop {
                if server.try_wait().unwrap().is_some() {
                    return false;
                }
                if tokio::net::TcpStream::connect(addr).await.is_ok() {
                    return true;
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or(false);
        if ready {
            break (addr, url, server);
        }
    };
    let (tmp, s, mut c) = start("opcua").await;
    open(
        &mut c,
        "ua",
        json!({"endpoint":url,"mode":"subscribe","pkiDir":tmp.path().join("client")}),
    )
    .await;
    ua_write(&mut c, 42.).await.unwrap();
    ua_roundtrip(&mut c).await;
    c.close_session(DeviceRef {
        device_id: "ua".into(),
    })
    .await
    .unwrap();
    s.stop().await;
}

mod dotnet {
    use super::*;
    use octavia_config::{plan, ConfigDocument};
    use octavia_core::{Core, Policy};
    use std::path::PathBuf;
    use tokio::sync::OnceCell;

    static PUBLISH: OnceCell<Option<PathBuf>> = OnceCell::const_new();

    async fn fixture() -> Option<(tempfile::TempDir, Core, ConfigDocument)> {
        let publish = PUBLISH
            .get_or_init(|| async {
                if let Err(e) = Command::new("dotnet").arg("--version").output().await {
                    assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
                    return None;
                }
                if let Some(dir) = std::env::var_os("OCTAVIA_DOTNET_HOST_DIR") {
                    return Some(dir.into());
                }
                let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/dotnet");
                let rid = if cfg!(windows) {
                    "win-x64"
                } else if cfg!(target_arch = "aarch64") {
                    "linux-arm64"
                } else {
                    "linux-x64"
                };
                assert!(Command::new("dotnet")
                    .args([
                        "publish",
                        "../dotnet/DriverHost",
                        "-c",
                        "Release",
                        "-r",
                        rid,
                        "--self-contained",
                        "false",
                        "-p:PublishReadyToRun=true",
                        "-o"
                    ])
                    .arg(&dir)
                    .status()
                    .await
                    .unwrap()
                    .success());
                Some(dir)
            })
            .await;
        let Some(dir) = publish else {
            eprintln!("Skipping .NET host test: dotnet missing from PATH");
            return None;
        };
        let dir = dir.clone();
        let (tmp, catalog) = tokio::task::spawn_blocking(move || {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join("plugins");
            let dest = root.join("octavia.driver.dotnet/0.1.0");
            std::fs::create_dir_all(&dest).unwrap();
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_file() {
                    std::fs::copy(entry.path(), dest.join(entry.file_name())).unwrap();
                }
            }
            let catalog = PluginCatalog::scan_with_dev_mode(root, true);
            assert_eq!(catalog.plugins.len(), 1, "{:?}", catalog.events);
            (tmp, catalog)
        })
        .await
        .unwrap();
        let empty: ConfigDocument =
            serde_json::from_value(json!({"version":1,"node":{"id":"node"},"channels":[]}))
                .unwrap();
        let core = Core::start(
            empty.clone(),
            catalog,
            tmp.path().into(),
            tokio::sync::mpsc::channel(100).0,
            Default::default(),
        )
        .await
        .unwrap();
        Some((tmp, core, empty))
    }

    fn config(devices: usize) -> ConfigDocument {
        let devices: Vec<_> = (0..devices)
            .map(|d| {
                let points: Vec<_> = (0..100)
                    .map(|p| {
                        let id = format!("temp{d}_{p}");
                        json!({"id":id,"name":id,"type":"float","address":id,"scan":"normal"})
                    })
                    .collect();
                json!({
                    "id":format!("d{d}"), "params":{"driver":"Simulator"},
                    "scanGroups":{"normal":"1s"}, "points":points
                })
            })
            .collect();
        serde_json::from_value(json!({
            "version":1, "node":{"id":"node"},
            "channels":[{"id":"ch","driver":"octavia.driver.dotnet","devices":devices}]
        }))
        .unwrap()
    }

    async fn child(root: PathBuf) -> Option<u32> {
        tokio::task::spawn_blocking(move || {
            use sysinfo::{Pid, ProcessesToUpdate, System};
            let mut sys = System::new();
            sys.refresh_processes(ProcessesToUpdate::All, true);
            let exe = root
                .join("plugins/octavia.driver.dotnet/0.1.0")
                .join(format!(
                    "Octavia.DriverHost{}",
                    std::env::consts::EXE_SUFFIX
                ));
            sys.processes()
                .values()
                .find(|p| {
                    p.parent() == Some(Pid::from_u32(std::process::id()))
                        && p.exe()
                            .is_some_and(|path| path.canonicalize().ok() == exe.canonicalize().ok())
                })
                .map(|p| p.pid().as_u32())
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn ac_m8_09_on_demand() {
        let Some((tmp, mut core, empty)) = fixture().await else {
            return;
        };
        assert_eq!(core.supervisors().count(), 0);
        assert_eq!(child(tmp.path().into()).await, None);
        let mut doc = config(1);
        doc.channels[0].devices[0]
            .params
            .insert("heapLimitMb".into(), json!(128));
        core.apply(doc.clone(), plan(&empty, &doc)).await.unwrap();
        let (_, host) = core.supervisors().next().unwrap();
        timeout(
            Duration::from_secs(20),
            host.state().wait_for(|v| *v == State::Ready),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(host.dotnet_heap_bytes(), Some(128 << 20));
        assert_eq!(child(tmp.path().into()).await, Some(host.pid().unwrap()));
        #[cfg(unix)]
        {
            use nix::sys::signal::{kill, Signal};
            let pid = host.pid().unwrap();
            kill(nix::unistd::Pid::from_raw(pid as i32), Signal::SIGKILL).unwrap();
            timeout(Duration::from_secs(20), async {
                while host.pid().is_none_or(|current| current == pid) {
                    sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap();
        }
        let removed = config(0);
        core.apply(removed.clone(), plan(&doc, &removed))
            .await
            .unwrap();
        assert_eq!(core.supervisors().count(), 0);
        timeout(Duration::from_secs(10), async {
            while child(tmp.path().into()).await.is_some() {
                sleep(Duration::from_millis(100)).await
            }
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    async fn collect(seconds: u64) {
        let Some((_tmp, mut core, empty)) = fixture().await else {
            return;
        };
        let doc = config(3);
        let feed = core.bus.subscribe(3000, Policy::TryOrCount);
        core.apply(doc.clone(), plan(&empty, &doc)).await.unwrap();
        let (_, host) = core.supervisors().next().unwrap();
        let mut counts = std::collections::HashMap::new();
        let mut rss = vec![];
        timeout(Duration::from_secs(20), async {
            while counts.len() < 300 {
                let sample = feed.receiver.recv().await.unwrap();
                assert!(sample.quality.is_good());
                counts.insert(sample.point, 0u64);
            }
        })
        .await
        .unwrap();
        let start = tokio::time::Instant::now();
        for tick in 1..=seconds {
            let deadline = start + Duration::from_secs(tick) + Duration::from_millis(400);
            while let Ok(Ok(s)) = tokio::time::timeout_at(deadline, feed.receiver.recv()).await {
                if s.quality.is_good() {
                    *counts.get_mut(&s.point).unwrap() += 1;
                }
            }
            let m = host.metrics().pop().unwrap();
            assert_eq!(m.restarts, 0);
            assert!(m.rss_bytes > 0 && m.rss_bytes <= 256 << 20, "{m:?}");
            rss.push(m.rss_bytes);
        }
        let actual: u64 = counts.values().map(|n| (*n).min(seconds)).sum();
        let expected = seconds * 300;
        eprintln!(
            "M8-08 {actual}/{expected} {:.6}% RSS bytes start/peak/end {}/{}/{}",
            100. * actual as f64 / expected as f64,
            rss[0],
            rss.iter().max().unwrap(),
            rss.last().unwrap()
        );
        core.shutdown().await;
        assert!(actual * 10000 >= expected * 9999);
    }
    #[tokio::test]
    async fn ac_m8_08_short() {
        collect(60).await
    }
    #[tokio::test]
    #[ignore = "hour-long C# simulator run"]
    async fn ac_m8_08_full() {
        collect(
            60 * std::env::var("OCTAVIA_M8_08_MINUTES").map_or(60, |s| s.parse::<u64>().unwrap()),
        )
        .await
    }
}
