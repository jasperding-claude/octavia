#![allow(clippy::unwrap_used)]
use base64::{engine::general_purpose::STANDARD, Engine};
use ed25519_dalek::SigningKey;
use octavia_plugin_host::*;
use octavia_sdk::{Event, EventKind, Severity};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    sync::mpsc,
    time::{sleep, timeout},
};

const ID: &str = "octavia.driver.null";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const WAIT: Duration = Duration::from_secs(30);

struct Fixture {
    root: TempDir,
    key: SigningKey,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let key = SigningKey::from_bytes(&rand::random());
        fs::create_dir(root.path().join("trust")).unwrap();
        fs::write(
            root.path().join("trust/test.pub"),
            format!("test {}", STANDARD.encode(key.verifying_key().as_bytes())),
        )
        .unwrap();
        Self { root, key }
    }
    fn plugins(&self) -> PathBuf {
        self.root.path().join("plugins")
    }
    fn install(&self, v: &str, real: bool) -> PathBuf {
        let dir = self.plugins().join(ID).join(v);
        fs::create_dir_all(&dir).unwrap();
        let bin = dir.join(format!("driver{}", std::env::consts::EXE_SUFFIX));
        if real {
            fs::copy(example(), bin).unwrap();
        } else {
            fs::write(bin, "dummy").unwrap();
        }
        fs::write(dir.join("plugin.json"),serde_json::json!({"id":ID,"version":v,"kind":"driver","sdk":"^0.1","runtime":"sidecar","entry":{"exec":"driver"},"platforms":[platform()],"edition":"community"}).to_string()).unwrap();
        sign_plugin_dir(&dir, "test", &self.key).unwrap();
        dir
    }
}
fn example() -> &'static str {
    static EXE: OnceLock<String> = OnceLock::new();
    EXE.get_or_init(|| build_artifact("octavia-sdk", "--example", "null_driver"))
}
/// 本测试不在插件所在的包里，`CARGO_BIN_EXE_*` 不可用，改为让 Cargo 构建并给出产物路径。
fn build_artifact(package: &str, kind: &str, name: &str) -> String {
    let out = std::process::Command::new(env!("CARGO"))
        .args([
            "build",
            "-p",
            package,
            kind,
            name,
            "--message-format=json-render-diagnostics",
        ])
        .stderr(std::process::Stdio::inherit())
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .find_map(|s| {
            let a: serde_json::Value = serde_json::from_str(s).ok()?;
            if a["target"]["name"] == name {
                a["executable"].as_str().map(String::from)
            } else {
                None
            }
        })
        .unwrap()
}
#[test]
fn ac_m2_01_resolution() {
    let f = Fixture::new();
    for v in ["1.0.0", "1.2.0", "2.0.0"] {
        f.install(v, false);
    }
    let c = PluginCatalog::scan(f.plugins());
    assert_eq!(
        c.resolve_ref(&format!("{ID}@1.x").parse().unwrap())
            .unwrap()
            .manifest
            .version
            .to_string(),
        "1.2.0"
    );
}
#[test]
fn ac_m2_02_verification() {
    let f = Fixture::new();
    let dir = f.install(VERSION, false);
    let rejected = || {
        let c = PluginCatalog::scan(f.plugins());
        assert!(c.plugins.is_empty());
        assert_eq!(c.events.len(), 1);
        let e = &c.events[0];
        assert_eq!(
            (e.kind, e.severity),
            (EventKind::PluginState, Severity::Warning)
        );
        assert!(e.payload["reason"].is_string());
    };
    let extra = dir.join("data");
    fs::write(&extra, "x").unwrap();
    rejected();
    sign_plugin_dir(&dir, "test", &f.key).unwrap();
    fs::write(&extra, "y").unwrap();
    rejected();
    fs::remove_file(extra).unwrap();
    rejected();
    sign_plugin_dir(&dir, "unknown", &f.key).unwrap();
    rejected();
    sign_plugin_dir(&dir, "test", &SigningKey::from_bytes(&rand::random())).unwrap();
    rejected();
    let path = dir.join("plugin.json");
    fs::write(
        &path,
        fs::read_to_string(&path).unwrap().replace("^0.1", ">99"),
    )
    .unwrap();
    sign_plugin_dir(&dir, "test", &f.key).unwrap();
    rejected();
    assert!(PluginCatalog::scan_with_dev_mode(f.plugins(), true)
        .plugins
        .is_empty());
}
#[test]
fn ac_m2_03_dev_mode() {
    let f = Fixture::new();
    let dir = f.install(VERSION, false);
    fs::remove_file(dir.join("plugin.sig")).unwrap();
    let c = PluginCatalog::scan_with_dev_mode(f.plugins(), true);
    assert!(c.dev_mode());
    assert_eq!(c.plugins.len(), 1);
    let path = dir.join("plugin.json");
    fs::write(
        &path,
        fs::read_to_string(&path)
            .unwrap()
            .replace(&platform(), "other"),
    )
    .unwrap();
    assert!(PluginCatalog::scan_with_dev_mode(f.plugins(), true)
        .plugins
        .is_empty());
}

