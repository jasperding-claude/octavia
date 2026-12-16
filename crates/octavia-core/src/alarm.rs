//! One writer orders samples, timer expirations, config changes and user actions.
//! Bad samples hold the last flags. Pending deadlines continue to run.
//! Shelved transitions remain in the audit stream with notify=false.
use super::*;
use octavia_config::{AlarmLevel, AlarmSeverity};
use serde::{Deserialize, Serialize};
use serde_json::json;

use tokio::sync::oneshot;
use AlarmState::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlarmState {
    Normal,
    Pending,
    Active,
    Acknowledged,
    Cleared,
}

/// alarms.json is an array of non-normal or shelved conditions.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlarmView {
    /// Stable key, configured point id followed by /LL, /L, /H or /HH.
    pub id: String,
    /// Current lifecycle phase. Normal is retained only while shelved.
    pub state: AlarmState,
    /// Entry time of this phase in Unix milliseconds, >= 0.
    pub since: i64,
    /// Nonempty actor name while Acknowledged, otherwise absent.
    pub acked_by: Option<String>,
    /// Acknowledgement time in Unix milliseconds >= 0, absent unless acknowledged.
    pub acked_at: Option<i64>,
    /// Automatic release deadline in Unix milliseconds >= 0, absent when unshelved.
    pub shelved_until: Option<i64>,
    /// Nonempty name of shelving actor, absent when unshelved.
    pub shelved_by: Option<String>,
    /// Last finite reading in engineering units, absent if unavailable.
    pub value: Option<f64>,
}
#[derive(Clone, Debug, thiserror::Error)]
pub enum AlarmError {
    #[error("unknown alarm")]
    Unknown,
    #[error("invalid alarm transition")]
    Invalid,
    #[error("alarm worker stopped")]
    Closed,
    #[error("snapshot failed: {0}")]
    Snapshot(String),
}
enum Action {
    Ack,
    Shelve(i64),
    Unshelve,
}
struct Rule {
    point: String,
    level: AlarmLevel,
}
impl Rule {
    fn event(
        &self,
        row: &AlarmView,
        old: AlarmState,
        action: &str,
        actor: Option<&str>,
        ts: i64,
    ) -> Event {
        let severity = match self.level.severity {
            AlarmSeverity::Info => Severity::Info,
            AlarmSeverity::Warning => Severity::Warning,
            AlarmSeverity::Minor => Severity::Minor,
            AlarmSeverity::Major => Severity::Major,
            AlarmSeverity::Critical => Severity::Critical,
        };
        Event {
            id: Uuid::new_v4(),
            kind: EventKind::Alarm,
            source: self.point.clone(),
            ts,
            severity,
            payload: json!({
                "alarmId": row.id, "pointId": self.point, "level": self.level.level,
                "oldState": old, "newState": row.state, "value": row.value,
                "limit": self.level.limit, "message": self.level.message,
                "actor": actor, "action": action, "shelvedUntil": row.shelved_until,
                "notify": row.shelved_until.is_none()
            }),
        }
    }
}
impl AlarmView {
    fn new(id: String) -> Self {
        Self {
            id,
            state: Normal,
            since: 0,
            acked_at: None,
            acked_by: None,
            shelved_until: None,
            shelved_by: None,
            value: None,
        }
    }
    fn advance(&mut self, r: &Rule, ts: i64, flag: Option<bool>) -> Vec<Event> {
        let mut events = vec![];
        if self.shelved_until.is_some_and(|t| ts >= t) {
            self.shelved_until = None;
            self.shelved_by = None;
            events.push(r.event(self, self.state, "unshelve", Some("system"), ts));
        }
        if self.state == Pending
            && ts >= self.since
            && Duration::from_millis((ts - self.since) as u64) >= r.level.delay
        {
            self.state = Active;
            self.since = ts;
            events.push(r.event(self, Pending, "transition", None, ts));
        }
        let old = self.state;
        self.state = match (old, flag) {
            (Normal, Some(true)) if !r.level.delay.is_zero() => Pending,
            (Normal | Cleared, Some(true)) => Active,
            (Pending | Acknowledged, Some(false)) => Normal,
            (Active, Some(false)) => Cleared,
            _ => return events,
        };
        self.since = ts;
        self.acked_at = None;
        self.acked_by = None;
        events.push(r.event(self, old, "transition", None, ts));
        events
    }
    fn act(
        &mut self,
        r: &Rule,
        action: Action,
        actor: String,
        ts: i64,
    ) -> Result<Event, AlarmError> {
        if actor.trim().is_empty() {
            return Err(AlarmError::Invalid);
        }
        let old = self.state;
        let name = match action {
            Action::Ack => {
                self.state = match old {
                    Active => Acknowledged,
                    Cleared => Normal,
                    _ => return Err(AlarmError::Invalid),
                };
                self.since = ts;
                if self.state == Acknowledged {
                    self.acked_at = Some(ts);
                    self.acked_by = Some(actor.clone())
                }
                "ack"
            }
            Action::Shelve(t) if t > ts && self.shelved_until.is_none() => {
                self.shelved_until = Some(t);
                self.shelved_by = Some(actor.clone());
                "shelve"
            }
            Action::Unshelve if self.shelved_until.is_some() => {
                self.shelved_until = None;
                self.shelved_by = None;
                "unshelve"
            }
            _ => return Err(AlarmError::Invalid),
        };
        Ok(r.event(self, old, name, Some(&actor), ts))
    }
}
type Table = std::collections::BTreeMap<String, AlarmView>;
type Reply = oneshot::Sender<Result<(), AlarmError>>;
#[derive(Default)]
struct Rules {
    by_handle: HashMap<u32, Vec<String>>,
    by_id: HashMap<String, Rule>,
}
enum Command {
    Configure(Rules),
    Measured(Vec<Sample>),
    Samples(Vec<(u32, u32, f64)>),
    User(String, Action, String),
    Stop,
}
#[derive(Default)]
struct Inbox {
    pending: Mutex<HashMap<u32, (u32, f64)>>,
    merged: AtomicU64,
    saves: AtomicU64,
    #[cfg(feature = "test-hooks")]
    delay_ms: AtomicU64,
}

