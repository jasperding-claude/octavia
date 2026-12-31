//! One supervisor per resolved driver version across channels, one session per device.
//! Set device params.mode to "subscribe" for push delivery per scan period.
//! Pass validated documents and their corresponding config plans.
mod alarm;
mod events;
pub mod pipeline;
mod scan;
mod sink;
mod storage;
pub use sink::SinkStats;
mod storage_policy;
mod wal;
pub use wal::StorageStats;
#[derive(Default, serde::Serialize)]
pub struct CoreStats {
    pub devices: HashMap<String, DeviceStats>,
    pub sinks: HashMap<String, SinkStats>,
    pub storage: HashMap<String, StorageStats>,
}
impl std::ops::Deref for CoreStats {
    type Target = HashMap<String, DeviceStats>;
    fn deref(&self) -> &Self::Target {
        &self.devices
    }
}
pub use alarm::{AlarmError, AlarmState, AlarmView};
pub use events::EventSubscription;
use events::Events;
use octavia_config::{Action, ChangePlan, ConfigDocument};
use octavia_plugin_host::{EventPublisher, PluginCatalog, SidecarSupervisor};
use octavia_sdk::{
    proto::{
        common::Empty,
        driver::{driver_client::DriverClient, *},
    },
    Event, EventKind, Quality, Sample, Severity, Value,
};
use parking_lot::{Mutex, RwLock};
use scan::*;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
        Arc,
    },
    time::{Duration, SystemTime},
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{timeout, Instant},
};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Pipeline(#[from] anyhow::Error),
    #[error("driver unavailable: {0}")]
    Driver(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("point handles exhausted")]
    Exhausted,
    #[error("scan and watchdog periods must be positive")]
    Period,
    #[error("configuration requires engine restart")]
    Restart,
}
#[derive(Clone, Copy)]
pub enum Policy {
    DropOldest,
    TryOrCount,
}
pub struct Feed {
    pub receiver: async_channel::Receiver<Sample>,
    pub dropped: Arc<AtomicU64>,
}
struct Output {
    tx: async_channel::Sender<Sample>,
    policy: Policy,
    count: Arc<AtomicU64>,
}
#[derive(Default, Clone)]
pub struct Bus(Arc<RwLock<Vec<Output>>>);
impl Bus {
    pub fn subscribe(&self, capacity: usize, policy: Policy) -> Feed {
        let (tx, receiver) = async_channel::bounded(capacity.max(1));
        let dropped = Arc::default();
        let mut outputs = self.0.write();
        outputs.retain(|o| !o.tx.is_closed());
        outputs.push(Output {
            tx,
            policy,
            count: Arc::clone(&dropped),
        });
        Feed { receiver, dropped }
    }
    fn publish(&self, s: Sample) {
        for o in self.0.read().iter() {
            let lost = match o.policy {
                Policy::DropOldest => matches!(o.tx.force_send(s.clone()), Ok(Some(_))),
                Policy::TryOrCount => o.tx.try_send(s.clone()).is_err(),
            };
            if lost {
                o.count.fetch_add(1, Relaxed);
            }
        }
    }
}
#[derive(Default, Clone, Debug, serde::Serialize)]
pub struct Stats {
    pub reads: u64,
    pub failures: u64,
    pub skipped: u64,
    pub samples: u64,
    pub last_error: Option<String>,
    pub p50: Duration,
    pub p99: Duration,
    #[serde(skip)]
    window: VecDeque<Duration>,
}
impl Stats {
    fn record(&mut self, time: Duration, result: &Result<usize, tonic::Status>) {
        self.reads += 1;
        if self.window.len() == 512 {
            self.window.pop_front();
        }
        self.window.push_back(time);
        match result {
            Ok(n) => self.samples += *n as u64,
            Err(e) => {
                self.failures += 1;
                self.last_error = Some(e.to_string())
            }
        }
    }
    fn snapshot(&self) -> Self {
        let mut s = self.clone();
        let v = s.window.make_contiguous();
        v.sort_unstable();
        if !v.is_empty() {
            s.p50 = v[(v.len() - 1) / 2];
            s.p99 = v[(99 * v.len()).div_ceil(100) - 1]
        }
        s
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize)]
pub enum State {
    #[default]
    Disconnected,
    Connecting,
    Online,
    Degraded,
    Backoff,
}
#[derive(Default, serde::Serialize)]
pub struct DeviceStats {
    pub operators: HashMap<String, Stats>,
    pub state: State,
    pub total: Stats,
    pub groups: HashMap<String, Stats>,
}
#[derive(Clone)]
pub struct Options {
    pub shards: usize,
    pub limits: octavia_plugin_host::wasm::Limits,
    pub cache_capacity: usize,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
    pub watchdog_period: Duration,
    pub stall_timeout: Duration,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            shards: std::thread::available_parallelism().map_or(1, usize::from),
            limits: Default::default(),
            cache_capacity: 65536,
            initial_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(60),
            watchdog_period: Duration::from_secs(1),
            stall_timeout: Duration::from_secs(10),
        }
    }
}
impl Options {
    pub fn retry_delay(&self, n: u32) -> Duration {
        self.initial_backoff
            .saturating_mul(1 << n.min(31))
            .min(self.max_backoff)
            .mul_f64(0.8 + rand::random::<f64>() * 0.4)
    }
}
type Cache = Arc<RwLock<HashMap<u32, Option<Sample>>>>;
struct Running {
    channel: String,
    host: Arc<SidecarSupervisor>,
    task: JoinHandle<()>,
    stats: Arc<Mutex<DeviceStats>>,
    groups: watch::Sender<Vec<Group>>,
}
impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort()
    }
}
pub struct Core {
    sinks: Vec<sink::Instance>,
    storage: Vec<storage::Instance>,
    pub pipeline: pipeline::Pipeline,
    pub bus: Bus,
    cache: Cache,
    handles: HashMap<String, u32>,
    devices: HashMap<String, Running>,
    hosts: HashMap<String, Arc<SidecarSupervisor>>,
    catalog: Arc<PluginCatalog>,
    path: PathBuf,
    options: Options,
    events: Events,
    alarms: alarm::Worker,
}

