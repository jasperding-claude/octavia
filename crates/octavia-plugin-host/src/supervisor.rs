use crate::{event, simple, Event, InstalledPlugin, Kind, Runtime, Severity};
use octavia_sdk::{
    proto::{common::Empty, driver::driver_client::DriverClient},
    sidecar::connect_channel,
};
use std::{
    collections::VecDeque,
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use sysinfo::{Pid, ProcessesToUpdate, System};
use tokio::{
    process::{Child, Command},
    sync::{mpsc, watch},
    time::{sleep, timeout, Instant},
};
use tonic::transport::Channel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Starting,
    Ready,
    Backoff,
    Failed,
    Stopped,
}
#[derive(Debug, Clone)]
pub struct SidecarMetrics {
    pub instance: String,
    pub pid: u32,
    pub rss_bytes: u64,
    /// Windows private committed bytes. None on Linux and other platforms
    /// where virtual memory is not a measure of private commitment.
    pub private_bytes: Option<u64>,
    pub cpu_percent: f32,
    pub restarts: u64,
}
#[derive(Clone, Debug)]
pub struct SupervisorConfig {
    pub dotnet_heap_bytes: Option<u64>,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
    pub healthy: Duration,
    pub window: Duration,
    pub max_restarts: usize,
    pub sample_interval: Duration,
}
impl Default for SupervisorConfig {
    fn default() -> Self {
        Self {
            dotnet_heap_bytes: None,
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(30),
            healthy: Duration::from_secs(60),
            window: Duration::from_secs(600),
            max_restarts: 10,
            sample_interval: Duration::from_secs(5),
        }
    }
}

/// Nonblocking event destination for supervised plugins.
pub trait EventPublisher: Send + Sync + 'static {
    fn publish(&self, event: Event);
}
impl EventPublisher for mpsc::UnboundedSender<Event> {
    fn publish(&self, event: Event) {
        let _ = self.send(event);
    }
}

pub struct SidecarSupervisor {
    dotnet_heap_bytes: Option<u64>,
    control: mpsc::UnboundedSender<()>,
    state: watch::Receiver<State>,
    connection: watch::Receiver<Option<(u32, Channel)>>,
    metrics: watch::Receiver<Option<SidecarMetrics>>,
}
struct Worker {
    plugin: InstalledPlugin,
    instance: String,
    path: PathBuf,
    config: SupervisorConfig,
    events: Box<dyn EventPublisher>,
    state: watch::Sender<State>,
    connection: watch::Sender<Option<(u32, Channel)>>,
    metrics: watch::Sender<Option<SidecarMetrics>>,
}
impl SidecarSupervisor {
    pub async fn start(
        plugin: InstalledPlugin,
        instance: String,
        runtime_dir: &Path,
        config: SupervisorConfig,
        events: impl EventPublisher,
    ) -> io::Result<Self> {
        if !simple(&instance)
            || !matches!(plugin.manifest.runtime, Runtime::Sidecar { .. })
            || config.sample_interval.is_zero()
        {
            return Err(io::Error::other("invalid sidecar configuration"));
        }
        #[cfg(unix)]
        let path = {
            tokio::fs::create_dir_all(runtime_dir).await?;
            let path = runtime_dir.join(format!("{instance}.sock"));
            std::os::unix::net::SocketAddr::from_pathname(&path)?;
            path
        };
        #[cfg(windows)]
        let path = {
            let _ = runtime_dir;
            PathBuf::from(format!(
                r"\\.\pipe\octavia-{}-{instance}",
                uuid::Uuid::new_v4()
            ))
        };
        let (tx, control) = mpsc::unbounded_channel();
        let (state, rx) = watch::channel(State::Starting);
        let (connection, conn) = watch::channel(None);
        let (metrics, samples) = watch::channel(None);
        let dotnet_heap_bytes = config.dotnet_heap_bytes;
        tokio::spawn(
            Worker {
                plugin,
                instance,
                path,
                config,
                events: Box::new(events),
                state,
                connection,
                metrics,
            }
            .run(control),
        );
        Ok(Self {
            dotnet_heap_bytes,
            control: tx,
            state: rx,
            connection: conn,
            metrics: samples,
        })
    }
    pub fn state(&self) -> watch::Receiver<State> {
        self.state.clone()
    }
    pub fn channel(&self) -> Option<Channel> {
        self.connection.borrow().as_ref().map(|v| v.1.clone())
    }
    pub fn dotnet_heap_bytes(&self) -> Option<u64> {
        self.dotnet_heap_bytes
    }
    pub fn pid(&self) -> Option<u32> {
        self.connection.borrow().as_ref().map(|v| v.0)
    }
    pub fn metrics(&self) -> Vec<SidecarMetrics> {
        self.metrics.borrow().iter().cloned().collect()
    }
    pub fn restart(&self) -> Result<(), mpsc::error::SendError<()>> {
        self.control.send(())
    }
    pub async fn stop(mut self) {
        drop(self.control);
        let _ = self.state.wait_for(|s| *s == State::Stopped).await;
    }
}

