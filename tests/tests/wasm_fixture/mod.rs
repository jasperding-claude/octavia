use octavia_plugin_host::PluginCatalog;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};
pub fn build() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../processors");
        assert!(Command::new(env!("CARGO"))
            .current_dir(&root)
            .args([
                "build",
                "--workspace",
                "--release",
                "--target",
                "wasm32-wasip2",
                "--target-dir",
                "target"
            ])
            .status()
            .unwrap()
            .success());
        root
    })
}
pub fn install(root: &Path, name: &str, module: &str, version: &str) -> PathBuf {
    let dir = root.join(format!("octavia.processor.{name}/{version}"));
    fs::create_dir_all(&dir).unwrap();
    let manifest = fs::read_to_string(build().join(name).join("plugin.json")).unwrap();
    fs::write(
        dir.join("plugin.json"),
        manifest.replace("\"0.1.0\"", &format!("\"{version}\"")),
    )
    .unwrap();
    let file = |s: &str| format!("{}.wasm", s.replace('-', "_"));
    fs::copy(
        build()
            .join("target/wasm32-wasip2/release")
            .join(file(module)),
        dir.join(file(name)),
    )
    .unwrap();
    dir
}
pub async fn simulator(names: &'static [&'static str]) -> (tempfile::TempDir, PluginCatalog) {
    tokio::task::spawn_blocking(move || {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("plugins");
        for name in names {
            install(&root, name, name, "0.1.0");
        }
        let driver = root.join("octavia.driver.simulator/0.1.0");
        fs::create_dir_all(&driver).unwrap();
        fs::write(
            driver.join("plugin.json"),
            include_str!("../../../drivers/simulator/plugin/plugin.json"),
        )
        .unwrap();
        let output = Command::new(env!("CARGO"))
            .args([
                "build",
                "-p",
                "octavia-driver-simulator",
                "--message-format=json-render-diagnostics",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let bin = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find_map(|v| v["executable"].as_str().map(PathBuf::from))
            .unwrap();
        fs::copy(&bin, driver.join(bin.file_name().unwrap())).unwrap();
        (tmp, PluginCatalog::scan_with_dev_mode(root, true))
    })
    .await
    .unwrap()
}
