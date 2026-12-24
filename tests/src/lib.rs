//! Shared binary discovery for cross-process integration tests.
use serde_json::Value;
use std::{path::PathBuf, sync::OnceLock};

#[allow(clippy::unwrap_used)]
fn build_bin_dir(args: &[&str]) -> PathBuf {
    let result = std::process::Command::new(env!("CARGO"))
        .args([
            "build",
            "--workspace",
            "--message-format=json-render-diagnostics",
        ])
        .args(args)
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
}

/// Build the same optimized binaries as xtask package for RSS measurements.
#[allow(clippy::unwrap_used)]
pub async fn release_bin_dir() -> PathBuf {
    tokio::task::spawn_blocking(|| build_bin_dir(&["--release", "--target", "host-tuple"]))
        .await
        .unwrap()
}

#[allow(clippy::unwrap_used)]
pub async fn bin(name: &str) -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    let root = tokio::task::spawn_blocking(|| {
        ROOT.get_or_init(|| {
            // Examples activate dev-dependencies like the workspace test build.
            let mut args = vec![
                "--bins",
                "--examples",
                "--features",
                "octavia-core/test-hooks",
            ];
            if !cfg!(debug_assertions) {
                args.push("--release");
            }
            build_bin_dir(&args)
        })
    })
    .await
    .unwrap();
    root.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}
