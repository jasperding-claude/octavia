use octavia_sdk::{
    proto::{common::Empty, driver::driver_client::DriverClient},
    sidecar::connect_channel,
};
use tokio::{
    process::Command,
    time::{sleep, timeout, Duration},
};

#[tokio::test]
async fn ac_m0_04_null_driver_describe() -> anyhow::Result<()> {
    // Cargo doesn't set CARGO_BIN_EXE for examples. Ask Cargo for its artifact
    // path so targeted test runs, custom target directories and .exe all work.
    let output = Command::new(env!("CARGO"))
        .args([
            "build",
            "-p",
            "octavia-sdk",
            "--example",
            "null_driver",
            "--message-format=json-render-diagnostics",
        ])
        .stderr(std::process::Stdio::inherit())
        .output()
        .await?;
    assert!(output.status.success());
    let exe = String::from_utf8(output.stdout)?
        .lines()
        .find_map(|line| {
            let artifact: serde_json::Value = serde_json::from_str(line).ok()?;
            if artifact["target"]["name"] != "null_driver" {
                return None;
            }
            artifact["executable"].as_str().map(str::to_owned)
        })
        .unwrap();
    #[cfg(unix)]
    let temp = tempfile::tempdir()?;
    #[cfg(unix)]
    let path = temp.path().join("driver.sock");
    #[cfg(windows)]
    let path = format!(r"\\.\pipe\octavia-{}", uuid::Uuid::new_v4());
    let mut child = Command::new(exe)
        .arg("--listen")
        .arg(&path)
        .kill_on_drop(true)
        .spawn()?;
    let channel = timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(channel) = connect_channel(&path).await {
                break channel;
            }
            assert!(child.try_wait().unwrap().is_none());
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await?;
    let plugin = timeout(
        Duration::from_secs(5),
        DriverClient::new(channel).describe(Empty {}),
    )
    .await??
    .into_inner()
    .plugin
    .unwrap();
    assert_eq!(plugin.id, "octavia.driver.null");
    assert_eq!(plugin.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(plugin.sdk_version, env!("CARGO_PKG_VERSION"));
    child.kill().await?;
    Ok(())
}