impl Worker {
    fn transition(&self, state: State, reason: Option<String>) {
        self.state.send_replace(state);
        let severity = match state {
            State::Backoff => Severity::Warning,
            State::Failed => Severity::Major,
            _ => Severity::Info,
        };
        self.events.publish(event(
            self.instance.clone(),
            severity,
            serde_json::json!({"state":format!("{state:?}"),"reason":reason}),
        ));
    }
    async fn run(self, mut control: mpsc::UnboundedReceiver<()>) {
        let mut crashes = VecDeque::new();
        let mut delay = self.config.initial_backoff;
        let mut restarts = 0;
        loop {
            self.transition(State::Starting, None);
            let mut ready = None;
            let result = match spawn(
                &self.plugin.entry,
                &self.path,
                self.config.dotnet_heap_bytes,
            ) {
                Ok((mut child, _ownership)) => {
                    let child_pid = child.id().unwrap_or_default();
                    let outcome = tokio::select! {
                        cmd = control.recv() => Ok(cmd),
                        status = child.wait() => Err(format!("process exited: {status:?}")),
                        err = self.monitor(child_pid, &mut ready, restarts) => Err(err),
                    };
                    if child.id().is_some() {
                        terminate(&mut child).await;
                    }
                    // A killed Kestrel process leaves its socket behind. Reap it
                    // before rebinding the same supervisor-owned endpoint.
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::FileTypeExt;
                        if tokio::fs::symlink_metadata(&self.path)
                            .await
                            .is_ok_and(|m| m.file_type().is_socket())
                        {
                            let _ = tokio::fs::remove_file(&self.path).await;
                        }
                    }
                    outcome
                }
                Err(e) => Err(e.to_string()),
            };
            self.connection.send_replace(None);
            self.metrics.send_replace(None);
            let manual = match result {
                Ok(cmd) => cmd,
                Err(reason) => {
                    let now = Instant::now();
                    if ready.is_some_and(|t| now.duration_since(t) >= self.config.healthy) {
                        delay = self.config.initial_backoff;
                    }
                    crashes.retain(|t| now.duration_since(*t) < self.config.window);
                    crashes.push_back(now);
                    if crashes.len() > self.config.max_restarts {
                        self.transition(State::Failed, Some(reason));
                        control.recv().await
                    } else {
                        self.transition(State::Backoff, Some(reason));
                        tokio::select! {
                            cmd = control.recv() => cmd,
                            _ = sleep(delay) => {
                                delay = delay.saturating_mul(2).min(self.config.max_backoff);
                                restarts += 1;
                                continue
                            }
                        }
                    }
                }
            };
            if manual.is_none() {
                break;
            }
            crashes.clear();
            delay = self.config.initial_backoff;
            restarts += 1;
        }
        #[cfg(unix)]
        let _ = tokio::fs::remove_file(&self.path).await;
        self.transition(State::Stopped, None);
    }
}

