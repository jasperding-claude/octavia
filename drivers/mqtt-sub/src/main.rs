#[path = "../../common.rs"]
mod common;
use anyhow::{ensure, Context};
use common::*;
use octavia_sdk::{
    proto::driver::{driver_server::Driver, *},
    Quality, Sample, Value,
};
use serde_json::Value as Json;
use std::collections::HashMap;
use tokio::sync::Mutex;
use tonic::Status;
const ID: &str = "octavia.driver.mqtt-sub";
const WRITE: bool = false;
const PUSH: bool = true;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> anyhow::Result<()> {
    run()
}
use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS, Transport};
enum Step {
    Key(String),
    Index(usize),
    Name(String),
}
fn path(mut s: &str) -> anyhow::Result<Vec<Step>> {
    s = s.strip_prefix('$').context("path must start with $")?;
    let mut out = vec![];
    while !s.is_empty() {
        if let Some(rest) = s.strip_prefix('.') {
            let n = rest.find(['.', '[']).unwrap_or(rest.len());
            let key = &rest[..n];
            ensure!(
                !key.is_empty() && key.chars().all(|c| c.is_alphanumeric() || c == '_'),
                "invalid key"
            );
            out.push(Step::Key(key.into()));
            s = &rest[n..];
        } else {
            let (k, rest) = s
                .strip_prefix('[')
                .and_then(|r| r.split_once(']'))
                .context("expected [index] or ['key']")?;
            out.push(
                if let Some(name) = k
                    .strip_prefix("?name=='")
                    .and_then(|k| k.strip_suffix('\''))
                {
                    ensure!(!name.contains('\''), "invalid filter");
                    Step::Name(name.into())
                } else if let Some(key) = k.strip_prefix('\'').and_then(|k| k.strip_suffix('\'')) {
                    Step::Key(key.into())
                } else {
                    Step::Index(k.parse().context("invalid index")?)
                },
            );
            s = rest
        }
    }
    Ok(out)
}
fn get<'a>(mut v: &'a Json, p: &[Step]) -> Option<&'a Json> {
    for step in p {
        v = match step {
            Step::Key(k) => v.get(k)?,
            Step::Index(i) => v.get(i)?,
            Step::Name(n) => v.as_array()?.iter().find(|r| r["name"] == *n)?,
        }
    }
    Some(v)
}
fn mapping(p: &PointRef) -> anyhow::Result<(String, Vec<Step>, u32)> {
    let (topic, s) = p.address.rsplit_once("#$").context("expected topic#$")?;
    ensure!(
        !topic.is_empty() && rumqttc::valid_filter(topic),
        "invalid topic filter"
    );
    Ok((topic.into(), path(&format!("${s}"))?, p.handle))
}
fn timestamp(v: &Json) -> Option<i64> {
    v.as_i64().or_else(|| {
        Some(
            chrono::DateTime::parse_from_rfc3339(v.as_str()?)
                .ok()?
                .timestamp_millis(),
        )
    })
}
// Match whole UTF-8 levels. Wildcards at the root exclude reserved $ topics.
fn topic_matches(topic: &str, filter: &str) -> bool {
    if topic.starts_with('$') && !filter.starts_with('$') {
        return false;
    }
    let mut levels = topic.split('/');
    for part in filter.split('/') {
        if part == "#" {
            return true;
        }
        if !levels.next().is_some_and(|v| part == "+" || part == v) {
            return false;
        }
    }
    levels.next().is_none()
}
fn convert(v: &Json) -> Option<Value> {
    match v {
        Json::Number(n) => n
            .as_i64()
            .map(Value::I64)
            .or_else(|| n.as_f64().map(Value::F64)),
        Json::String(s) => Some(Value::Str(s.clone())),
        Json::Bool(b) => Some(Value::Bool(*b)),
        _ => None,
    }
}
struct Session {
    opts: MqttOptions,
    qos: QoS,
    ts: Option<String>,
    stop: tokio::sync::watch::Sender<()>,
    next: usize,
}
#[derive(Default)]
struct Service(Mutex<HashMap<String, Session>>);
async fn options(j: Json) -> anyhow::Result<Session> {
    let (scheme, addr) = j["broker"]
        .as_str()
        .and_then(|s| s.split_once("://"))
        .context("broker URI")?;
    let (host, port) = addr.rsplit_once(':').context("expected host:port")?;
    let client = j["clientId"].as_str().context("clientId")?;
    ensure!(
        !host.is_empty() && !client.is_empty() && !client.starts_with(' '),
        "empty host or invalid clientId"
    );
    let mut opts = MqttOptions::new(client, host.trim_matches(['[', ']']), port.parse()?);
    if let Some(user) = j["username"].as_str() {
        opts.set_credentials(user, j["password"].as_str().unwrap_or_default());
    }
    if scheme == "tls" {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let auth = match (j["clientCert"].as_str(), j["clientKey"].as_str()) {
            (Some(c), Some(k)) => Some((tokio::fs::read(c).await?, tokio::fs::read(k).await?)),
            (None, None) => None,
            _ => anyhow::bail!("provide both clientCert and clientKey"),
        };
        let tls = if let Some(ca) = j["ca"].as_str() {
            Transport::tls(tokio::fs::read(ca).await?, auth, None)
        } else {
            ensure!(auth.is_none(), "clientCert requires ca");
            tokio::task::spawn_blocking(Transport::tls_with_default_config).await?
        };
        opts.set_transport(tls);
    } else {
        ensure!(scheme == "tcp", "expected tcp or tls")
    }
    let qos = match j["qos"].as_u64().unwrap_or(0) {
        0 => QoS::AtMostOnce,
        1 => QoS::AtLeastOnce,
        2 => QoS::ExactlyOnce,
        _ => anyhow::bail!("qos 0..2"),
    };
    let ts = j["tsPath"].as_str().map(String::from);
    if let Some(s) = &ts {
        path(s)?;
    }
    Ok(Session {
        opts,
        qos,
        ts,
        stop: tokio::sync::watch::channel(()).0,
        next: 0,
    })
}
#[tonic::async_trait]
impl Backend for Service {
    fn validate(p: &PointRef) -> anyhow::Result<()> {
        mapping(p).map(drop)
    }
    async fn open(&self, id: String, j: Json) -> Result<(), Status> {
        let s = options(j).await.map_err(invalid)?;
        self.0.lock().await.insert(id, s);
        Ok(())
    }
    async fn close(&self, id: String) -> bool {
        self.0.lock().await.remove(&id).is_some()
    }
    async fn push(&self, r: ReadBatchRequest) -> Result<Stream, Status> {
        if r.points.is_empty() {
            return Err(invalid("empty subscription"));
        }
        let points = r
            .points
            .iter()
            .map(mapping)
            .collect::<anyhow::Result<Vec<_>>>()
            .map_err(invalid)?;
        let mut sessions = self.0.lock().await;
        let s = sessions
            .get_mut(&r.device_id)
            .ok_or_else(|| invalid("unknown device"))?;
        let mut opts = s.opts.clone();
        if s.next > 0 {
            opts.set_client_id(format!("{}-{}", opts.client_id(), s.next));
        }
        s.next += 1;
        let ts = s.ts.as_deref().map(path).transpose().map_err(invalid)?;
        let mut stop = s.stop.subscribe();
        let (client, mut events) = AsyncClient::new(opts, points.len() + 1);
        let filters = points
            .iter()
            .map(|(topic, _, _)| topic)
            .collect::<std::collections::HashSet<_>>();
        for f in filters {
            client.try_subscribe(f, s.qos).map_err(invalid)?;
        }
        let (tx, rx) = tokio::sync::mpsc::channel(32);
        tokio::spawn(async move {
            let _keep = client;
            loop {
                let event = tokio::select! {_=stop.changed()=>break,_=tx.closed()=>break,e=events.poll()=>e};
                let publish = match event {
                    Ok(Event::Incoming(Packet::Publish(p))) => p,
                    Err(e) => {
                        let _ = tx.send(Err(Status::unavailable(e.to_string()))).await;
                        break;
                    }
                    _ => continue,
                };
                let root: Json = serde_json::from_slice(&publish.payload).unwrap_or_default();
                let stamp = ts.as_ref().and_then(|p| get(&root, p)).and_then(timestamp);
                let samples = points
                    .iter()
                    .filter(|(f, _, _)| topic_matches(&publish.topic, f))
                    .map(|(_, p, h)| {
                        sample(
                            *h,
                            get(&root, p)
                                .and_then(convert)
                                .ok_or(Quality::INVALID_VALUE),
                            stamp,
                        )
                    })
                    .collect();
                if tx.send(Ok(SampleBatch { samples })).await.is_err() {
                    break;
                }
            }
        });
        Ok(Stream::new(rx))
    }
}
#[test]
#[allow(clippy::unwrap_used)]
fn ac_m8_07_paths_and_timestamps() {
    use serde_json::json;
    let j = json!({"air temp":[{"name":"t","ts":"1970-01-01T01:00:01.123+01:00"}]});
    assert_eq!(
        get(&j, &path("$['air temp'][?name=='t'].ts").unwrap()).and_then(timestamp),
        Some(1123)
    );
    assert_eq!(timestamp(&json!(12345)), Some(12345));
    for invalid in [
        "",
        "$..x",
        "$.a[-1]",
        "$[?other=='x']",
        "$[?name=='a' || name=='b']",
    ] {
        assert!(path(invalid).is_err())
    }
    assert!(topic_matches("工厂/a/temp", "工厂/+/temp"));
    assert!(topic_matches("$SYS/x", "$SYS/#"));
    assert!(!topic_matches("$SYS/x", "#"));
}
