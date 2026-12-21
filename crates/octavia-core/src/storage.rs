use super::*;
use octavia_config::Storage;
use octavia_sdk::proto::{
    common::OpenRequest,
    storage::{storage_client::StorageClient, EventQuery, QueryRequest, Retention, Row},
};
use std::future::Future;
use tonic::Status;
use wal::{Input, Writer};
type Client = StorageClient<tonic::transport::Channel>;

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

pub(super) struct Instance {
    pub config: Storage,
    pub(super) host: Arc<SidecarSupervisor>,
    writer: Writer,
    task: Consumer,
    client: Arc<RwLock<Option<Client>>>,
    pub heartbeat: Arc<Mutex<Instant>>,
}
// A failed Core::start or an implicit Core drop must also stop the supervisor.
struct Consumer(JoinHandle<()>);
impl Drop for Consumer {
    fn drop(&mut self) {
        self.0.abort();
    }
}
impl Instance {
    pub fn stats(&self) -> StorageStats {
        let mut s = self.writer.stats.lock().clone();
        s.pid = self.host.pid();
        s.rss_bytes = self.host.metrics().first().map_or(0, |m| m.rss_bytes);
        s
    }
    pub async fn stop(mut self) -> std::io::Result<()> {
        let result = self.writer.stop().await;
        self.task.0.abort();
        let _ = (&mut self.task.0).await;
        *self.client.write() = None;
        if let Ok(h) = Arc::try_unwrap(self.host) {
            h.stop().await
        }
        result
    }
}
async fn consume(
    host: Arc<SidecarSupervisor>,
    tx: wal::Sender,
    shared: Arc<RwLock<Option<Client>>>,
    params_json: String,
    retention: Option<i64>,
    heartbeat: Arc<Mutex<Instant>>,
) {
    let mut state = host.state();
    let mut backoff = Duration::from_millis(100);
    loop {
        *heartbeat.lock() = Instant::now();
        if with_heartbeat(
            &heartbeat,
            state.wait_for(|s| *s == octavia_plugin_host::State::Ready),
        )
        .await
        .is_err()
        {
            break;
        }
        let Some(channel) = host.channel() else {
            tokio::task::yield_now().await;
            continue;
        };
        let mut client = Client::new(channel).max_decoding_message_size(256 << 20);
        let session = with_heartbeat(&heartbeat, async {
            timeout(
                Duration::from_secs(10),
                client.open(OpenRequest {
                    params_json: params_json.clone(),
                }),
            )
            .await??;
            let mut hourly = tokio::time::interval(Duration::from_secs(3600));
            hourly.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                let (request, mut reply) = tokio::sync::oneshot::channel();
                if tx.send(Input::Next(request)).is_err() {
                    return Ok::<_, anyhow::Error>(());
                }
                let batch = loop {
                    tokio::select! {
                        biased;
                        _ = hourly.tick() => {
                            if let Some(age) = retention {
                                let before_ms = now().saturating_sub(age);
                                timeout(Duration::from_secs(30),client.retain(Retention { before_ms })).await??;
                            }
                            *shared.write() = Some(client.clone());
                        }
                        result = &mut reply => break result?,
                    }
                };
                let seq = batch.sequence;
                let ack = timeout(Duration::from_secs(30), client.write_batch(batch))
                    .await??
                    .into_inner()
                    .persisted_sequence;
                anyhow::ensure!(ack >= seq, "short storage acknowledgment");
                if tx.send(Input::Ack(ack)).is_err() {
                    return Ok(());
                }
                backoff = Duration::from_millis(100);
            }
        });
        tokio::select! {
            status = session => match status {
                Ok(()) => break,
                Err(e) => tracing::warn!(%e,"storage RPC failed"),
            },
            _ = state.changed() => {}
        }
        *shared.write() = None;
        if tx.send(Input::Offline).is_err() {
            break;
        }
        with_heartbeat(&heartbeat, tokio::time::sleep(backoff)).await;
        backoff = (backoff * 2).min(Duration::from_secs(5));
    }
}

impl Core {
    pub(super) async fn configure_storage(&mut self, doc: &ConfigDocument) -> Result<(), Error> {
        for cfg in &doc.storage {
            if !cfg.valid_id()
                || self
                    .catalog
                    .resolve_ref(&cfg.plugin)
                    .is_none_or(|p| !matches!(p.manifest.kind, octavia_plugin_host::Kind::Storage))
            {
                return Err(anyhow::anyhow!("invalid storage {}", cfg.id).into());
            }
        }
        for idx in (0..self.storage.len()).rev() {
            if !doc.storage.contains(&self.storage[idx].config) {
                let instance = self.storage.remove(idx);
                let id = instance.config.id.clone();
                self.events.storage().outputs.remove(&id);
                instance.stop().await?;
                if !doc.storage.iter().any(|c| c.id == id) {
                    tokio::fs::remove_dir_all(self.path.join("wal").join(id)).await?
                }
            }
        }

        for cfg in &doc.storage {
            if self.storage.iter().any(|i| i.config.id == cfg.id) {
                continue;
            }
            let plugin = self
                .catalog
                .resolve_ref(&cfg.plugin)
                .ok_or_else(|| anyhow::anyhow!("storage unavailable"))?;
            let mut params = cfg.params.clone();
            if cfg.plugin.id == "octavia.storage.sqlite" {
                params
                    .entry("path".to_string())
                    .or_insert_with(|| serde_json::json!(self.path.join("storage").join(&cfg.id)));
            }
            let writer = Writer::start(
                self.path.clone(),
                cfg.id.clone(),
                doc.engine.buffer,
                self.events.clone(),
            )
            .await?;

            let host = Arc::new(
                SidecarSupervisor::start(
                    plugin.clone(),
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
            let client = Arc::default();
            let heartbeat = Arc::new(Mutex::new(Instant::now()));
            let task = tokio::spawn(consume(
                host.clone(),
                writer.tx.clone(),
                Arc::clone(&client),
                serde_json::json!(params).to_string(),
                cfg.retention
                    .map(|p| p.0.as_millis().min(i64::MAX as u128) as i64),
                heartbeat.clone(),
            ));
            self.storage.push(Instance {
                config: cfg.clone(),
                host,
                task: Consumer(task),
                client,
                heartbeat,
                writer,
            });
        }
        self.storage
            .sort_by_key(|i| doc.storage.iter().position(|cfg| cfg.id == i.config.id));
        Ok(())
    }
    fn reader(&self) -> Result<Client, Status> {
        self.storage
            .first()
            .ok_or_else(|| Status::failed_precondition("no storage configured"))?
            .client
            .read()
            .clone()
            .ok_or_else(|| Status::unavailable("storage unavailable"))
    }
    /// Read the first configured store over [start,end) in Unix milliseconds.
    pub async fn history(
        &self,
        point_ids: Vec<String>,
        start: i64,
        end: i64,
        buckets: Option<u32>,
    ) -> Result<Vec<Row>, Status> {
        Ok(self
            .reader()?
            .query(QueryRequest {
                point_ids,
                start_ms: start,
                end_ms: end,
                buckets,
            })
            .await?
            .into_inner()
            .rows)
    }
    /// Read events from the first configured store in [start,end) Unix milliseconds.
    pub async fn history_events(&self, start: i64, end: i64) -> Result<Vec<Event>, Status> {
        self.reader()?
            .query_events(EventQuery {
                start_ms: start,
                end_ms: end,
            })
            .await?
            .into_inner()
            .events
            .into_iter()
            .map(|e| Event::try_from(e).map_err(|e| Status::data_loss(e.to_string())))
            .collect()
    }
}
