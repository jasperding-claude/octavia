mod wave;
use anyhow::{ensure, Context};
use clap::Parser;
use octavia_sdk::{
    proto::{
        common::{Empty, HealthReply},
        driver::{driver_server::Driver, *},
    },
    sidecar, Quality, Sample, Value,
};
use serde_json::{json, Value as Json};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::{
    sync::{mpsc, Mutex},
    time::{sleep, Instant},
};
use tonic::{Request, Response, Status};
use wave::*;
type Reply<T> = Result<Response<T>, Status>;
fn invalid(e: impl ToString) -> Status {
    Status::invalid_argument(e.to_string())
}
struct Fault {
    spec: Json,
    start: f64,
    every: Option<f64>,
    duration: f64,
    prob: f64,
    seed: u64,
    seen: HashMap<u32, u64>,
    delay: Duration,
}
impl Fault {
    fn new(spec: Json, seed: u64, now: Option<f64>) -> anyhow::Result<Self> {
        let time = |key: &str| {
            spec.get(key)
                .map(|v| seconds(v.as_str().context("duration")?))
                .transpose()
        };
        let every = time("every")?;
        ensure!(
            every.is_none_or(|x| x > 0. && spec.get("start").is_none()),
            "schedule"
        );
        let start = now.unwrap_or(time("start")?.or(every).unwrap_or(0.));
        let prob = spec
            .get("probability")
            .map(|v| v.as_f64().context("probability"))
            .transpose()?
            .unwrap_or(1.);
        ensure!(
            (0.0..=1.0).contains(&prob)
                && spec.get("points").is_none_or(|v| v
                    .as_array()
                    .is_some_and(|list| list.iter().all(|item| item.is_string()
                        || item.as_u64().is_some_and(|h| u32::try_from(h).is_ok())))),
            "fault selector"
        );
        let valid = match spec["type"].as_str() {
            Some("comm" | "freeze") => true,
            Some("slow") => time("delay")?.is_some(),
            Some("quality") => matches!(spec["quality"].as_str(), Some("uncertain" | "bad")),
            Some("invalid") => matches!(
                spec["value"].as_str(),
                Some("nan" | "inf" | "-inf" | "negative")
            ),
            Some("limit") => spec["value"].is_number(),
            Some("spike") => spec["magnitude"].is_number(),
            Some("drift") => spec["rate"].is_number(),
            _ => false,
        };
        ensure!(valid, "fault parameters");
        Ok(Self {
            start,
            every,
            prob,
            seed,
            duration: time("for")?.unwrap_or(1.),
            delay: Duration::try_from_secs_f64(time("delay")?.unwrap_or_default())?,
            spec,
            seen: HashMap::new(),
        })
    }
    fn active(&self, t: f64, p: Option<&PointRef>) -> Option<f64> {
        if t < self.start {
            return None;
        }
        if let (Some(points), Some(p)) = (self.spec["points"].as_array(), p) {
            if !points.iter().any(|v| v == &p.address || *v == p.handle) {
                return None;
            }
        }
        let n = self.every.map_or(0., |e| ((t - self.start) / e).floor());
        let at = self.start + n * self.every.unwrap_or_default();
        (t - at < self.duration && random(self.seed, n as u64) < self.prob).then_some(at)
    }
    fn apply(&mut self, h: u32, t: f64, at: f64, x: &mut f64, q: &mut Quality) {
        let s = &self.spec;
        match s["type"].as_str() {
            Some("spike") if self.seen.insert(h, at.to_bits()) != Some(at.to_bits()) => {
                *x += s["magnitude"].as_f64().unwrap_or_default()
            }
            Some("drift") => *x += (t - at) * s["rate"].as_f64().unwrap_or_default(),
            Some("limit") => {
                *x = s["value"].as_f64().unwrap_or_default()
                    + if s["direction"] == "below" { -1. } else { 1. }
            }
            Some("quality") => {
                let code = s["subcode"]
                    .as_u64()
                    .map_or(Quality::INVALID_VALUE, |n| n as u16 & 0x3fff);
                *q = if s["quality"] == "bad" {
                    Quality::bad(code)
                } else {
                    Quality::uncertain(code)
                }
            }
            Some("invalid") => {
                *x = match s["value"].as_str() {
                    Some("nan") => f64::NAN,
                    Some("inf") => f64::INFINITY,
                    Some("-inf") => f64::NEG_INFINITY,
                    _ => -x.abs().max(1.),
                }
            }
            _ => (),
        }
    }
}
enum Signal {
    Text(String),
    Numeric(Wave),
}
fn signal(p: &PointRef, seed: u64) -> anyhow::Result<Signal> {
    match p.data_type.as_str() {
        "string" | "str" => {
            let v = p
                .address
                .strip_prefix("const(v=")
                .and_then(|v| v.strip_suffix(')'))
                .context("string requires const")?;
            ensure!(!v.contains(['(', ')', ',']), "invalid string");
            Ok(Signal::Text(v.into()))
        }
        "float" | "int" | "bool" | "f64" | "i64" => Ok(Signal::Numeric(parse(&p.address, seed)?)),
        _ => anyhow::bail!("unsupported type"),
    }
}
struct Session {
    epoch: Instant,
    params: Json,
    seed: u64,
    faults: Vec<Fault>,
    signals: HashMap<(String, String), Signal>,
    writes: HashMap<String, Value>,
    open: bool,
}
impl Session {
    fn new(params: Json) -> anyhow::Result<Self> {
        ensure!(
            params.is_object() && params.get("faults").is_none_or(Json::is_array),
            "params"
        );
        let seed = params
            .get("seed")
            .map(|v| v.as_u64().context("seed"))
            .transpose()?
            .unwrap_or_default();
        let faults = params["faults"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, v)| Fault::new(v.clone(), seed ^ (i as u64), None))
            .collect::<anyhow::Result<_>>()?;
        Ok(Self {
            epoch: Instant::now(),
            params,
            seed,
            faults,
            signals: HashMap::new(),
            writes: HashMap::new(),
            open: false,
        })
    }
    fn elapsed(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }
    fn offline(&self) -> bool {
        self.faults
            .iter()
            .any(|f| f.spec["type"] == "comm" && f.active(self.elapsed(), None).is_some())
    }
    fn batch(&mut self, points: Vec<PointRef>) -> Result<(SampleBatch, Duration), Status> {
        if !self.open
            || self.faults.iter().any(|f| {
                f.spec["type"] == "comm"
                    && points
                        .iter()
                        .any(|p| f.active(self.elapsed(), Some(p)).is_some())
            })
        {
            return Err(Status::unavailable("offline"));
        }
        let t = self.elapsed();
        let mut delay = Duration::ZERO;
        let ts = SystemTime::UNIX_EPOCH
            .elapsed()
            .unwrap_or_default()
            .as_millis() as i64;
        let mut samples = Vec::with_capacity(points.len());
        for p in points {
            let key = (p.address.clone(), p.data_type.clone());
            let sig = match self.signals.entry(key) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(signal(&p, self.seed).map_err(invalid)?)
                }
            };
            let mut time = t;
            for f in &self.faults {
                if let Some(at) = f.active(t, Some(&p)) {
                    if f.spec["type"] == "freeze" {
                        time = at
                    }
                    if f.spec["type"] == "slow" {
                        delay = delay.max(f.delay)
                    }
                }
            }
            let mut quality = Quality::good();
            let mut x = match sig {
                Signal::Text(_) => 0.,
                Signal::Numeric(w) => w(time),
            };
            let mut value = self
                .writes
                .get(&p.address)
                .cloned()
                .unwrap_or_else(|| match sig {
                    Signal::Text(v) => Value::Str(v.clone()),
                    _ => Value::F64(x),
                });
            x = match value {
                Value::F64(y) => y,
                Value::I64(y) => y as f64,
                Value::Bool(y) => u8::from(y) as f64,
                _ => 0.,
            };
            for f in &mut self.faults {
                if let Some(at) = f.active(t, Some(&p)) {
                    f.apply(p.handle, t, at, &mut x, &mut quality)
                }
            }
            value = match p.data_type.as_str() {
                "string" | "str" => value,
                "bool" => Value::Bool(x > 0.5),
                "int" | "i64" => Value::I64(x as i64),
                _ => Value::F64(x),
            };
            samples.push(
                Sample {
                    flags: 0,
                    point: p.handle,
                    source_ts: ts,
                    server_ts: 0,
                    value,
                    quality,
                }
                .into(),
            )
        }
        Ok((SampleBatch { samples }, delay))
    }
}
#[derive(Default, Clone)]
struct Simulator(Arc<Mutex<HashMap<String, Arc<Mutex<Session>>>>>);
impl Simulator {
    async fn session(&self, id: &str) -> Result<Arc<Mutex<Session>>, Status> {
        self.0
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| Status::not_found("session"))
    }
}
#[tonic::async_trait]
impl Driver for Simulator {
    async fn describe(&self, _: Request<Empty>) -> Reply<DriverInfo> {
        let mut info = sidecar::driver_info("octavia.driver.simulator", env!("CARGO_PKG_VERSION"));
        info.supports_write = true;
        info.supports_subscribe = true;
        info.max_batch = 1000;
        if let Some(p) = &mut info.plugin {
            p.params_schema = json!({
                "type":"object",
                "description":include_str!("../README.md"),
                "properties":{
                    "seed":{"type":"integer","minimum":0},
                    "faults":{"type":"array","items":{
                        "type":"object","required":["type"],
                        "properties":{
                            "type":{"enum":["comm","slow","freeze","spike","drift","limit","quality","invalid"]},
                            "probability":{"type":"number","minimum":0,"maximum":1},
                            "points":{"type":"array","items":{"type":["integer","string"]}}
                        }
                    }}
                }
            }).to_string()
        }
        Ok(Response::new(info))
    }
    async fn health(&self, _: Request<Empty>) -> Reply<HealthReply> {
        Ok(Response::new(HealthReply {
            healthy: true,
            message: String::new(),
        }))
    }
    async fn validate_address(&self, r: Request<PointRef>) -> Reply<Validation> {
        let p = r.into_inner();
        let result = tokio::task::spawn_blocking(move || signal(&p, 0))
            .await
            .map_err(invalid)?;
        Ok(Response::new(Validation {
            valid: result.is_ok(),
            message: result.err().map(|e| e.to_string()).unwrap_or_default(),
        }))
    }
    async fn open_session(&self, r: Request<ConnectRequest>) -> Reply<Empty> {
        let r = r.into_inner();
        if r.device_id.is_empty() {
            return Err(invalid("device"));
        }
        let params: Json = serde_json::from_str(&r.params_json).map_err(invalid)?;
        let mut map = self.0.lock().await;
        let session = match map.get(&r.device_id) {
            Some(s) => s.clone(),
            None => {
                let s = Arc::new(Mutex::new(Session::new(params.clone()).map_err(invalid)?));
                map.insert(r.device_id, s.clone());
                s
            }
        };
        drop(map);
        let mut s = session.lock().await;
        if s.params != params {
            *s = Session::new(params).map_err(invalid)?
        }
        if s.offline() {
            return Err(Status::unavailable("comm"));
        }
        s.open = true;
        Ok(Response::new(Empty {}))
    }
    async fn close_session(&self, r: Request<DeviceRef>) -> Reply<Empty> {
        let session = self
            .0
            .lock()
            .await
            .remove(&r.into_inner().device_id)
            .ok_or_else(|| Status::not_found("session"))?;
        session.lock().await.open = false;
        Ok(Response::new(Empty {}))
    }
    async fn read_batch(&self, r: Request<ReadBatchRequest>) -> Reply<SampleBatch> {
        let r = r.into_inner();
        if r.points.is_empty() || r.points.len() > 1000 {
            return Err(invalid("batch size"));
        }
        let mut session = self.session(&r.device_id).await?.lock_owned().await;
        let (batch, delay) = tokio::task::spawn_blocking(move || session.batch(r.points))
            .await
            .map_err(invalid)??;
        if !delay.is_zero() {
            sleep(delay).await
        }
        Ok(Response::new(batch))
    }
    async fn write(&self, r: Request<WriteRequest>) -> Reply<Empty> {
        let r = r.into_inner();
        let p = r.point.ok_or_else(|| invalid("point"))?;
        let value = r
            .value
            .and_then(|v| v.kind)
            .ok_or_else(|| invalid("value"))?;
        let mut s = self.session(&r.device_id).await?.lock_owned().await;
        if !s.open {
            return Err(Status::unavailable("closed"));
        }
        if p.address == "_fault" {
            let Value::Str(v) = value else {
                return Err(invalid("fault JSON"));
            };
            let fault = Fault::new(
                serde_json::from_str(&v).map_err(invalid)?,
                s.seed,
                Some(s.elapsed()),
            )
            .map_err(invalid)?;
            s.faults.push(fault)
        } else {
            if matches!(value, Value::Str(_)) != matches!(p.data_type.as_str(), "string" | "str") {
                return Err(invalid("write type"));
            }
            let seed = s.seed;
            let address = p.address.clone();
            tokio::task::spawn_blocking(move || signal(&p, seed))
                .await
                .map_err(invalid)?
                .map_err(invalid)?;
            s.writes.insert(address, value);
        }
        Ok(Response::new(Empty {}))
    }
    async fn subscribe(
        &self,
        r: Request<ReadBatchRequest>,
    ) -> Reply<tonic::codegen::BoxStream<SampleBatch>> {
        let r = r.into_inner();
        if r.period_ms == 0 || r.points.is_empty() || r.points.len() > 1000 {
            return Err(invalid("period/points"));
        }
        self.session(&r.device_id).await?;
        let (tx, rx) = mpsc::channel(1);
        let sim = self.clone();
        tokio::spawn(async move {
            let mut timer = tokio::time::interval(Duration::from_millis(r.period_ms));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {_=tx.closed()=>break,_=timer.tick()=>{}}
                let batch = sim
                    .read_batch(Request::new(r.clone()))
                    .await
                    .map(Response::into_inner);
                let failed = batch.is_err();
                if tx.send(batch).await.is_err() || failed {
                    break;
                }
            }
        });
        Ok(Response::new(Box::pin(
            tokio_stream::wrappers::ReceiverStream::new(rx),
        )))
    }
}

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = sidecar::Args::parse();
    let _guard = sidecar::init_logging(args.log_level).map_err(anyhow::Error::from_boxed)?;
    sidecar::serve_driver(Simulator::default(), args.listen).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
