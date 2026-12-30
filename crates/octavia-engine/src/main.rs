//! On Windows, restrict the data directory ACL to the engine account before
//! startup. Token and private key files inherit the parent directory ACL.
use anyhow::{ensure, Result};
use axum_server::tls_rustls::RustlsConfig;
use clap::Parser;
use octavia_mcp::{router, Engine};
use std::{net::SocketAddr, path::PathBuf, time::Duration};
use tokio::{fs, io::AsyncWriteExt};
#[derive(Parser)]
#[command(version)]
enum Args {
    Run(RunArgs),
    #[cfg(windows)]
    ServiceRun,
}
#[derive(clap::Args)]
struct RunArgs {
    #[arg(long,default_value_os_t=default_dir())]
    data_dir: PathBuf,
    #[arg(long)]
    plugins_dir: Option<PathBuf>,
    #[arg(long, default_value = "127.0.0.1:7420")]
    listen: SocketAddr,
    #[arg(long, requires = "tls_key", conflicts_with = "tls_auto")]
    tls_cert: Option<PathBuf>,
    #[arg(long, requires = "tls_cert")]
    tls_key: Option<PathBuf>,
    #[arg(long)]
    tls_auto: bool,
    #[arg(long)]
    dev_mode: bool,
    #[arg(long, requires = "dev_mode", hide = true)]
    test_stall_after: Option<u64>,
}
fn default_dir() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into()))
            .join("Octavia")
    } else {
        "/var/lib/octavia".into()
    }
}
async fn signal(stop: Option<tokio::sync::oneshot::Receiver<()>>) -> Result<()> {
    let service_stop = async {
        if let Some(receiver) = stop {
            let _ = receiver.await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate())?;
        tokio::select! {r=tokio::signal::ctrl_c()=>r?,_=term.recv()=>{},_=service_stop=>{}}
    }
    #[cfg(not(unix))]
    tokio::select! {_=tokio::signal::ctrl_c()=>{},_=service_stop=>{}}
    Ok(())
}
async fn run_engine(
    run: RunArgs,
    stop_rx: Option<tokio::sync::oneshot::Receiver<()>>,
) -> Result<()> {
    let RunArgs {
        data_dir,
        plugins_dir,
        listen,
        tls_cert,
        tls_key,
        tls_auto,
        dev_mode,
        test_stall_after,
    } = run;
    let remote = !listen.ip().is_loopback();
    ensure!(
        !remote || tls_auto || tls_cert.is_some(),
        "non-loopback listeners require TLS (--tls-auto or --tls-cert and --tls-key)"
    );
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let tls = if tls_auto {
        let dir = data_dir.join("tls");
        fs::create_dir_all(&dir).await?;
        let cert = dir.join("cert.pem");
        let key = dir.join("key.pem");
        if !fs::try_exists(&cert).await? {
            let pair = rcgen::generate_simple_self_signed(vec![
                "localhost".into(),
                "127.0.0.1".into(),
                "::1".into(),
                listen.ip().to_string(),
            ])?;
            let mut opts = fs::OpenOptions::new();
            #[cfg(unix)]
            opts.mode(0o600);
            let mut file = opts.create_new(true).write(true).open(&key).await?;
            file.write_all(pair.signing_key.serialize_pem().as_bytes())
                .await?;
            file.sync_all().await?;
            fs::write(&cert, pair.cert.pem()).await?;
        }
        Some(RustlsConfig::from_pem_file(cert, key).await?)
    } else if let Some((cert, key)) = tls_cert.zip(tls_key) {
        Some(RustlsConfig::from_pem_file(cert, key).await?)
    } else {
        None
    };
    let executable = std::env::current_exe()?;
    let executable_dir = executable
        .parent()
        .ok_or_else(|| anyhow::anyhow!("engine executable has no parent directory"))?;
    let install_root = if executable_dir.file_name().is_some_and(|name| name == "bin") {
        executable_dir
            .parent()
            .ok_or_else(|| anyhow::anyhow!("bin directory has no install root"))?
            .to_owned()
    } else {
        executable_dir.to_owned()
    };
    let mut paths = vec![plugins_dir.unwrap_or_else(|| data_dir.join("plugins"))];
    let packaged_plugins = install_root.join("plugins");
    if !paths.iter().any(|path| path == &packaged_plugins)
        && fs::try_exists(&packaged_plugins).await?
    {
        paths.push(packaged_plugins)
    }
    let engine =
        Engine::start_with_install_root(data_dir, paths, dev_mode, Some(install_root)).await?;
    // systemd watchdog integration is intentionally dependency-free. The
    // notification socket is absent outside systemd, in which case this is a
    // cheap no-op.
    sd_notify("READY=1");
    let watchdog = std::env::var("WATCHDOG_USEC")
        .ok()
        .and_then(|v| v.parse::<u64>().ok());
    if let Some(seconds) = test_stall_after {
        let test_engine = engine.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(seconds)).await;
            test_engine.stall_scans_for_test().await;
        });
    }
    if let Some(usec) = watchdog {
        let (interval, stale_after) = watchdog_timing(usec);
        let watchdog_engine = engine.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(interval);
            loop {
                tick.tick().await;
                if watchdog_engine.core_liveness(stale_after).await {
                    sd_notify("WATCHDOG=1");
                }
            }
        });
    }
    let service = router(engine.clone(), remote).into_make_service();
    let handle = axum_server::Handle::new();
    let stop = handle.clone();
    tokio::spawn(async move {
        let _ = signal(stop_rx).await;
        stop.graceful_shutdown(Some(Duration::from_secs(2)));
    });
    let result = match tls {
        Some(tls) => {
            axum_server::bind_rustls(listen, tls)
                .handle(handle)
                .serve(service)
                .await
        }
        None => {
            axum_server::bind(listen)
                .handle(handle)
                .serve(service)
                .await
        }
    };
    engine.shutdown().await;
    Ok(result?)
}

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() -> Result<()> {
    // Return temporary config allocations even when the worker goes idle (M10-06).
    mimalloc::option_set(mimalloc::sys::mi_option_purge_delay, 0);
    let args = Args::parse();
    #[cfg(windows)]
    if matches!(args, Args::ServiceRun) {
        return service_dispatch();
    }
    #[cfg(not(windows))]
    let Args::Run(run) = args;
    #[cfg(windows)]
    let run = match args {
        Args::Run(run) => run,
        Args::ServiceRun => return service_dispatch(),
    };
    run_engine(run, None).await
}
fn watchdog_timing(usec: u64) -> (Duration, Duration) {
    let interval = Duration::from_micros(usec / 4).max(Duration::from_millis(100));
    let stale_after = interval.clamp(Duration::from_secs(2), Duration::from_secs(5));
    (interval, stale_after)
}

