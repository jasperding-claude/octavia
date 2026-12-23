//! Short names resolve as octavia.processor.<name>. Integers round to nearest
//! (ties away from zero), booleans use > 0.5 after the final numeric stage.
//! A FIFO permit per shard orders batches before spawn_blocking. This keeps
//! compilation, guest execution and trap recovery off the async workers.
use super::*;
use anyhow::{ensure, Context, Result};
use octavia_config::{PluginRef, Step};
use octavia_plugin_host::{
    wasm::{self, Instance, Limits, Module},
    Kind, Runtime,
};
use std::{
    collections::{hash_map::DefaultHasher, BTreeMap},
    hash::{Hash, Hasher},
};
/// A template reference can supply `overrides: [{use: scale, k: 2}]`.
/// Each override replaces the first matching step, including all its params.
type Templates = BTreeMap<String, Vec<Step>>;
pub(super) fn expand(
    steps: &[Step],
    templates: &Templates,
    stack: &mut Vec<String>,
) -> Result<Vec<Step>> {
    let mut result = vec![];
    for step in steps {
        if let Some(name) = step.operator.strip_prefix("tpl/") {
            ensure!(!stack.contains(&step.operator), "recursive template {name}");
            stack.push(step.operator.clone());
            let mut expanded = expand(
                templates.get(name).context("missing template")?,
                templates,
                stack,
            )?;
            stack.pop();
            if let Some(v) = step.params.get("overrides") {
                for replacement in serde_json::from_value::<Vec<Step>>(v.clone())? {
                    let target = expanded
                        .iter_mut()
                        .find(|s| s.operator == replacement.operator)
                        .context("unknown override")?;
                    *target = replacement;
                }
            }
            result.extend(expanded)
        } else {
            result.push(step.clone())
        }
    }
    Ok(result)
}
#[derive(Default)]
struct Health {
    streak: u8,
    rollback: bool,
    disabled: bool,
}
struct Slot {
    id: String,
    key: String,
    position: usize,
    active: Instance,
    previous: Option<Instance>,
    health: Arc<Mutex<Health>>,
}
#[derive(Default)]
struct Shard {
    routes: HashMap<u32, Vec<usize>>,
    slots: Vec<Slot>,
    devices: HashMap<String, Vec<u32>>,
}
struct Version {
    module: Module,
    health: Arc<Mutex<Health>>,
    previous: Option<Module>,
}
struct Inner {
    catalog: Arc<PluginCatalog>,
    limits: Limits,
    events: Box<dyn EventPublisher>,
    shards: Vec<Mutex<Shard>>,
    order: Vec<Arc<tokio::sync::Mutex<()>>>,
    versions: RwLock<HashMap<String, Version>>,
    stats: Mutex<HashMap<String, HashMap<String, Stats>>>,
    heartbeat: Mutex<Instant>,
    configured: AtomicBool,
}
#[derive(Clone)]
pub struct Pipeline(Arc<Inner>);
impl Pipeline {
    pub fn new(
        catalog: Arc<PluginCatalog>,
        shards: usize,
        limits: Limits,
        events: impl EventPublisher,
    ) -> Self {
        let n = shards.max(1);
        let inner = Arc::new(Inner {
            catalog,
            limits,
            events: Box::new(events),
            shards: (0..n).map(|_| Mutex::default()).collect(),
            order: (0..n).map(|_| Arc::default()).collect(),
            versions: Default::default(),
            stats: Default::default(),
            heartbeat: Mutex::new(Instant::now()),
            configured: AtomicBool::new(false),
        });
        let weak = Arc::downgrade(&inner);
        tokio::spawn(async move {
            let mut pulse = tokio::time::interval(Duration::from_millis(100));
            loop {
                pulse.tick().await;
                let Some(inner) = weak.upgrade() else { break };
                *inner.heartbeat.lock() = Instant::now();
            }
        });
        Self(inner)
    }
    fn index(&self, device: &str) -> usize {
        let mut h = DefaultHasher::new();
        device.hash(&mut h);
        h.finish() as usize % self.0.shards.len()
    }
    pub fn stats(&self, device: &str) -> HashMap<String, Stats> {
        self.0
            .stats
            .lock()
            .get(device)
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.clone(), v.snapshot()))
            .collect()
    }
    pub async fn configure(
        &self,
        device: String,
        points: Vec<(u32, Vec<Step>)>,
        templates: Templates,
    ) -> Result<()> {
        if !points.is_empty() {
            self.0.configured.store(true, Relaxed);
        }
        let index = self.index(&device);
        let inner = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut versions = inner.versions.write();
            let mut shard = inner.shards[index].lock();
            let mut routes = HashMap::new();
            for (point, steps) in points {
                let mut route = vec![];
                for (position, step) in expand(&steps, &templates, &mut vec![])?
                    .into_iter()
                    .enumerate()
                {
                    let mut reference: PluginRef =
                        step.operator.parse().map_err(anyhow::Error::msg)?;
                    if !reference.id.contains('.') {
                        reference.id = format!("octavia.processor.{}", reference.id)
                    }
                    let plugin = inner
                        .catalog
                        .resolve_ref(&reference)
                        .with_context(|| format!("missing {}", reference.id))?;
                    ensure!(
                        matches!(plugin.manifest.kind, Kind::Processor)
                            && matches!(plugin.manifest.runtime, Runtime::Wasm { .. }),
                        "expected wasm processor"
                    );
                    let key = format!("{}@{}", reference.id, plugin.manifest.version);
                    if !versions.contains_key(&key) {
                        versions.insert(
                            key.clone(),
                            Version {
                                module: Module::load(&plugin.entry, inner.limits)?,
                                health: Default::default(),
                                previous: None,
                            },
                        );
                    }
                    let version = &versions[&key];
                    let i = match shard
                        .slots
                        .iter()
                        .position(|s| s.key == key && s.position == position)
                    {
                        Some(i) => i,
                        None => {
                            let i = shard.slots.len();
                            shard.slots.push(Slot {
                                id: reference.id,
                                key,
                                position,
                                active: version.module.instantiate()?,
                                previous: version
                                    .previous
                                    .as_ref()
                                    .map(Module::instantiate)
                                    .transpose()?,
                                health: version.health.clone(),
                            });
                            i
                        }
                    };
                    let slot = &mut shard.slots[i];
                    let params = serde_json::to_string(&step.params)?;
                    slot.active.configure(point, &params)?;
                    if let Some(old) = &mut slot.previous {
                        old.configure(point, &params)?;
                    }
                    route.push(i);
                }
                routes.insert(point, route);
            }
            if let Some(old) = shard
                .devices
                .insert(device, routes.keys().copied().collect())
            {
                for point in old {
                    shard.routes.remove(&point);
                }
            }
            shard.routes.extend(routes);
            Ok(())
        })
        .await?
    }
    pub(super) fn liveness(&self, stale_after: Duration) -> bool {
        !self.0.configured.load(Relaxed) || self.0.heartbeat.lock().elapsed() < stale_after
    }
    pub async fn reload_operator(&self, id: &str, new_version_dir: PathBuf) -> Result<()> {
        let inner = self.0.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let plugin = inner.catalog.inspect(&new_version_dir)?;
            ensure!(
                plugin.manifest.id == id
                    && matches!(plugin.manifest.kind, Kind::Processor)
                    && matches!(plugin.manifest.runtime, Runtime::Wasm { .. }),
                "wrong processor"
            );
            let module = Module::load(plugin.entry, inner.limits)?;
            // Hold the batch gate only for migration. Stage every replacement before committing.
            let mut versions = inner.versions.write();
            let mut staged = vec![];
            for (i, shard) in inner.shards.iter().enumerate() {
                for (j, slot) in shard
                    .lock()
                    .slots
                    .iter_mut()
                    .enumerate()
                    .filter(|(_, s)| s.id == id)
                {
                    let mut next = module.instantiate()?;
                    let rollback = slot.health.lock().rollback;
                    let current = if rollback {
                        slot.previous.as_mut().context("missing rollback")?
                    } else {
                        &mut slot.active
                    };
                    next.restore(&current.snapshot()?)?;
                    staged.push((i, j, next, rollback));
                }
            }
            ensure!(!staged.is_empty(), "operator not loaded");
            for (i, j, next, rollback) in staged {
                let mut shard = inner.shards[i].lock();
                let slot = &mut shard.slots[j];
                let old = std::mem::replace(&mut slot.active, next);
                if !rollback {
                    slot.previous = Some(old)
                }
            }
            for (_, v) in versions
                .iter_mut()
                .filter(|(k, _)| k.starts_with(&format!("{id}@")))
            {
                let mut h = v.health.lock();
                if !h.rollback {
                    v.previous = Some(v.module.clone())
                }
                v.module = module.clone();
                *h = Health::default();
            }
            Ok(())
        })
        .await?
    }
    pub async fn process(&self, device: &str, batch: Vec<Sample>) -> Result<Vec<Sample>> {
        let i = self.index(device);
        let inner = self.0.clone();
        let device = device.to_owned();
        let permit = inner.order[i].clone().lock_owned().await;
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let _gate = inner.versions.read();
            inner.shards[i].lock().run(batch, &device, &inner)
        })
        .await?;
        *self.0.heartbeat.lock() = Instant::now();
        Ok(result)
    }
}
impl Shard {
    fn run(&mut self, mut batch: Vec<Sample>, device: &str, inner: &Inner) -> Vec<Sample> {
        let mut values: Vec<_> = batch
            .iter()
            .map(|s| match s.value {
                Value::F64(v) => v,
                Value::I64(v) => v as f64,
                Value::Bool(v) => u8::from(v) as f64,
                Value::Str(_) => 0.,
            })
            .collect();
        let mut keep = vec![true; batch.len()];
        let routes: Vec<_> = batch
            .iter()
            .map(|s| {
                if matches!(s.value, Value::Str(_)) {
                    None
                } else {
                    self.routes.get(&s.point)
                }
            })
            .collect();
        let mut groups = vec![Vec::new(); self.slots.len()];
        for k in 0.. {
            let mut any = false;
            for (j, route) in routes.iter().enumerate() {
                if keep[j] {
                    if let Some(&slot) = route.and_then(|r| r.get(k)) {
                        groups[slot].push(j);
                        any = true;
                    }
                }
            }
            if !any {
                break;
            }
            for (index, indices) in groups.iter_mut().enumerate() {
                if indices.is_empty() {
                    continue;
                }
                let slot = &mut self.slots[index];
                let rollback = {
                    let h = slot.health.lock();
                    if h.disabled {
                        indices.clear();
                        continue;
                    }
                    h.rollback
                };
                let input: Vec<_> = indices
                    .iter()
                    .map(|&j| wasm::Sample {
                        point: batch[j].point,
                        ts: batch[j].source_ts,
                        value: values[j],
                        quality: batch[j].quality.bits(),
                    })
                    .collect();
                let start = Instant::now();
                let guest = if rollback {
                    slot.previous.as_mut().unwrap_or(&mut slot.active)
                } else {
                    &mut slot.active
                };
                let result = guest.process(&input);
                let time = start.elapsed();
                let status = result
                    .as_ref()
                    .map(Vec::len)
                    .map_err(|e| tonic::Status::internal(e.to_string()));
                inner
                    .stats
                    .lock()
                    .entry(device.into())
                    .or_default()
                    .entry(slot.id.clone())
                    .or_default()
                    .record(time, &status);
                let mut health = slot.health.lock();
                match result {
                    Ok(outputs) => {
                        health.streak = 0;
                        for (j, o) in indices.drain(..).zip(outputs) {
                            values[j] = o.value;
                            keep[j] = o.keep;
                            batch[j].flags |= o.flags;
                            batch[j].quality =
                                Quality::try_from(octavia_sdk::proto::common::Quality {
                                    bits: o.quality.into(),
                                })
                                .unwrap_or(Quality::bad(Quality::INVALID_VALUE));
                        }
                    }
                    Err(_) => {
                        for j in indices.drain(..) {
                            if !batch[j].quality.is_bad() {
                                batch[j].quality = Quality::uncertain(Quality::OPERATOR_ERROR)
                            }
                        }
                        if health.rollback != rollback || health.disabled {
                            continue;
                        }
                        health.streak += 1;
                        if health.streak == 5 {
                            health.streak = 0;
                            if !rollback && slot.previous.is_some() {
                                health.rollback = true
                            } else {
                                health.disabled = true;
                            }
                            let payload = serde_json::json!({"disabled":health.disabled,"rollback":health.rollback});
                            inner.events.publish(Event {
                                id: Uuid::new_v4(),
                                ts: SystemTime::UNIX_EPOCH
                                    .elapsed()
                                    .unwrap_or_default()
                                    .as_millis() as i64,
                                kind: EventKind::PluginState,
                                source: slot.id.clone(),
                                severity: Severity::Major,
                                payload,
                            });
                        }
                    }
                }
            }
        }
        let mut j = 0;
        batch.retain_mut(|s| {
            let i = j;
            j += 1;
            if keep[i] && routes[i].is_some_and(|r| !r.is_empty()) {
                let x = values[i];
                match &mut s.value {
                    Value::F64(v) => *v = x,
                    Value::I64(v) if *v as f64 != x => *v = x.round() as i64,
                    Value::Bool(v) => *v = x > 0.5,
                    _ => (),
                }
            }
            keep[i]
        });
        batch
    }
}