const CAPACITY: usize = 256;

#[derive(Clone)]
pub(super) struct Worker {
    inbox: Arc<Inbox>,
    monitored: Arc<RwLock<HashSet<u32>>>,
    tx: mpsc::Sender<(Command, Option<Reply>)>,
    view: Arc<RwLock<Vec<AlarmView>>>,
}
impl Worker {
    pub fn start(dir: PathBuf, bus: Events) -> Self {
        let (tx, rx) = mpsc::channel(CAPACITY);
        let inbox = Arc::default();
        let view = Arc::default();
        tokio::spawn(run(dir, bus, rx, Arc::clone(&view), Arc::clone(&inbox)));
        Self {
            tx,
            inbox,
            view,
            monitored: Arc::default(),
        }
    }
    async fn request(&self, c: Command) -> Result<(), AlarmError> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send((c, Some(tx)))
            .await
            .map_err(|_| AlarmError::Closed)?;
        rx.await.map_err(|_| AlarmError::Closed)?
    }
    pub async fn stop(&self) {
        let _ = self.request(Command::Stop).await;
    }
    pub async fn configure(
        &self,
        doc: &ConfigDocument,
        handles: &HashMap<String, u32>,
    ) -> anyhow::Result<()> {
        let mut rules = Rules::default();
        for p in doc
            .channels
            .iter()
            .flat_map(|c| &c.devices)
            .flat_map(|d| &d.points)
        {
            for step in pipeline::expand(&p.pipeline, &doc.pipeline_templates, &mut vec![])? {
                for level in step.alarm_levels()? {
                    let id = format!("{}/{}", p.id, level.level);
                    rules
                        .by_handle
                        .entry(handles[&p.id])
                        .or_default()
                        .push(id.clone());
                    rules.by_id.insert(
                        id,
                        Rule {
                            point: p.id.clone(),
                            level,
                        },
                    );
                }
            }
        }
        let monitored = rules.by_handle.keys().copied().collect();
        self.request(Command::Configure(rules)).await?;
        *self.monitored.write() = monitored;
        Ok(())
    }
    pub async fn process(&self, bus: &Events, samples: &[Sample]) {
        // Evaluate alarm-only decisions in the same queue as user actions and timers.
        let ordered = {
            let mut hub = bus.storage();
            if hub.needs_alarm && !hub.outputs.is_empty() {
                true
            } else {
                hub.samples(samples, |_| false);
                false
            }
        };
        if ordered {
            let _ = self
                .tx
                .send((Command::Measured(samples.to_vec()), None))
                .await;
        } else {
            self.samples(samples)
        }
    }
    pub fn samples(&self, samples: &[Sample]) {
        let monitored = self.monitored.read();
        let batch = readings(samples, |h| monitored.contains(&h));
        drop(monitored);
        if batch.is_empty() {
            return;
        }
        // Serialize overflow with the consumer's queue snapshot. New samples
        // must never overtake an older pending value for the same handle.
        let mut pending = self.inbox.pending.lock();
        let batch = if pending.is_empty() {
            match self.tx.try_send((Command::Samples(batch), None)) {
                Err(mpsc::error::TrySendError::Full((Command::Samples(b), _))) => b,
                _ => return,
            }
        } else {
            batch
        };
        pending.extend(batch.into_iter().map(|(h, b, v)| (h, (b, v))));
        self.inbox.merged.fetch_add(1, Relaxed);
    }
}
impl Core {
    pub fn alarm_merged_batches(&self) -> u64 {
        self.alarms.inbox.merged.load(Relaxed)
    }
    pub fn alarm_saves(&self) -> u64 {
        self.alarms.inbox.saves.load(Relaxed)
    }
    #[cfg(feature = "test-hooks")]
    pub fn set_alarm_save_delay_ms(&self, ms: u64) {
        self.alarms.inbox.delay_ms.store(ms, Relaxed);
    }
    pub fn alarms(&self) -> Vec<AlarmView> {
        self.alarms.view.read().clone()
    }
    pub async fn ack(&self, id: &str, actor: &str) -> Result<(), AlarmError> {
        self.alarms
            .request(Command::User(id.into(), Action::Ack, actor.into()))
            .await
    }
    /// until is an absolute deadline in Unix milliseconds.
    pub async fn shelve(&self, id: &str, until: i64, actor: &str) -> Result<(), AlarmError> {
        self.alarms
            .request(Command::User(
                id.into(),
                Action::Shelve(until),
                actor.into(),
            ))
            .await
    }
    pub async fn unshelve(&self, id: &str, actor: &str) -> Result<(), AlarmError> {
        self.alarms
            .request(Command::User(id.into(), Action::Unshelve, actor.into()))
            .await
    }
}
async fn save(dir: PathBuf, rows: Vec<AlarmView>) -> Result<(), AlarmError> {
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        wal::atomic(&dir, "alarms.json", &serde_json::to_vec(&rows)?)
    })
    .await
    .map_err(|e| AlarmError::Snapshot(e.to_string()))?
    .map_err(|e| AlarmError::Snapshot(e.to_string()))
}
fn restore(data: &[u8], ts: i64) -> anyhow::Result<Table> {
    let mut table = Table::new();
    for mut row in serde_json::from_slice::<Vec<AlarmView>>(data)? {
        anyhow::ensure!(
            row.since >= 0
                && (row.state == Acknowledged) == row.acked_at.is_some()
                && row.acked_at.is_some() == row.acked_by.is_some()
                && row.shelved_by.is_some() == row.shelved_until.is_some()
                && row.acked_at.is_none_or(|t| t >= 0)
                && row.shelved_until.is_none_or(|t| t >= 0)
                && row
                    .acked_by
                    .iter()
                    .chain(&row.shelved_by)
                    .all(|name| !name.trim().is_empty())
                && (row.state != Normal || row.shelved_until.is_some()),
            "invalid alarm snapshot"
        );
        if row.state == Pending {
            row.since = ts
        }
        anyhow::ensure!(
            table.insert(row.id.clone(), row).is_none(),
            "duplicate alarm"
        );
    }
    Ok(table)
}
fn readings(samples: &[Sample], monitored: impl Fn(u32) -> bool) -> Vec<(u32, u32, f64)> {
    samples
        .iter()
        .filter_map(|s| {
            if s.quality.is_bad() || !monitored(s.point) {
                return None;
            }
            let v = match s.value {
                Value::F64(x) => x,
                Value::I64(x) => x as f64,
                Value::Bool(x) => u8::from(x).into(),
                _ => return None,
            };
            Some((s.point, s.flags, v))
        })
        .collect()
}
fn apply_samples(
    rules: &Rules,
    table: &mut Table,
    events: &mut Vec<Event>,
    batch: &[(u32, u32, f64)],
    ts: i64,
) {
    for &(h, bits, v) in batch {
        let Some(ids) = rules.by_handle.get(&h) else {
            continue;
        };
        for id in ids {
            let r = &rules.by_id[id];
            let flag = bits & r.level.bit != 0;
            if !flag && !table.contains_key(id) {
                continue;
            }
            let row = table
                .entry(id.clone())
                .or_insert_with(|| AlarmView::new(id.clone()));
            row.value = v.is_finite().then_some(v);
            events.extend(row.advance(r, ts, Some(flag)));
        }
    }
}

