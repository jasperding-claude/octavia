//! Configuration generator for the phase 1 gate soak test
//! (`docs/phase1-acceptance.md` section 4, `docs/phase1-field-runbook.md`).
//!
//! The generated document has 10 000 points on a 1 s cycle:
//! 8 Modbus TCP devices served by `tools/modbus-sim` on another machine
//! (1 000 float32 points each, device 7 is the one with periodic faults) and
//! 2 simulator-driver devices (1 000 points each), plus the host-monitoring
//! device, optional real PLC points, SQLite storage and an MQTT sink.

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::path::PathBuf;

/// Modbus devices served by `modbus-sim`.
pub const MODBUS_DEVICES: u16 = 8;
/// Simulator-driver devices.
pub const SIM_DEVICES: u16 = 2;
/// Points per simulated device.
pub const POINTS_PER_DEVICE: u32 = 1000;
/// Index of the `modbus-sim` device started with `--fault-device`.
pub const FAULT_DEVICE: u16 = 7;

#[derive(clap::Args, Debug)]
pub struct SoakArgs {
    /// Address of the machine running `modbus-sim --bind 0.0.0.0`.
    #[arg(long)]
    pub sim_host: String,
    /// First `modbus-sim` port; device i is on sim_base_port + i.
    #[arg(long, default_value_t = 15020)]
    pub sim_base_port: u16,
    /// MQTT broker URL, such as tcp://192.168.1.20:1883.
    #[arg(long)]
    pub mqtt: String,
    /// Node id written into the configuration and MQTT topics.
    #[arg(long, default_value = "soak-gw")]
    pub node: String,
    /// SQLite retention.
    #[arg(long, default_value = "7d")]
    pub retention: String,
    /// Store simulated points by sampling at this period instead of storing
    /// every sample (`storage: {mode: sample}`); real PLC and host points are
    /// always stored in full.
    #[arg(long)]
    pub store_every: Option<String>,
    /// Real PLC address (Modbus TCP); omit when no PLC is connected.
    #[arg(long)]
    pub plc_host: Option<String>,
    #[arg(long, default_value_t = 502)]
    pub plc_port: u16,
    #[arg(long, default_value_t = 1)]
    pub plc_unit: u8,
    /// Real PLC point as `[id:]address:type`, such as `40001:int16` or
    /// `speed:40003:float32`; repeatable.
    #[arg(long = "plc-point")]
    pub plc_points: Vec<String>,
    /// Add one small simulator device `sim-extra` (the hour-24
    /// `config apply` disturbance).
    #[arg(long)]
    pub extra_device: bool,
    /// Output file.
    #[arg(long, default_value = "soak.yaml")]
    pub out: PathBuf,
}

fn period(s: &str, what: &str) -> Result<()> {
    humantime_like(s).with_context(|| format!("{what}: expected a duration such as 1d or 10s"))
}

/// Durations are checked again by the engine; this only catches obvious typos.
fn humantime_like(s: &str) -> Result<()> {
    let digits = s.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    ensure!(
        !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) && digits != s,
        "bad duration"
    );
    Ok(())
}

fn plc_point(spec: &str, n: usize) -> Result<Value> {
    let parts: Vec<&str> = spec.split(':').collect();
    let (id, address, ty) = match parts.as_slice() {
        [address, ty] => (format!("plc_{n}"), *address, *ty),
        [id, address, ty] => ((*id).to_owned(), *address, *ty),
        _ => bail!("--plc-point {spec}: expected [id:]address:type"),
    };
    ensure!(
        !address.is_empty() && address.chars().all(|c| c.is_ascii_digit() || c == '.'),
        "--plc-point {spec}: address must be a Modicon address such as 40001"
    );
    ensure!(
        matches!(
            ty,
            "bool"
                | "int16"
                | "uint16"
                | "int32"
                | "uint32"
                | "float32"
                | "int64"
                | "uint64"
                | "float64"
        ),
        "--plc-point {spec}: unsupported type {ty}"
    );
    Ok(json!({"id": id, "name": id, "address": address, "type": ty, "scan": "fast"}))
}

