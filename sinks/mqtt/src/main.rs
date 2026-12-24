mod queue;
use anyhow::{ensure, Result};
use clap::Parser;
use octavia_config::mqtt::Params;
use octavia_sdk::{
    proto::{
        common::*,
        sink::{sink_server::Sink, Batch},
    },
    sidecar,
};
use queue::{Message, Queue};
use rumqttc::{
    Client, Connection, Event as Wire, LastWill, MqttOptions, Outgoing, Packet, QoS, Transport,
};
use serde_json::{json, Value as Json};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::Duration,
};
use tonic::{Request, Response, Status};
type Reply<T> = Result<Response<T>, Status>;
fn invalid(e: impl ToString) -> Status {
    Status::invalid_argument(e.to_string())
}
fn internal(e: impl ToString) -> Status {
    Status::internal(e.to_string())
}

#[derive(PartialEq)]
struct Config {
    p: Params,
    node: String,
    points: Json,
}
impl Config {
    fn parse(raw: &str) -> Result<Self> {
        let mut v: Json = serde_json::from_str(raw)?;
        let obj = v
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("expected object"))?;
        let node = match obj.remove("node") {
            Some(Json::String(node)) => node,
            None => "default".into(),
            _ => anyhow::bail!("invalid node"),
        };
        let points = obj.remove("points").unwrap_or_default();
        let p: Params = serde_json::from_value(v)?;
        p.endpoint().map_err(anyhow::Error::msg)?;
        ensure!(
            !node.is_empty() && !node.contains(['+', '#', '\0']) && p.queue.dir.is_some(),
            "expected node and resolved queue directory"
        );
        Ok(Self { p, node, points })
    }
    fn messages(&self, b: Batch) -> Result<Vec<Message>> {
        let p = &self.p;
        let node = &self.node;
        let mut out = vec![];
        let mut push = |topic: String, v: Json| {
            out.push(Message {
                topic,
                payload: v.to_string().into_bytes(),
                qos: p.qos,
                retain: p.retain,
            })
        };
        let mut devices: BTreeMap<String, Vec<Json>> = BTreeMap::new();
        for raw in b.samples {
            ensure!(
                !raw.device_id.is_empty() && !raw.point_id.is_empty(),
                "missing identity"
            );
            let s = octavia_sdk::Sample::try_from(
                raw.sample
                    .ok_or_else(|| anyhow::anyhow!("missing sample"))?,
            )?;
            let value = match s.value {
                octavia_sdk::Value::F64(v) => json!(v),
                octavia_sdk::Value::I64(v) => json!(v),
                octavia_sdk::Value::Bool(v) => json!(v),
                octavia_sdk::Value::Str(v) => json!(v),
            };
            let quality = if s.quality.is_good() {
                "good"
            } else if s.quality.is_bad() {
                "bad"
            } else {
                "uncertain"
            };
            let id = raw.point_id;
            let mut point = json!({"id":id,"value":value,"quality":quality,"qualityCode":s.quality.bits(),"ts":s.source_ts});
            if p.fields.name {
                point["name"] = self.points[&id]["name"].clone()
            }
            if p.fields.unit {
                point["unit"] = self.points[&id]["unit"].clone()
            }
            devices.entry(raw.device_id).or_default().push(point);
        }
        for (device, points) in devices {
            let topic = |t: &str| {
                t.replace("{prefix}", &p.prefix)
                    .replace("{node}", node)
                    .replace("{device}", &device)
            };
            if p.topics.device {
                push(
                    topic(&p.topics.device_template),
                    json!({"node":node,"device":device,"ts":points[0]["ts"],"points":points}),
                )
            }
            if p.topics.point {
                for mut point in points {
                    point["node"] = json!(node);
                    point["device"] = json!(device);
                    push(
                        topic(&p.topics.point_template)
                            .replace("{point}", point["id"].as_str().unwrap_or_default()),
                        point,
                    )
                }
            }
        }
        for e in b.events {
            let e = octavia_sdk::Event::try_from(e)?;
            if p.topics.events {
                push(
                    format!("{}/{node}/events", p.prefix),
                    json!({"id":e.id.to_string(),"ts":e.ts,"source":e.source,"kind":format!("{:?}",e.kind).to_lowercase(),"severity":format!("{:?}",e.severity).to_lowercase(),"payload":e.payload}),
                )
            }
        }
        Ok(out)
    }
}
struct State {
    queue: Queue,
    connected: bool,
    error: String,
}
struct Worker {
    cfg: Config,
    state: Mutex<State>,
    stop: AtomicBool,
}
impl Worker {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn run(&self) {
        let mut delay = 1;
        while !self.stop.load(Relaxed) {
            if let Err(e) = self.session() {
                let mut s = self.lock();
                if s.connected {
                    delay = 1
                }
                s.connected = false;
                s.error = e.to_string();
            }
            for _ in 0..delay * 10 {
                if self.stop.load(Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100))
            }
            delay = (delay * 2).min(8)
        }
    }
    fn session(&self) -> Result<()> {
        let p = &self.cfg.p;
        let (host, port) = p.endpoint().map_err(anyhow::Error::msg)?;
        let mut opts = MqttOptions::new(
            p.client_id
                .clone()
                .unwrap_or_else(|| format!("octavia-{}-mqtt", self.cfg.node)),
            host,
            port,
        );
        let status = format!("{}/{}/status", p.prefix, self.cfg.node);
        opts.set_last_will(LastWill::new(
            &status,
            r#"{"online":false}"#,
            QoS::AtLeastOnce,
            true,
        ))
        .set_keep_alive(p.keep_alive.map_or(Duration::from_secs(30), |v| v.0))
        .set_max_packet_size(128 << 20, 128 << 20);
        if let Some(u) = &p.username {
            opts.set_credentials(u, p.password.as_deref().unwrap_or_default());
        }
        if p.broker.starts_with("tls://") {
            let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
            let tls = if let Some(ca) = &p.ca {
                let auth = match (&p.client_cert, &p.client_key) {
                    (Some(c), Some(k)) => Some((std::fs::read(c)?, std::fs::read(k)?)),
                    _ => None,
                };
                Transport::tls(std::fs::read(ca)?, auth, None)
            } else {
                Transport::tls_with_default_config()
            };
            opts.set_transport(tls);
        }
        let (client, mut conn) = Client::new(opts, 10);
        ensure!(
            matches!(
                conn.recv()
                    .map_err(|_| anyhow::anyhow!("client closed"))??,
                Wire::Incoming(Packet::ConnAck(_))
            ),
            "expected CONNACK"
        );
        send(
            &client,
            &mut conn,
            &status,
            br#"{"online":true}"#.to_vec(),
            1,
            true,
        )?;
        {
            let mut s = self.lock();
            s.connected = true;
            s.error.clear();
        }
        while !self.stop.load(Relaxed) {
            let head = self.lock().queue.front()?;
            if let Some((key, m)) = head {
                send(&client, &mut conn, &m.topic, m.payload, m.qos, m.retain)?;
                self.lock().queue.ack(key)?;
            } else if let Ok(event) = conn.recv_timeout(Duration::from_millis(50)) {
                event?;
            }
        }
        send(
            &client,
            &mut conn,
            &status,
            br#"{"online":false}"#.to_vec(),
            1,
            true,
        )?;
        client.disconnect()?;
        while !matches!(
            conn.recv()
                .map_err(|_| anyhow::anyhow!("client closed"))??,
            Wire::Outgoing(Outgoing::Disconnect)
        ) {}
        self.lock().connected = false;
        Ok(())
    }
}
// Only one outstanding PUBLISH per connection. Rebuild the event loop on
// failure so rumqttc's retry list cannot race replay from disk.
fn send(
    client: &Client,
    conn: &mut Connection,
    topic: &str,
    body: Vec<u8>,
    qos: u8,
    retain: bool,
) -> Result<()> {
    client.publish(
        topic,
        if qos == 1 {
            QoS::AtLeastOnce
        } else {
            QoS::AtMostOnce
        },
        retain,
        body,
    )?;
    loop {
        match conn
            .recv()
            .map_err(|_| anyhow::anyhow!("client closed"))??
        {
            Wire::Outgoing(Outgoing::Publish(0)) if qos == 0 => return Ok(()),
            Wire::Incoming(Packet::PubAck(_)) if qos == 1 => return Ok(()),
            _ => {}
        }
    }
}
#[derive(Clone, Default)]
struct Service(Arc<Mutex<Option<Arc<Worker>>>>);
impl Service {
    fn worker(&self) -> Result<Arc<Worker>, Status> {
        self.0
            .lock()
            .map_err(internal)?
            .clone()
            .ok_or_else(|| Status::failed_precondition("Open required"))
    }
}
#[tonic::async_trait]
impl Sink for Service {
    async fn describe(&self, r: Request<Empty>) -> Reply<PluginInfo> {
        if r.metadata().contains_key("octavia-stop") {
            return Err(invalid("stop requires Health"));
        }
        Ok(Response::new(PluginInfo {
            id: "octavia.sink.mqtt".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            sdk_version: env!("CARGO_PKG_VERSION").into(),
            kind: "sink".into(),
            language: "rust".into(),
            params_schema: octavia_config::mqtt::schema(),
            ..Default::default()
        }))
    }
    async fn open(&self, r: Request<OpenRequest>) -> Reply<Empty> {
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let cfg = Config::parse(&r.into_inner().params_json).map_err(invalid)?;
            let mut slot = service.0.lock().map_err(internal)?;
            if let Some(worker) = slot.as_ref() {
                if worker.cfg != cfg {
                    return Err(Status::failed_precondition(
                        "already open with different parameters",
                    ));
                }
            } else {
                let queue = Queue::open(
                    cfg.p.queue.dir.as_deref().unwrap_or_default().into(),
                    cfg.p.queue.capacity_bytes,
                )
                .map_err(internal)?;
                let worker = Arc::new(Worker {
                    cfg,
                    state: Mutex::new(State {
                        queue,
                        connected: false,
                        error: String::new(),
                    }),
                    stop: AtomicBool::new(false),
                });
                let task = worker.clone();
                std::thread::Builder::new()
                    .spawn(move || task.run())
                    .map_err(internal)?;
                *slot = Some(worker);
            }
            Ok(Response::new(Empty {}))
        })
        .await
        .map_err(internal)?
    }
    async fn publish(&self, r: Request<Batch>) -> Reply<Empty> {
        let worker = self.worker()?;
        tokio::task::spawn_blocking(move || {
            let messages = worker.cfg.messages(r.into_inner()).map_err(invalid)?;
            worker.lock().queue.append(messages).map_err(internal)?;
            Ok(Response::new(Empty {}))
        })
        .await
        .map_err(internal)?
    }
    async fn health(&self, r: Request<Empty>) -> Reply<HealthReply> {
        let worker = self.worker()?;
        if r.metadata().contains_key("octavia-stop") {
            worker.stop.store(true, Relaxed);
        }
        tokio::task::spawn_blocking(move || {
            let s = worker.lock();
            let message = json!({
                "connected":s.connected,
                "queueBytes":s.queue.bytes,
                "queueEntries":s.queue.entries,
                "dropped":s.queue.dropped,
                "lastError":s.error
            })
            .to_string();
            Ok(Response::new(HealthReply {
                healthy: s.connected,
                message,
            }))
        })
        .await
        .map_err(internal)?
    }
}

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() -> Result<()> {
    let args = sidecar::Args::parse();
    let svc = Service::default();
    sidecar::serve_sink(svc.clone(), args.listen).await?;
    if let Ok(w) = svc.worker() {
        w.stop.store(true, Relaxed);
        for _ in 0..50 {
            if !svc
                .health(Request::new(Empty {}))
                .await
                .is_ok_and(|r| r.into_inner().healthy)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use octavia_sdk::proto::sink::SinkSample;
    fn batch(value: value::Kind) -> Batch {
        Batch {
            samples: vec![SinkSample {
                device_id: "d".into(),
                point_id: "p".into(),
                sample: Some(Sample {
                    value: Some(Value { kind: Some(value) }),
                    quality: Some(Quality { bits: 0x4002 }),
                    ..Default::default()
                }),
            }],
            events: vec![],
        }
    }
    #[tokio::test]
    async fn ac_m9_01_sink_rpc() {
        let svc = Service::default();
        assert_eq!(
            svc.describe(Request::new(Empty {}))
                .await
                .unwrap()
                .into_inner()
                .id,
            "octavia.sink.mqtt"
        );
        let mut stop = Request::new(Empty {});
        stop.metadata_mut()
            .insert("octavia-stop", "1".parse().unwrap());
        assert!(svc.describe(stop).await.is_err());
        assert!(svc.health(Request::new(Empty {})).await.is_err());
        assert!(svc
            .open(Request::new(OpenRequest {
                params_json: "{}".into()
            }))
            .await
            .is_err());
        let dir = tempfile::tempdir().unwrap();
        let p = json!({"broker":"tcp://127.0.0.1:1","queue":{"dir":dir.path(),"capacityBytes":1}});
        svc.open(Request::new(OpenRequest {
            params_json: p.to_string(),
        }))
        .await
        .unwrap();
        let mut bad = batch(value::Kind::Bool(false));
        bad.samples[0].sample = None;
        assert!(svc.publish(Request::new(bad)).await.is_err());
        svc.publish(Request::new(batch(value::Kind::Bool(true))))
            .await
            .unwrap();
        let reply = svc
            .health(Request::new(Empty {}))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(
            serde_json::from_str::<Json>(&reply.message).unwrap()["dropped"],
            1
        );
        svc.worker().unwrap().stop.store(true, Relaxed);
    }
    #[test]
    fn ac_m9_01_types() {
        use value::Kind::*;
        let cfg=Config::parse(r#"{"broker":"tcp://localhost:1883","queue":{"dir":"q"},"topics":{"device":false,"point":true,"pointTemplate":"custom/{point}"}}"#).unwrap();
        for (input, expected) in [
            (F64(f64::NAN), Json::Null),
            (F64(f64::INFINITY), Json::Null),
            (F64(f64::NEG_INFINITY), Json::Null),
            (Bool(true), json!(true)),
            (I64(i64::MAX), json!(i64::MAX)),
            (Str("str".into()), json!("str")),
        ] {
            let m = cfg.messages(batch(input)).unwrap();
            assert_eq!(m.len(), 1);
            assert_eq!(m[0].topic, "custom/p");
            let v: Json = serde_json::from_slice(&m[0].payload).unwrap();
            assert_eq!(v["value"], expected);
            assert_eq!(v["quality"], "uncertain");
            assert_eq!(v["qualityCode"], 0x4002);
        }
    }
}
