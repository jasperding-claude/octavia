#[path = "../../common.rs"]
mod common;
use anyhow::{ensure, Context};
use common::*;
use octavia_sdk::{
    proto::driver::{driver_server::Driver, *},
    Quality, Sample, Value,
};
use serde_json::Value as Json;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::Mutex;
use tonic::Status;
const ID: &str = "octavia.driver.modbus";
const WRITE: bool = true;
const PUSH: bool = false;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> anyhow::Result<()> {
    run()
}
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use tokio::time::{timeout, Instant};
use tokio_modbus::prelude::*;
use tokio_serial::{DataBits, Parity, SerialPortBuilderExt, StopBits};
struct Address {
    area: u8,
    start: u16,
    len: u16,
    bit: Option<u8>,
    point: PointRef,
}
impl Address {
    fn parse(point: PointRef) -> anyhow::Result<Self> {
        let (addr, bit) = match point.address.split_once('.') {
            Some((a, b)) => {
                ensure!(b.bytes().all(|c| c.is_ascii_digit()), "expected bit 0..15");
                let n = b.parse::<u8>().context("expected bit 0..15")?;
                ensure!(n < 16, "bit exceeds 15");
                (a, Some(n))
            }
            None => (point.address.as_str(), None),
        };
        ensure!(
            matches!(addr.len(), 5 | 6) && addr.bytes().all(|b| b.is_ascii_digit()),
            "expected 5 or 6 Modicon digits"
        );
        let area = addr.as_bytes()[0] - b'0';
        ensure!(matches!(area, 0 | 1 | 3 | 4), "area must be 0,1,3,4");
        let start = addr[1..]
            .parse::<u32>()?
            .checked_sub(1)
            .context("offset is one-based")?;
        ensure!(area >= 3 || bit.is_none(), "bit suffix requires a register");
        let len = match point.data_type.as_str() {
            "bool" if area <= 1 || bit.is_some() => 1,
            _ if area <= 1 || bit.is_some() => anyhow::bail!("bit addresses require bool"),
            "uint16" | "int16" => 1,
            "int32" | "uint32" | "float32" => 2,
            "int64" | "uint64" | "float64" => 4,
            "string" => point
                .length
                .filter(|n| (1..=125).contains(n))
                .context("string requires length 1..125")?,
            _ => anyhow::bail!("expected register type or bool with bit suffix"),
        };
        ensure!(start + len <= 65536, "address exceeds protocol range");
        Ok(Self {
            area,
            start: start as u16,
            len: len as u16,
            bit,
            point,
        })
    }
    fn decode(&self, mut w: Vec<u16>, little: bool) -> Result<Value, u16> {
        if w.len() != self.len as usize {
            return Err(Quality::COMM_FAILURE);
        }
        if little {
            w.reverse()
        }
        if self.area <= 1 || self.bit.is_some() {
            return Ok(Value::Bool(w[0] & (1 << self.bit.unwrap_or_default()) != 0));
        }
        if self.point.data_type == "string" {
            return String::from_utf8(w.into_iter().flat_map(u16::to_be_bytes).collect())
                .map(|s| Value::Str(s.trim_end_matches('\0').into()))
                .map_err(|_| Quality::INVALID_VALUE);
        }
        let n = w.iter().fold(0u64, |a, b| (a << 16) | u64::from(*b));
        Ok(match self.point.data_type.as_str() {
            "int16" => Value::I64(n as i16 as i64),
            "int32" => Value::I64(n as i32 as i64),
            "float32" => Value::F64(f32::from_bits(n as u32).into()),
            "float64" => Value::F64(f64::from_bits(n)),
            "uint64" if n > i64::MAX as u64 => Value::Str(n.to_string()),
            _ => Value::I64(n as i64),
        })
    }
    fn encode(&self, v: Value, little: bool) -> anyhow::Result<Request<'static>> {
        ensure!(
            self.bit.is_none() && matches!(self.area, 0 | 4),
            "read-only area or bit"
        );
        let n = self.len as usize;
        ensure!(n <= 123, "FC16 maximum is 123 registers");
        let bytes = match (self.point.data_type.as_str(), v) {
            ("bool", Value::Str(text)) => {
                let coils: Vec<bool> = serde_json::from_str(&text)?;
                ensure!(
                    (1..=1968).contains(&coils.len()) && coils.len() + self.start as usize <= 65536,
                    "FC15 coil count or offset out of bounds"
                );
                return Ok(Request::WriteMultipleCoils(self.start, coils.into()));
            }
            ("bool", Value::Bool(b)) => return Ok(Request::WriteSingleCoil(self.start, b)),
            ("string", Value::Str(s)) => {
                ensure!(s.len() <= 2 * n, "string too long");
                let mut b = s.into_bytes();
                b.resize(n * 2, 0);
                b
            }
            ("float32", Value::F64(f)) => (f as f32).to_be_bytes().to_vec(),
            ("float64", Value::F64(f)) => f.to_be_bytes().to_vec(),
            ("uint64", Value::Str(s)) => s.parse::<u64>()?.to_be_bytes().to_vec(),
            (t, Value::I64(i)) if t.contains("int") => {
                let bits = n * 16;
                let low = if t.starts_with('u') {
                    0
                } else {
                    -(1i128 << (bits - 1))
                };
                ensure!(
                    (low..low + (1i128 << bits)).contains(&(i as i128)),
                    "integer out of range"
                );
                i.to_be_bytes()[8 - 2 * n..].to_vec()
            }
            _ => anyhow::bail!("write type mismatch"),
        };
        let mut w: Vec<_> = bytes
            .chunks_exact(2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
            .collect();
        if little {
            w.reverse()
        }
        Ok(if n == 1 {
            Request::WriteSingleRegister(self.start, w[0])
        } else {
            Request::WriteMultipleRegisters(self.start, w.into())
        })
    }
}
struct Link {
    broken: bool,
    ctx: client::Context,
    ready: Instant,
}
struct Device {
    link: Arc<Mutex<Link>>,
    port: Option<String>,
    unit: u8,
    gap: u64,
    little: bool,
    write: bool,
    count: AtomicU64,
    delay: Duration,
    limit: Duration,
}
impl Device {
    async fn request(&self, req: Request<'static>) -> Result<Response, u16> {
        let mut link = self.link.lock().await;
        if link.broken {
            return Err(Quality::COMM_FAILURE);
        }
        if link.ready > Instant::now() {
            tokio::time::sleep_until(link.ready).await
        }
        link.ctx.set_slave(Slave(self.unit));
        self.count.fetch_add(1, Relaxed);
        let result = timeout(self.limit, link.ctx.call(req)).await;
        link.ready = Instant::now() + self.delay;
        if !matches!(result, Ok(Ok(_))) {
            link.broken = true;
        }
        match result {
            Ok(Ok(Ok(r))) => Ok(r),
            Ok(Ok(Err(ExceptionCode::IllegalDataAddress))) => Err(Quality::CONFIG_ERROR),
            Err(_) => Err(Quality::TIMEOUT),
            _ => Err(Quality::COMM_FAILURE),
        }
    }
}
#[derive(Default)]
struct Service(Mutex<HashMap<String, Arc<Device>>>);
#[tonic::async_trait]
impl Backend for Service {
    fn validate(p: &PointRef) -> anyhow::Result<()> {
        Address::parse(p.clone()).map(drop)
    }
    async fn close(&self, id: String) -> bool {
        self.0.lock().await.remove(&id).is_some()
    }
    async fn diagnostic(&self) -> String {
        serde_json::json!(self
            .0
            .lock()
            .await
            .iter()
            .map(|(k, d)| (k.clone(), d.count.load(Relaxed)))
            .collect::<HashMap<_, _>>())
        .to_string()
    }
    async fn open(&self, id: String, j: Json) -> Result<(), Status> {
        let limit = Duration::from_millis(j["timeoutMs"].as_u64().unwrap_or(3000));
        let unit = u8::try_from(j["unitId"].as_u64().unwrap_or(1)).map_err(invalid)?;
        let little = match j["wordOrder"].as_str().unwrap_or("big") {
            "little" => true,
            "big" => false,
            _ => return Err(invalid("wordOrder")),
        };
        let mut devices = None;
        let new = |ctx| {
            Arc::new(Mutex::new(Link {
                broken: false,
                ctx,
                ready: Instant::now(),
            }))
        };
        let mut port = None;
        let link = match j["mode"].as_str() {
            Some("tcp") => {
                let host = j["host"].as_str().ok_or_else(|| invalid("host"))?;
                let p = u16::try_from(j["port"].as_u64().unwrap_or(502)).map_err(invalid)?;
                new(tcp::attach(
                    timeout(limit, tokio::net::TcpStream::connect((host, p)))
                        .await
                        .map_err(invalid)?
                        .map_err(invalid)?,
                ))
            }
            Some("rtu") => {
                let path = j["port"].as_str().ok_or_else(|| invalid("serial port"))?;
                port = Some(path.into());
                let registry = devices.insert(self.0.lock().await);
                let existing = registry
                    .values()
                    .find(|d| d.port == port)
                    .map(|d| d.link.clone());
                if let Some(link) = existing.as_ref() {
                    if link.lock().await.broken {
                        registry.retain(|_, d| d.port != port);
                    }
                }
                if let Some(link) = existing.filter(|_| registry.values().any(|d| d.port == port)) {
                    link
                } else {
                    let b = tokio_serial::new(
                        path.to_owned(),
                        u32::try_from(j["baud"].as_u64().unwrap_or(9600)).map_err(invalid)?,
                    )
                    .parity(match j["parity"].as_str().unwrap_or("none") {
                        "none" => Parity::None,
                        "even" => Parity::Even,
                        "odd" => Parity::Odd,
                        _ => return Err(invalid("parity")),
                    })
                    .data_bits(match j["dataBits"].as_u64().unwrap_or(8) {
                        5 => DataBits::Five,
                        6 => DataBits::Six,
                        7 => DataBits::Seven,
                        8 => DataBits::Eight,
                        _ => return Err(invalid("dataBits")),
                    })
                    .stop_bits(match j["stopBits"].as_u64().unwrap_or(1) {
                        1 => StopBits::One,
                        2 => StopBits::Two,
                        _ => return Err(invalid("stopBits")),
                    });
                    new(rtu::attach(
                        tokio::task::spawn_blocking(move || b.open_native_async())
                            .await
                            .map_err(invalid)?
                            .map_err(invalid)?,
                    ))
                }
            }
            _ => return Err(invalid("mode must be tcp or rtu")),
        };
        let mut devices = match devices {
            Some(lock) => lock,
            None => self.0.lock().await,
        };
        devices.insert(
            id,
            Arc::new(Device {
                link,
                port,
                unit,
                gap: j["maxGap"].as_u64().unwrap_or(8),
                little,
                limit,
                delay: Duration::from_millis(j["interFrameMs"].as_u64().unwrap_or(0)),
                write: j["write"] == true,
                count: AtomicU64::new(0),
            }),
        );
        Ok(())
    }
    async fn read(&self, r: ReadBatchRequest) -> Result<SampleBatch, Status> {
        let d = self
            .0
            .lock()
            .await
            .get(&r.device_id)
            .cloned()
            .ok_or_else(|| invalid("unknown device"))?;
        if d.link.lock().await.broken {
            return Err(Status::unavailable("reopen Modbus transport"));
        }
        let mut points = r
            .points
            .into_iter()
            .map(Address::parse)
            .collect::<anyhow::Result<Vec<_>>>()
            .map_err(invalid)?;
        points.sort_by_key(|p| (p.area, p.start));
        let mut rest = points.as_slice();
        let mut samples = vec![];
        while let Some(first) = rest.first() {
            let area = first.area;
            let start = first.start;
            let mut end = start as u64;
            let mut count = 0;
            for p in rest {
                let next = end.max(p.start as u64 + p.len as u64);
                if p.area != area
                    || p.start as u64 > end.saturating_add(d.gap)
                    || next - start as u64 > if area < 2 { 2000 } else { 125 }
                {
                    break;
                }
                end = next;
                count += 1;
            }
            let len = (end - start as u64) as u16;
            let req = match area {
                0 => Request::ReadCoils,
                1 => Request::ReadDiscreteInputs,
                3 => Request::ReadInputRegisters,
                _ => Request::ReadHoldingRegisters,
            };
            let data = d.request(req(start, len)).await.and_then(|r| match r {
                Response::ReadCoils(b) | Response::ReadDiscreteInputs(b) => {
                    Ok(b.into_iter().map(u16::from).collect())
                }
                Response::ReadInputRegisters(w) | Response::ReadHoldingRegisters(w) => Ok(w),
                _ => Err(Quality::COMM_FAILURE),
            });
            for p in &rest[..count] {
                let i = (p.start - start) as usize;
                let v = data.as_ref().map_err(|e| *e).and_then(|w| {
                    p.decode(
                        w.get(i..i + p.len as usize).unwrap_or_default().to_vec(),
                        d.little,
                    )
                });
                samples.push(sample(p.point.handle, v, None))
            }
            rest = &rest[count..];
        }
        Ok(SampleBatch { samples })
    }
    async fn put(&self, r: WriteRequest) -> Result<(), Status> {
        let d = self
            .0
            .lock()
            .await
            .get(&r.device_id)
            .cloned()
            .ok_or_else(|| invalid("unknown device"))?;
        if !d.write {
            return Err(Status::permission_denied("write disabled"));
        }
        let p = Address::parse(r.point.ok_or_else(|| invalid("point"))?).map_err(invalid)?;
        let req = p
            .encode(
                r.value
                    .and_then(|v| v.kind)
                    .ok_or_else(|| invalid("value"))?,
                d.little,
            )
            .map_err(invalid)?;
        d.request(req)
            .await
            .map_err(|code| Status::unavailable(format!("Modbus error {code}")))?;
        Ok(())
    }
}
#[test]
#[allow(clippy::unwrap_used)]
fn ac_m8_02_address_bounds_and_write_permissions() {
    let parse = |a: &str, t: &str| {
        Address::parse(PointRef {
            address: a.into(),
            data_type: t.into(),
            ..Default::default()
        })
    };
    for (a, t) in [
        ("40000", "int16"),
        ("20001", "bool"),
        ("40001.16", "bool"),
        ("465536", "float32"),
        ("00001.1", "bool"),
        ("10001", "uint16"),
        ("40001", "string"),
        ("40001", "bool"),
    ] {
        assert!(parse(a, t).is_err(), "{a} {t}")
    }
    for (a, t, v) in [
        ("40001.2", "bool", Value::Bool(true)),
        ("30001", "int16", Value::I64(1)),
        ("10001", "bool", Value::Bool(false)),
        ("40001", "uint16", Value::I64(-1)),
    ] {
        assert!(parse(a, t).unwrap().encode(v, false).is_err())
    }
    let p = parse("465533", "uint64").unwrap();
    assert_eq!(
        p.decode(vec![65535; 4], false).unwrap(),
        Value::Str(u64::MAX.to_string())
    );
}
