use super::*;
use clap::Parser;
use octavia_sdk::{
    proto::common::{Empty, HealthReply},
    sidecar,
};
use tonic::{Request, Response};
type Reply<T> = Result<Response<T>, Status>;
pub fn invalid(e: impl ToString) -> Status {
    Status::invalid_argument(e.to_string())
}
pub type Stream = tokio_stream::wrappers::ReceiverStream<Result<SampleBatch, Status>>;
pub fn sample(
    point: u32,
    v: Result<Value, u16>,
    ts: Option<i64>,
) -> octavia_sdk::proto::common::Sample {
    let (value, quality) = match v {
        Ok(v) => (v, Quality::good()),
        Err(code) => (Value::I64(0), Quality::bad(code)),
    };
    Sample {
        point,
        value,
        quality,
        flags: 0,
        server_ts: 0,
        source_ts: ts.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64
        }),
    }
    .into()
}
#[tonic::async_trait]
pub trait Backend: Send + Sync {
    fn validate(p: &PointRef) -> anyhow::Result<()>;
    async fn open(&self, id: String, j: Json) -> Result<(), Status>;
    async fn close(&self, id: String) -> bool;
    async fn diagnostic(&self) -> String {
        String::new()
    }
    async fn read(&self, _: ReadBatchRequest) -> Result<SampleBatch, Status> {
        Err(Status::unimplemented("read"))
    }
    async fn push(&self, _: ReadBatchRequest) -> Result<Stream, Status> {
        Err(Status::unimplemented("subscribe"))
    }
    async fn put(&self, _: WriteRequest) -> Result<(), Status> {
        Err(Status::unimplemented("write"))
    }
}
#[tonic::async_trait]
impl Driver for Service {
    async fn describe(&self, _: Request<Empty>) -> Reply<DriverInfo> {
        let mut info = sidecar::driver_info(ID, env!("CARGO_PKG_VERSION"));
        info.supports_write = WRITE;
        info.supports_subscribe = PUSH;
        if ID == "octavia.driver.host" {
            if let Some(p) = &mut info.plugin {
                p.params_schema =
                    serde_json::json!({"type":"object","source":self.diagnostic().await})
                        .to_string();
            }
        }
        Ok(Response::new(info))
    }
    async fn health(&self, _: Request<Empty>) -> Reply<HealthReply> {
        Ok(Response::new(HealthReply {
            healthy: true,
            message: self.diagnostic().await,
        }))
    }
    async fn validate_address(&self, r: Request<PointRef>) -> Reply<Validation> {
        let e = Self::validate(r.get_ref()).err();
        Ok(Response::new(Validation {
            valid: e.is_none(),
            message: e.map(|e| e.to_string()).unwrap_or_default(),
        }))
    }
    async fn open_session(&self, r: Request<ConnectRequest>) -> Reply<Empty> {
        let r = r.into_inner();
        let j: Json = serde_json::from_str(&r.params_json).map_err(invalid)?;
        if !j.is_object() || r.device_id.is_empty() {
            return Err(invalid("device id and object required"));
        }
        self.open(r.device_id, j).await?;
        Ok(Response::new(Empty {}))
    }
    async fn close_session(&self, r: Request<DeviceRef>) -> Reply<Empty> {
        if !self.close(r.into_inner().device_id).await {
            return Err(invalid("unknown device"));
        }
        Ok(Response::new(Empty {}))
    }
    async fn read_batch(&self, r: Request<ReadBatchRequest>) -> Reply<SampleBatch> {
        self.read(r.into_inner()).await.map(Response::new)
    }
    async fn subscribe(
        &self,
        r: Request<ReadBatchRequest>,
    ) -> Reply<tonic::codegen::BoxStream<SampleBatch>> {
        Ok(Response::new(Box::pin(self.push(r.into_inner()).await?)))
    }
    async fn write(&self, r: Request<WriteRequest>) -> Reply<Empty> {
        self.put(r.into_inner()).await?;
        Ok(Response::new(Empty {}))
    }
}
#[tokio::main(flavor = "current_thread")]
pub async fn run() -> anyhow::Result<()> {
    let a = sidecar::Args::parse();
    let _guard = sidecar::init_logging(a.log_level).map_err(anyhow::Error::from_boxed)?;
    sidecar::serve_driver(Service::default(), a.listen).await
}
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;
    #[tokio::test]
    async fn g5_driver_contract() {
        let s = Service::default();
        let info = s
            .describe(Request::new(Empty {}))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(info.plugin.unwrap().id, ID);
        assert_eq!(
            (info.supports_write, info.supports_subscribe),
            (WRITE, PUSH)
        );
        assert!(
            s.health(Request::new(Empty {}))
                .await
                .unwrap()
                .into_inner()
                .healthy
        );
        // OPC UA exercises the remaining RPCs against a real server in g5_opcua_sessions.
        if ID == "octavia.driver.opcua" {
            return;
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (address, params) = match ID {
            "octavia.driver.modbus" => (
                "40001",
                json!({"mode":"tcp","host":"127.0.0.1","port":addr.port(),"write":true}),
            ),
            "octavia.driver.mqtt-sub" => (
                "line/+#$.v",
                json!({"broker":format!("tcp://{addr}"),"clientId":"test"}),
            ),
            _ => ("mem.total", json!({})),
        };
        let p = PointRef {
            address: address.into(),
            data_type: "uint16".into(),
            ..Default::default()
        };
        for (point, valid) in [(p.clone(), true), (PointRef::default(), false)] {
            let v = s
                .validate_address(Request::new(point))
                .await
                .unwrap()
                .into_inner();
            assert_eq!(v.valid, valid);
            assert_eq!(v.message.is_empty(), valid)
        }
        assert!(s
            .open_session(Request::new(ConnectRequest::default()))
            .await
            .is_err());
        s.open_session(Request::new(ConnectRequest {
            device_id: "d".into(),
            params_json: params.to_string(),
        }))
        .await
        .unwrap();
        if WRITE {
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut frame = [0; 12];
                sock.read_exact(&mut frame).await.unwrap();
                assert_eq!(frame[7], 3);
                frame[5] = 5;
                frame[8] = 2;
                frame[9] = 0;
                frame[10] = 7;
                sock.write_all(&frame[..11]).await.unwrap();
                sock.read_exact(&mut frame).await.unwrap();
                assert_eq!(frame[7], 6);
                sock.write_all(&frame).await.unwrap();
            });
        }
        let batch = ReadBatchRequest {
            device_id: "d".into(),
            points: vec![p.clone()],
            period_ms: 1000,
        };
        let err = s
            .read_batch(Request::new(Default::default()))
            .await
            .unwrap_err();
        if PUSH {
            assert_eq!(err.code(), tonic::Code::Unimplemented)
        } else {
            let v = s
                .read_batch(Request::new(batch.clone()))
                .await
                .unwrap()
                .into_inner();
            assert!(Sample::try_from(v.samples[0].clone())
                .unwrap()
                .quality
                .is_good());
        }
        let err = s.write(Request::new(Default::default())).await.unwrap_err();
        if WRITE {
            s.write(Request::new(WriteRequest {
                device_id: "d".into(),
                point: Some(p),
                value: Some(Value::I64(2).into()),
            }))
            .await
            .unwrap();
        } else {
            assert_eq!(err.code(), tonic::Code::Unimplemented)
        }
        let err = s
            .subscribe(Request::new(Default::default()))
            .await
            .err()
            .unwrap();
        if PUSH {
            assert!(s.subscribe(Request::new(batch)).await.is_ok())
        } else {
            assert_eq!(err.code(), tonic::Code::Unimplemented)
        }
        assert!(s
            .close_session(Request::new(Default::default()))
            .await
            .is_err());
        s.close_session(Request::new(DeviceRef {
            device_id: "d".into(),
        }))
        .await
        .unwrap();
    }
}
