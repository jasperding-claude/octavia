#![allow(clippy::unwrap_used)]
mod wasm_fixture;
use rmcp::{
    model::*,
    service::NotificationContext,
    transport::{
        streamable_http_client::StreamableHttpClientTransportConfig, StreamableHttpClientTransport,
    },
    ClientHandler, RoleClient, ServiceExt,
};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::OnceLock,
    time::{Duration, Instant},
};
use tokio::{
    process::Command,
    sync::mpsc,
    time::{sleep, timeout},
};

async fn bin(name: &str) -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    let root = tokio::task::spawn_blocking(|| {
        ROOT.get_or_init(|| {
            let result = std::process::Command::new(env!("CARGO"))
                .args([
                    "build",
                    // Examples activate dev-dependencies like the workspace test build.
                    "--workspace",
                    "--bins",
                    "--examples",
                    "--features",
                    "octavia-core/test-hooks",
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
                .filter(|v| v["target"]["name"] == "octavia-engine")
                .find_map(|v| v["executable"].as_str().map(PathBuf::from))
                .unwrap()
                .parent()
                .unwrap()
                .into()
        })
    })
    .await
    .unwrap();
    root.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}
#[tokio::test]
async fn ac_m7_04() {
    let out = Command::new(bin("octavia-engine").await)
        .args(["run", "--listen", "0.0.0.0:0"])
        .output()
        .await
        .unwrap();
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("TLS"));
}
struct Node {
    _child: tokio::process::Child,
    tmp: tempfile::TempDir,
    url: String,
    cli: PathBuf,
}
impl Node {
    async fn run(&self, args: &str) -> Value {
        let out = Command::new(&self.cli)
            .current_dir(self.tmp.path())
            .env_remove("OCTAVIA_TOKEN")
            .args(["--data-dir", ".", "--url", &self.url, "--json"])
            .args(args.split_whitespace())
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "{args}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let value = serde_json::from_slice(&out.stdout).unwrap();
        let path = self.tmp.path().join("out.json");
        tokio::fs::write(&path, &out.stdout).await.unwrap();
        match Command::new("jq").arg(".").arg(path).output().await {
            Ok(o) => assert!(o.status.success()),
            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound),
        }
        value
    }
    async fn token(&self, role: &str) -> String {
        self.run(&format!("token create {role} --role {role}"))
            .await["token"]
            .as_str()
            .unwrap()
            .into()
    }
}
struct Watch(mpsc::UnboundedSender<(Instant, Value)>);
impl ClientHandler for Watch {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::default().with_protocol_version(ProtocolVersion::V_2025_11_25)
    }
    async fn on_resource_updated(
        &self,
        _: ResourceUpdatedNotificationParam,
        ctx: NotificationContext<RoleClient>,
    ) {
        let _ = self.0.send((
            Instant::now(),
            json!(ctx
                .extensions
                .get::<NotificationMetaObject>()
                .unwrap_or(&ctx.meta)),
        ));
    }
}
const MATRIX:&str="0 node.health node.info config.get config.history config.diff device.list device.get point.list point.read history.query events.query alarm.list plugin.list
1 alarm.ack alarm.shelve alarm.unshelve simulator.inject_fault
2 config.validate config.apply config.rollback point.write plugin.restart processor.reload
3 token.list token.create token.revoke sidecar.kill";
const MUTATIONS:&str="alarm.ack alarm.shelve alarm.unshelve simulator.inject_fault config.apply config.rollback point.write plugin.restart processor.reload token.create token.revoke sidecar.kill";
#[tokio::test]
async fn ac_m7_01_m7_02_m7_03_m7_05_m7_06_m7_07_m7_09_m7_10() {
    let (tmp, _) = wasm_fixture::simulator(&["alarm"]).await;
    let db = tmp.path().join("plugins/octavia.storage.sqlite/0.1.0");
    tokio::fs::create_dir_all(&db).await.unwrap();
    tokio::fs::write(
        db.join("plugin.json"),
        include_str!("../../storage/sqlite/plugin/plugin.json"),
    )
    .await
    .unwrap();
    let storage = bin("octavia-storage-sqlite").await;
    tokio::fs::copy(&storage, db.join(storage.file_name().unwrap()))
        .await
        .unwrap();
    let addr = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let child = Command::new(bin("octavia-engine").await)
        .current_dir(tmp.path())
        .args([
            "run",
            "--listen",
            &addr.to_string(),
            "--dev-mode",
            "--data-dir",
        ])
        .arg(tmp.path())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let n = Node {
        _child: child,
        tmp,
        url: format!("http://{addr}/mcp"),
        cli: bin("octavia").await,
    };
    timeout(Duration::from_secs(15), async {
        while tokio::net::TcpStream::connect(addr).await.is_err() {
            sleep(Duration::from_millis(50)).await
        }
    })
    .await
    .unwrap();
    let admin = tokio::fs::read_to_string(n.tmp.path().join("admin.token"))
        .await
        .unwrap();
    for action in ["install", "uninstall", "start", "stop"] {
        let result = Command::new(&n.cli)
            .args(["service", action])
            .output()
            .await
            .unwrap();
        assert!(
            !result.status.success()
                && String::from_utf8_lossy(&result.stderr).contains("not available until M10")
        );
    }
    let revoked = n.token("viewer").await;
    n.run("token revoke viewer").await;
    for header in [
        "".into(),
        "Bearer wrong".into(),
        format!("Bearer {revoked}"),
        "Basic malformed".into(),
    ] {
        let mut req = reqwest::Client::new().post(&n.url);
        if !header.is_empty() {
            req = req.header("authorization", header)
        }
        assert_eq!(req.send().await.unwrap().status(), 401)
    }
    let (tx, mut rx) = mpsc::unbounded_channel();
    let connect = |token: String| {
        Watch(tx.clone()).serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(n.url.clone()).auth_header(token),
        ))
    };
    let viewer = n.run("token create reader --role viewer").await;
    for (role, token) in [
        viewer["token"].as_str().unwrap().into(),
        n.token("operator").await,
        n.token("engineer").await,
        admin.clone(),
    ]
    .into_iter()
    .enumerate()
    {
        let client = connect(token).await.unwrap();
        let tools = client.list_all_tools().await.unwrap();
        assert_eq!(tools.len(), 27);
        for line in MATRIX.lines() {
            let mut fields = line.split_whitespace();
            let min = fields.next().unwrap().parse::<usize>().unwrap();
            for name in fields {
                let tool = tools.iter().find(|t| t.name == name).unwrap();
                assert_eq!(tool.input_schema["type"], "object");
                let ann = tool.annotations.as_ref().unwrap();
                let read = !MUTATIONS.split_whitespace().any(|m| m == name);
                assert_eq!(ann.read_only_hint, Some(read));
                assert_eq!(
                    ann.destructive_hint,
                    Some(!read && !name.starts_with("alarm.") && name != "token.create")
                );
                assert_eq!(
                    ann.idempotent_hint,
                    Some(read || matches!(name, "alarm.ack" | "alarm.unshelve" | "token.revoke"))
                );
                let r =
                    client
                        .call_tool(CallToolRequestParams::new(name).with_arguments(
                            json!({"unexpected":true}).as_object().unwrap().clone(),
                        ))
                        .await
                        .unwrap();
                assert_eq!(r.is_error, Some(true), "{name}");
                assert_eq!(
                    r.content[0]
                        .as_text()
                        .unwrap()
                        .text
                        .contains("insufficient role"),
                    role < min,
                    "{name}"
                );
            }
        }
        client.cancel().await.unwrap();
    }
    let client = connect(admin).await.unwrap();
    {
        let name = "node.info";
        assert_ne!(
            client
                .call_tool(CallToolRequestParams::new(name))
                .await
                .unwrap()
                .is_error,
            Some(true)
        )
    }
    for args in [
        "status",
        "token list",
        "config get",
        "config history",
        "config diff 1 1",
        "events",
        "device list",
        "plugin list",
    ] {
        n.run(args).await;
    }
    let errors = n.run("events --kind Audit").await;
    let doc = json!({"version":1,"node":{"id":"test"},"storage":[{"id":"db","plugin":"octavia.storage.sqlite","retention":"7d"}],"channels":[{"id":"ch","driver":"octavia.driver.simulator","devices":[
{"id":"d","write":true,"scanGroups":{"a":"1s"},"points":[{"id":"wave","name":"wave","address":"sine(period=10)","type":"float","scan":"a"},{"id":"flat","name":"flat","address":"const(v=20)","type":"float","scan":"a","pipeline":[{"use":"alarm","h":10}]}]},
{"id":"locked","scanGroups":{"a":"1s"},"points":[{"id":"lockedp","name":"p","address":"const(v=3)","type":"float","scan":"a"}]}]}]});
    tokio::fs::write(n.tmp.path().join("cfg.yaml"), doc.to_string())
        .await
        .unwrap();
    for args in [
        "config validate -f cfg.yaml",
        "config apply -f cfg.yaml --dry-run",
        "config apply -f cfg.yaml",
        "device get d",
        "point list --device d",
    ] {
        n.run(args).await;
    }
    timeout(Duration::from_secs(15), async {
        while n.run("alarm list").await == json!([]) {
            sleep(Duration::from_millis(200)).await
        }
    })
    .await
    .unwrap();
    assert!(n.run("point read wave").await["wave"]["value"].is_number());
    #[allow(deprecated)]
    client
        .subscribe(SubscribeRequestParams::new(
            "octavia://devices/d/live?minIntervalMs=250",
        ))
        .await
        .unwrap();
    let mut times = vec![];
    let end = tokio::time::Instant::now() + Duration::from_secs(11);
    while let Ok(Some((t, meta))) = tokio::time::timeout_at(end, rx.recv()).await {
        assert_eq!(meta["points"].as_object().unwrap().len(), 1);
        assert!(meta["points"]["wave"]["value"].is_number());
        times.push(t);
    }
    assert!(times.len() >= 8, "{times:?}");
    assert!(times
        .windows(2)
        .all(|w| w[1] - w[0] >= Duration::from_millis(250)));
    for args in [
        "alarm ack flat/H",
        "alarm shelve flat/H --for 30s",
        "alarm unshelve flat/H",
        "point write flat 30",
        "history wave --from -1h --to now --buckets 4",
    ] {
        n.run(args).await;
    }
    let csv = Command::new(&n.cli)
        .env_remove("OCTAVIA_TOKEN")
        .args(["--url", &n.url, "--data-dir"])
        .arg(n.tmp.path())
        .args(["history", "wave", "--from", "-1h", "--to", "now", "--csv"])
        .output()
        .await
        .unwrap();
    assert!(csv.status.success() && String::from_utf8_lossy(&csv.stdout).contains("value"));
    let bad = Command::new(&n.cli)
        .args(["--url", &n.url, "--data-dir"])
        .arg(n.tmp.path())
        .args(["point", "write", "lockedp", "10"])
        .output()
        .await
        .unwrap();
    assert!(
        !bad.status.success() && String::from_utf8_lossy(&bad.stderr).contains("write disabled")
    );
    sleep(Duration::from_millis(1500)).await;
    assert_eq!(n.run("point read flat").await["flat"]["value"], 30.0);
    n.run("processor reload octavia.processor.alarm plugins/octavia.processor.alarm/0.1.0")
        .await;
    n.run("simulator fault d freeze --for 2s").await;
    let kill = client
        .call_tool(
            CallToolRequestParams::new("sidecar.kill").with_arguments(
                json!({"instance":"octavia.driver.simulator@0.1.0"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_ne!(kill.is_error, Some(true), "{kill:?}");
    n.run("plugin restart octavia.driver.simulator@0.1.0").await;
    n.run("config rollback 1").await;
    assert_eq!(n.run("device list").await, json!([]));
    let events = n.run("events --kind Audit").await;
    for tool in MUTATIONS.split_whitespace() {
        for (result, rows) in [("ok", &events), ("error", &errors)] {
            assert!(
                rows.as_array()
                    .unwrap()
                    .iter()
                    .any(|e| e["source"] == "admin"
                        && e["payload"]["tool"] == tool
                        && e["payload"]["args"].is_object()
                        && e["payload"]["message"].is_string()
                        && e["payload"]["result"] == result),
                "{tool} {result}"
            );
        }
    }
    let plaintext = viewer["token"].as_str().unwrap();
    for rows in [&events, &errors] {
        assert!(!rows.to_string().contains(plaintext));
    }
    for (tool, args) in [
        ("point.write", json!({"id":"flat","value":30})),
        ("alarm.ack", json!({"id":"flat/H"})),
        ("token.create", json!({"name":"reader","role":"viewer"})),
    ] {
        assert!(
            events.as_array().unwrap().iter().any(|e| {
                let p = &e["payload"];
                p["tool"] == tool && p["result"] == "ok" && p["args"] == args
            }),
            "{tool}"
        );
    }
    let apply = events
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["payload"])
        .find(|p| {
            p["tool"] == "config.apply" && p["result"] == "ok" && p["args"]["dryRun"] == false
        })
        .unwrap();
    let hash = apply["args"]["doc"]["sha256"].as_str().unwrap();
    assert!(hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(
        apply["args"],
        json!({"baseVersion":1,"dryRun":false,
        "doc":{"size":doc.to_string().len(),"sha256":hash}})
    );
    client.cancel().await.unwrap();
}
