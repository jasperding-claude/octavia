#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod bench;
#[path = "../../common.rs"]
mod common;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod fixture;
mod mapping;
mod subscription;

use anyhow::{ensure, Context};
use common::*;
use octavia_sdk::{
    proto::driver::{driver_server::Driver, *},
    Quality, Sample, Value,
};
use opcua::{
    client::{ClientBuilder, IdentityToken, Session, SessionPollResult},
    types::{
        AttributeId, DataTypeId, DataValue, MessageSecurityMode, NodeId, NumericRange, ReadValueId,
        StatusCode, TimestampsToReturn, UserTokenPolicy, Variant, WriteValue,
    },
};
use serde::Deserialize;
use serde_json::Value as Json;
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{oneshot, Mutex};
use tokio_stream::StreamExt;
use tonic::Status;

const ID: &str = "octavia.driver.opcua";
const WRITE: bool = true;
const PUSH: bool = true;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> anyhow::Result<()> {
    run()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    endpoint: String,
    security_policy: Option<String>,
    security_mode: Option<String>,
    auth: Option<Json>,
    pki_dir: Option<PathBuf>,
    #[serde(default)]
    trust_server: bool,
    timeout_ms: Option<u32>,
    session_timeout_ms: Option<u32>,
    mode: Option<String>,
}
fn unavailable(e: impl ToString) -> Status {
    Status::unavailable(e.to_string())
}

fn parse(address: &str) -> anyhow::Result<(Option<&str>, NodeId)> {
    let (uri, node) = if let Some(rest) = address.strip_prefix("nsu=") {
        let (uri, node) = rest.split_once(';').context("missing identifier")?;
        ensure!(
            !uri.is_empty() && !node.starts_with("ns="),
            "invalid namespace URI"
        );
        (Some(uri), node)
    } else {
        (None, address)
    };
    Ok((
        uri,
        node.parse()
            .map_err(|_| anyhow::anyhow!("invalid NodeId"))?,
    ))
}