/// Build the soak configuration document.
pub fn document(a: &SoakArgs) -> Result<Value> {
    period(&a.retention, "--retention")?;
    if let Some(p) = &a.store_every {
        period(p, "--store-every")?;
    }
    ensure!(
        u32::from(a.sim_base_port) + u32::from(MODBUS_DEVICES) - 1 <= u32::from(u16::MAX),
        "--sim-base-port too high"
    );
    ensure!(
        a.mqtt.starts_with("tcp://") || a.mqtt.starts_with("tls://"),
        "--mqtt must look like tcp://host:1883 or tls://host:8883"
    );
    ensure!(
        a.plc_points.is_empty() || a.plc_host.is_some(),
        "--plc-point needs --plc-host"
    );
    let storage = match &a.store_every {
        Some(p) => json!({"mode": "sample", "period": p}),
        None => json!({"mode": "all"}),
    };

    let mut channels = Vec::new();

    let modbus: Vec<Value> = (0..MODBUS_DEVICES)
        .map(|i| {
            json!({
                "id": format!("mb{i:02}"),
                "params": {
                    "mode": "tcp",
                    "host": a.sim_host,
                    "port": a.sim_base_port + i,
                    "unitId": 1,
                    "timeoutMs": 1000,
                },
                "scanGroups": {"fast": "1s"},
                "points": [{"generate": {
                    "count": POINTS_PER_DEVICE,
                    "start": 0,
                    "step": 2,
                    "idPrefix": format!("mb{i:02}_r"),
                    "namePrefix": "register ",
                    "addressStart": 40001,
                    "type": "float32",
                    "scan": "fast",
                    "storage": storage,
                }}],
            })
        })
        .collect();
    channels
        .push(json!({"id": "sim-modbus", "driver": "octavia.driver.modbus", "devices": modbus}));

    let sims: Vec<Value> = (0..SIM_DEVICES)
        .map(|d| {
            let points: Vec<Value> = (0..POINTS_PER_DEVICE)
                .map(|p| {
                    // Periods 10..109 s, shapes rotate so values differ per point.
                    let shape = ["sine", "triangle", "sawtooth", "square"][(p % 4) as usize];
                    json!({
                        "id": format!("sim{d:02}_s{p}"),
                        "name": format!("signal {p}"),
                        "address": format!("{shape}(amp=10,offset=50,period={}s)", 10 + p % 100),
                        "type": "float",
                        "scan": "fast",
                        "storage": storage,
                        // sim01 runs through a Wasm operator so the hour-30
                        // `processor reload` disturbance swaps a live module.
                        "pipeline": if d == 1 { json!([{"use": "scale", "k": 1, "b": 0}]) } else { json!([]) },
                    })
                })
                .collect();
            json!({"id": format!("sim{d:02}"), "scanGroups": {"fast": "1s"}, "points": points})
        })
        .collect();
    let mut sims = sims;
    if a.extra_device {
        let points: Vec<Value> = (0..10)
            .map(|p| json!({"id": format!("extra_s{p}"), "name": format!("extra {p}"), "address": "sine(period=30s)", "type": "float", "scan": "fast"}))
            .collect();
        sims.push(json!({"id": "sim-extra", "scanGroups": {"fast": "1s"}, "points": points}));
    }
    channels
        .push(json!({"id": "sim-driver", "driver": "octavia.driver.simulator", "devices": sims}));

    if let Some(host) = &a.plc_host {
        let points = a
            .plc_points
            .iter()
            .enumerate()
            .map(|(n, s)| plc_point(s, n))
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            !points.is_empty(),
            "--plc-host needs at least one --plc-point"
        );
        channels.push(json!({
            "id": "plc",
            "driver": "octavia.driver.modbus",
            "devices": [{
                "id": "plc01",
                "params": {"mode": "tcp", "host": host, "port": a.plc_port, "unitId": a.plc_unit, "timeoutMs": 1000},
                "scanGroups": {"fast": "1s"},
                "points": points,
            }],
        }));
    }

    let host_points: Vec<Value> = [
        ("cpu_usage", "cpu.usage", "float"),
        ("mem_used", "mem.used", "int64"),
        ("mem_usage", "mem.usage", "float"),
        ("disk_root_usage", "disk./.usage", "float"),
        ("process_count", "process.count", "int64"),
    ]
    .iter()
    .map(|(id, address, ty)| json!({"id": id, "name": id, "address": address, "type": ty, "scan": "normal"}))
    .collect();
    channels.push(json!({
        "id": "machine",
        "driver": "octavia.driver.host",
        "devices": [{"id": "host", "scanGroups": {"normal": "5s"}, "points": host_points}],
    }));

    Ok(json!({
        "version": 1,
        "node": {"id": a.node, "name": "Phase 1 soak gateway"},
        "channels": channels,
        "storage": [{"id": "sqlite", "plugin": "octavia.storage.sqlite", "retention": a.retention}],
        "sinks": [{
            "id": "mqtt",
            "plugin": "octavia.sink.mqtt",
            "params": {"broker": a.mqtt, "qos": 1, "topics": {"device": true, "point": false, "events": true}},
        }],
    }))
}

