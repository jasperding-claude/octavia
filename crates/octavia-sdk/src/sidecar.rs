//! sidecar 脚手架（设计文档 6.2、第 7 节）。
//!
//! 一个驱动 sidecar 的 `main` 只需要：
//!
//! ```no_run
//! use octavia_sdk::proto::driver::v1::driver_server::Driver;
//!
//! // MyDriver 实现生成的 Driver trait。
//! fn main_for<D: Driver>(my_driver: D) -> std::process::ExitCode {
//!     octavia_sdk::sidecar::run_driver(my_driver)
//! }
//! ```
//!
//! 脚手架负责：解析宿主传入的参数（`--listen <路径>`）、初始化日志（JSON 写到 stderr，
//! 级别由环境变量 `OCTAVIA_LOG` 控制，默认 `info`）、在本机套接字上提供 gRPC 服务，
//! 收到 SIGINT / SIGTERM 后退出并删除套接字文件。
//!
//! 本机套接字目前只支持 Unix 域套接字（Linux、macOS）。Windows 命名管道随 M2 插件宿主实现。

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use tonic::transport::server::Router;
use tonic::transport::{Channel, Endpoint, Server};

use crate::SDK_VERSION;
use crate::proto::common::v1::{PluginInfo, PluginKind};
use crate::proto::driver::v1::driver_server::{Driver, DriverServer};
use crate::proto::sink::v1::sink_server::{Sink, SinkServer};
use crate::proto::storage::v1::storage_server::{Storage, StorageServer};

/// 宿主启动 sidecar 时传入的参数。
#[derive(Debug, Clone, Parser)]
#[command(about = "Octavia sidecar 插件")]
pub struct SidecarArgs {
    /// 监听的本机套接字路径，由插件宿主创建目录并传入。
    #[arg(long)]
    pub listen: PathBuf,
}