async fn apply_data_dirs(
    root: &std::path::Path,
    manifest: &octavia_plugin_host::Manifest,
    params: &mut octavia_config::Params,
) -> std::io::Result<()> {
    for (name, relative) in &manifest.data_dirs {
        if !params.contains_key(name) {
            let path = std::path::absolute(root.join(relative))?;
            tokio::fs::create_dir_all(&path).await?;
            params.insert(name.clone(), serde_json::json!(path));
        }
    }
    Ok(())
}

impl Core {
    /// Returns whether every active core subsystem has made progress recently.
    /// A subsystem that is not configured is omitted from the check.
    pub fn liveness(&self, stale_after: Duration) -> bool {
        if self.devices.values().any(|d| {
            let state = d.stats.lock().state;
            matches!(state, State::Online | State::Degraded)
                && d.groups
                    .borrow()
                    .iter()
                    .any(|g| g.beat.lock().elapsed() >= stale_after)
        }) {
            return false;
        }
        self.pipeline.liveness(stale_after)
            && self
                .storage
                .iter()
                .all(|i| i.heartbeat.lock().elapsed() < stale_after)
            && self
                .sinks
                .iter()
                .all(|i| i.heartbeat.lock().elapsed() < stale_after)
    }
    pub async fn start(
        doc: ConfigDocument,
        catalog: PluginCatalog,
        path: PathBuf,
        events: mpsc::Sender<Event>,
        options: Options,
    ) -> Result<Self, Error> {
        let stream = Events::new();
        stream.forward(events);
        let alarms = alarm::Worker::start(path.clone(), stream.clone());
        let bus = Bus::default();
        let feed = bus.subscribe(options.cache_capacity, Policy::DropOldest);
        let cache: Cache = Arc::default();
        let map = cache.clone();
        tokio::spawn(async move {
            while let Ok(s) = feed.receiver.recv().await {
                if let Some(slot) = map.write().get_mut(&s.point) {
                    *slot = Some(s)
                }
            }
        });
        let catalog = Arc::new(catalog);
        let mut core = Self {
            sinks: vec![],
            storage: vec![],
            pipeline: pipeline::Pipeline::new(
                catalog.clone(),
                options.shards,
                options.limits,
                stream.clone(),
            ),
            bus,
            cache,
            handles: HashMap::new(),
            devices: HashMap::new(),
            hosts: HashMap::new(),
            catalog,
            path,
            options,
            events: stream,
            alarms,
        };
        core.apply(doc, ChangePlan::default()).await?;
        Ok(core)
    }
    pub fn handle(&self, id: &str) -> Option<u32> {
        self.handles.get(id).copied()
    }
    pub fn latest(&self, h: u32) -> Option<Sample> {
        self.cache.read().get(&h)?.clone()
    }
    pub fn stats(&self) -> CoreStats {
        CoreStats {
            sinks: self
                .sinks
                .iter()
                .map(|i| (i.id.clone(), i.stats()))
                .collect(),
            storage: self
                .storage
                .iter()
                .map(|i| (i.config.id.clone(), i.stats()))
                .collect(),
            devices: self
                .devices
                .iter()
                .map(|(id, d)| {
                    let s = d.stats.lock();
                    (
                        id.clone(),
                        DeviceStats {
                            operators: self.pipeline.stats(id),
                            state: s.state,
                            total: s.total.snapshot(),
                            groups: s
                                .groups
                                .iter()
                                .map(|(k, v)| (k.clone(), v.snapshot()))
                                .collect(),
                        },
                    )
                })
                .collect(),
        }
    }
    #[doc(hidden)]
    pub fn stall_scan_for_test(&self, id: &str, name: &str) {
        for g in self.devices[id]
            .groups
            .borrow()
            .iter()
            .filter(|g| g.name == name)
        {
            g.stall.store(true, Relaxed)
        }
    }
    #[doc(hidden)]
    pub fn stall_scans_for_test(&self) {
        for device in self.devices.values() {
            for group in device.groups.borrow().iter() {
                group.freeze.store(true, Relaxed);
            }
        }
    }
    async fn stop_device(&mut self, id: &str) {
        if let Some(mut d) = self.devices.remove(id) {
            d.task.abort();
            let _ = (&mut d.task).await;
            // Dropping the supervisor aborts its JoinSet asynchronously. Wait for
            // every scan to finish publishing before removing storage policies.
            d.groups.closed().await;
            if let Some(ch) = d.host.channel() {
                let _ = timeout(
                    Duration::from_secs(3),
                    DriverClient::new(ch).close_session(DeviceRef {
                        device_id: id.into(),
                    }),
                )
                .await;
            }
            transition(id, &d.stats, &self.events, State::Disconnected);
        }
    }
    pub async fn shutdown(mut self) {
        for id in self.devices.keys().cloned().collect::<Vec<_>>() {
            self.stop_device(&id).await
        }
        self.alarms.stop().await;
        for host in self.hosts.into_values() {
            if let Ok(h) = Arc::try_unwrap(host) {
                h.stop().await
            }
        }
        self.events.sinks().outputs.clear();
        for i in self.sinks {
            i.stop().await
        }
        self.events.storage().outputs.clear();
        for instance in self.storage {
            if let Err(e) = instance.stop().await {
                tracing::error!(%e,"storage shutdown failed")
            }
        }
    }
    pub async fn apply(&mut self, doc: ConfigDocument, plan: ChangePlan) -> Result<(), Error> {
        if plan.requires_engine_restart {
            return Err(Error::Restart);
        }
        if self.options.watchdog_period.is_zero()
            || doc
                .channels
                .iter()
                .flat_map(|c| &c.devices)
                .flat_map(|d| d.scan_groups.values())
                .any(|p| p.0.is_zero())
        {
            return Err(Error::Period);
        }
        // A resolved plugin version shares one process across all devices.
        let mut drivers = HashMap::new();
        let mut keys = HashMap::new();
        for c in doc.channels.iter().filter(|c| !c.devices.is_empty()) {
            let plugin = self
                .catalog
                .resolve_ref(&c.driver)
                .ok_or_else(|| Error::Driver(c.driver.id.clone()))?;
            let key = format!("{}@{}", plugin.manifest.id, plugin.manifest.version);
            keys.insert(c.id.clone(), key.clone());
            let (_, heap) = drivers.entry(key).or_insert_with(|| (plugin.clone(), None));
            if c.driver.id != "octavia.driver.dotnet" {
                continue;
            }
            for d in &c.devices {
                if let Some(value) = d
                    .params
                    .get("heapLimitMb")
                    .or_else(|| c.params.get("heapLimitMb"))
                {
                    let bytes = value
                        .as_u64()
                        .filter(|n| *n > 0)
                        .and_then(|n| n.checked_mul(1 << 20))
                        .ok_or_else(|| anyhow::anyhow!("invalid heapLimitMb for {}", d.id))?;
                    if heap.replace(bytes).is_some_and(|old| old != bytes) {
                        return Err(
                            anyhow::anyhow!("conflicting heapLimitMb for shared driver").into()
                        );
                    }
                }
            }
        }
        self.configure_storage(&doc).await?;
        let mut channels = HashSet::new();
        for (key, (plugin, heap)) in &drivers {
            let heap = *heap;
            if let Some(host) = self.hosts.get(key) {
                if host.dotnet_heap_bytes() == heap {
                    continue;
                }
                channels.extend(
                    keys.iter()
                        .filter(|(_, k)| *k == key)
                        .map(|(id, _)| id.clone()),
                );
            }
            let host = SidecarSupervisor::start(
                plugin.clone(),
                Uuid::new_v4().simple().to_string(),
                &self.path,
                octavia_plugin_host::SupervisorConfig {
                    dotnet_heap_bytes: heap,
                    ..Default::default()
                },
                self.events.clone(),
            )
            .await?;
            self.hosts.insert(key.clone(), Arc::new(host));
        }
        let mut reconnect = HashSet::new();
        let mut rebuild = HashSet::new();
        for a in plan.actions {
            match a {
                Action::RestartChannel { channel } => {
                    channels.insert(channel);
                }
                Action::ReconnectDevice { device } => {
                    reconnect.insert(device);
                }
                Action::UpdatePoints { device } | Action::RebuildScan { device } => {
                    rebuild.insert(device);
                }
                _ => (),
            }
        }
        let mut handles = HashMap::new();
        for c in &doc.channels {
            for d in &c.devices {
                if channels.contains(&c.id) {
                    reconnect.insert(d.id.clone());
                }
                for p in &d.points {
                    let h = if let Some(h) = self.handle(&p.id) {
                        h
                    } else {
                        // Never recycle a handle, even if the engine recreates Core.
                        static LAST_HANDLE: AtomicU32 = AtomicU32::new(0);
                        LAST_HANDLE
                            .fetch_update(Relaxed, Relaxed, |v| v.checked_add(1))
                            .map_err(|_| Error::Exhausted)?
                            + 1
                    };
                    handles.insert(p.id.clone(), h);
                }
            }
        }
        for (id, d) in &self.devices {
            if channels.contains(&d.channel) {
                reconnect.insert(id.clone());
            }
        }
        for d in doc.channels.iter().flat_map(|c| &c.devices) {
            if !self.devices.contains_key(&d.id)
                || rebuild.contains(&d.id)
                || reconnect.contains(&d.id)
            {
                self.pipeline
                    .configure(
                        d.id.clone(),
                        d.points
                            .iter()
                            .map(|p| (handles[&p.id], p.pipeline.clone()))
                            .collect(),
                        doc.pipeline_templates.clone(),
                    )
                    .await?;
            }
        }
        for id in reconnect {
            self.stop_device(&id).await
        }
        {
            let mut cache = self.cache.write();
            for (id, h) in &self.handles {
                if !handles.contains_key(id) {
                    cache.remove(h);
                }
            }
            for h in handles.values() {
                cache.entry(*h).or_default();
            }
        }
        self.configure_sinks(&doc, &handles).await?;
        self.events.storage().configure(&doc, &handles);
        self.alarms.configure(&doc, &handles).await?;
        self.handles = handles;
        for c in doc.channels {
            if c.devices.is_empty() {
                continue;
            }
            let key = &keys[&c.id];
            let host = self.hosts[key].clone();
            let manifest = &drivers[key].0.manifest;
            for d in c.devices {
                if self.devices.contains_key(&d.id) && !rebuild.contains(&d.id) {
                    continue;
                }
                let mut groups = vec![];
                for (name, period) in d.scan_groups {
                    let points: Vec<_> = d
                        .points
                        .iter()
                        .filter(|p| p.scan == name)
                        .map(|p| PointRef {
                            handle: self.handles[&p.id],
                            address: p.address.clone(),
                            name: p.name.clone(),
                            data_type: p.data_type.clone(),
                            length: p.length,
                        })
                        .collect();
                    if !points.is_empty() {
                        groups.push(Group::new(name, period.0, points))
                    }
                }
                if let Some(active) = self.devices.get(&d.id) {
                    active.groups.send_replace(groups);
                    continue;
                }
                let mut params = c.params.clone();
                params.extend(d.extra);
                params.extend(d.params);
                params.insert("write".into(), serde_json::json!(d.write));
                apply_data_dirs(&self.path, manifest, &mut params).await?;
                let subscribe = params.get("mode").is_some_and(|v| v == "subscribe");
                let (groups, rx) = watch::channel(groups);
                let stats = Arc::default();
                let device = DeviceTask {
                    groups: rx,
                    alarms: self.alarms.clone(),
                    pipeline: self.pipeline.clone(),
                    cache: self.cache.clone(),
                    id: d.id.clone(),
                    host: host.clone(),
                    bus: self.bus.clone(),
                    events: self.events.clone(),
                    stats: Arc::clone(&stats),
                    options: self.options.clone(),
                    params: serde_json::json!(params).to_string(),
                    subscribe,
                };
                let task = tokio::spawn(Arc::new(device).run());
                self.devices.insert(
                    d.id,
                    Running {
                        channel: c.id.clone(),
                        host: host.clone(),
                        task,
                        stats,
                        groups,
                    },
                );
            }
        }
        self.hosts.retain(|k, _| keys.values().any(|v| v == k));
        Ok(())
    }
}