async fn run(
    dir: PathBuf,
    bus: Events,
    mut rx: mpsc::Receiver<(Command, Option<Reply>)>,
    view: Arc<RwLock<Vec<AlarmView>>>,
    inbox: Arc<Inbox>,
) {
    let mut rules = Rules::default();
    let mut table = Table::new();
    let mut first = true;
    let mut timer = tokio::time::interval(Duration::from_millis(20));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let (cmd, reply) = tokio::select! {
            msg = rx.recv() => {
                let Some((cmd, reply)) = msg else { break };
                (Some(cmd), reply)
            },
            _ = timer.tick() => (None, None)
        };
        let ts = now();
        let mut events = vec![];
        let mut force = false;
        let mut rollback: Option<(Table, Vec<Event>)> = None;
        let mut replies = vec![];
        let mut stop = false;
        let mut commands = vec![(cmd, reply)];
        // A full queue already wakes the receiver. Snapshot its length
        // with overflow so newer batches cannot overtake pending values.
        let (queued, pending) = {
            let mut pending = inbox.pending.lock();
            (rx.len(), std::mem::take(&mut *pending))
        };
        for _ in 0..queued {
            let Ok((cmd, reply)) = rx.try_recv() else {
                break;
            };
            commands.push((Some(cmd), reply));
        }
        if !pending.is_empty() {
            commands.push((
                Some(Command::Samples(
                    pending.into_iter().map(|(h, (b, v))| (h, b, v)).collect(),
                )),
                None,
            ));
        }
        for (cmd, reply) in commands {
            let mut result = Ok(());
            match cmd {
                Some(Command::Stop) => stop = true,
                Some(Command::Configure(new)) => {
                    rules = new;
                    if first {
                        first = false;
                        let loaded = tokio::fs::read(dir.join("alarms.json"))
                            .await
                            .map_err(anyhow::Error::from)
                            .and_then(|data| restore(&data, now()));
                        match loaded {
                            Ok(rows) => {
                                table = rows;
                                force = !table.is_empty()
                            }
                            Err(e) => {
                                bus.warning(json!({"file":"alarms.json","error":e.to_string()}))
                            }
                        }
                    }
                    if let Some((physical, audit)) = &mut rollback {
                        physical.retain(|id, _| rules.by_id.contains_key(id));
                        for row in physical.values_mut() {
                            audit.extend(row.advance(&rules.by_id[&row.id], ts, None));
                        }
                    }
                    table.retain(|id, _| {
                        let keep = rules.by_id.contains_key(id);
                        if !keep {
                            force = true;
                            bus.warning(json!({"droppedAlarm":id}))
                        }
                        keep
                    });
                    for row in table.values_mut() {
                        events.extend(row.advance(&rules.by_id[&row.id], now(), None));
                    }
                }
                Some(Command::Measured(samples)) => {
                    let batch = readings(&samples, |h| rules.by_handle.contains_key(&h));
                    apply_samples(&rules, &mut table, &mut events, &batch, ts);
                    if let Some((physical, audit)) = &mut rollback {
                        apply_samples(&rules, physical, audit, &batch, ts);
                    }
                    bus.storage().samples(&samples, |h| {
                        rules.by_handle.get(&h).is_some_and(|ids| {
                            ids.iter()
                                .any(|id| table.get(id).is_some_and(|r| r.state != Normal))
                        })
                    });
                }
                Some(Command::Samples(batch)) => {
                    apply_samples(&rules, &mut table, &mut events, &batch, ts);
                    if let Some((physical, audit)) = &mut rollback {
                        apply_samples(&rules, physical, audit, &batch, ts);
                    }
                }
                Some(Command::User(id, action, actor)) => {
                    if let Some(r) = rules.by_id.get(&id) {
                        let mut row = table
                            .get(&id)
                            .cloned()
                            .unwrap_or_else(|| AlarmView::new(id.clone()));
                        match row.act(r, action, actor, ts) {
                            Ok(e) => {
                                rollback.get_or_insert_with(|| (table.clone(), events.clone()));
                                table.insert(id, row);
                                events.push(e);
                            }
                            Err(e) => result = Err(e),
                        }
                    } else {
                        result = Err(AlarmError::Unknown)
                    }
                }
                None => {
                    for row in table.values_mut() {
                        events.extend(row.advance(&rules.by_id[&row.id], ts, None))
                    }
                }
            }
            if let Some(tx) = reply {
                replies.push((tx, result));
            }
        }
        let mut saved = Ok(());
        if !events.is_empty() || force {
            table.retain(|_, r| r.state != Normal || r.shelved_until.is_some());
            let mut rows: Vec<_> = table.values().cloned().collect();
            #[cfg(feature = "test-hooks")]
            {
                let ms = inbox.delay_ms.load(Relaxed);
                if ms > 0 {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
            }
            inbox.saves.fetch_add(1, Relaxed);
            saved = save(dir.clone(), rows.clone()).await;
            if let Err(e) = &saved {
                bus.warning(json!({"file":"alarms.json","error":e.to_string()}));
                if let Some((physical, audit)) = rollback {
                    table = physical;
                    table.retain(|_, r| r.state != Normal || r.shelved_until.is_some());
                    rows = table.values().cloned().collect();
                    events = audit;
                }
            }
            *view.write() = rows;
            for (i, e) in events.into_iter().enumerate() {
                bus.publish(e);
                if i % 128 == 127 {
                    tokio::task::yield_now().await;
                }
            }
        }
        for (tx, result) in replies {
            let _ = tx.send(result.and(saved.clone()));
        }
        if stop {
            break;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    fn rule(level: &'static str, ms: u64) -> Rule {
        Rule {
            point: "p".into(),
            level: AlarmLevel {
                level,
                limit: 10.,
                bit: if level == "H" { 4 } else { 8 },
                delay: Duration::from_millis(ms),
                severity: AlarmSeverity::Minor,
                message: None,
            },
        }
    }
    #[test]
    fn ac_m5_01_delay() {
        let r = rule("H", 100);
        let mut a = AlarmView::new("p/H".into());
        a.advance(&r, 0, Some(true));
        assert_eq!(a.state, Pending);
        a.advance(&r, 99, Some(false));
        assert_eq!(a.state, Normal);
        a.advance(&r, 120, Some(true));
        assert!(a.advance(&r, 219, None).is_empty());
        assert_eq!(a.advance(&r, 220, None)[0].payload["newState"], "Active");
        a.advance(&r, 221, Some(false));
        a.advance(&r, 222, Some(true));
        assert_eq!(a.state, Active);
    }
    #[test]
    fn ac_m5_02_hold_until_operator_clears() {
        let mut a = AlarmView::new("p/H".into());
        let r = rule("H", 0);
        a.advance(&r, 0, Some(true));
        a.value = Some(9.);
        assert!(a.advance(&r, 1, Some(true)).is_empty());
        assert_eq!(a.state, Active);
        a.advance(&r, 2, Some(false));
        assert_eq!(a.state, Cleared);
        a.act(&r, Action::Ack, "op".into(), 3).unwrap();
        assert_eq!(a.state, Normal);
    }
    #[test]
    fn ac_m5_03_independent() {
        let mut a = AlarmView::new("p/H".into());
        let mut b = AlarmView::new("p/HH".into());
        for (ts, bits) in [(0, 12), (1, 4)] {
            for (row, r) in [(&mut a, rule("H", 0)), (&mut b, rule("HH", 0))] {
                row.advance(&r, ts, Some(bits & r.level.bit != 0));
            }
        }
        assert_eq!((a.state, b.state), (Active, Cleared));
    }
    #[test]
    fn ac_m5_04_actions() {
        let mut a = AlarmView::new("p/H".into());
        let r = rule("H", 0);
        assert_eq!(
            a.act(&r, Action::Shelve(10), "op".into(), 0)
                .unwrap()
                .payload["actor"],
            "op"
        );
        assert_eq!(a.advance(&r, 1, Some(true))[0].payload["notify"], false);
        assert_eq!(
            a.act(&r, Action::Ack, "me".into(), 2).unwrap().payload["actor"],
            "me"
        );
        assert_eq!(a.advance(&r, 10, None)[0].payload["action"], "unshelve");
        a.advance(&r, 11, Some(false));
        assert_eq!(a.state, Normal);
        assert!(a.acked_by.is_none());
    }
    #[test]
    fn ac_m5_05_restore() {
        let mut a = AlarmView::new("p/H".into());
        let r = rule("H", 0);
        a.advance(&r, 0, Some(true));
        a.act(&r, Action::Ack, "me".into(), 2).unwrap();
        let mut b = AlarmView::new("p/HH".into());
        b.advance(&rule("HH", 100), 0, Some(true));
        let mut rows = restore(&serde_json::to_vec(&[a, b]).unwrap(), 200).unwrap();
        let row = rows.get_mut("p/H").unwrap();
        row.advance(&r, 201, Some(true));
        assert_eq!(row.state, Acknowledged);
        assert_eq!(rows["p/HH"].since, 200);
        assert!(restore(b"bad", 0).is_err());
    }

    #[tokio::test]
    async fn ac_m5_01_m5_04_core_timer_bad_hold_and_api_errors() {
        let dir = tempfile::tempdir().unwrap();
        let doc = serde_json::from_value(json!({"version":1,"node":{"id":"test"},"channels":[]}))
            .unwrap();
        let core = Core::start(
            doc,
            PluginCatalog::default(),
            dir.path().into(),
            mpsc::channel(1).0,
            Options::default(),
        )
        .await
        .unwrap();
        assert!(core.alarms().is_empty());
        assert_eq!(
            core.recent_events(Some(EventKind::System))[0].severity,
            Severity::Warning
        );
        assert!(core.recent_events(Some(EventKind::Alarm)).is_empty());
        let mut sub = core.subscribe_events();
        let id = "p/H";
        let mut rules = Rules::default();
        rules.by_id.insert(id.into(), rule("H", 40));
        rules.by_handle.insert(1, vec![id.into()]);
        core.alarms
            .request(Command::Configure(rules))
            .await
            .unwrap();
        core.alarms.monitored.write().insert(1);
        assert!(matches!(core.ack(id, "op").await, Err(AlarmError::Invalid)));
        assert!(matches!(
            core.shelve("unknown", now() + 1000, "op").await,
            Err(AlarmError::Unknown)
        ));
        assert!(matches!(
            core.unshelve("unknown", "op").await,
            Err(AlarmError::Unknown)
        ));
        let mut s = Sample {
            point: 1,
            flags: 4,
            value: Value::F64(12.),
            quality: Quality::good(),
            source_ts: 0,
            server_ts: 0,
        };
        core.alarms.samples(std::slice::from_ref(&s));
        s.quality = Quality::bad(1);
        s.flags = 0;
        core.alarms.samples(std::slice::from_ref(&s));
        for state in ["Pending", "Active"] {
            let event = timeout(Duration::from_secs(2), sub.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(event.payload["newState"], state);
        }
        core.shelve(id, now() + 60000, "op").await.unwrap();
        assert!(core.shelve(id, now() + 60000, "op").await.is_err());
        core.unshelve(id, "op").await.unwrap();
        assert!(core.unshelve(id, "op").await.is_err());
        let tmp = dir.path().join(".alarms.pending");
        tokio::fs::create_dir(&tmp).await.unwrap();
        assert!(matches!(
            core.ack(id, "op").await,
            Err(AlarmError::Snapshot(_))
        ));
        assert_eq!(core.alarms()[0].state, Active);
        tokio::fs::remove_dir(tmp).await.unwrap();
        core.ack(id, "op").await.unwrap();
        assert_eq!(core.alarms()[0].state, Acknowledged);
        assert!(core.ack(id, "op").await.is_err());
        assert_eq!(core.event_lagged(), 0);
        core.shutdown().await;
    }

    #[tokio::test]
    async fn ac_m5_05_corrupt_and_removed_point() {
        let dir = tempfile::tempdir().unwrap();
        let mut row = AlarmView::new("missing/H".into());
        row.state = Active;
        for data in [b"invalid".to_vec(), serde_json::to_vec(&[row]).unwrap()] {
            tokio::fs::write(dir.path().join("alarms.json"), data)
                .await
                .unwrap();
            let bus = Events::new();
            let mut events = bus.subscribe();
            let worker = Worker::start(dir.path().to_owned(), bus);
            worker
                .request(Command::Configure(Rules::default()))
                .await
                .unwrap();
            assert!(worker.view.read().is_empty());
            assert_eq!(events.recv().await.unwrap().severity, Severity::Warning);
            worker.stop().await;
        }
    }
    #[tokio::test]
    async fn overflow_drains_latest_after_queued_batches() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().into(), Events::new());
        let mut rules = Rules::default();
        rules.by_id.insert("p/H".into(), rule("H", 0));
        rules.by_handle.insert(1, vec!["p/H".into()]);
        worker.request(Command::Configure(rules)).await.unwrap();
        worker.monitored.write().insert(1);
        let mut sample = Sample {
            point: 1,
            flags: 4,
            value: Value::F64(11.),
            quality: Quality::good(),
            source_ts: 0,
            server_ts: 0,
        };
        // No yield on this single-thread runtime until the queue overflows.
        for _ in 0..=CAPACITY {
            worker.samples(std::slice::from_ref(&sample));
        }
        sample.flags = 0;
        sample.value = Value::F64(2.);
        worker.samples(&[sample]);
        assert_eq!(worker.inbox.merged.load(Relaxed), 2);
        worker.stop().await;
        let view = worker.view.read();
        assert_eq!(view[0].state, Cleared);
        assert_eq!(view[0].value, Some(2.));
        assert_eq!(worker.inbox.saves.load(Relaxed), 1);
    }

    #[tokio::test]
    async fn failed_round_preserves_physical_clear_after_ack() {
        let dir = tempfile::tempdir().unwrap();
        tokio::fs::create_dir(dir.path().join(".alarms.pending"))
            .await
            .unwrap();
        let bus = Events::new();
        let mut events = bus.subscribe();
        let worker = Worker::start(dir.path().into(), bus);
        let mut rules = Rules::default();
        rules.by_id.insert("p/H".into(), rule("H", 0));
        rules.by_handle.insert(1, vec!["p/H".into()]);
        worker.request(Command::Configure(rules)).await.unwrap();
        worker
            .tx
            .try_send((Command::Samples(vec![(1, 4, 12.)]), None))
            .unwrap();
        let mut replies = vec![];
        for action in [Action::Ack, Action::Shelve(now() + 60000)] {
            let (tx, rx) = oneshot::channel();
            worker
                .tx
                .try_send((Command::User("p/H".into(), action, "op".into()), Some(tx)))
                .unwrap();
            replies.push(rx);
        }
        worker
            .tx
            .try_send((Command::Samples(vec![(1, 0, 2.)]), None))
            .unwrap();
        for rx in replies {
            assert!(matches!(rx.await.unwrap(), Err(AlarmError::Snapshot(_))));
        }
        assert_eq!(worker.inbox.saves.load(Relaxed), 1);
        assert_eq!(worker.view.read()[0].state, Cleared);
        assert!(worker.view.read()[0].shelved_until.is_none());
        for state in ["Active", "Cleared"] {
            loop {
                let event = timeout(Duration::from_secs(1), events.recv())
                    .await
                    .unwrap()
                    .unwrap();
                if event.kind == EventKind::Alarm {
                    assert_eq!(event.payload["newState"], state);
                    break;
                }
            }
        }
        worker.stop().await;
    }
}
