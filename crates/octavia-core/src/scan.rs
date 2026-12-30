use super::*;
use tokio::{
    task::JoinSet,
    time::{interval, sleep, MissedTickBehavior},
};
use tonic::{transport::Channel, Status};
type Client = DriverClient<Channel>;
pub(super) fn now() -> i64 {
    SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_millis() as i64
}
fn event(id: &str, tx: &Events, kind: EventKind, payload: serde_json::Value) {
    tx.publish(Event {
        id: Uuid::new_v4(),
        ts: now(),
        kind,
        source: id.into(),
        severity: Severity::Info,
        payload,
    });
}
pub(super) fn transition(id: &str, stats: &Mutex<DeviceStats>, tx: &Events, state: State) {
    let old = std::mem::replace(&mut stats.lock().state, state);
    if old != state {
        event(
            id,
            tx,
            EventKind::DeviceState,
            serde_json::json!({"from":format!("{old:?}"),"state":format!("{state:?}")}),
        )
    }
}
#[derive(Clone)]
pub(super) struct Group {
    pub name: String,
    period: Duration,
    points: Arc<Vec<PointRef>>,
    pub stall: Arc<AtomicBool>,
    pub freeze: Arc<AtomicBool>,
    pub(crate) beat: Arc<Mutex<Instant>>,
}
impl Group {
    pub fn new(name: String, period: Duration, points: Vec<PointRef>) -> Self {
        Self {
            name,
            period,
            points: Arc::new(points),
            stall: Arc::default(),
            freeze: Arc::default(),
            beat: Arc::new(Mutex::new(Instant::now())),
        }
    }
    fn pulse(&self) {
        // A tick already pending when the test freeze begins must not extend liveness.
        if !self.freeze.load(Relaxed) {
            *self.beat.lock() = Instant::now();
        }
    }
}
pub(super) struct DeviceTask {
    // Keep the receiver alive until the last scan releases this device.
    pub groups: watch::Receiver<Vec<Group>>,
    pub pipeline: pipeline::Pipeline,
    pub alarms: alarm::Worker,
    pub cache: Cache,
    pub id: String,
    pub host: Arc<SidecarSupervisor>,
    pub stats: Arc<Mutex<DeviceStats>>,
    pub bus: Bus,
    pub events: Events,
    pub options: Options,
    pub params: String,
    pub subscribe: bool,
}
impl DeviceTask {
    fn state(&self, s: State) {
        transition(&self.id, &self.stats, &self.events, s)
    }
    async fn connect(&self) -> Result<(Client, usize), Status> {
        let mut state = self.host.state();
        state
            .wait_for(|s| {
                matches!(
                    s,
                    octavia_plugin_host::State::Ready | octavia_plugin_host::State::Failed
                )
            })
            .await
            .map_err(|_| Status::unavailable("host stopped"))?;
        let mut client = DriverClient::new(
            self.host
                .channel()
                .ok_or_else(|| Status::unavailable("driver"))?,
        );
        let info = client.describe(Empty {}).await?.into_inner();
        client
            .open_session(ConnectRequest {
                device_id: self.id.clone(),
                params_json: self.params.clone(),
            })
            .await?;
        Ok((
            client,
            if info.max_batch == 0 {
                usize::MAX
            } else {
                info.max_batch as usize
            },
        ))
    }
    pub async fn run(self: Arc<Self>) {
        let mut groups = self.groups.clone();
        let mut attempt = 0;
        loop {
            self.state(State::Connecting);
            let result = timeout(Duration::from_secs(10), self.connect())
                .await
                .unwrap_or_else(|_| Err(Status::deadline_exceeded("connect")));
            match result {
                Err(e) => {
                    self.stats.lock().total.last_error = Some(e.to_string());
                    self.state(State::Backoff);
                    sleep(self.options.retry_delay(attempt)).await;
                    attempt = attempt.saturating_add(1);
                    continue;
                }
                Ok((client, max)) => {
                    if !self.subscribe {
                        attempt = 0;
                    }
                    self.state(State::Online);
                    loop {
                        let current = groups.borrow_and_update().clone();
                        let mut tasks = JoinSet::new();
                        let (tx, mut rx) = mpsc::unbounded_channel();
                        let mut scans = Vec::with_capacity(current.len());
                        self.stats
                            .lock()
                            .groups
                            .retain(|k, _| current.iter().any(|g| &g.name == k));
                        for g in &current {
                            let task =
                                self.clone()
                                    .scan(g.clone(), client.clone(), max, tx.clone());
                            scans.push((g, tasks.spawn(task), Instant::now()));
                        }
                        let mut watchdog = interval(self.options.watchdog_period);
                        let mut failures = 0;
                        let degraded = loop {
                            tokio::select! {
                            _ = groups.changed() => break false,
                            Some(ok) = rx.recv() => {
                                failures = if ok { attempt = 0; 0 } else { failures + 1 };
                                if failures >= 3 { break true }
                            }
                            _ = watchdog.tick() => {
                                for (g, handle, started) in &mut scans {
                                    // Throttle replacement attempts independently of scan progress.
                                    let limit = self.options.stall_timeout;
                                    if started.elapsed() < limit || g.beat.lock().elapsed() < limit {
                                        continue;
                                    }
                                    handle.abort();
                                    let task = self.clone().scan((*g).clone(), client.clone(), max, tx.clone());
                                    *handle = tasks.spawn(task);
                                    *started = Instant::now();
                                    event(&self.id, &self.events, EventKind::System, serde_json::json!({"watchdog":g.name}));
                                }
                            }
                            Some(_)=tasks.join_next()=>{}
                            }
                        };
                        tasks.shutdown().await;
                        if degraded {
                            self.state(State::Degraded);
                            let ts = now();
                            for p in current.iter().flat_map(|g| g.points.iter()) {
                                let value = self
                                    .cache
                                    .read()
                                    .get(&p.handle)
                                    .and_then(Option::as_ref)
                                    .map(|sample| sample.value.clone())
                                    .unwrap_or_else(|| match p.data_type.as_str() {
                                        "bool" => Value::Bool(false),
                                        "string" | "str" => Value::Str(String::new()),
                                        "int" | "i64" => Value::I64(0),
                                        _ => Value::F64(0.),
                                    });
                                let failed = Sample {
                                    flags: 0,
                                    point: p.handle,
                                    source_ts: ts,
                                    server_ts: ts,
                                    value,
                                    quality: Quality::bad(Quality::COMM_FAILURE),
                                };
                                self.events
                                    .sinks()
                                    .samples(&self.id, std::slice::from_ref(&failed));
                                self.bus.publish(failed)
                            }
                            if self.subscribe {
                                self.state(State::Backoff);
                                sleep(self.options.retry_delay(attempt)).await;
                                attempt = attempt.saturating_add(1);
                            }
                            break;
                        }
                    }
                }
            }
        }
    }
    async fn scan(
        self: Arc<Self>,
        g: Group,
        mut client: Client,
        max: usize,
        tx: mpsc::UnboundedSender<bool>,
    ) {
        let mut ticks = interval(g.period);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut pulse = interval(self.options.watchdog_period);
        let mut streams = HashMap::new();
        loop {
            if g.freeze.load(Relaxed) {
                sleep(Duration::from_secs(1)).await;
                continue;
            }
            if g.stall.swap(false, Relaxed) {
                sleep(Duration::from_secs(15)).await;
            }
            if !self.subscribe {
                tokio::select! {_=ticks.tick()=>{},_=pulse.tick()=>{g.pulse();continue}}
            }
            g.pulse();
            for (index, points) in g.points.chunks(max).enumerate() {
                let start = Instant::now();
                let request = ReadBatchRequest {
                    device_id: self.id.clone(),
                    points: points.to_vec(),
                    period_ms: g.period.as_millis().max(1) as u64,
                };
                let result = {
                    let read = async {
                        let batch = if self.subscribe {
                            let stream = match streams.entry(index) {
                                std::collections::hash_map::Entry::Vacant(e) => {
                                    e.insert(client.subscribe(request).await?.into_inner())
                                }
                                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                            };
                            stream
                                .message()
                                .await?
                                .ok_or_else(|| Status::unavailable("stream ended"))?
                        } else {
                            client.read_batch(request).await?.into_inner()
                        };
                        let n = batch.samples.len();
                        let ts = now();
                        let mut samples = Vec::with_capacity(n);
                        for raw in batch.samples {
                            let mut s = Sample::try_from(raw)
                                .map_err(|e| Status::data_loss(e.to_string()))?;
                            s.server_ts = ts;
                            samples.push(s)
                        }
                        let processed = self
                            .pipeline
                            .process(&self.id, samples)
                            .await
                            .map_err(|e| Status::internal(e.to_string()))?;
                        self.alarms.process(&self.events, &processed).await;
                        self.events.sinks().samples(&self.id, &processed);
                        for s in processed {
                            self.bus.publish(s)
                        }
                        Ok(n)
                    };
                    tokio::pin!(read);
                    loop {
                        tokio::select! {
                        r = &mut read => break r,
                        _ = pulse.tick() => {
                            g.pulse();
                            if g.stall.swap(false, Relaxed) {
                                sleep(Duration::from_secs(15)).await
                            }
                        }
                        _ = ticks.tick(), if !self.subscribe => {
                            g.pulse();
                            let mut s = self.stats.lock();
                            s.total.skipped += 1;
                            s.groups.entry(g.name.clone()).or_default().skipped += 1;
                        }
                        }
                    }
                };
                {
                    let mut s = self.stats.lock();
                    let latency = start.elapsed();
                    s.total.record(latency, &result);
                    s.groups
                        .entry(g.name.clone())
                        .or_default()
                        .record(latency, &result);
                }
                if tx.send(result.is_ok()).is_err() {
                    return;
                }
                if result.is_err() {
                    if self.subscribe {
                        streams.remove(&index);
                        sleep(g.period.min(Duration::from_millis(100))).await;
                    }
                    break;
                }
            }
            if self.subscribe && self.stats.lock().state != State::Online {
                return;
            }
        }
    }
}
