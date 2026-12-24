#[path = "../../common.rs"]
mod common;
use anyhow::ensure;
use common::*;
use octavia_sdk::{
    proto::driver::{driver_server::Driver, *},
    Quality, Sample, Value,
};
use serde_json::Value as Json;
use std::{collections::HashMap, sync::Arc, time::Instant};
use tokio::sync::Mutex;
use tonic::Status;
const ID: &str = "octavia.driver.host";
const WRITE: bool = false;
const PUSH: bool = false;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> anyhow::Result<()> {
    run()
}
use std::path::Path;
use sysinfo::{Components, DiskRefreshKind, Disks, MemoryRefreshKind, Networks, System};
const POINTS: &[&str] = &[
    "cpu.usage",
    "cpu.core.*.usage",
    "cpu.load1",
    "cpu.load5",
    "cpu.load15",
    "mem.total",
    "mem.used",
    "mem.usage",
    "swap.total",
    "swap.used",
    "swap.usage",
    "disk.*.total",
    "disk.*.used",
    "disk.*.usage",
    "disk.*.read_bps",
    "disk.*.write_bps",
    "net.*.rx_bps",
    "net.*.tx_bps",
    "temp.*",
    "uptime",
    "process.count",
    "host.source",
];
#[derive(Default)]
struct Limits {
    version: u8,
    mem: Option<(u64, Option<u64>)>,
    cpu: Option<(f64, Option<f64>)>,
}
impl Limits {
    fn read(root: &Path) -> Self {
        let file = |s: &str| std::fs::read_to_string(root.join(s)).ok();
        let num = |s: &str| file(s)?.trim().parse::<u64>().ok();
        let v2 = file("cpu.max");
        let modern = v2.is_some() || file("memory.max").is_some();
        let legacy = |dir: &str, name: &str| num(&format!("{dir}/{name}")).or_else(|| num(name));
        let (mem, cpu) = if modern {
            let cpu = v2.and_then(|line| {
                let mut it = line.split_whitespace();
                let quota = it.next()?.parse::<u64>().ok()?;
                let period = it.next()?.parse::<u64>().ok()?;
                let usage = file("cpu.stat").and_then(|s| {
                    s.lines()
                        .find_map(|l| l.strip_prefix("usage_usec ")?.trim().parse::<f64>().ok())
                });
                Some((quota as f64 / period as f64, usage.map(|u| u / 1e6)))
            });
            (num("memory.max").map(|m| (m, num("memory.current"))), cpu)
        } else {
            let cpu = legacy("cpu", "cpu.cfs_quota_us")
                .zip(legacy("cpu", "cpu.cfs_period_us"))
                .map(|(q, p)| {
                    (
                        q as f64 / p as f64,
                        legacy("cpuacct", "cpuacct.usage").map(|u| u as f64 / 1e9),
                    )
                });
            (
                legacy("memory", "memory.limit_in_bytes")
                    .filter(|m| *m < 1 << 60)
                    .map(|m| (m, legacy("memory", "memory.usage_in_bytes"))),
                cpu,
            )
        };
        Self {
            version: if modern { 2 } else { 1 },
            mem,
            cpu: cpu.filter(|(q, _)| q.is_finite() && *q > 0.),
        }
    }
    fn source(&self) -> &'static str {
        if self.mem.is_none() && self.cpu.is_none() {
            "host"
        } else if self.version == 2 {
            "cgroup-v2"
        } else {
            "cgroup-v1"
        }
    }
}
#[cfg(windows)]
fn process_count() -> Option<i64> {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetPerformanceInfo, PERFORMANCE_INFORMATION,
    };
    let mut info = PERFORMANCE_INFORMATION::default();
    let size = std::mem::size_of_val(&info) as u32;
    #[allow(unsafe_code)]
    // SAFETY: info is a writable PERFORMANCE_INFORMATION of exactly size bytes.
    let ok = unsafe { K32GetPerformanceInfo(&mut info, size) };
    (ok != 0).then_some(i64::from(info.ProcessCount))
}

#[cfg(target_os = "linux")]
fn process_count() -> Option<i64> {
    // Only thread group leaders appear as numeric entries at the procfs root.
    let mut count = 0;
    for entry in std::fs::read_dir("/proc").ok()? {
        if entry
            .ok()?
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
        {
            count += 1;
        }
    }
    Some(count)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn process_count() -> Option<i64> {
    let mut system = System::new();
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::All,
        true,
        sysinfo::ProcessRefreshKind::nothing().without_tasks(),
    );
    Some(system.processes().len() as i64)
}

