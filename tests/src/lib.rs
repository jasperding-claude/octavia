//! Shared binary discovery for cross-process integration tests.
use serde_json::Value;
use std::{path::PathBuf, sync::OnceLock};
#[allow(clippy::unwrap_used)]
pub async fn bin(name: &str) -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    let root = tokio::task::spawn_blocking(|| {
        ROOT.get_or_init(|| {
            let result = std::process::Command::new(env!("CARGO"))
                .args([
                    "build",
                    // Examples activate dev-dependencies like the workspace test build.
                    "--workspace",
                    "--bins",
                    "--examples",
                    "--features",
                    "octavia-core/test-hooks",
                    "--message-format=json-render-diagnostics",
                ])
                .args((!cfg!(debug_assertions)).then_some("--release"))
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            String::from_utf8_lossy(&result.stdout)
                .lines()
                .filter_map(|s| serde_json::from_str::<Value>(s).ok())
                .filter(|v| v["target"]["name"] == "octavia-engine")
                .find_map(|v| v["executable"].as_str().map(PathBuf::from))
                .unwrap()
                .parent()
                .unwrap()
                .into()
        })
    })
    .await
    .unwrap();
    root.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}