impl Core {
    pub fn emit(&self, event: Event) {
        self.events.publish(event)
    }
    pub fn supervisors(&self) -> impl Iterator<Item = (&str, &SidecarSupervisor)> {
        self.hosts
            .iter()
            .map(|(id, h)| (id.as_str(), h.as_ref()))
            .chain(
                self.storage
                    .iter()
                    .map(|s| (s.config.id.as_str(), s.host.as_ref())),
            )
            .chain(self.sinks.iter().map(|s| (s.id.as_str(), s.host.as_ref())))
    }
    pub fn catalog(&self) -> Arc<PluginCatalog> {
        self.catalog.clone()
    }
    pub async fn write(&self, device: &str, point: PointRef, value: Value) -> anyhow::Result<()> {
        let ch = self
            .devices
            .get(device)
            .and_then(|d| d.host.channel())
            .ok_or_else(|| anyhow::anyhow!("device unavailable"))?;
        timeout(
            Duration::from_secs(5),
            DriverClient::new(ch).write(WriteRequest {
                device_id: device.into(),
                point: Some(point),
                value: Some(value.into()),
            }),
        )
        .await??;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn sidecar_device_data_dirs_preserve_explicit_params() {
        let root = tempfile::tempdir().unwrap();
        let manifest = serde_json::from_value(serde_json::json!({
            "id":"example.driver","version":"1.0.0","kind":"driver","sdk":"*",
            "runtime":"sidecar","entry":{"exec":"example"},"platforms":[],"edition":"community",
            "dataDirs":{"cache":"nested/cache","state":"unused"}
        }))
        .unwrap();
        let mut params = [("state".into(), "custom".into())].into();
        apply_data_dirs(root.path(), &manifest, &mut params)
            .await
            .unwrap();
        let path = root.path().join("nested").join("cache");
        assert_eq!(params["cache"], serde_json::json!(path));
        assert!(tokio::fs::try_exists(path).await.unwrap());
        assert_eq!(params["state"], "custom");
        assert!(!tokio::fs::try_exists(root.path().join("unused"))
            .await
            .unwrap());
    }

    #[test]
    fn bounded_feeds_are_independent() {
        let bus = Bus::default();
        let newest = bus.subscribe(1, Policy::DropOldest);
        let oldest = bus.subscribe(1, Policy::TryOrCount);
        for point in 1..4 {
            bus.publish(Sample {
                flags: 0,
                point,
                source_ts: 0,
                server_ts: 0,
                value: Value::Bool(true),
                quality: Quality::good(),
            })
        }
        assert_eq!(newest.receiver.try_recv().ok().map(|s| s.point), Some(3));
        assert_eq!(oldest.receiver.try_recv().ok().map(|s| s.point), Some(1));
        assert_eq!(oldest.dropped.load(Relaxed), 2);
        assert_eq!(newest.dropped.load(Relaxed), 2)
    }
}
