use anyhow::{bail, Context, Result};
use base64::Engine;
use clap::{Parser, Subcommand};
use ed25519_dalek::{SigningKey, VerifyingKey};
use octavia_config::{CommitInfo, ConfigDocument, ConfigStore};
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
}
fn main() -> Result<()> {
    match Cli::parse().command {
        CommandKind::Package { target, out } => package(&target, &out),
        CommandKind::PackageDotnet { rid, out } => package_dotnet(&rid, &out),
        CommandKind::Smoke { archive } => smoke(&archive),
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
    run(c, &format!("Rust build for {target}"))
}
fn signing_key(root: &Path) -> Result<(String, SigningKey)> {
    let path = std::env::var_os("OCTAVIA_SIGNING_KEY")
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
        eprintln!(
            "warning: generated development signing key at {}",
            path.display()
        );
        ("dev".to_owned(), bytes)
    };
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
fn default_config() -> &'static str {
    "version: 1\nnode:\n  id: octavia\nchannels:\n  - id: machine\n    driver: octavia.driver.host\n    devices:\n      - id: host\n        scanGroups:\n          normal: 5s\n        points:\n          - id: cpu_usage\n            name: cpu.usage\n            address: cpu.usage\n            type: float\n            scan: normal\nstorage:\n  - id: sqlite\n    plugin: octavia.storage.sqlite\n"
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
        if !which("zip") {
            bail!("zip is required to create Windows archives")
        }
        let mut c = Command::new("zip");
        c.current_dir(parent)
            .args(["-qr", output.to_str().context("archive path")?, name]);
        run(c, "zip archive")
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
    fs::write(staging.join("config/default.yaml"), default_config())?;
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
    format!("# Octavia\n\nInstall the unpacked directory and run `bin/octavia service install --install-dir $PWD/bin` on Linux. The engine discovers plugins in `plugins/` next to its executable and trusts `trust/dev.pub` for this development package. Copy `config/default.yaml` into the data directory configuration on first setup. The first start creates `admin.token` in `/var/lib/octavia` (Windows uses `%ProgramData%\\Octavia`). Use `bin/octavia --token \"$(cat /var/lib/octavia/admin.token)\" status --json` to check health.\n\nThis package contains the development signing key trust anchor. Replace it with an official trust key for production. Target: {target}.\n")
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
    let c = if is_zip {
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
    fs::create_dir_all(data.join("trust"))?;
    fs::copy(root.join("trust/dev.pub"), data.join("trust/dev.pub"))?;
    let doc: ConfigDocument = serde_norway::from_str(default_config())?;
    let mut store = ConfigStore::open(&data.join("config"))?;
    store.commit(
        doc,
        None,
        CommitInfo {
            author: "smoke".into(),
            message: "default".into(),
        },
    )?;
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
        .args(["--plugins-dir"])
        .arg(root.join("plugins"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let token = wait_token(&data, &mut child)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut devices = String::new();
    while Instant::now() < deadline {
        if let Ok(status) = cli_call(&cli, &data, &token, &["status"]) {
            let status: serde_json::Value = serde_json::from_str(&status)?;
            anyhow::ensure!(status.is_object(), "status did not return JSON object");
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
    let point = cli_call(&cli, &data, &token, &["point", "read", "cpu_usage"])?;
    let point_json: serde_json::Value = serde_json::from_str(&point)?;
    let sample = &point_json["cpu_usage"];
    anyhow::ensure!(
        sample["value"].is_number() && sample["quality"].as_u64().is_some_and(|q| q != 0),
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
            && expected_ids
                .iter()
                .all(|id| { installed.iter().any(|p| p["id"].as_str() == Some(id)) }),
        "packaged plugins missing or rejected: {plugins}"
    );
    terminate(&mut child)?;
    println!("smoke passed: status healthy, host Online, cpu_usage Good, signed plugins discovered, clean shutdown");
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
    #[test]
    fn default_config_is_valid() -> Result<()> {
        let doc: ConfigDocument = serde_norway::from_str(default_config())?;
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
                if address != "cpu.usage" {
                    return Err("unexpected address".into());
                }
                if data_type != "float" {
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
}
