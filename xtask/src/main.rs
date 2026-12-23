use anyhow::{bail, Context, Result};
use base64::Engine;
use clap::{Parser, Subcommand};
mod soak;
use ed25519_dalek::{SigningKey, VerifyingKey};
use octavia_plugin_host::sign_plugin_dir;
use rand::RngCore;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const DRIVERS: &[(&str, &str)] = &[
    ("drivers/simulator", "octavia-driver-simulator"),
    ("drivers/modbus", "octavia-driver-modbus"),
    ("drivers/opcua", "octavia-driver-opcua"),
    ("drivers/mqtt-sub", "octavia-driver-mqtt-sub"),
    ("drivers/host", "octavia-driver-host"),
    ("storage/sqlite", "octavia-storage-sqlite"),
    ("sinks/mqtt", "octavia-sink-mqtt"),
];
const PROCESSORS: &[&str] = &[
    "alarm",
    "deadband",
    "expr",
    "freeze",
    "null-filter",
    "range",
    "round",
    "scale",
    "smooth",
    "spike",
];
#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: CommandKind,
}
#[derive(Subcommand)]
enum CommandKind {
    Package {
        #[arg(long)]
        target: String,
        #[arg(long, default_value = "target/package")]
        out: PathBuf,
    },
    PackageDotnet {
        #[arg(long)]
        rid: String,
        #[arg(long, default_value = "target/package")]
        out: PathBuf,
    },
    Smoke {
        archive: PathBuf,
    },
    /// Exercise volume persistence by recreating a running Docker container.
    DockerTest {
        image: String,
    },
    /// Generate the phase 1 gate soak configuration (10 000 points).
    SoakConfig(soak::SoakArgs),
}
fn main() -> Result<()> {
    match Cli::parse().command {
        CommandKind::Package { target, out } => package(&target, &out),
        CommandKind::PackageDotnet { rid, out } => package_dotnet(&rid, &out),
        CommandKind::Smoke { archive } => smoke(&archive),
        CommandKind::DockerTest { image } => docker_test(&image),
        CommandKind::SoakConfig(args) => soak::write(&args),
    }
}
fn repo_root() -> Result<PathBuf> {
    Ok(std::env::current_dir()?.canonicalize()?)
}
fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
fn exe_suffix(target: &str) -> &'static str {
    if target.contains("windows") {
        ".exe"
    } else {
        ""
    }
}
fn platform(target: &str) -> Result<String> {
    let arch = if target.starts_with("x86_64") {
        "x64"
    } else if target.starts_with("aarch64") {
        "arm64"
    } else {
        bail!("unsupported target architecture: {target}")
    };
    if target.contains("windows") {
        Ok(format!("win-{arch}"))
    } else if target.contains("linux") {
        Ok(format!("linux-{arch}"))
    } else {
        bail!("unsupported target operating system: {target}")
    }
}
fn run(mut command: Command, what: &str) -> Result<()> {
    let status = command
        .status()
        .with_context(|| format!("failed to start {what}"))?;
    if !status.success() {
        bail!("{what} failed with {status}")
    }
    Ok(())
}
fn which(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| {
        std::env::split_paths(&p)
            .any(|d| d.join(name).is_file() || d.join(format!("{name}.exe")).is_file())
    })
}
fn build_target(root: &Path, target: &str) -> Result<()> {
    let cross_linux = target.contains("linux") && !target.starts_with("x86_64-unknown-linux-gnu");
    let tool = if (target.contains("linux-musl") || cross_linux) && which("cargo-zigbuild") {
        "cargo-zigbuild"
    } else {
        "cargo"
    };
    let mut c = Command::new(tool);
    c.current_dir(root)
        .args(["build", "--release", "--target", target]);
    if target.contains("linux-musl") {
        let cc_var = format!("CC_{}", target.replace('-', "_"));
        if std::env::var_os(&cc_var).is_none() {
            if which("musl-gcc") {
                c.env(&cc_var, "musl-gcc");
            } else {
                bail!(
                    "target {target} requires musl-gcc. Install musl-tools or set {cc_var} explicitly"
                )
            }
        }
    }
    run(c, &format!("Rust build for {target}"))
}
fn signing_key(root: &Path) -> Result<(String, SigningKey)> {
    let configured_path = std::env::var_os("OCTAVIA_SIGNING_KEY");
    let uses_development_key = configured_path.is_none();
    let path = configured_path
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target/dev-signing.key"));
    let (id, bytes) = if path.exists() {
        octavia_plugin_host::read_key(&path)
            .with_context(|| format!("read signing key {}", path.display()))?
    } else {
        let mut bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(
            &path,
            format!(
                "dev {}\n",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            ),
        )?;
        ("dev".to_owned(), bytes)
    };
    if uses_development_key {
        eprintln!(
            "warning: using development signing key at {}",
            path.display()
        );
    }
    Ok((id, SigningKey::from_bytes(&bytes)))
}
fn stage_plugin(
    destination: &Path,
    source: &Path,
    entry: &Path,
    target: &str,
    key_id: &str,
    key: &SigningKey,
) -> Result<()> {
    let manifest = source.join("plugin/plugin.json");
    let value: serde_json::Value = serde_json::from_slice(&fs::read(&manifest)?)?;
    let id = value["id"].as_str().context("plugin manifest id")?;
    let ver = value["version"]
        .as_str()
        .context("plugin manifest version")?;
    let dir = destination.join(id).join(ver);
    fs::create_dir_all(&dir)?;
    fs::copy(&manifest, dir.join("plugin.json"))?;
    let name = entry.file_name().context("plugin entry name")?;
    let dest_name = if target.contains("windows") && !name.to_string_lossy().ends_with(".exe") {
        format!("{}.exe", name.to_string_lossy())
    } else {
        name.to_string_lossy().into_owned()
    };
    fs::copy(entry, dir.join(dest_name))?;
    sign_plugin_dir(&dir, key_id, key)?;
    Ok(())
}
fn default_config(target: &str) -> String {
    let disk_address = if target.contains("windows") {
        r"disk.C:\.usage"
    } else {
        "disk./.usage"
    };
    format!(
        "version: 1\nnode:\n  id: octavia\nchannels:\n  - id: machine\n    driver: octavia.driver.host\n    devices:\n      - id: host\n        scanGroups:\n          normal: 5s\n        points:\n          - id: cpu_usage\n            name: CPU usage\n            address: cpu.usage\n            type: float\n            unit: percent\n            scan: normal\n          - id: cpu_load1\n            name: CPU load (1 minute)\n            address: cpu.load1\n            type: float\n            unit: load\n            scan: normal\n          - id: cpu_load5\n            name: CPU load (5 minutes)\n            address: cpu.load5\n            type: float\n            unit: load\n            scan: normal\n          - id: cpu_load15\n            name: CPU load (15 minutes)\n            address: cpu.load15\n            type: float\n            unit: load\n            scan: normal\n          - id: mem_total\n            name: Memory total\n            address: mem.total\n            type: int64\n            unit: bytes\n            scan: normal\n          - id: mem_used\n            name: Memory used\n            address: mem.used\n            type: int64\n            unit: bytes\n            scan: normal\n          - id: mem_usage\n            name: Memory usage\n            address: mem.usage\n            type: float\n            unit: percent\n            scan: normal\n          - id: swap_total\n            name: Swap total\n            address: swap.total\n            type: int64\n            unit: bytes\n            scan: normal\n          - id: swap_used\n            name: Swap used\n            address: swap.used\n            type: int64\n            unit: bytes\n            scan: normal\n          - id: swap_usage\n            name: Swap usage\n            address: swap.usage\n            type: float\n            unit: percent\n            scan: normal\n          - id: uptime\n            name: System uptime\n            address: uptime\n            type: int64\n            unit: seconds\n            scan: normal\n          - id: process_count\n            name: Process count\n            address: process.count\n            type: int64\n            unit: count\n            scan: normal\n          - id: disk_root_usage\n            name: Root filesystem usage\n            address: '{disk_address}'\n            type: float\n            unit: percent\n            scan: normal\nstorage:\n  - id: sqlite\n    plugin: octavia.storage.sqlite\n"
    )
}
fn archive(staging: &Path, output: &Path, windows: bool) -> Result<()> {
    let parent = staging.parent().context("staging parent")?;
    let output = output
        .parent()
        .context("archive parent")?
        .canonicalize()?
        .join(output.file_name().context("archive name")?);
    let name = staging
        .file_name()
        .context("staging name")?
        .to_str()
        .context("staging name")?;
    if windows {
        if which("zip") {
            let mut c = Command::new("zip");
            c.current_dir(parent)
                .args(["-qr", output.to_str().context("archive path")?, name]);
            run(c, "zip archive")
        } else if cfg!(windows) {
            let source = parent.join(name).to_string_lossy().replace('\'', "''");
            let destination = output.to_string_lossy().replace('\'', "''");
            let script = format!(
                "Compress-Archive -Path '{source}' -DestinationPath '{destination}' -Force"
            );
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
            run(c, "PowerShell zip archive")
        } else {
            bail!("zip is required to create Windows archives")
        }
    } else {
        let mut c = Command::new("tar");
        c.args([
            "-czf",
            output.to_str().context("archive path")?,
            "-C",
            parent.to_str().context("staging parent")?,
            name,
        ]);
        run(c, "tar archive")
    }
}
fn validate_archive_layout(staging: &Path, target: &str) -> Result<()> {
    let suffix = exe_suffix(target);
    for path in [
        "config/default.yaml",
        "trust/dev.pub",
        "LICENSE",
        "README.md",
    ] {
        anyhow::ensure!(staging.join(path).is_file(), "archive is missing {path}");
    }
    for binary in ["octavia-engine", "octavia"] {
        let path = format!("bin/{binary}{suffix}");
        anyhow::ensure!(staging.join(&path).is_file(), "archive is missing {path}");
    }
    if target.contains("linux") {
        anyhow::ensure!(
            staging.join("systemd/octavia.service").is_file(),
            "archive is missing systemd/octavia.service"
        );
    }
    let plugins = staging.join("plugins");
    let mut count = 0;
    for id_entry in fs::read_dir(&plugins)? {
        let id_dir = id_entry?.path();
        for version_entry in fs::read_dir(id_dir)? {
            let version_dir = version_entry?.path();
            anyhow::ensure!(
                version_dir.join("plugin.json").is_file()
                    && version_dir.join("plugin.sig").is_file(),
                "plugin is missing manifest or signature: {}",
                version_dir.display()
            );
            anyhow::ensure!(
                fs::read_dir(&version_dir)?.any(|entry| {
                    entry.ok().is_some_and(|entry| {
                        entry.file_name() != "plugin.json" && entry.file_name() != "plugin.sig"
                    })
                }),
                "plugin has no entry: {}",
                version_dir.display()
            );
            count += 1;
        }
    }
    anyhow::ensure!(
        count == DRIVERS.len() + PROCESSORS.len(),
        "archive contains {count} plugins, expected {}",
        DRIVERS.len() + PROCESSORS.len()
    );
    Ok(())
}
fn package(target: &str, out: &Path) -> Result<()> {
    let root = repo_root()?;
    let _ = platform(target)?;
    build_target(&root, target)?;
    let mut c = Command::new("cargo");
    c.current_dir(root.join("processors")).args([
        "build",
        "--release",
        "--target",
        "wasm32-wasip2",
    ]);
    run(c, "Wasm processor build")?;
    let (key_id, key) = signing_key(&root)?;
    let staging = root
        .join("target/package")
        .join(format!("octavia-{}-{target}", version()));
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(staging.join("plugins"))?;
    let release = root.join("target").join(target).join("release");
    let suffix = exe_suffix(target);
    fs::create_dir_all(staging.join("bin"))?;
    for binary in ["octavia-engine", "octavia"] {
        let source = release.join(format!("{binary}{suffix}"));
        if !source.is_file() {
            bail!("requested target did not produce {}", source.display())
        }
        fs::copy(
            source,
            staging.join("bin").join(format!("{binary}{suffix}")),
        )?;
    }
    for (source, binary) in DRIVERS {
        let entry = release.join(format!("{binary}{suffix}"));
        if !entry.is_file() {
            bail!("requested target did not produce {}", entry.display())
        }
        stage_plugin(
            &staging.join("plugins"),
            &root.join(source),
            &entry,
            target,
            &key_id,
            &key,
        )?;
    }
    for name in PROCESSORS {
        let source = root.join("processors").join(name);
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(source.join("plugin.json"))?)?;
        let module = manifest["entry"]["module"]
            .as_str()
            .context("processor module")?;
        let entry = root
            .join("processors/target/wasm32-wasip2/release")
            .join(format!("{}.wasm", name.replace('-', "_")));
        if !entry.is_file() {
            bail!("Wasm processor missing: {}", entry.display())
        }
        let dir = staging
            .join("plugins")
            .join(manifest["id"].as_str().context("processor id")?)
            .join(manifest["version"].as_str().context("processor version")?);
        fs::create_dir_all(&dir)?;
        fs::copy(source.join("plugin.json"), dir.join("plugin.json"))?;
        fs::copy(entry, dir.join(module))?;
        sign_plugin_dir(&dir, &key_id, &key)?;
    }
    fs::create_dir_all(staging.join("config"))?;
    fs::write(staging.join("config/default.yaml"), default_config(target))?;
    if target.contains("linux") {
        fs::create_dir_all(staging.join("systemd"))?;
        fs::write(
            staging.join("systemd/octavia.service"),
            octavia_config::systemd_service_unit(Path::new("/opt/octavia/bin"))
                .map_err(anyhow::Error::msg)?,
        )?;
    }
    fs::create_dir_all(staging.join("trust"))?;
    let public: VerifyingKey = key.verifying_key();
    fs::write(
        staging.join("trust/dev.pub"),
        format!(
            "{key_id} {}\n",
            base64::engine::general_purpose::STANDARD.encode(public.to_bytes())
        ),
    )?;
    fs::write(staging.join("LICENSE"), include_str!("../../LICENSE"))?;
    fs::write(staging.join("README.md"), readme(target))?;
    validate_archive_layout(&staging, target)?;
    fs::create_dir_all(out)?;
    let output = out.join(format!(
        "octavia-{}-{target}.{}",
        version(),
        if target.contains("windows") {
            "zip"
        } else {
            "tar.gz"
        }
    ));
    archive(&staging, &output, target.contains("windows"))?;
    println!("{}", output.display());
    Ok(())
}
fn readme(target: &str) -> String {
    format!("# Octavia\n\nUnpack this archive to `/opt/octavia` on Linux, then install and start the service with `sudo /opt/octavia/bin/octavia service install --install-dir /opt/octavia/bin`. On Windows, unpack to `C:\\Program Files\\Octavia` and run `\"C:\\Program Files\\Octavia\\bin\\octavia.exe\" service install --install-dir \"C:\\Program Files\\Octavia\\bin\"` as Administrator.\n\nOn first start, Octavia creates `/var/lib/octavia` on Linux or `%ProgramData%\\Octavia` on Windows, writes `admin.token` there, and applies the installed `config/default.yaml` as configuration version 1. Existing configuration is preserved. Plugins are loaded from the installed `plugins` directory. Trust keys are loaded from the installed `trust` directory and the data directory's `trust` directory.\n\nThis archive uses a development signing key. Replace the `.pub` file in the installed `trust` directory with an official public key before production use. Target: {target}.\n")
}
fn package_dotnet(rid: &str, out: &Path) -> Result<()> {
    if !which("dotnet") {
        eprintln!("dotnet is not on PATH, skipping .NET host package");
        return Ok(());
    }
    if !matches!(rid, "linux-x64" | "linux-arm64" | "win-x64") {
        bail!("unsupported .NET RID {rid}")
    }
    let root = repo_root()?;
    let (key_id, key) = signing_key(&root)?;
    let staging = root
        .join("target/package")
        .join(format!("octavia-dotnet-host-{}-{rid}", version()));
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    let plugin_dir = staging
        .join("plugins/octavia.driver.dotnet")
        .join(version());
    fs::create_dir_all(&plugin_dir)?;
    let mut c = Command::new("dotnet");
    c.current_dir(&root)
        .args([
            "publish",
            "dotnet/DriverHost",
            "-c",
            "Release",
            "-r",
            rid,
            "--self-contained",
            "false",
            "-p:PublishReadyToRun=true",
            "-o",
        ])
        .arg(&plugin_dir);
    run(c, "dotnet publish")?;
    fs::copy(
        root.join("dotnet/DriverHost/plugin/plugin.json"),
        plugin_dir.join("plugin.json"),
    )?;
    sign_plugin_dir(&plugin_dir, &key_id, &key)?;
    fs::write(staging.join("README.md"), "# Octavia .NET driver host\n\nThis framework-dependent ReadyToRun plugin requires the .NET 10 ASP.NET Core runtime.\n")?;
    fs::create_dir_all(out)?;
    let ext = if rid.starts_with("win-") {
        "zip"
    } else {
        "tar.gz"
    };
    let output = out.join(format!("octavia-dotnet-host-{}-{rid}.{ext}", version()));
    archive(&staging, &output, ext == "zip")?;
    println!("{}", output.display());
    Ok(())
}
fn unpack(archive: &Path, dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let is_zip = archive.extension().is_some_and(|e| e == "zip");
    let c = if is_zip && cfg!(windows) {
        let archive_path = archive.to_string_lossy().replace('\'', "''");
        let directory = dir.to_string_lossy().replace('\'', "''");
        let script = format!(
            "Expand-Archive -LiteralPath '{archive_path}' -DestinationPath '{directory}' -Force"
        );
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        c
    } else if is_zip {
        let mut c = Command::new("unzip");
        c.args([
            "-q",
            archive.to_str().context("archive")?,
            "-d",
            dir.to_str().context("directory")?,
        ]);
        c
    } else {
        let mut c = Command::new("tar");
        c.args([
            "-xzf",
            archive.to_str().context("archive")?,
            "-C",
            dir.to_str().context("directory")?,
        ]);
        c
    };
    run(c, "archive unpack")?;
    Ok(fs::read_dir(dir)?
        .next()
        .context("archive is empty")??
        .path())
}
fn cli_call(cli: &Path, data: &Path, token: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(cli)
        .args([
            "--data-dir",
            data.to_str().context("data path")?,
            "--token",
            token,
            "--json",
        ])
        .args(args)
        .output()?;
    if !output.status.success() {
        bail!(
            "octavia {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        )
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}
fn smoke(archive: &Path) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = unpack(archive, temp.path())?;
    let data = temp.path().join("data");
    let engine = root.join("bin").join(if cfg!(windows) {
        "octavia-engine.exe"
    } else {
        "octavia-engine"
    });
    let cli = root.join("bin").join(if cfg!(windows) {
        "octavia.exe"
    } else {
        "octavia"
    });
    let mut child = Command::new(&engine)
        .args(["run", "--data-dir"])
        .arg(&data)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let token = wait_token(&data, &mut child)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut devices = String::new();
    while Instant::now() < deadline {
        if let Ok(status) = cli_call(&cli, &data, &token, &["status"]) {
            let status: serde_json::Value = serde_json::from_str(&status)?;
            anyhow::ensure!(
                status["engine"].is_object() && status["stats"].is_object(),
                "status is not healthy: {status}"
            );
            devices = cli_call(&cli, &data, &token, &["device", "list"]).unwrap_or_default();
            if devices.contains("host") && devices.contains("Online") {
                break;
            }
        }
        thread::sleep(Duration::from_millis(500));
    }
    anyhow::ensure!(
        devices.contains("host") && devices.contains("Online"),
        "host device did not become Online: {devices}"
    );
    let config = cli_call(&cli, &data, &token, &["config", "get"])?;
    let config_json: serde_json::Value = serde_json::from_str(&config)?;
    anyhow::ensure!(
        config_json["version"] == 1
            && config_json["doc"]["version"] == 1
            && config_json["doc"]["node"]["id"] == "octavia"
            && config_json["doc"]["channels"][0]["devices"][0]["points"]
                .as_array()
                .is_some_and(|points| points.iter().any(|p| p["address"] == "cpu.usage")),
        "packaged default configuration was not applied as version 1: {config}"
    );
    let point = cli_call(&cli, &data, &token, &["point", "read", "cpu_usage"])?;
    let point_json: serde_json::Value = serde_json::from_str(&point)?;
    let sample = &point_json["cpu_usage"];
    let quality_bits = sample["quality"]
        .as_u64()
        .context("CPU point has no numeric quality")?;
    let quality = octavia_sdk::Quality::try_from(octavia_sdk::proto::common::Quality {
        bits: quality_bits as u32,
    })
    .context("CPU point has an invalid quality code")?;
    anyhow::ensure!(
        sample["value"].is_number() && quality.is_good(),
        "CPU point was not Good: {point}"
    );
    let plugins = cli_call(&cli, &data, &token, &["plugin", "list"])?;
    let plugins_json: serde_json::Value = serde_json::from_str(&plugins)?;
    let installed = plugins_json["installed"]
        .as_array()
        .context("plugin list has no installed array")?;
    // Sidecar crate names map to manifest IDs with the octavia.driver/storage/sink
    // namespaces. Read the manifests so this assertion follows the package input.
    let mut expected_ids = Vec::new();
    for entry in fs::read_dir(root.join("plugins"))? {
        let id_dir = entry?.path();
        for version_dir in fs::read_dir(id_dir)? {
            let manifest: serde_json::Value =
                serde_json::from_slice(&fs::read(version_dir?.path().join("plugin.json"))?)?;
            expected_ids.push(manifest["id"].as_str().context("plugin id")?.to_owned());
        }
    }
    anyhow::ensure!(
        installed.len() == expected_ids.len()
            && installed.len() == 17
            && expected_ids
                .iter()
                .all(|id| { installed.iter().any(|p| p["id"].as_str() == Some(id)) }),
        "packaged plugins missing or rejected: {plugins}"
    );
    terminate(&mut child)?;
    println!("smoke passed: status healthy, host Online, cpu_usage Good, config version 1 from packaged default, 17 signed plugins discovered, clean shutdown");
    Ok(())
}

struct DockerTestCleanup {
    container: String,
    volume: String,
}

impl Drop for DockerTestCleanup {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.container])
            .status();
        let _ = Command::new("docker")
            .args(["volume", "rm", "-f", &self.volume])
            .status();
    }
}

