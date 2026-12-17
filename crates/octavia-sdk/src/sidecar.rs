use crate::proto::{
    common::PluginInfo,
    driver::{
        driver_server::{Driver, DriverServer},
        DriverInfo,
    },
};
use clap::Parser;
use std::path::{Path, PathBuf};
use tonic::transport::{Channel, Endpoint, Server};

#[derive(Parser)]
pub struct Args {
    #[arg(long)]
    pub listen: PathBuf,
    #[arg(long, default_value = "info")]
    pub log_level: tracing::Level,
}
pub fn init_logging(
    level: tracing::Level,
) -> Result<tracing_appender::non_blocking::WorkerGuard, Box<dyn std::error::Error + Send + Sync>> {
    let (writer, guard) = tracing_appender::non_blocking(std::io::stderr());
    tracing_subscriber::fmt()
        .json()
        .with_max_level(level)
        .with_writer(writer)
        .try_init()?;
    Ok(guard)
}

pub fn driver_info(id: &str, version: &str) -> DriverInfo {
    DriverInfo {
        plugin: Some(PluginInfo {
            id: id.into(),
            version: version.into(),
            sdk_version: env!("CARGO_PKG_VERSION").into(),
            language: "rust".into(),
            kind: "driver".into(),
            params_schema: "{}".into(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub async fn connect_channel(path: impl AsRef<Path>) -> Result<Channel, tonic::transport::Error> {
    let path = path.as_ref().to_owned();
    // HTTP/2 requires an authority. The connector only opens local IPC.
    Endpoint::from_static("http://localhost")
        .connect_with_connector(tower::service_fn(move |_| {
            let path = path.clone();
            async move {
                #[cfg(unix)]
                let io = tokio::net::UnixStream::connect(path).await?;
                #[cfg(windows)]
                let io = tokio::net::windows::named_pipe::ClientOptions::new().open(path)?;
                Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(io))
            }
        }))
        .await
}

#[cfg(unix)]
async fn incoming(path: &Path) -> std::io::Result<tokio_stream::wrappers::UnixListenerStream> {
    use std::os::unix::fs::FileTypeExt;
    use tokio::net::{UnixListener, UnixStream};
    if tokio::fs::symlink_metadata(path)
        .await
        .is_ok_and(|m| m.file_type().is_socket())
    {
        if let Err(err) = UnixStream::connect(path).await {
            if err.kind() == std::io::ErrorKind::ConnectionRefused {
                tokio::fs::remove_file(path).await?;
            }
        }
    }
    Ok(tokio_stream::wrappers::UnixListenerStream::new(
        UnixListener::bind(path)?,
    ))
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::incoming;

pub async fn serve_driver(driver: impl Driver, path: impl AsRef<Path>) -> anyhow::Result<()> {
    serve(
        Server::builder().add_service(DriverServer::new(driver)),
        path.as_ref(),
    )
    .await
}

pub async fn serve_storage(
    storage: impl crate::proto::storage::storage_server::Storage,
    path: impl AsRef<Path>,
) -> anyhow::Result<()> {
    serve(
        Server::builder().add_service(
            crate::proto::storage::storage_server::StorageServer::new(storage)
                .max_decoding_message_size(64 << 20),
        ),
        path.as_ref(),
    )
    .await
}

pub async fn serve_sink(
    sink: impl crate::proto::sink::sink_server::Sink,
    path: impl AsRef<Path>,
) -> anyhow::Result<()> {
    serve(
        Server::builder().add_service(
            crate::proto::sink::sink_server::SinkServer::new(sink)
                .max_decoding_message_size(64 << 20),
        ),
        path.as_ref(),
    )
    .await
}

async fn serve(router: tonic::transport::server::Router, path: &Path) -> anyhow::Result<()> {
    let connections = incoming(path).await?;
    #[cfg(unix)]
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let shutdown = async move {
        #[cfg(unix)]
        tokio::select! {_=term.recv()=>{},_=tokio::signal::ctrl_c()=>{}}
        #[cfg(windows)]
        let _ = tokio::signal::ctrl_c().await;
    };
    tracing::info!(listen=%path.display(),"sidecar listening");
    router
        .serve_with_incoming_shutdown(connections, shutdown)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_m0_04_args() {
        assert!(Args::try_parse_from(["driver"]).is_err());
        let args = Args::try_parse_from(["driver", "--listen", "socket"]).unwrap();
        assert_eq!(args.log_level, tracing::Level::INFO);
        assert_eq!(args.listen, Path::new("socket"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ac_m0_04_stale_socket() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("socket");
        drop(incoming(&path).await.unwrap());
        let _listener = incoming(&path).await.unwrap();
        assert!(incoming(&path).await.is_err());
        let file = temp.path().join("regular");
        tokio::fs::write(&file, "data").await.unwrap();
        assert!(incoming(&file).await.is_err());
        assert_eq!(tokio::fs::read(&file).await.unwrap(), b"data");
    }
}