#[derive(Default)]
struct Monitor {
    sys: System,
    previous: HashMap<String, (Instant, f64)>,
}
impl Monitor {
    fn rate(&mut self, key: &str, n: f64) -> Option<f64> {
        let now = Instant::now();
        let (t, last) = self.previous.insert(key.into(), (now, n))?;
        (n >= last && now > t).then(|| (n - last) / now.duration_since(t).as_secs_f64())
    }
    fn collect(
        &mut self,
        points: Vec<PointRef>,
        limits: Limits,
        sensors: impl FnOnce() -> Vec<(String, f64)>,
    ) -> SampleBatch {
        let wants = |prefix: &str| points.iter().any(|p| p.address.starts_with(prefix));
        let mut values = HashMap::new();
        values.insert("host.source".into(), Value::Str(limits.source().into()));
        if wants("uptime") {
            values.insert("uptime".into(), Value::I64(System::uptime() as i64));
        }
        if wants("cpu.core.") || (wants("cpu.usage") && limits.cpu.is_none()) {
            self.sys.refresh_cpu_usage();
        }
        if wants("cpu.core.") {
            for (i, c) in self.sys.cpus().iter().enumerate() {
                values.insert(
                    format!("cpu.core.{i}.usage"),
                    Value::F64(c.cpu_usage().into()),
                );
            }
        }
        if wants("cpu.usage") {
            let cpu = match limits.cpu {
                Some((q, u)) => u
                    .and_then(|n| self.rate("cpu.usage", n))
                    .map(|v| 100. * v / q),
                None => (!self.sys.cpus().is_empty()).then(|| self.sys.global_cpu_usage().into()),
            };
            if let Some(v) = cpu {
                values.insert("cpu.usage".into(), Value::F64(v));
            }
        }
        #[cfg(unix)]
        if wants("cpu.load") {
            let l = System::load_average();
            for (k, v) in [
                ("cpu.load1", l.one),
                ("cpu.load5", l.five),
                ("cpu.load15", l.fifteen),
            ] {
                values.insert(k.into(), Value::F64(v));
            }
        }
        if wants("process.count") {
            if let Some(count) = process_count() {
                values.insert("process.count".into(), Value::I64(count));
            }
        }
        let ram = wants("mem.") && limits.mem.is_none();
        let swap = wants("swap.");
        if ram || swap {
            let mut kind = MemoryRefreshKind::nothing();
            if ram {
                kind = kind.with_ram();
            }
            if swap {
                kind = kind.with_swap();
            }
            self.sys.refresh_memory_specifics(kind);
        }
        let mut capacity = |prefix: &str, total: u64, used: Option<u64>| {
            if total > 0 {
                values.insert(format!("{prefix}.total"), Value::I64(total as i64));
                if let Some(n) = used {
                    values.insert(format!("{prefix}.used"), Value::I64(n as i64));
                    values.insert(
                        format!("{prefix}.usage"),
                        Value::F64(100. * n as f64 / total as f64),
                    );
                }
            }
        };
        let (total, used) = limits
            .mem
            .unwrap_or((self.sys.total_memory(), Some(self.sys.used_memory())));
        capacity("mem", total, used);
        capacity("swap", self.sys.total_swap(), Some(self.sys.used_swap()));
        let mut counters = vec![];
        if wants("disk.") {
            let mut kind = DiskRefreshKind::nothing();
            for p in points.iter().filter(|p| p.address.starts_with("disk.")) {
                kind = if p.address.ends_with("_bps") {
                    kind.with_io_usage()
                } else {
                    kind.with_storage()
                };
            }
            for d in &Disks::new_with_refreshed_list_specifics(kind) {
                let k = format!("disk.{}", d.mount_point().display());
                capacity(
                    &k,
                    d.total_space(),
                    d.total_space().checked_sub(d.available_space()),
                );
                counters.push((format!("{k}.read_bps"), d.usage().total_read_bytes));
                counters.push((format!("{k}.write_bps"), d.usage().total_written_bytes));
            }
        }
        if wants("net.") {
            for (k, n) in &Networks::new_with_refreshed_list() {
                counters.push((format!("net.{k}.rx_bps"), n.total_received()));
                counters.push((format!("net.{k}.tx_bps"), n.total_transmitted()));
            }
        }
        for (k, n) in counters {
            if points.iter().any(|p| p.address == k) {
                if let Some(v) = self.rate(&k, n as f64) {
                    values.insert(k, Value::F64(v));
                }
            }
        }
        if wants("temp.") {
            for (k, v) in sensors() {
                if v.is_finite() {
                    values.insert(format!("temp.{k}"), Value::F64(v));
                }
            }
        }
        SampleBatch {
            samples: points
                .into_iter()
                .map(|p| {
                    sample(
                        p.handle,
                        values
                            .get(&p.address)
                            .cloned()
                            .ok_or(Quality::INVALID_VALUE),
                        None,
                    )
                })
                .collect(),
        }
    }
}
#[derive(Default)]
struct Service(Mutex<HashMap<String, Arc<Mutex<Monitor>>>>);
const ROOT: &str = "/sys/fs/cgroup";
#[tonic::async_trait]
impl Backend for Service {
    fn validate(p: &PointRef) -> anyhow::Result<()> {
        ensure!(
            POINTS.iter().any(|pattern| match pattern.split_once('*') {
                None => p.address == *pattern,
                Some((a, b)) => p
                    .address
                    .strip_prefix(a)
                    .and_then(|s| s.strip_suffix(b))
                    .is_some_and(
                        |s| !s.is_empty() && (a != "cpu.core." || s.parse::<usize>().is_ok())
                    ),
            }),
            "unknown host metric"
        );
        Ok(())
    }
    async fn open(&self, id: String, _: Json) -> Result<(), Status> {
        self.0.lock().await.insert(id, Default::default());
        Ok(())
    }
    async fn close(&self, id: String) -> bool {
        self.0.lock().await.remove(&id).is_some()
    }
    async fn diagnostic(&self) -> String {
        tokio::task::spawn_blocking(|| Limits::read(Path::new(ROOT)).source().into())
            .await
            .unwrap_or_default()
    }
    async fn read(&self, r: ReadBatchRequest) -> Result<SampleBatch, Status> {
        let m = self
            .0
            .lock()
            .await
            .get(&r.device_id)
            .cloned()
            .ok_or_else(|| invalid("unknown device"))?;
        tokio::task::spawn_blocking(move || {
            m.blocking_lock()
                .collect(r.points, Limits::read(Path::new(ROOT)), || {
                    Components::new_with_refreshed_list()
                        .iter()
                        .filter_map(|c| Some((c.label().to_owned(), c.temperature()?.into())))
                        .collect()
                })
        })
        .await
        .map_err(invalid)
    }
}
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    fn collect(m: &mut Monitor, l: Limits, names: &[&str]) -> Vec<Sample> {
        m.collect(
            names
                .iter()
                .map(|s| PointRef {
                    address: s.to_string(),
                    ..Default::default()
                })
                .collect(),
            l,
            Vec::new,
        )
        .samples
        .into_iter()
        .map(|v| v.try_into().unwrap())
        .collect()
    }
    #[test]
    fn ac_m8_15_count_skips_unrequested_metrics() {
        let mut monitor = Monitor::default();
        assert!(process_count().is_some_and(|count| count > 0));
        collect(&mut monitor, Limits::default(), &["process.count"]);
        assert!(monitor.sys.processes().is_empty());
        assert!(monitor.sys.cpus().is_empty());
        assert_eq!(monitor.sys.total_memory(), 0);
    }

    #[test]
    fn ac_m8_12_cgroups() {
        for version in [1, 2] {
            let root = tempfile::tempdir().unwrap();
            let write =
                |file: &str, text: &str| std::fs::write(root.path().join(file), text).unwrap();
            if version == 1 {
                write("cpu.cfs_quota_us", "50000");
                write("cpu.cfs_period_us", "100000");
                write("cpuacct.usage", "2000000000");
                write("memory.limit_in_bytes", "536870912");
                write("memory.usage_in_bytes", "1048576")
            } else {
                write("cpu.max", "50000 100000");
                write("cpu.stat", "usage_usec 2000000\n");
                write("memory.max", "536870912");
                write("memory.current", "1048576")
            }
            let mut monitor = Monitor::default();
            let limits = || Limits::read(root.path());
            let values = collect(
                &mut monitor,
                limits(),
                &["host.source", "mem.total", "mem.used", "cpu.usage"],
            );
            assert_eq!(values[0].value, Value::Str(format!("cgroup-v{version}")));
            assert_eq!(values[1].value, Value::I64(536870912));
            assert_eq!(values[2].value, Value::I64(1048576));
            assert!(values[3].quality.is_bad());
            monitor.previous.insert(
                "cpu.usage".into(),
                (Instant::now() - std::time::Duration::from_secs(10), 1.),
            );
            let v = collect(&mut monitor, limits(), &["cpu.usage"]);
            assert!(matches!(v[0].value,Value::F64(x)if (x-20.).abs()<1.));
        }
    }
    #[test]
    fn ac_m8_13_no_sensor() {
        let s = collect(
            &mut Monitor::default(),
            Limits::default(),
            &["temp.test", "uptime", "mem.total"],
        );
        assert!(s[0].quality.is_bad());
        assert!(s[1..].iter().all(|v| v.quality.is_good()));
    }
}