#[derive(Debug, thiserror::Error)]
enum HandshakeError {
    #[error("Describe failed: {0}")]
    Describe(#[from] tonic::Status),
    #[error("missing plugin info")]
    Missing,
    #[error("unsupported service")]
    Unsupported,
    #[error("Describe mismatch")]
    Mismatch,
}

async fn handshake(plugin: &InstalledPlugin, path: &Path) -> Result<Channel, HandshakeError> {
    let channel = loop {
        if let Ok(c) = connect_channel(path).await {
            break c;
        }
        sleep(Duration::from_millis(20)).await;
    };
    let info = match plugin.manifest.kind {
        Kind::Driver => DriverClient::new(channel.clone())
            .describe(Empty {})
            .await?
            .into_inner()
            .plugin
            .ok_or(HandshakeError::Missing)?,
        Kind::Storage => {
            octavia_sdk::proto::storage::storage_client::StorageClient::new(channel.clone())
                .describe(Empty {})
                .await?
                .into_inner()
        }
        Kind::Sink => octavia_sdk::proto::sink::sink_client::SinkClient::new(channel.clone())
            .describe(Empty {})
            .await?
            .into_inner(),
        _ => return Err(HandshakeError::Unsupported),
    };
    let m = &plugin.manifest;
    if info.id != m.id
        || info.version != m.version.to_string()
        || !info.sdk_version.parse().is_ok_and(|v| m.sdk.matches(&v))
    {
        return Err(HandshakeError::Mismatch);
    }
    Ok(channel)
}
impl Worker {
    async fn monitor(&self, pid: u32, ready: &mut Option<Instant>, restarts: u64) -> String {
        let channel =
            match timeout(Duration::from_secs(10), handshake(&self.plugin, &self.path)).await {
                Ok(Ok(c)) => c,
                Ok(Err(e)) => return e.to_string(),
                Err(_) => return "handshake timeout".into(),
            };
        *ready = Some(Instant::now());
        self.connection.send_replace(Some((pid, channel)));
        self.transition(State::Ready, None);
        let mut system = System::new();
        loop {
            let sample = tokio::task::spawn_blocking(move || {
                let id = Pid::from_u32(pid);
                system.refresh_processes(ProcessesToUpdate::Some(&[id]), true);
                let values = system.process(id).map(|p| {
                    // sysinfo 0.37 on Windows reads PROCESS_MEMORY_COUNTERS_EX
                    // via GetProcessMemoryInfo and stores PrivateUsage here.
                    #[cfg(windows)]
                    let private_bytes = Some(p.virtual_memory());
                    #[cfg(not(windows))]
                    let private_bytes = None;
                    (p.memory(), private_bytes, p.cpu_usage())
                });
                (system, values)
            })
            .await;
            let Ok((updated, values)) = sample else {
                return "metrics worker failed".into();
            };
            system = updated;
            if let Some((rss_bytes, private_bytes, cpu_percent)) = values {
                self.metrics.send_replace(Some(SidecarMetrics {
                    instance: self.instance.clone(),
                    pid,
                    rss_bytes,
                    private_bytes,
                    cpu_percent,
                    restarts,
                }));
            }
            sleep(self.config.sample_interval).await;
        }
    }
}

async fn terminate(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        use nix::{
            sys::signal::{kill, Signal},
            unistd::Pid,
        };
        let _ = kill(Pid::from_raw(pid as i32), Signal::SIGTERM);
        if matches!(
            timeout(Duration::from_secs(5), child.wait()).await,
            Ok(Ok(_))
        ) {
            return;
        }
    }
    let _ = child.kill().await;
}
#[cfg(unix)]
type Ownership = ();
#[cfg(windows)]
type Ownership = std::os::windows::io::OwnedHandle;

fn spawn(entry: &Path, path: &Path, heap: Option<u64>) -> io::Result<(Child, Ownership)> {
    let mut command = Command::new(entry);
    if let Some(bytes) = heap {
        command.env("DOTNET_GCHeapHardLimit", format!("{bytes:X}"));
    }
    command.arg("--listen").arg(path).kill_on_drop(true);
    #[cfg(target_os = "linux")]
    {
        let parent = std::process::id();
        #[allow(unsafe_code)]
        // SAFETY: only async-signal-safe kernel calls before exec. Check for
        // parent death in the interval between fork and setting PDEATHSIG.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() as u32 != parent {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
    }
    let child = command.spawn()?;
    #[cfg(windows)]
    let job = assign_job(&child)?;
    #[cfg(windows)]
    {
        Ok((child, job))
    }
    #[cfg(unix)]
    Ok((child, ()))
}

#[cfg(windows)]
fn assign_job(child: &Child) -> io::Result<Ownership> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::System::JobObjects::*;
    let process = child
        .raw_handle()
        .ok_or_else(|| io::Error::other("missing process handle"))?;
    #[allow(unsafe_code)]
    // SAFETY: the job is uniquely owned immediately after creation, the
    // child handle is borrowed for this call, and the buffer matches the class.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let owner = Ownership::from_raw_handle(job);
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&info) as u32,
        ) == 0
            || AssignProcessToJobObject(job, process) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(owner)
    }
}
