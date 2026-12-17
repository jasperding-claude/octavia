use super::*;
use serde_json::json;
use tokio::sync::broadcast;

struct Inner {
    sinks: Mutex<sink::Hub>,
    storage: Mutex<storage_policy::Hub>,
    tx: broadcast::Sender<Event>,
    ring: Mutex<VecDeque<Event>>,
    lost: AtomicU64,
}
#[derive(Clone)]
pub(super) struct Events(Arc<Inner>);
pub struct EventSubscription {
    rx: broadcast::Receiver<Event>,
    bus: std::sync::Weak<Inner>,
}
impl EventSubscription {
    /// Loss is reported on the bus. Resume at the oldest retained event.
    pub async fn recv(&mut self) -> Result<Event, broadcast::error::RecvError> {
        let mut lost = 0;
        loop {
            match self.rx.recv().await {
                Err(broadcast::error::RecvError::Lagged(n)) => lost += n,
                result => {
                    if lost > 0 {
                        if let Some(bus) = self.bus.upgrade() {
                            bus.lost.fetch_add(lost, Relaxed);
                            Events(bus).warning(json!({"lagged":lost}));
                        }
                    }
                    return result;
                }
            }
        }
    }
}
impl Events {
    pub(super) fn sinks(&self) -> parking_lot::MutexGuard<'_, sink::Hub> {
        self.0.sinks.lock()
    }
    pub fn storage(&self) -> parking_lot::MutexGuard<'_, storage_policy::Hub> {
        self.0.storage.lock()
    }
    pub fn new() -> Self {
        Self(Arc::new(Inner {
            sinks: Default::default(),
            storage: Default::default(),
            tx: broadcast::channel(1024).0,
            ring: Default::default(),
            lost: Default::default(),
        }))
    }
}
impl EventPublisher for Events {
    fn publish(&self, e: Event) {
        self.sinks().event(&e);
        for tx in self.storage().outputs.values() {
            let _ = tx.send(wal::Input::Event(e.clone().into()));
        }
        let mut ring = self.0.ring.lock();
        if ring.len() == 500 {
            ring.pop_front();
        }
        ring.push_back(e.clone());
        let _ = self.0.tx.send(e);
    }
}
impl Events {
    pub fn warning(&self, payload: serde_json::Value) {
        self.publish(Event {
            id: Uuid::new_v4(),
            ts: now(),
            kind: EventKind::System,
            source: "core".into(),
            severity: Severity::Warning,
            payload,
        })
    }
    pub(super) fn subscribe(&self) -> EventSubscription {
        EventSubscription {
            rx: self.0.tx.subscribe(),
            bus: Arc::downgrade(&self.0),
        }
    }
    pub fn forward(&self, tx: mpsc::Sender<Event>) {
        let mut sub = self.subscribe();
        tokio::spawn(async move {
            while let Ok(e) = sub.recv().await {
                if tx.send(e).await.is_err() {
                    break;
                }
            }
        });
    }
}
impl Core {
    pub fn subscribe_events(&self) -> EventSubscription {
        self.events.subscribe()
    }
    pub fn recent_events(&self, filter: Option<EventKind>) -> Vec<Event> {
        self.events
            .0
            .ring
            .lock()
            .iter()
            .filter(|e| filter.is_none_or(|k| k == e.kind))
            .cloned()
            .collect()
    }
    pub fn event_lagged(&self) -> u64 {
        self.events.0.lost.load(Relaxed)
    }
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn bounded_history_and_lag() {
    let bus = Events::new();
    let mut sub = bus.subscribe();
    for i in 0..1112 {
        bus.warning(json!(i))
    }
    assert_eq!(sub.recv().await.unwrap().payload, 88);
    assert_eq!(bus.0.lost.load(Relaxed), 88);
    let ring = bus.0.ring.lock();
    assert_eq!(ring.len(), 500);
    assert_eq!(ring[0].payload, 613);
    assert_eq!(ring[499].payload["lagged"], 88);
}