fn docker_output(args: &[&str], what: &str) -> Result<String> {
    let output = Command::new("docker")
        .args(args)
        .output()
        .with_context(|| format!("failed to start docker {what}"))?;
    if !output.status.success() {
        bail!(
            "docker {what} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn docker_exec(container: &str, args: &[&str]) -> Result<String> {
    let mut command = Command::new("docker");
    command.args(["exec", container]).args(args);
    let output = command.output().context("run docker exec")?;
    if !output.status.success() {
        bail!(
            "docker exec {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn wait_docker_healthy(container: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(90);
    while Instant::now() < deadline {
        let status = docker_output(
            &["inspect", "--format", "{{.State.Health.Status}}", container],
            "health check",
        )
        .unwrap_or_default();
        if status == "healthy" {
            return Ok(());
        }
        if status == "unhealthy" {
            bail!("Docker container {container} became unhealthy")
        }
        thread::sleep(Duration::from_secs(1));
    }
    bail!("timed out waiting for Docker container {container} to become healthy")
}

fn docker_cli(container: &str, args: &[&str]) -> Result<String> {
    let mut command = vec![
        "/opt/octavia/bin/octavia",
        "--data-dir",
        "/var/lib/octavia",
        "--url",
        "https://127.0.0.1:7420/mcp",
        "--insecure",
        "--json",
    ];
    command.extend_from_slice(args);
    docker_exec(container, &command)
}

fn docker_test(image: &str) -> Result<()> {
    anyhow::ensure!(which("docker"), "docker is required for xtask docker-test");
    let suffix = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .context("system clock is before Unix epoch")?
            .as_nanos()
    );
    let container = format!("octavia-m10-04-{suffix}");
    let volume = format!("octavia-m10-04-data-{suffix}");
    let cleanup = DockerTestCleanup {
        container: container.clone(),
        volume: volume.clone(),
    };
    docker_output(&["volume", "create", &volume], "volume create")?;
    docker_output(
        &[
            "run",
            "-d",
            "--name",
            &container,
            "-v",
            &format!("{volume}:/var/lib/octavia"),
            image,
        ],
        "container start",
    )?;
    wait_docker_healthy(&container)?;

    let temp = tempfile::tempdir()?;
    let config_path = temp.path().join("simulator.yaml");
    fs::write(
        &config_path,
        r#"version: 1
node:
  id: docker-m10-04
channels:
  - id: simulator
    driver: octavia.driver.simulator
    devices:
      - id: persistence
        scanGroups:
          fast: 200ms
        points:
          - id: persistence_value
            name: Persistence value
            address: const(v=42)
            type: float
            unit: count
            scan: fast
storage:
  - id: sqlite
    plugin: octavia.storage.sqlite
"#,
    )?;
    docker_output(
        &[
            "cp",
            config_path
                .to_str()
                .context("temporary configuration path")?,
            &format!("{container}:/tmp/m10-04.yaml"),
        ],
        "copy configuration",
    )?;
    docker_cli(
        &container,
        &["config", "apply", "--file", "/tmp/m10-04.yaml"],
    )?;

    let config: serde_json::Value =
        serde_json::from_str(&docker_cli(&container, &["config", "get"])?)?;
    let version = config["version"]
        .as_u64()
        .context("config version is missing")?;
    anyhow::ensure!(
        version >= 2,
        "simulator configuration was not applied: {config}"
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut history = serde_json::Value::Null;
    while Instant::now() < deadline {
        if let Ok(result) = docker_cli(
            &container,
            &[
                "history",
                "persistence_value",
                "--from",
                "-10s",
                "--to",
                "now",
            ],
        ) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&result) {
                if value.as_array().is_some_and(|rows| !rows.is_empty()) {
                    history = value;
                    break;
                }
            }
        }
        thread::sleep(Duration::from_secs(1));
    }
    anyhow::ensure!(
        history.as_array().is_some_and(|rows| !rows.is_empty()),
        "no history was stored before restart"
    );
    let recorded_sample = history
        .as_array()
        .and_then(|rows| rows.first())
        .cloned()
        .context("history query returned no first sample")?;

    docker_output(&["rm", "-f", &container], "first container removal")?;
    docker_output(
        &[
            "run",
            "-d",
            "--name",
            &container,
            "-v",
            &format!("{volume}:/var/lib/octavia"),
            image,
        ],
        "second container start",
    )?;
    wait_docker_healthy(&container)?;
    let restored: serde_json::Value =
        serde_json::from_str(&docker_cli(&container, &["config", "get"])?)?;
    anyhow::ensure!(
        restored["version"].as_u64() == Some(version),
        "config version changed across restart: {restored}"
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut restored_history = serde_json::Value::Null;
    while Instant::now() < deadline {
        if let Ok(result) = docker_cli(
            &container,
            &[
                "history",
                "persistence_value",
                "--from",
                "-1h",
                "--to",
                "now",
            ],
        ) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&result) {
                if value.as_array().is_some_and(|rows| !rows.is_empty()) {
                    restored_history = value;
                    break;
                }
            }
        }
        thread::sleep(Duration::from_secs(1));
    }
    anyhow::ensure!(
        restored_history
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "history was lost across restart"
    );
    anyhow::ensure!(
        restored_history
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row == &recorded_sample)),
        "the recorded history sample was not queryable after restart"
    );
    drop(cleanup);
    println!("M10-04 passed: config version {version} and simulator history survived container recreation");
    Ok(())
}
fn wait_token(data: &Path, child: &mut Child) -> Result<String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let token = data.join("admin.token");
    while Instant::now() < deadline {
        if token.is_file() {
            return Ok(fs::read_to_string(token)?.trim().to_owned());
        }
        if child.try_wait()?.is_some() {
            bail!("engine exited before creating admin.token")
        }
        thread::sleep(Duration::from_millis(100));
    }
    bail!("timed out waiting for engine")
}
fn terminate(child: &mut Child) -> Result<()> {
    #[cfg(unix)]
    {
        let status = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()?;
        if !status.success() {
            bail!("failed to stop engine")
        }
    }
    #[cfg(windows)]
    {
        child.kill()?;
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    child.kill()?;
    bail!("engine did not exit within 10 seconds")
}
#[cfg(test)]
mod tests {
    use super::*;
    use octavia_config::ConfigDocument;
    #[test]
    fn default_config_is_valid() -> Result<()> {
        let doc: ConfigDocument =
            serde_norway::from_str(&default_config("x86_64-unknown-linux-gnu"))?;
        struct DefaultCatalog;
        impl octavia_config::PluginCatalog for DefaultCatalog {
            fn params_schema(
                &self,
                _id: &str,
                _req: &semver::VersionReq,
            ) -> Option<serde_json::Value> {
                Some(serde_json::json!({}))
            }
            fn validate_address(
                &self,
                driver: &str,
                address: &str,
                data_type: &str,
            ) -> std::result::Result<(), String> {
                if driver != "octavia.driver.host" {
                    return Err("unexpected driver".into());
                }
                if !matches!(
                    address,
                    "cpu.usage"
                        | "cpu.load1"
                        | "cpu.load5"
                        | "cpu.load15"
                        | "mem.total"
                        | "mem.used"
                        | "mem.usage"
                        | "swap.total"
                        | "swap.used"
                        | "swap.usage"
                        | "uptime"
                        | "process.count"
                        | "disk./.usage"
                ) {
                    return Err("unexpected address".into());
                }
                let expected_type = matches!(
                    address,
                    "cpu.usage"
                        | "cpu.load1"
                        | "cpu.load5"
                        | "cpu.load15"
                        | "mem.usage"
                        | "swap.usage"
                        | "disk./.usage"
                );
                if (data_type == "float") != expected_type {
                    return Err("unexpected type".into());
                }
                Ok(())
            }
        }
        octavia_config::validate(&doc, &DefaultCatalog)
            .map_err(|errors| anyhow::anyhow!("{errors:?}"))?;
        Ok(())
    }
    #[test]
    fn archive_name_has_target() {
        assert!(format!("octavia-{}-x.tar.gz", version()).contains("-x."));
    }

    #[test]
    fn ac_m10_04_docker_test_command_accepts_image() {
        let parsed = Cli::try_parse_from(["xtask", "docker-test", "octavia:test"])
            .expect("docker-test command should parse");
        assert!(matches!(
            parsed.command,
            CommandKind::DockerTest { image } if image == "octavia:test"
        ));
    }

    #[test]
    fn archive_layout_has_required_entries() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let staging = temp.path();
        for path in [
            "bin/octavia-engine",
            "bin/octavia",
            "config/default.yaml",
            "systemd/octavia.service",
            "trust/dev.pub",
            "LICENSE",
            "README.md",
        ] {
            let path = staging.join(path);
            fs::create_dir_all(path.parent().context("test parent")?)?;
            fs::write(path, "test")?;
        }
        for index in 0..(DRIVERS.len() + PROCESSORS.len()) {
            let plugin = staging
                .join("plugins")
                .join(format!("plugin-{index}/0.1.0"));
            fs::create_dir_all(&plugin)?;
            fs::write(plugin.join("plugin.json"), "{}")?;
            fs::write(plugin.join("plugin.sig"), "sig")?;
            fs::write(plugin.join("entry"), "entry")?;
        }
        validate_archive_layout(staging, "x86_64-unknown-linux-gnu")
    }
}
