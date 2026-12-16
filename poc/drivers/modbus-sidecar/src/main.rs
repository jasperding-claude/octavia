//! Modbus TCP driver for Octavia, running as a sidecar process.
//!
//! The engine starts this binary with `--listen 127.0.0.1:PORT` and talks to it
//! over gRPC (proto/driver.proto). One process can serve many devices; each
//! device gets its own Modbus TCP connection, reconnected on I/O errors.
//!
//! Addressing: "40001" style holding-register addresses. Contiguous float32
//! points are merged into one request of at most 124 registers (62 floats).

use std::{collections::HashMap, net::SocketAddr, sync::Arc, time::Duration};

use octavia_proto::driver::{
    driver_server::{Driver, DriverServer},
    ConnectReply, ConnectRequest, DeviceRef, DriverInfo, Empty, PointRef, ReadBatchReply,
    ReadBatchRequest, Sample,
};
use serde::Deserialize;
use tokio::sync::Mutex;
use tokio_modbus::{client::Context, prelude::*};
use tonic::{Request, Response, Status};

const MAX_REGS: u16 = 124;
const QUALITY_GOOD: u32 = 0;
const QUALITY_BAD: u32 = 2;

#[derive(Deserialize, Clone)]
struct Params {
    host: String,
    port: u16,
    #[serde(default = "default_unit")]
    unit: u8,
    #[serde(default = "default_timeout")]
    timeout_ms: u64,
}
fn default_unit() -> u8 { 1 }
fn default_timeout() -> u64 { 1000 }

struct Session {
    params: Params,
    ctx: Option<Context>,
}

impl Session {
    async fn ensure(&mut self) -> anyhow::Result<&mut Context> {
        if self.ctx.is_none() {
            let addr: SocketAddr = format!("{}:{}", self.params.host, self.params.port).parse()?;
            let fut = tcp::connect_slave(addr, Slave(self.params.unit));
            let ctx = tokio::time::timeout(Duration::from_millis(self.params.timeout_ms), fut).await??;
            self.ctx = Some(ctx);
        }
        Ok(self.ctx.as_mut().unwrap())
    }
}

#[derive(Default)]
struct ModbusDriver {
    sessions: Mutex<HashMap<String, Arc<Mutex<Session>>>>,
}

fn register_offset(address: &str) -> Option<u16> {
    let a: u32 = address.parse().ok()?;
    if a >= 40001 { Some((a - 40001) as u16) } else { Some(a as u16) }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

/// Group float32 points into contiguous register ranges of at most MAX_REGS registers.
fn plan(points: &[PointRef]) -> Vec<(u16, u16, Vec<(u32, u16)>)> {
    let mut items: Vec<(u16, u32)> = points
        .iter()
        .filter_map(|p| register_offset(&p.address).map(|o| (o, p.handle)))
        .collect();
    items.sort_unstable();
    let mut out: Vec<(u16, u16, Vec<(u32, u16)>)> = Vec::new();
    for (off, handle) in items {
        match out.last_mut() {
            Some((start, len, members)) if off + 2 - *start <= MAX_REGS && off >= *start + *len - 2 => {
                *len = off + 2 - *start;
                members.push((handle, off - *start));
            }
            _ => out.push((off, 2, vec![(handle, 0)])),
        }
    }
    out
}

#[tonic::async_trait]
impl Driver for ModbusDriver {
    async fn describe(&self, _: Request<Empty>) -> Result<Response<DriverInfo>, Status> {
        Ok(Response::new(DriverInfo {
            id: "octavia.driver.modbus".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            language: "rust".into(),
            supports_write: false,
            supports_subscribe: false,
            params_schema: r#"{"type":"object","required":["host","port"],"properties":{"host":{"type":"string"},"port":{"type":"integer"},"unit":{"type":"integer","default":1},"timeout_ms":{"type":"integer","default":1000}}}"#.into(),
        }))
    }

    async fn open_session(&self, req: Request<ConnectRequest>) -> Result<Response<ConnectReply>, Status> {
        let req = req.into_inner();
        let params: Params = serde_json::from_str(&req.params_json)
            .map_err(|e| Status::invalid_argument(format!("params: {e}")))?;
        let mut session = Session { params, ctx: None };
        let (ok, message) = match session.ensure().await {
            Ok(_) => (true, "connected".to_string()),
            Err(e) => (false, format!("will retry: {e}")),
        };
        self.sessions.lock().await.insert(req.device_id, Arc::new(Mutex::new(session)));
        Ok(Response::new(ConnectReply { ok, message }))
    }

    async fn read_batch(&self, req: Request<ReadBatchRequest>) -> Result<Response<ReadBatchReply>, Status> {
        let req = req.into_inner();
        let session = self
            .sessions
            .lock()
            .await
            .get(&req.device_id)
            .cloned()
            .ok_or_else(|| Status::not_found("no session for device"))?;
        let mut session = session.lock().await;
        let timeout = Duration::from_millis(session.params.timeout_ms);
        let mut samples = Vec::with_capacity(req.points.len());
        let mut error = String::new();

        for (start, len, members) in plan(&req.points) {
            let ts = now_ms();
            let result = match session.ensure().await {
                Err(e) => Err(e.to_string()),
                Ok(ctx) => match tokio::time::timeout(timeout, ctx.read_holding_registers(start, len)).await {
                    Err(_) => Err("timeout".to_string()),
                    Ok(Err(e)) => Err(format!("io: {e}")),
                    Ok(Ok(Err(code))) => Err(format!("exception: {code:?}")),
                    Ok(Ok(Ok(words))) => Ok(words),
                },
            };
            match result {
                Ok(words) => {
                    for (handle, rel) in members {
                        let i = rel as usize;
                        let bits = ((words[i] as u32) << 16) | words[i + 1] as u32;
                        samples.push(Sample { handle, value: f32::from_bits(bits) as f64, source_ts_ms: ts, quality: QUALITY_GOOD });
                    }
                }
                Err(e) => {
                    if !e.starts_with("exception") {
                        session.ctx = None; // drop the connection, reconnect next time
                    }
                    error = e;
                    for (handle, _) in members {
                        samples.push(Sample { handle, value: f64::NAN, source_ts_ms: ts, quality: QUALITY_BAD });
                    }
                }
            }
        }
        Ok(Response::new(ReadBatchReply { samples, error }))
    }

    async fn close_session(&self, req: Request<DeviceRef>) -> Result<Response<Empty>, Status> {
        self.sessions.lock().await.remove(&req.into_inner().device_id);
        Ok(Response::new(Empty {}))
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let listen = args
        .iter()
        .position(|a| a == "--listen")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| "127.0.0.1:50061".into());
    let addr: SocketAddr = listen.parse()?;
    eprintln!("modbus-sidecar listening on {addr}");
    tonic::transport::Server::builder()
        .add_service(DriverServer::new(ModbusDriver::default()))
        .serve(addr)
        .await?;
    Ok(())
}