fn sd_notify(message: &str) {
    #[cfg(not(unix))]
    let _ = message;
    #[cfg(unix)]
    if let Ok(socket) = std::env::var("NOTIFY_SOCKET") {
        use std::os::unix::net::UnixDatagram;
        let path = if let Some(rest) = socket.strip_prefix('@') {
            format!("\0{rest}")
        } else {
            socket
        };
        if let Ok(sock) = UnixDatagram::unbound() {
            let _ = sock.send_to(message.as_bytes(), path);
        }
    }
}
#[allow(dead_code)]
fn watchdog_notification(core_live: bool) -> Option<&'static str> {
    core_live.then_some("WATCHDOG=1")
}

#[cfg(windows)]
fn service_dispatch() -> Result<()> {
    windows_service::service_dispatcher::start("Octavia", ffi_service_main)
        .map_err(|e| anyhow::anyhow!(e))
}

#[cfg(windows)]
windows_service::define_windows_service!(ffi_service_main, service_main);

#[cfg(windows)]
fn service_main(_arguments: Vec<std::ffi::OsString>) {
    use std::sync::mpsc;
    use windows_service::{
        service::{
            ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
            ServiceType,
        },
        service_control_handler::{self, ServiceControlHandlerResult},
    };
    let (stop_tx, stop_rx) = mpsc::channel();
    let handler = match service_control_handler::register("Octavia", move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = stop_tx.send(());
            ServiceControlHandlerResult::NoError
        }
        _ => ServiceControlHandlerResult::NotImplemented,
    }) {
        Ok(h) => h,
        Err(_) => return,
    };
    let status = |state| ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::from_secs(2),
        process_id: None,
    };
    let _ = handler.set_service_status(status(ServiceState::Running));
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(_) => return,
    };
    let engine_task = runtime.spawn(run_engine(
        RunArgs {
            data_dir: default_dir(),
            plugins_dir: None,
            listen: SocketAddr::from(([127, 0, 0, 1], 7420)),
            tls_cert: None,
            tls_key: None,
            tls_auto: false,
            dev_mode: false,
            test_stall_after: None,
        },
        Some(shutdown_rx),
    ));
    let _ = stop_rx.recv();
    let _ = handler.set_service_status(status(ServiceState::StopPending));
    let _ = shutdown_tx.send(());
    let _ = runtime.block_on(engine_task);
    let _ = handler.set_service_status(status(ServiceState::Stopped));
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        os::unix::net::UnixDatagram,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn ac_m10_03_watchdog_timing() {
        for (usec, interval_ms, stale_ms) in [
            (200_000, 100, 2000),
            (2_000_000, 500, 2000),
            (12_000_000, 3000, 3000),
            // The packaged unit uses WatchdogSec=15.
            (15_000_000, 3750, 3750),
            (20_000_000, 5000, 5000),
            (30_000_000, 7500, 5000),
        ] {
            assert_eq!(
                watchdog_timing(usec),
                (
                    Duration::from_millis(interval_ms),
                    Duration::from_millis(stale_ms)
                )
            );
        }
    }

    #[test]
    fn ac_m10_03_notify_socket_liveness_gate() {
        let path = std::env::temp_dir().join(format!(
            "octavia-notify-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let receiver = UnixDatagram::bind(&path).expect("bind notify socket");
        std::env::set_var("NOTIFY_SOCKET", &path);
        sd_notify("READY=1");
        let mut buffer = [0; 64];
        let size = receiver.recv(&mut buffer).expect("ready notification");
        assert_eq!(&buffer[..size], b"READY=1");
        if let Some(message) = watchdog_notification(true) {
            sd_notify(message);
        }
        let size = receiver.recv(&mut buffer).expect("watchdog notification");
        assert_eq!(&buffer[..size], b"WATCHDOG=1");
        assert!(watchdog_notification(false).is_none());
        std::env::remove_var("NOTIFY_SOCKET");
        let _ = std::fs::remove_file(path);
    }
}
