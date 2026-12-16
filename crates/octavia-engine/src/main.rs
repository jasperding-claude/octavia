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
    Run {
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
    },
}
fn default_dir() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into()))
            .join("Octavia")
    } else {
        "/var/lib/octavia".into()
    }
}
async fn signal() -> Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate())?;
        tokio::select! {r=tokio::signal::ctrl_c()=>r?,_=term.recv()=>{}}
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}
#[tokio::main]
async fn main() -> Result<()> {
    let Args::Run {
        data_dir,
        plugins_dir,
        listen,
        tls_cert,
        tls_key,
        tls_auto,
        dev_mode,
    } = Args::parse();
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
    let mut paths = vec![plugins_dir.unwrap_or_else(|| data_dir.join("plugins"))];
    let adjacent = std::env::current_exe()?.with_file_name("plugins");
    if adjacent != paths[0] && fs::try_exists(&adjacent).await? {
        paths.push(adjacent)
    }
    let engine = Engine::start(data_dir, paths, dev_mode).await?;
    let service = router(engine.clone(), remote).into_make_service();
    let handle = axum_server::Handle::new();
    let stop = handle.clone();
    tokio::spawn(async move {
        let _ = signal().await;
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