async fn fixture() -> Fixture {
    tokio::task::spawn_blocking(|| {
        let f = Fixture::new();
        f.install(VERSION, true);
        f
    })
    .await
    .unwrap()
}
async fn start(root: &Path) -> (SidecarSupervisor, mpsc::UnboundedReceiver<Event>) {
    let dir = root.join("plugins");
    let plugin =
        tokio::task::spawn_blocking(move || PluginCatalog::scan(dir).plugins.pop().unwrap())
            .await
            .unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let s = SidecarSupervisor::start(
        plugin,
        "null".into(),
        root,
        SupervisorConfig {
            initial_backoff: Duration::from_millis(20),
            max_backoff: Duration::from_millis(80),
            sample_interval: Duration::from_millis(100),
            ..Default::default()
        },
        tx,
    )
    .await
    .unwrap();
    wait(&s, State::Ready).await;
    assert!(s.channel().is_some());
    (s, rx)
}
async fn wait(s: &SidecarSupervisor, wanted: State) {
    timeout(WAIT, s.state().wait_for(|v| *v == wanted))
        .await
        .unwrap()
        .unwrap();
}
#[tokio::test]
async fn ac_m2_04_restart_backoff() {
    let f = fixture().await;
    let (s, mut events) = start(f.root.path()).await;
    for i in 0..11 {
        let pid = s.pid().unwrap();
        #[cfg(unix)]
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid as i32),
            nix::sys::signal::Signal::SIGKILL,
        )
        .unwrap();
        #[cfg(windows)]
        assert!(tokio::process::Command::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .status()
            .await
            .unwrap()
            .success());
        let killed = std::time::Instant::now();
        if i == 10 {
            wait(&s, State::Failed).await;
        } else {
            timeout(WAIT, async {
                while s.pid().is_none_or(|p| p == pid) {
                    sleep(Duration::from_millis(10)).await
                }
            })
            .await
            .unwrap();
        }
        if i == 0 {
            assert!(killed.elapsed() <= Duration::from_secs(1));
        }
    }
    assert!(s.channel().is_none());
    timeout(WAIT, async {
        let mut count = 0;
        loop {
            match events.recv().await.unwrap().payload["state"].as_str() {
                Some("Backoff") => count += 1,
                Some("Failed") => break,
                _ => (),
            }
        }
        assert_eq!(count, 10);
    })
    .await
    .unwrap();
    s.restart().unwrap();
    wait(&s, State::Ready).await;
    let state = s.state();
    s.stop().await;
    assert_eq!(*state.borrow(), State::Stopped);
}
#[tokio::test]
async fn ownership_helper() {
    if let Some(root) = std::env::var_os("M2_HELPER") {
        let root = PathBuf::from(root);
        let (s, _) = start(&root).await;
        tokio::fs::write(root.join("pid"), s.pid().unwrap().to_string())
            .await
            .unwrap();
        std::future::pending::<()>().await;
    }
}
#[tokio::test]
async fn ac_m2_05_parent_death() {
    let f = fixture().await;
    let mut helper = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "ownership_helper"])
        .env("M2_HELPER", f.root.path())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let pid = timeout(Duration::from_secs(90), async {
        loop {
            assert!(helper.try_wait().unwrap().is_none());
            if let Ok(s) = tokio::fs::read_to_string(f.root.path().join("pid")).await {
                if let Ok(pid) = s.parse::<u32>() {
                    break pid;
                }
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    helper.kill().await.unwrap();
    timeout(Duration::from_secs(5), async {
        loop {
            let gone = tokio::task::spawn_blocking(move || {
                use sysinfo::*;
                let mut sys = System::new();
                let pid = Pid::from_u32(pid);
                sys.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
                sys.process(pid)
                    .is_none_or(|p| p.status() == ProcessStatus::Zombie)
            })
            .await
            .unwrap();
            if gone {
                break;
            }
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn ac_m2_06_no_tcp() {
    let f = fixture().await;
    let (s, _) = start(f.root.path()).await;
    let pid = s.pid().unwrap();
    tokio::task::spawn_blocking(move || {
        let sockets = fs::read_dir(format!("/proc/{pid}/fd"))
            .unwrap()
            .filter_map(|f| fs::read_link(f.ok()?.path()).ok())
            .collect::<Vec<_>>();
        assert!(sockets
            .iter()
            .any(|p| p.to_string_lossy().starts_with("socket:")));
        for net in ["tcp", "tcp6"] {
            let table = match fs::read_to_string(format!("/proc/{pid}/net/{net}")) {
                Err(e) if net == "tcp6" && e.kind() == std::io::ErrorKind::NotFound => continue,
                result => result.unwrap(),
            };
            for row in table.lines().skip(1) {
                let fields = row.split_whitespace().collect::<Vec<_>>();
                if fields[3] == "0A" {
                    assert!(!sockets.contains(&PathBuf::from(format!("socket:[{}]", fields[9]))));
                }
            }
        }
    })
    .await
    .unwrap();
    s.stop().await;
}
#[tokio::test]
async fn ac_m2_07_metrics() {
    let f = fixture().await;
    let (s, _) = start(f.root.path()).await;
    timeout(WAIT, async {
        loop {
            if let Some(m) = s.metrics().first() {
                assert_eq!(m.restarts, 0);
                assert!(m.cpu_percent.is_finite());
                assert!(m.rss_bytes > 0);
                #[cfg(target_os = "linux")]
                {
                    let status = tokio::fs::read_to_string(format!("/proc/{}/status", m.pid))
                        .await
                        .unwrap();
                    let rss = status
                        .lines()
                        .find_map(|l| l.strip_prefix("VmRSS:"))
                        .unwrap()
                        .split_whitespace()
                        .next()
                        .unwrap()
                        .parse::<u64>()
                        .unwrap()
                        * 1024;
                    if m.rss_bytes.abs_diff(rss) * 10 < rss {
                        break;
                    }
                }
                #[cfg(not(target_os = "linux"))]
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    s.stop().await;
}

#[test]
fn signing_cli_round_trip() {
    let f = Fixture::new();
    let dir = f.install(VERSION, false);
    fs::remove_file(dir.join("plugin.sig")).unwrap();
    let key = f.root.path().join("private");
    fs::write(&key, format!("test {}", STANDARD.encode(f.key.to_bytes()))).unwrap();
    assert!(std::process::Command::new(build_artifact(
        "octavia-plugin-host",
        "--bin",
        "octavia-plugin-sign"
    ))
    .arg(dir)
    .arg(key)
    .status()
    .unwrap()
    .success());
    assert_eq!(PluginCatalog::scan(f.plugins()).plugins.len(), 1);
}