/// 脚手架错误。
#[derive(Debug, thiserror::Error)]
pub enum SidecarError {
    #[error("套接字 {path}：{source}")]
    Socket {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("路径 {0} 已存在且不是套接字，拒绝覆盖")]
    PathOccupied(PathBuf),
    #[error("gRPC 服务：{0}")]
    Transport(#[from] tonic::transport::Error),
    #[error("运行时：{0}")]
    Runtime(#[source] std::io::Error),
    #[error("当前平台还不支持本机套接字（Windows 命名管道在 M2 实现）")]
    Unsupported,
}

/// 生成 `Describe` 里的插件信息，`language` 为 `rust`，`sdk_version` 为本 SDK 的契约版本。
pub fn plugin_info(
    kind: PluginKind,
    id: impl Into<String>,
    version: impl Into<String>,
    params_schema: impl Into<String>,
) -> PluginInfo {
    PluginInfo {
        id: id.into(),
        version: version.into(),
        sdk_version: SDK_VERSION.to_owned(),
        language: "rust".to_owned(),
        kind: kind.into(),
        params_schema: params_schema.into(),
    }
}

/// 初始化日志：JSON 写到 stderr，由宿主收集。重复调用无副作用。
pub fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_env("OCTAVIA_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    // 已有全局订阅者（例如测试里）时忽略错误。
    let _ = tracing_subscriber::fmt()
        .json()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

/// 驱动 sidecar 的完整入口：解析参数、初始化日志、提供服务直到收到退出信号。
pub fn run_driver<D: Driver>(driver: D) -> ExitCode {
    run(|args| async move { serve_driver(driver, &args.listen, shutdown_signal()).await })
}

/// 存储 sidecar 的完整入口。
pub fn run_storage<S: Storage>(storage: S) -> ExitCode {
    run(|args| async move { serve_storage(storage, &args.listen, shutdown_signal()).await })
}

/// 输出 sidecar 的完整入口。
pub fn run_sink<S: Sink>(sink: S) -> ExitCode {
    run(|args| async move { serve_sink(sink, &args.listen, shutdown_signal()).await })
}

fn run<F, Fut>(serve: F) -> ExitCode
where
    F: FnOnce(SidecarArgs) -> Fut,
    Fut: Future<Output = Result<(), SidecarError>>,
{
    let args = SidecarArgs::parse();
    init_tracing();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            tracing::error!(error = %SidecarError::Runtime(e), "无法创建运行时");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(serve(args)) {
        Ok(()) => {
            tracing::info!("sidecar 已退出");
            ExitCode::SUCCESS
        }
        Err(e) => {
            tracing::error!(error = %e, "sidecar 异常退出");
            ExitCode::FAILURE
        }
    }
}

/// 在 `listen` 上提供驱动服务，直到 `shutdown` 完成。
pub async fn serve_driver<D: Driver>(
    driver: D,
    listen: &Path,
    shutdown: impl Future<Output = ()>,
) -> Result<(), SidecarError> {
    serve_router(
        Server::builder().add_service(DriverServer::new(driver)),
        listen,
        shutdown,
    )
    .await
}

/// 在 `listen` 上提供存储服务，直到 `shutdown` 完成。
pub async fn serve_storage<S: Storage>(
    storage: S,
    listen: &Path,
    shutdown: impl Future<Output = ()>,
) -> Result<(), SidecarError> {
    serve_router(
        Server::builder().add_service(StorageServer::new(storage)),
        listen,
        shutdown,
    )
    .await
}

/// 在 `listen` 上提供输出服务，直到 `shutdown` 完成。
pub async fn serve_sink<S: Sink>(
    sink: S,
    listen: &Path,
    shutdown: impl Future<Output = ()>,
) -> Result<(), SidecarError> {
    serve_router(
        Server::builder().add_service(SinkServer::new(sink)),
        listen,
        shutdown,
    )
    .await
}

#[cfg(unix)]
async fn serve_router(
    router: Router,
    listen: &Path,
    shutdown: impl Future<Output = ()>,
) -> Result<(), SidecarError> {
    use std::os::unix::fs::FileTypeExt;
    use tokio::net::UnixListener;
    use tokio_stream::wrappers::UnixListenerStream;

    let socket_err = |source| SidecarError::Socket {
        path: listen.to_owned(),
        source,
    };

    // 上一次崩溃可能留下套接字文件；只删除套接字，别的文件不碰。
    match std::fs::symlink_metadata(listen) {
        Ok(meta) if meta.file_type().is_socket() => {
            std::fs::remove_file(listen).map_err(socket_err)?;
        }
        Ok(_) => return Err(SidecarError::PathOccupied(listen.to_owned())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(socket_err(e)),
    }

    let listener = UnixListener::bind(listen).map_err(socket_err)?;
    tracing::info!(listen = %listen.display(), "sidecar 开始监听");
    let result = router
        .serve_with_incoming_shutdown(UnixListenerStream::new(listener), shutdown)
        .await;
    if let Err(e) = std::fs::remove_file(listen) {
        tracing::warn!(error = %e, "删除套接字文件失败");
    }
    result.map_err(SidecarError::from)
}

#[cfg(not(unix))]
async fn serve_router(
    _router: Router,
    _listen: &Path,
    _shutdown: impl Future<Output = ()>,
) -> Result<(), SidecarError> {
    Err(SidecarError::Unsupported)
}

/// 连接到监听在本机套接字上的 sidecar，返回可以交给任意生成客户端的通道。
/// 插件宿主和集成测试使用。
#[cfg(unix)]
pub async fn connect(path: impl Into<PathBuf>) -> Result<Channel, SidecarError> {
    use hyper_util::rt::TokioIo;
    use tokio::net::UnixStream;

    let path = path.into();
    // URI 只用于满足 HTTP/2 的要求，实际连接走下面的连接器。
    let channel = Endpoint::from_static("http://octavia.sidecar")
        .connect_with_connector(tower::service_fn(move |_| {
            let path = path.clone();
            async move { UnixStream::connect(path).await.map(TokioIo::new) }
        }))
        .await?;
    Ok(channel)
}

/// 当前平台还不支持本机套接字。
#[cfg(not(unix))]
pub async fn connect(_path: impl Into<PathBuf>) -> Result<Channel, SidecarError> {
    Err(SidecarError::Unsupported)
}

/// 等待 SIGINT 或 SIGTERM（非 Unix 平台只等 Ctrl-C）。
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "无法监听 SIGTERM，只响应 SIGINT");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    tracing::info!("收到退出信号");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_require_listen_path() {
        let args = SidecarArgs::try_parse_from(["drv", "--listen", "/tmp/x.sock"]).unwrap();
        assert_eq!(args.listen, PathBuf::from("/tmp/x.sock"));
        assert!(SidecarArgs::try_parse_from(["drv"]).is_err());
    }

    #[test]
    fn plugin_info_carries_sdk_version() {
        let info = plugin_info(PluginKind::Driver, "octavia.driver.x", "1.2.3", "{}");
        assert_eq!(info.sdk_version, SDK_VERSION);
        assert_eq!(info.language, "rust");
        assert_eq!(info.kind, i32::from(PluginKind::Driver));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn refuses_to_overwrite_a_regular_file() {
        use crate::proto::common::v1::{Empty, HealthReply, OpenReply};
        use crate::proto::sink::v1::{PublishReply, PublishRequest, SinkInfo};
        use tonic::{Request, Response, Status};

        struct NoSink;
        #[tonic::async_trait]
        impl Sink for NoSink {
            async fn describe(&self, _: Request<Empty>) -> Result<Response<SinkInfo>, Status> {
                Err(Status::unimplemented(""))
            }
            async fn open(
                &self,
                _: Request<crate::proto::sink::v1::OpenRequest>,
            ) -> Result<Response<OpenReply>, Status> {
                Err(Status::unimplemented(""))
            }
            async fn publish(
                &self,
                _: Request<PublishRequest>,
            ) -> Result<Response<PublishReply>, Status> {
                Err(Status::unimplemented(""))
            }
            async fn health(&self, _: Request<Empty>) -> Result<Response<HealthReply>, Status> {
                Err(Status::unimplemented(""))
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain-file");
        std::fs::write(&path, b"keep me").unwrap();
        let err = serve_sink(NoSink, &path, async {}).await.unwrap_err();
        assert!(matches!(err, SidecarError::PathOccupied(_)));
        assert_eq!(std::fs::read(&path).unwrap(), b"keep me");
    }
}