/// Write the generated configuration to `a.out`.
pub fn write(a: &SoakArgs) -> Result<()> {
    let doc = document(a)?;
    let header = format!(
        "# Phase 1 soak configuration, generated by `cargo xtask soak-config`.\n\
         # 10 000 points at 1 s: {MODBUS_DEVICES} modbus-sim devices x {POINTS_PER_DEVICE} \
         (mb{FAULT_DEVICE:02} fails 5 s per minute) + {SIM_DEVICES} simulator devices x {POINTS_PER_DEVICE}.\n\
         # See docs/phase1-field-runbook.md.\n"
    );
    let body = serde_norway::to_string(&doc)?;
    std::fs::write(&a.out, format!("{header}{body}"))
        .with_context(|| format!("write {}", a.out.display()))?;
    println!("wrote {}", a.out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use octavia_config::ConfigDocument;

    fn args() -> SoakArgs {
        SoakArgs {
            sim_host: "192.168.1.30".into(),
            sim_base_port: 15020,
            mqtt: "tcp://192.168.1.20:1883".into(),
            node: "soak-gw".into(),
            retention: "7d".into(),
            store_every: None,
            plc_host: None,
            plc_port: 502,
            plc_unit: 1,
            plc_points: vec![],
            extra_device: false,
            out: "soak.yaml".into(),
        }
    }

    /// Accepts every plugin and address, so only the engine-side rules
    /// (unique ids, references, scan groups) are checked; drivers check
    /// addresses during `octavia config validate` on the gateway.
    struct AnyPlugin;
    impl octavia_config::PluginCatalog for AnyPlugin {
        fn params_schema(&self, _id: &str, _req: &semver::VersionReq) -> Option<Value> {
            Some(json!({}))
        }
        fn validate_address(&self, _: &str, _: &str, _: &str) -> std::result::Result<(), String> {
            Ok(())
        }
    }

    fn parse(a: &SoakArgs) -> Result<ConfigDocument> {
        let yaml = serde_norway::to_string(&document(a)?)?;
        let doc: ConfigDocument = serde_norway::from_str(&yaml)?;
        octavia_config::validate(&doc, &AnyPlugin).map_err(|e| anyhow::anyhow!("{e:?}"))?;
        Ok(doc)
    }

    fn count(doc: &ConfigDocument, driver: &str) -> usize {
        doc.channels
            .iter()
            .filter(|c| c.driver.id == driver)
            .flat_map(|c| &c.devices)
            .map(|d| d.points.len())
            .sum()
    }

    #[test]
    fn soak_config_has_10000_simulated_points() -> Result<()> {
        let doc = parse(&args())?;
        assert_eq!(count(&doc, "octavia.driver.modbus"), 8000);
        assert_eq!(count(&doc, "octavia.driver.simulator"), 2000);
        assert_eq!(count(&doc, "octavia.driver.host"), 5);
        let sim01 = &doc.channels[1].devices[1];
        assert!(sim01
            .points
            .iter()
            .all(|p| p.pipeline.len() == 1 && p.pipeline[0].operator == "scale"));
        assert!(doc.channels[1].devices[0]
            .points
            .iter()
            .all(|p| p.pipeline.is_empty()));
        let mb = &doc.channels[0].devices[7];
        assert_eq!(mb.id, "mb07");
        assert_eq!(mb.params["port"], 15027);
        let last = mb.points.last().context("points")?;
        assert_eq!(
            (last.id.as_str(), last.address.as_str()),
            ("mb07_r1998", "41999")
        );
        assert_eq!(
            doc.storage[0].retention.map(|p| p.0.as_secs()),
            Some(7 * 86400)
        );
        Ok(())
    }

    #[test]
    fn soak_config_plc_and_sampling() -> Result<()> {
        let mut a = args();
        a.plc_host = Some("192.168.1.40".into());
        a.plc_points = vec!["40001:int16".into(), "speed:40003:float32".into()];
        a.store_every = Some("10s".into());
        a.retention = "1d".into();
        let doc = parse(&a)?;
        let plc = doc
            .channels
            .iter()
            .find(|c| c.id == "plc")
            .context("plc channel")?;
        let ids: Vec<_> = plc.devices[0]
            .points
            .iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(ids, ["plc_0", "speed"]);
        assert_eq!(
            plc.devices[0].points[0].storage,
            octavia_config::StoragePolicy::All
        );
        assert!(matches!(
            doc.channels[0].devices[0].points[0].storage,
            octavia_config::StoragePolicy::Sample { .. }
        ));
        Ok(())
    }

    #[test]
    fn soak_config_extra_device() -> Result<()> {
        let mut a = args();
        a.extra_device = true;
        let doc = parse(&a)?;
        assert_eq!(count(&doc, "octavia.driver.simulator"), 2010);
        assert_eq!(doc.channels[1].devices[2].id, "sim-extra");
        Ok(())
    }

    #[test]
    fn soak_config_rejects_bad_input() {
        let mut a = args();
        a.plc_points = vec!["40001:int16".into()];
        assert!(document(&a).is_err(), "PLC point without host");
        let mut a = args();
        a.plc_host = Some("x".into());
        a.plc_points = vec!["40001:double".into()];
        assert!(document(&a).is_err(), "bad type");
        let mut a = args();
        a.mqtt = "192.168.1.20".into();
        assert!(document(&a).is_err(), "bad broker URL");
        let mut a = args();
        a.retention = "week".into();
        assert!(document(&a).is_err(), "bad duration");
    }
}
