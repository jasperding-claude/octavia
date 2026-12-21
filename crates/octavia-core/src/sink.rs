use super::*;
use octavia_sdk::proto::{
    common::OpenRequest,
    sink::{sink_client::SinkClient, Batch, SinkSample},
};
use serde_json::{json, Value as Json};
use std::future::Future;

#[derive(Default, Clone, serde::Serialize)]
pub struct SinkStats {
    pub pending: usize,
    pub dropped_batches: u64,
    pub published_batches: u64,
    pub health: Json,
    pub pid: Option<u32>,
}
#[derive(Default)]
pub(super) struct Output {
    queue: VecDeque<Arc<Batch>>,
    stats: SinkStats,
}
impl Output {
    fn push(&mut self, b: Arc<Batch>) {
        if self.queue.len() >= 256 {
            self.queue.pop_front();
            self.stats.dropped_batches += 1
        }
        self.queue.push_back(b)
    }
}
type Shared = Arc<Mutex<Output>>;

async fn with_heartbeat<F, T>(heartbeat: &Arc<Mutex<Instant>>, future: F) -> T
where
    F: Future<Output = T>,
{
    tokio::pin!(future);
    let mut pulse = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            result = &mut future => return result,
            _ = pulse.tick() => *heartbeat.lock() = Instant::now(),
        }
    }
}
#[derive(Default)]
pub(super) struct Hub {
    pub outputs: HashMap<String, Shared>,
    points: HashMap<u32, String>,
}
impl Hub {
    pub fn samples(&self, device: &str, samples: &[Sample]) {
        if self.outputs.is_empty() {
            return;
        }
        for chunk in samples.chunks(5000) {
            let batch = Arc::new(Batch {
                samples: chunk
                    .iter()
                    .filter_map(|s| {
                        Some(SinkSample {
                            device_id: device.into(),
                            point_id: self.points.get(&s.point)?.clone(),
                            sample: Some(s.clone().into()),
                        })
                    })
                    .collect(),
                events: vec![],
            });
            for out in self.outputs.values() {
                out.lock().push(batch.clone())
            }
        }
    }
    pub fn event(&self, e: &Event) {
        if self.outputs.is_empty() {
            return;
        }
        let b = Arc::new(Batch {
            events: vec![e.clone().into()],
            samples: vec![],
        });
        for (id, out) in &self.outputs {
            // Avoid feeding queue overflow diagnostics back into the same full queue.
            let mut o = out.lock();
            if e.kind == EventKind::Buffer
                && self.outputs.contains_key(&e.source)
                && (&e.source == id || o.queue.len() >= 256)
            {
                continue;
            }
            o.push(b.clone());
        }
    }
}
struct Task(JoinHandle<()>);
impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort()
    }
}
pub(super) struct Instance {
    pub id: String,
    pub host: Arc<SidecarSupervisor>,
    params: String,
    plugin: octavia_config::PluginRef,
    out: Shared,
    task: Task,
    pub heartbeat: Arc<Mutex<Instant>>,
}
impl Instance {
    pub fn stats(&self) -> SinkStats {
        let o = self.out.lock();
        SinkStats {
            pid: self.host.pid(),
            pending: o.queue.len(),
            ..o.stats.clone()
        }
    }
    pub async fn stop(mut self) {
        let _ = timeout(Duration::from_secs(2), async {
            while !self.out.lock().queue.is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await
            }
        })
        .await;
        self.task.0.abort();
        let _ = (&mut self.task.0).await;
        if let Some(c) = self.host.channel() {
            let mut client = SinkClient::new(c);
            let _ = timeout(Duration::from_secs(2), async {
                loop {
                    let mut r = tonic::Request::new(Empty {});
                    r.metadata_mut().insert("octavia-stop", "1".parse()?);
                    if !client.health(r).await?.into_inner().healthy {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Ok::<_, anyhow::Error>(())
            })
            .await;
        }
        if let Ok(h) = Arc::try_unwrap(self.host) {
            h.stop().await
        }
    }
}
fn warning(bus: &Events, id: &str, payload: Json) {
    bus.publish(Event {
        id: Uuid::new_v4(),
        ts: now(),
        kind: EventKind::Buffer,
        source: id.into(),
        severity: Severity::Warning,
        payload,
    })
}
async fn consume(
    host: Arc<SidecarSupervisor>,
    out: Shared,
    bus: Events,
    id: String,
    params: String,
    heartbeat: Arc<Mutex<Instant>>,
) {
    let mut client = None;
    let mut pid = None;
    let mut tick = tokio::time::interval(Duration::from_millis(40));
    let mut health = Instant::now();
    let mut dropped = 0;
    loop {
        tick.tick().await;
        *heartbeat.lock() = Instant::now();
        let n = out.lock().stats.dropped_batches;
        if n != dropped {
            warning(&bus, &id, json!({"droppedBatches":n-dropped}));
            dropped = n;
        }
        if host.pid() != pid {
            out.lock().stats.health = Json::Null;
            pid = host.pid();
            client = None;
        }
        let Some(channel) = host.channel() else {
            client = None;
            continue;
        };
        let work = async {
            if client.is_none() {
                let mut c = SinkClient::new(channel);
                c.open(OpenRequest {
                    params_json: params.clone(),
                })
                .await?;
                client = Some(c);
                health = Instant::now();
            }
            if let Some(c) = &mut client {
                if Instant::now() >= health {
                    let reply = c.health(Empty {}).await?.into_inner();
                    let v: Json = serde_json::from_str(&reply.message).unwrap_or_else(
                        |_| json!({"connected":reply.healthy,"message":reply.message}),
                    );
                    let old = std::mem::replace(&mut out.lock().stats.health, v.clone());
                    if v["dropped"].as_u64().unwrap_or_default()
                        > old["dropped"].as_u64().unwrap_or_default()
                        || v["lastError"].as_str().is_some_and(|e| !e.is_empty())
                            && v["lastError"] != old["lastError"]
                    {
                        warning(&bus, &id, v)
                    }
                    health = Instant::now() + Duration::from_millis(500);
                }
                for _ in 0..32 {
                    let head = out.lock().queue.front().cloned();
                    let Some(b) = head else { break };
                    c.publish((*b).clone()).await?;
                    let mut o = out.lock();
                    if o.queue.front().is_some_and(|h| Arc::ptr_eq(h, &b)) {
                        o.queue.pop_front();
                    }
                    o.stats.published_batches += 1;
                }
            }
            Ok::<_, tonic::Status>(())
        };
        let error = match with_heartbeat(&heartbeat, timeout(Duration::from_secs(10), work)).await {
            Ok(Ok(())) => continue,
            Ok(Err(e)) => e.to_string(),
            Err(_) => "sink RPC timeout".to_string(),
        };
        let status = json!({"connected":false,"rpcError":error});
        let previous = std::mem::replace(&mut out.lock().stats.health, status.clone());
        if previous != status {
            warning(&bus, &id, status);
        }
        client = None;
        with_heartbeat(&heartbeat, tokio::time::sleep(Duration::from_millis(500))).await
    }
}
impl Core {
    pub(super) async fn configure_sinks(
        &mut self,
        doc: &ConfigDocument,
        handles: &HashMap<String, u32>,
    ) -> Result<(), Error> {
        let mut desired = HashMap::new();
        for s in &doc.sinks {
            if !s.valid_id() || desired.contains_key(&s.id) {
                return Err(anyhow::anyhow!("invalid or duplicate sink id {}", s.id).into());
            }
            let plugin = self
                .catalog
                .resolve_ref(&s.plugin)
                .filter(|p| matches!(p.manifest.kind, octavia_plugin_host::Kind::Sink))
                .ok_or_else(|| anyhow::anyhow!("sink unavailable {}", s.id))?;
            let mut p = json!(s.params);
            if s.plugin.id == "octavia.sink.mqtt" {
                let cfg = serde_json::from_value::<octavia_config::mqtt::Params>(p.clone())
                    .map_err(anyhow::Error::from)?;
                cfg.endpoint().map_err(anyhow::Error::msg)?;
                if cfg.queue.dir.is_none() {
                    p["queue"]["dir"] = json!(self.path.join("sinks").join(&s.id))
                }
                if cfg.client_id.is_none() {
                    p["clientId"] = json!(format!("octavia-{}-{}", doc.node.id, s.id))
                }
                p["node"] = json!(doc.node.id);
                for point in doc
                    .channels
                    .iter()
                    .flat_map(|c| &c.devices)
                    .flat_map(|d| &d.points)
                {
                    p["points"][&point.id] = json!({"name":point.name,"unit":point.unit});
                }
            }
            desired.insert(
                s.id.clone(),
                (s.plugin.clone(), p.to_string(), plugin.clone()),
            );
        }
        for i in (0..self.sinks.len()).rev() {
            let old = &self.sinks[i];
            if desired
                .get(&old.id)
                .is_some_and(|(plugin, p, _)| plugin == &old.plugin && p == &old.params)
            {
                desired.remove(&old.id);
                continue;
            }
            let old = self.sinks.remove(i);
            self.events.sinks().outputs.remove(&old.id);
            old.stop().await;
        }
        self.events.sinks().points = handles.iter().map(|(k, v)| (*v, k.clone())).collect();
        for (id, (plugin, params, resolved)) in desired {
            let host = Arc::new(
                SidecarSupervisor::start(
                    resolved,
                    Uuid::new_v4().simple().to_string(),
                    &self.path,
                    octavia_plugin_host::SupervisorConfig {
                        max_restarts: usize::MAX,
                        max_backoff: Duration::from_secs(5),
                        ..Default::default()
                    },
                    self.events.clone(),
                )
                .await?,
            );
            let out = Shared::default();
            self.events.sinks().outputs.insert(id.clone(), out.clone());
            let heartbeat = Arc::new(Mutex::new(Instant::now()));
            let task = Task(tokio::spawn(consume(
                host.clone(),
                out.clone(),
                self.events.clone(),
                id.clone(),
                params.clone(),
                heartbeat.clone(),
            )));
            self.sinks.push(Instance {
                id,
                host,
                plugin,
                params,
                out,
                task,
                heartbeat,
            })
        }
        Ok(())
    }
}

#[test]
fn ac_m9_01_batch_limit_and_isolation() {
    let mut hub = Hub::default();
    hub.points.insert(42, "p".into());
    let a = Shared::default();
    let b = Shared::default();
    hub.outputs.insert("a".into(), a.clone());
    hub.outputs.insert("b".into(), b.clone());
    let sample = Sample {
        point: 42,
        flags: 0,
        value: Value::Bool(true),
        source_ts: 1,
        server_ts: 2,
        quality: Quality::good(),
    };
    hub.samples("d", &vec![sample; 5001]);
    assert_eq!(a.lock().queue[0].samples.len(), 5000);
    assert_eq!(b.lock().queue[1].samples[0].point_id, "p");
    assert_eq!(b.lock().queue[1].samples[0].device_id, "d");
    for _ in 0..255 {
        a.lock().push(Arc::default())
    }
    assert_eq!(a.lock().stats.dropped_batches, 1);
    assert_eq!(a.lock().queue[0].samples.len(), 1);
    assert_eq!(b.lock().stats.dropped_batches, 0);
}
