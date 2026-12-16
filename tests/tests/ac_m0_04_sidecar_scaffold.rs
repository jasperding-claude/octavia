//! 验收用例 M0-04：用 sidecar 脚手架写的空驱动能被启动、监听本机套接字、响应 `Describe`。

#![cfg(unix)]

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use octavia_sdk::SDK_VERSION;
use octavia_sdk::proto::common::v1::{Empty, HealthStatus, PluginKind};
use octavia_sdk::proto::driver::v1::driver_client::DriverClient;
use octavia_sdk::sidecar;

/// 测试结束时（含失败）杀掉子进程。
struct Sidecar(Child);

impl Drop for Sidecar {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(socket: &Path) -> Sidecar {
    let child = Command::new(env!("CARGO_BIN_EXE_empty-driver"))
        .arg("--listen")
        .arg(socket)
        .stdin(Stdio::null())
        .spawn()
        .expect("启动空驱动");
    Sidecar(child)
}

/// 和插件宿主一样：等待套接字可连接，超时 10 秒（设计 6.2）。
async fn wait_for_socket(socket: &Path) -> tonic::transport::Channel {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if socket.exists()
            && let Ok(ch) = sidecar::connect(socket).await
        {
            return ch;
        }
        assert!(Instant::now() < deadline, "10 秒内套接字不可连接");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn ac_m0_04_empty_driver_listens_and_describes() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("empty.sock");
    let mut proc = start(&socket);

    let mut client = DriverClient::new(wait_for_socket(&socket).await);
    let info = client.describe(Empty {}).await.unwrap().into_inner();
    let plugin = info.plugin.expect("Describe 应带插件信息");
    assert_eq!(plugin.id, "octavia.driver.empty");
    assert_eq!(plugin.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(plugin.sdk_version, SDK_VERSION);
    assert_eq!(plugin.kind, i32::from(PluginKind::Driver));

    let health = client.health(Empty {}).await.unwrap().into_inner();
    assert_eq!(health.status, i32::from(HealthStatus::Serving));

    // 没实现的方法返回 unimplemented，而不是让进程崩溃。
    let err = client
        .close_session(octavia_sdk::proto::driver::v1::DeviceRef {
            device_id: "d1".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), tonic::Code::Unimplemented);
    assert!(proc.0.try_wait().unwrap().is_none(), "空驱动不应退出");
}

#[tokio::test]
async fn ac_m0_04_sigterm_exits_cleanly_and_removes_socket() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("empty.sock");
    let mut proc = start(&socket);
    drop(wait_for_socket(&socket).await);

    let status = Command::new("kill")
        .args(["-TERM", &proc.0.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());

    let deadline = Instant::now() + Duration::from_secs(5);
    let exit = loop {
        if let Some(s) = proc.0.try_wait().unwrap() {
            break s;
        }
        assert!(Instant::now() < deadline, "5 秒内未退出");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(exit.success(), "收到 SIGTERM 应正常退出：{exit}");
    assert!(!socket.exists(), "退出后应删除套接字文件");
}

#[tokio::test]
async fn ac_m0_04_replaces_stale_socket_left_by_a_crash() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("empty.sock");
    // 模拟上一个进程崩溃留下的套接字文件。
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    assert!(socket.exists());

    let _proc = start(&socket);
    let mut client = DriverClient::new(wait_for_socket(&socket).await);
    assert!(client.describe(Empty {}).await.is_ok());
}
