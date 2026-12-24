//! Modbus TCP device simulator for the phase 1 soak test.
//!
//! Starts `--devices N` simulated devices on consecutive TCP ports from
//! `--base-port`, listening on `--bind` so that the engine on the gateway can
//! reach them over the network. Each device exposes `--points P` float32 values
//! (big-endian word order) as holding registers and input registers starting at
//! address 0, i.e. `2 * P` registers; Modbus address `40001 + 2k` is point `k`.
//! Values are slow sine waves plus a little noise, so every read sees fresh data.
//!
//! Fault injection: `--fault-device D --fault-every S --fault-for F` makes
//! device D answer every request with exception 4 (server device failure) for
//! F seconds out of every S seconds. Faults start at process start, so the
//! faulty windows are `[k*S, k*S+F)` seconds after the "started" line.
//!
//! Derived from `poc/tools/modbus-sim`; that copy stays unchanged as the PoC
//! reference.

use std::{
    future,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{ensure, Context, Result};
use clap::Parser;
use tokio::net::TcpListener;
use tokio_modbus::{
    prelude::*,
    server::tcp::{accept_tcp_connection, Server},
};

#[derive(Parser, Debug)]
#[command(
    version,
    about = "Modbus TCP device simulator for the Octavia soak test"
)]
struct Args {
    /// Address to listen on; use 0.0.0.0 to accept connections from the gateway.
    #[arg(long, default_value = "127.0.0.1")]
    bind: IpAddr,
    /// First TCP port; device i listens on base_port + i.
    #[arg(long, default_value_t = 15020)]
    base_port: u16,
    /// Number of simulated devices.
    #[arg(long, default_value_t = 8)]
    devices: u16,
    /// float32 points per device (2 registers each, at most 32767).
    #[arg(long, default_value_t = 1000)]
    points: u32,
    /// Index of the device that fails periodically.
    #[arg(long)]
    fault_device: Option<u16>,
    /// Fault period in seconds.
    #[arg(long, default_value_t = 60)]
    fault_every: u64,
    /// Fault duration in seconds within each period.
    #[arg(long, default_value_t = 5)]
    fault_for: u64,
}

struct Device {
    index: u32,
    points: u32,
    started: Instant,
    /// (every, for) in seconds.
    fault: Option<(u64, u64)>,
}

impl Device {
    fn in_fault(&self) -> bool {
        in_fault(self.fault, self.started.elapsed().as_secs())
    }

    fn value(&self, point: u32, t: f64) -> f32 {
        value(self.index, point, t)
    }

    fn registers(&self, addr: u16, qty: u16, t: f64) -> Result<Vec<u16>, ExceptionCode> {
        let end = u32::from(addr) + u32::from(qty);
        if qty == 0 || qty > 125 || end > self.points * 2 {
            return Err(ExceptionCode::IllegalDataAddress);
        }
        Ok((u32::from(addr)..end)
            .map(|reg| {
                let bits = self.value(reg / 2, t).to_bits();
                if reg % 2 == 0 {
                    (bits >> 16) as u16
                } else {
                    bits as u16
                }
            })
            .collect())
    }
}

fn in_fault(fault: Option<(u64, u64)>, elapsed_s: u64) -> bool {
    match fault {
        Some((every, dur)) if every > 0 => elapsed_s % every < dur,
        _ => false,
    }
}

fn value(device: u32, point: u32, t: f64) -> f32 {
    let phase = f64::from(device * 7919 + point) * 0.013;
    let base = 50.0 + f64::from(point % 10) * 10.0;
    let noise = ((t * 1000.0) as u64 ^ (u64::from(point) * 2_654_435_761)) % 100;
    (base + 20.0 * (t * 0.1 + phase).sin() + noise as f64 * 0.01) as f32
}

impl tokio_modbus::server::Service for Device {
    type Request = SlaveRequest<'static>;
    type Response = Response;
    type Exception = ExceptionCode;
    type Future = future::Ready<Result<Response, ExceptionCode>>;

    fn call(&self, req: Self::Request) -> Self::Future {
        if self.in_fault() {
            return future::ready(Err(ExceptionCode::ServerDeviceFailure));
        }
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or_default();
        future::ready(match req.request {
            Request::ReadHoldingRegisters(addr, qty) => self
                .registers(addr, qty, t)
                .map(Response::ReadHoldingRegisters),
            Request::ReadInputRegisters(addr, qty) => self
                .registers(addr, qty, t)
                .map(Response::ReadInputRegisters),
            _ => Err(ExceptionCode::IllegalFunction),
        })
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    ensure!(
        args.points > 0 && args.points <= 32767,
        "--points must be 1..=32767"
    );
    ensure!(args.devices > 0, "--devices must be at least 1");
    ensure!(
        args.fault_for <= args.fault_every,
        "--fault-for must not exceed --fault-every"
    );
    let last = u32::from(args.base_port) + u32::from(args.devices) - 1;
    ensure!(last <= u32::from(u16::MAX), "port range exceeds 65535");

    let started = Instant::now();
    let mut tasks = Vec::new();
    for i in 0..args.devices {
        let device = Arc::new(Device {
            index: u32::from(i),
            points: args.points,
            started,
            fault: (args.fault_device == Some(i)).then_some((args.fault_every, args.fault_for)),
        });
        let addr = SocketAddr::new(args.bind, args.base_port + i);
        let listener = TcpListener::bind(addr)
            .await
            .with_context(|| format!("bind {addr}"))?;
        let fault = match device.fault {
            Some((every, dur)) => format!(", fails {dur}s of every {every}s"),
            None => String::new(),
        };
        println!(
            "modbus-sim device {i}: {addr}, {} float32 points{fault}",
            args.points
        );
        tasks.push(tokio::spawn(async move {
            let server = Server::new(listener);
            let new_service = |_addr| Ok(Some(Arc::clone(&device)));
            let on_connected =
                |stream, addr| async move { accept_tcp_connection(stream, addr, new_service) };
            if let Err(e) = server
                .serve(&on_connected, |e| eprintln!("modbus-sim: {e}"))
                .await
            {
                eprintln!("modbus-sim device {i} stopped: {e}");
            }
        }));
    }
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    println!("modbus-sim started at unix {epoch}");
    for t in tasks {
        t.await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(points: u32) -> Device {
        Device {
            index: 0,
            points,
            started: Instant::now(),
            fault: None,
        }
    }

    #[test]
    fn fault_window() {
        assert!(in_fault(Some((60, 5)), 0));
        assert!(in_fault(Some((60, 5)), 64));
        assert!(!in_fault(Some((60, 5)), 65));
        assert!(!in_fault(Some((0, 5)), 1));
        assert!(!in_fault(None, 1));
    }

    #[test]
    fn registers_encode_float32_big_endian() -> Result<(), ExceptionCode> {
        let d = device(4);
        let words = d.registers(2, 2, 100.0)?;
        let bits = (u32::from(words[0]) << 16) | u32::from(words[1]);
        assert_eq!(f32::from_bits(bits), d.value(1, 100.0));
        Ok(())
    }

    #[test]
    fn registers_reject_bad_ranges() {
        let d = device(4);
        assert_eq!(
            d.registers(7, 2, 0.0),
            Err(ExceptionCode::IllegalDataAddress)
        );
        assert_eq!(
            d.registers(0, 0, 0.0),
            Err(ExceptionCode::IllegalDataAddress)
        );
        assert!(d.registers(0, 8, 0.0).is_ok());
    }
}