#[derive(Default)]
struct Service {
    devices: Mutex<HashMap<String, Arc<Device>>>,
}
struct Device {
    session: Arc<Session>,
    _shutdown: oneshot::Sender<()>,
    max_read: usize,
    types: Mutex<HashMap<NodeId, DataTypeId>>,
    subscription: subscription::Groups,
}
impl Device {
    async fn connect(c: Config) -> Result<Arc<Self>, Status> {
        let url = url::Url::parse(&c.endpoint).map_err(invalid)?;
        if url.scheme() != "opc.tcp"
            || url.host().is_none()
            || url.port().unwrap_or(0) == 0
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid("expected opc.tcp://host:port/path"));
        }
        let policy = c.security_policy.as_deref().unwrap_or("None");
        let mode = match (policy, c.security_mode.as_deref().unwrap_or("None")) {
            ("None", "None") => MessageSecurityMode::None,
            ("Basic256Sha256", "Sign") => MessageSecurityMode::Sign,
            ("Basic256Sha256", "SignAndEncrypt") => MessageSecurityMode::SignAndEncrypt,
            _ => return Err(invalid("invalid security policy or mode")),
        };
        let token = match c.auth {
            None => IdentityToken::Anonymous,
            Some(Json::String(s)) if s == "anonymous" => IdentityToken::Anonymous,
            Some(Json::Object(m)) => IdentityToken::new_user_name(
                m.get("username")
                    .and_then(Json::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| invalid("missing username"))?,
                m.get("password")
                    .and_then(Json::as_str)
                    .ok_or_else(|| invalid("missing password"))?,
            ),
            _ => return Err(invalid("invalid auth")),
        };
        let endpoint = (
            c.endpoint.as_str(),
            policy,
            mode,
            UserTokenPolicy::anonymous(),
        );
        let timeout = Duration::from_millis(c.timeout_ms.unwrap_or(5000).into());
        let lifetime = c.session_timeout_ms.unwrap_or(60000);
        if timeout.is_zero() || lifetime == 0 {
            return Err(invalid("timeouts must be positive"));
        }
        let dir = c.pki_dir.unwrap_or_else(|| "pki/opcua".into());
        let rejected = dir.join("rejected");
        let subscribe = c.mode.as_deref() == Some("subscribe");
        let mut client = tokio::task::spawn_blocking(move || {
            // First use of a shared PKI directory must generate only one key pair.
            static INIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _lock = INIT.lock().unwrap_or_else(|e| e.into_inner());
            ClientBuilder::new()
                .application_name("Octavia")
                .application_uri("urn:octavia:client")
                .pki_dir(dir)
                .create_sample_keypair(true)
                .trust_server_certs(c.trust_server)
                .verify_server_certs(true)
                .session_timeout(lifetime)
                .request_timeout(timeout)
                .keep_alive_interval(Duration::from_secs(1))
                .session_retry_limit(-1)
                .session_retry_initial(Duration::from_millis(250))
                .session_retry_max(Duration::from_secs(2))
                .recreate_subscriptions(true)
                .client()
                .map_err(|e| invalid(e.join(", ")))
        })
        .await
        .map_err(unavailable)??;
        let (session, events) = tokio::time::timeout(
            timeout,
            client.connect_to_matching_endpoint(endpoint, token),
        )
        .await
        .map_err(|_| Status::deadline_exceeded("endpoint discovery timed out"))?
        .map_err(unavailable)?;
        if !subscribe {
            session.disable_reconnects();
        }
        let subscription = subscription::Groups::default();
        let ended = subscription.ended.clone();
        let routes = subscription.routes.clone();
        let (ready, connected) = oneshot::channel();
        let active = session.clone();
        // Certificate validation in the library performs synchronous PKI file I/O.
        // Poll its event stream on a dedicated thread and cancel on Device drop.
        let (shutdown, mut stopped) = oneshot::channel();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(unavailable)?;
        std::thread::Builder::new()
            .name("opcua-session".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let mut ready = Some(ready);
                    let mut stream = Box::pin(events.enter());
                    while let Some(event) = tokio::select! {
                        _=&mut stopped=>None,
                        event=stream.next()=>event
                    } {
                        match event {
                            Ok(SessionPollResult::Reconnected(_)) => {
                                if let Some(tx) = ready.take() {
                                    let _ = tx.send(Ok(()));
                                } else {
                                    // Kick the first Publish after a transfer or recreation.
                                    active.trigger_publish_now();
                                }
                            }
                            Ok(SessionPollResult::ConnectionLost(_)) => subscription::gap(&routes),
                            Ok(SessionPollResult::ReconnectFailed(code)) | Err(code) => {
                                if let Some(tx) = ready.take() {
                                    let _ = tx.send(Err(code));
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    ended.send_replace(());
                })
            })
            .map_err(unavailable)?;
        let mut device = Self {
            session,
            _shutdown: shutdown,
            max_read: 1000,
            types: Mutex::default(),
            subscription,
        };
        if let Err(code) = tokio::time::timeout(timeout, connected)
            .await
            .map_err(|_| Status::deadline_exceeded("session timed out"))?
            .map_err(unavailable)?
        {
            let error = match code {
                StatusCode::BadCertificateUntrusted | StatusCode::BadSecurityChecksFailed => {
                    Status::permission_denied(format!(
                        "Server certificate rejected ({code}). Review {} before moving the certificate to trusted",
                        rejected.display()
                    ))
                }
                StatusCode::BadIdentityTokenRejected | StatusCode::BadUserAccessDenied
                | StatusCode::BadIdentityTokenInvalid => Status::unauthenticated(code.to_string()),
                _ => unavailable(code),
            };
            return Err(error);
        }
        // Server.ServerCapabilities.OperationLimits.MaxNodesPerRead
        let limit = device
            .session
            .read(
                &[NodeId::new(0, 11705u32).into()],
                TimestampsToReturn::Neither,
                0.,
            )
            .await
            .map_err(unavailable)?;
        if let Some(Variant::UInt32(n @ 1..)) = limit.first().and_then(|v| v.value.as_ref()) {
            device.max_read = *n as usize
        }
        Ok(Arc::new(device))
    }
    async fn node(&self, p: &PointRef) -> Result<NodeId, Status> {
        let (uri, mut id) = parse(&p.address).map_err(invalid)?;
        if let Some(uri) = uri {
            id.namespace = self
                .session
                .get_namespace_index(uri)
                .await
                .map_err(invalid)?
        }
        Ok(id)
    }
    async fn datatype(&self, id: &NodeId) -> Result<DataTypeId, Status> {
        let mut types = self.types.lock().await;
        if let Some(t) = types.get(id) {
            return Ok(*t);
        }
        let mut r = ReadValueId::from(id.clone());
        r.attribute_id = AttributeId::DataType as u32;
        let values = self
            .session
            .read(&[r], TimestampsToReturn::Neither, 0.)
            .await
            .map_err(unavailable)?;
        let Some(Variant::NodeId(t)) = values.first().and_then(|d| d.value.as_ref()) else {
            return Err(invalid("unknown node or missing DataType"));
        };
        let t = t
            .as_data_type_id()
            .map_err(|_| invalid("unsupported DataType"))?;
        types.insert(id.clone(), t);
        Ok(t)
    }
}
impl Service {
    async fn device(&self, id: &str) -> Result<Arc<Device>, Status> {
        self.devices
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| invalid("unknown device"))
    }
}
#[tonic::async_trait]
impl Backend for Service {
    fn validate(p: &PointRef) -> anyhow::Result<()> {
        parse(&p.address)?;
        Ok(())
    }
    async fn open(&self, id: String, j: Json) -> Result<(), Status> {
        let d = Device::connect(serde_json::from_value(j).map_err(invalid)?).await?;
        self.devices.lock().await.insert(id, d);
        Ok(())
    }
    async fn close(&self, id: String) -> bool {
        let Some(d) = self.devices.lock().await.remove(&id) else {
            return false;
        };
        d.disconnect().await;
        true
    }
    async fn read(&self, r: ReadBatchRequest) -> Result<SampleBatch, Status> {
        let d = self.device(&r.device_id).await?;
        if r.points.is_empty() {
            return Err(invalid("missing points"));
        }
        let mut samples = vec![];
        for points in r.points.chunks(d.max_read) {
            let mut nodes = Vec::with_capacity(points.len());
            for p in points {
                nodes.push(d.node(p).await?.into())
            }
            let values = d
                .session
                .read(&nodes, TimestampsToReturn::Both, 0.)
                .await
                .map_err(unavailable)?;
            if values.len() != points.len() {
                return Err(unavailable("incomplete read"));
            }
            samples.extend(
                points
                    .iter()
                    .zip(values)
                    .map(|(p, v)| mapping::measurement(p.handle, v)),
            );
        }
        Ok(SampleBatch { samples })
    }
    async fn put(&self, r: WriteRequest) -> Result<(), Status> {
        let d = self.device(&r.device_id).await?;
        let id = d
            .node(&r.point.ok_or_else(|| invalid("missing point"))?)
            .await?;
        let v = r
            .value
            .and_then(|x| x.kind)
            .ok_or_else(|| invalid("missing value"))?;
        let value = mapping::encode(d.datatype(&id).await?, v)
            .ok_or_else(|| invalid("invalid type or value out of range"))?;
        let results = d
            .session
            .write(&[WriteValue {
                node_id: id,
                attribute_id: AttributeId::Value as u32,
                index_range: NumericRange::None,
                value: DataValue::value_only(value),
            }])
            .await
            .map_err(unavailable)?;
        match results.first() {
            Some(c) if c.is_good() => Ok(()),
            Some(c) => Err(invalid(c)),
            None => Err(unavailable("missing write status")),
        }
    }
    async fn push(&self, r: ReadBatchRequest) -> Result<Stream, Status> {
        self.device(&r.device_id).await?.subscribe(r).await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;
    use tonic::Request;

    #[tokio::test]
    async fn g5_opcua_addresses() {
        let s = Service::default();
        for (valid, addresses) in [
            (
                true,
                &[
                    "ns=2;s=Line3.Press",
                    "ns=2;i=1001",
                    "ns=3;g=12345678-1234-1234-1234-123456789abc",
                    "ns=1;b=YWJj",
                    "nsu=urn:test;i=2",
                ][..],
            ),
            (
                false,
                &[
                    "",
                    "ns=abc;s=x",
                    "nsu=;i=1",
                    "ns=2;i=-1",
                    "ns=1;g=123",
                    "ns=2;b=???",
                ][..],
            ),
        ] {
            for address in addresses {
                let v = s
                    .validate_address(Request::new(PointRef {
                        address: address.to_string(),
                        ..Default::default()
                    }))
                    .await
                    .unwrap()
                    .into_inner();
                assert_eq!(v.valid, valid, "{address}");
                assert_eq!(v.message.is_empty(), valid);
            }
        }
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn g5_opcua_sessions() {
        let s = Service::default();
        let dir = tempfile::tempdir().unwrap();
        let server = fixture::Server::start(&dir.path().join("server"), 0, 12, 15).await;
        let connect = |url: &str| {
            Request::new(ConnectRequest {
                device_id: "ua".into(),
                params_json:
                    json!({"endpoint":url,"pkiDir":dir.path().join("client"),"mode":"subscribe"})
                        .to_string(),
            })
        };
        assert!(s.open_session(connect("http://bad")).await.is_err());
        s.open_session(connect(&server.url())).await.unwrap();
        let batch = |address: &str, period_ms| {
            Request::new(ReadBatchRequest {
                device_id: "ua".into(),
                points: vec![PointRef {
                    address: address.into(),
                    ..Default::default()
                }],
                period_ms,
            })
        };
        let write = |address: &str| {
            Request::new(WriteRequest {
                device_id: "ua".into(),
                point: Some(batch(address, 100).into_inner().points.remove(0)),
                value: Some(Value::F64(45.).into()),
            })
        };
        assert!(s.read_batch(batch("bad", 100)).await.is_err());
        assert!(s.subscribe(batch("bad", 100)).await.is_err());
        assert!(s.write(write("ns=2;i=999")).await.is_err());
        let mut slow = s
            .subscribe(batch("ns=2;i=1", 500))
            .await
            .unwrap()
            .into_inner();
        let mut fast = s
            .subscribe(batch("ns=2;i=2", 100))
            .await
            .unwrap()
            .into_inner();
        let d = s.device("ua").await.unwrap();
        {
            let state = d.session.subscription_state().lock();
            assert_eq!(state.len(), 1);
            let sub = state.get(state.subscription_ids().unwrap()[0]).unwrap();
            assert_eq!(sub.publishing_interval(), Duration::from_millis(100));
            let mut periods: Vec<_> = sub
                .monitored_items()
                .map(|m| {
                    assert_eq!(m.queue_size(), 1);
                    assert!(m.discard_oldest());
                    m.sampling_interval() as u64
                })
                .collect();
            periods.sort();
            assert_eq!(periods, [100, 500]);
        }
        for stream in [&mut slow, &mut fast] {
            tokio::time::timeout(Duration::from_secs(4), stream.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        }
        s.write(write("ns=2;i=1")).await.unwrap();
        let samples = s
            .read_batch(batch("ns=2;i=1", 0))
            .await
            .unwrap()
            .into_inner()
            .samples;
        assert_eq!(
            Sample::try_from(samples[0].clone()).unwrap().value,
            Value::I64(45)
        );
        let close = || {
            Request::new(DeviceRef {
                device_id: "ua".into(),
            })
        };
        s.close_session(close()).await.unwrap();
        assert!(s.close_session(close()).await.is_err());
        server.stop().await;
    }
}
