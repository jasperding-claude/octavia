use super::*;
use opcua::{client::DataChangeCallback, types::MonitoredItemCreateRequest};
use tokio::sync::mpsc;

type Sender = mpsc::Sender<Result<SampleBatch, Status>>;
struct Route {
    point: u32,
    period: u64,
    tx: Sender,
}
#[derive(Default, Clone)]
pub(super) struct Routes(Arc<std::sync::Mutex<HashMap<u32, Route>>>);
impl Routes {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u32, Route>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}
#[derive(Default)]
struct State {
    next: u32,
    closed: bool,
}
#[derive(Default)]
pub(super) struct Groups {
    pub routes: Routes,
    // Serialize changes to the UA subscription across engine scan groups.
    state: Mutex<State>,
    pub ended: tokio::sync::watch::Sender<()>,
}
pub(super) fn gap(routes: &Routes) {
    for route in routes.lock().values() {
        let _ = route.tx.try_send(Ok(SampleBatch {
            samples: vec![sample(route.point, Err(Quality::COMM_FAILURE), None)],
        }));
    }
}
impl Device {
    fn subscription_id(&self) -> Option<u32> {
        self.session
            .subscription_state()
            .lock()
            .subscription_ids()?
            .first()
            .copied()
    }
    pub(super) async fn disconnect(&self) {
        // CloseSession deletes all remaining monitored items. Don't race it with
        // DeleteSubscriptions when a gRPC stream is dropped during shutdown.
        let mut state = self.subscription.state.lock().await;
        state.closed = true;
        self.subscription.ended.send_replace(());
        let _ = self.session.disconnect().await;
    }
    async fn remove_group(&self, handles: &[u32]) {
        let state = self.subscription.state.lock().await;
        if state.closed {
            return;
        }
        let period = {
            let mut routes = self.subscription.routes.lock();
            for id in handles {
                routes.remove(id);
            }
            routes.values().map(|r| r.period).min()
        };
        let Some(id) = self.subscription_id() else {
            return;
        };
        if let Some(ms) = period {
            let items: Vec<_> = self
                .session
                .subscription_state()
                .lock()
                .get(id)
                .into_iter()
                .flat_map(|s| s.monitored_items())
                .filter(|item| handles.contains(&item.client_handle()))
                .map(|item| item.id())
                .collect();
            let _ = self.session.delete_monitored_items(id, &items).await;
            let _ = self
                .session
                .modify_subscription(id, Duration::from_millis(ms), 60, 10, 0, 0)
                .await;
        } else {
            let _ = self.session.delete_subscription(id).await;
        }
    }
    pub(super) async fn subscribe(self: &Arc<Self>, r: ReadBatchRequest) -> Result<Stream, Status> {
        if r.period_ms == 0 || r.points.is_empty() {
            return Err(invalid("points and positive sampling period required"));
        }
        let mut items = Vec::new();
        for p in &r.points {
            let mut item = MonitoredItemCreateRequest::from(self.node(p).await?);
            let params = &mut item.requested_parameters;
            params.sampling_interval = r.period_ms as f64;
            params.queue_size = 1;
            params.discard_oldest = true;
            items.push(item);
        }
        let mut state = self.subscription.state.lock().await;
        if state.closed {
            return Err(unavailable("session closed"));
        }
        self.session.enable_reconnects();
        let next = &mut state.next;
        let routes = self.subscription.routes.clone();
        let period = routes
            .lock()
            .values()
            .map(|v| v.period)
            .min()
            .unwrap_or(r.period_ms)
            .min(r.period_ms);
        let interval = Duration::from_millis(period);
        let id = if let Some(id) = self.subscription_id() {
            self.session
                .modify_subscription(id, interval, 60, 10, 0, 0)
                .await
                .map_err(unavailable)?;
            id
        } else {
            let targets = routes.clone();
            self.session
                .create_subscription(
                    interval,
                    60,
                    10,
                    0,
                    0,
                    true,
                    DataChangeCallback::new(move |v, item| {
                        if let Some(route) = targets.lock().get(&item.client_handle()) {
                            let _ = route.tx.try_send(Ok(SampleBatch {
                                samples: vec![mapping::measurement(route.point, v)],
                            }));
                        }
                    }),
                )
                .await
                .map_err(unavailable)?
        };
        let (tx, rx) = mpsc::channel(64.max(items.len() * 2));
        let mut handles = vec![];
        for (item, p) in items.iter_mut().zip(r.points) {
            *next = next.wrapping_add(1).max(1);
            item.requested_parameters.client_handle = *next;
            handles.push(*next);
            routes.lock().insert(
                *next,
                Route {
                    point: p.handle,
                    period: r.period_ms,
                    tx: tx.clone(),
                },
            );
        }
        let device = Arc::downgrade(self);
        let mut ended = self.subscription.ended.subscribe();
        tokio::spawn(async move {
            tokio::select! {
                _=tx.closed()=>{},
                _=ended.changed()=>{
                    if let Some(device)=device.upgrade(){
                        let mut routes=device.subscription.routes.lock();
                        for handle in handles{routes.remove(&handle);}
                    }
                    return;
                }
            }
            if let Some(device) = device.upgrade() {
                device.remove_group(&handles).await
            }
        });
        let results = self
            .session
            .create_monitored_items(id, TimestampsToReturn::Both, items)
            .await
            .map_err(unavailable)?;
        for item in results {
            if item.result.status_code.is_bad() {
                return Err(invalid(item.result.status_code));
            }
        }
        Ok(Stream::new(rx))
    }
}
