//! Modbus TCP device simulator for the Octavia PoC.
//!
//! Starts `--devices N` simulated devices on consecutive ports from `--base-port`.
//! Each device exposes `--points P` float32 values (big-endian word order, ABCD)
//! as holding registers starting at address 0, i.e. 2*P registers.
//! Values are sine waves of time plus noise, so every read sees fresh data.
//!
//! Fault injection: with `--fault-device D --fault-every S --fault-for F`,
//! device D answers every request with an exception (ServerDeviceFailure)
//! for F seconds out of every S seconds. This exercises Bad quality handling.

use std::{
    future,
    net::SocketAddr,
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use tokio::net::TcpListener;
use tokio_modbus::{
    prelude::*,
    server::tcp::{accept_tcp_connection, Server},
};

struct Device {
    index: u32,
    points: u32,
    started: Instant,
    fault: Option<(u64, u64)>, // (every_s, for_s)
}

impl Device {
    fn value(&self, point: u32, t: f64) -> f32 {
        let phase = (self.index * 7919 + point) as f64 * 0.013;
        let base = 50.0 + (point % 10) as f64 * 10.0;
        let noise = ((t * 1000.0) as u64 ^ (point as u64 * 2654435761)) % 100;
        (base + 20.0 * (t * 0.1 + phase).sin() + noise as f64 * 0.01) as f32
    }

    fn in_fault(&self) -> bool {
        match self.fault {
            Some((every, dur)) if every > 0 => self.started.elapsed().as_secs() % every < dur,
            _ => false,
        }
    }
}

impl tokio_modbus::server::Service for Device {
    type Request = Request<'static>;
    type Response = Response;
    type Exception = ExceptionCode;
    type Future = future::Ready<Result<Response, ExceptionCode>>;

    fn call(&self, req: Self::Request) -> Self::Future {
        if self.in_fault() {
            return future::ready(Err(ExceptionCode::ServerDeviceFailure));
        }
        let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64();
        let res = match req {
            Request::ReadHoldingRegisters(addr, qty) | Request::ReadInputRegisters(addr, qty) => {
                let end = addr as u32 + qty as u32;
                if end > self.points * 2 {
                    return future::ready(Err(ExceptionCode::IllegalDataAddress));
                }
                let mut words = Vec::with_capacity(qty as usize);
                for reg in addr as u32..end {
                    let bits = self.value(reg / 2, t).to_bits();
                    words.push(if reg % 2 == 0 { (bits >> 16) as u16 } else { bits as u16 });
                }
                Ok(match req {
                    Request::ReadHoldingRegisters(..) => Response::ReadHoldingRegisters(words),
                    _ => Response::ReadInputRegisters(words),
                })
            }
            _ => Err(ExceptionCode::IllegalFunction),
        };
        future::ready(res)
    }
}

fn arg(args: &[String], name: &str, default: u64) -> u64 {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let devices = arg(&args, "--devices", 8) as u32;
    let points = arg(&args, "--points", 1000) as u32;
    let base_port = arg(&args, "--base-port", 15020) as u16;
    let fault_device = arg(&args, "--fault-device", u64::MAX);
    let fault_every = arg(&args, "--fault-every", 0);
    let fault_for = arg(&args, "--fault-for", 5);

    let mut tasks = Vec::new();
    for i in 0..devices {
        let device = Arc::new(Device {
            index: i,
            points,
            started: Instant::now(),
            fault: (i as u64 == fault_device).then_some((fault_every, fault_for)),
        });
        let addr: SocketAddr = format!("127.0.0.1:{}", base_port + i as u16).parse()?;
        let listener = TcpListener::bind(addr).await?;
        println!("modbus-sim device {i}: {addr}, {points} float32 points");
        tasks.push(tokio::spawn(async move {
            let server = Server::new(listener);
            let new_service = |_addr| Ok(Some(Arc::clone(&device)));
            let on_connected = |stream, addr| async move { accept_tcp_connection(stream, addr, new_service) };
            if let Err(e) = server.serve(&on_connected, |e| eprintln!("modbus-sim: {e}")).await {
                eprintln!("modbus-sim device {i} stopped: {e}");
            }
        }));
    }
    for t in tasks {
        t.await?;
    }
    Ok(())
}
