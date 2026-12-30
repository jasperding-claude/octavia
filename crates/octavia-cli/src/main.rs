use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use rmcp::{
    model::*,
    service::NotificationContext,
    transport::{
        streamable_http_client::StreamableHttpClientTransportConfig, StreamableHttpClientTransport,
    },
    ClientHandler, RoleClient, ServiceExt,
};
use serde_json::{json, Value};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};
use tokio::fs;

#[derive(Parser)]
#[command(version)]
struct Args {
    #[arg(
        long,
        global = true,
        env = "OCTAVIA_URL",
        default_value = "http://127.0.0.1:7420/mcp"
    )]
    url: String,
    #[arg(long, global = true, env = "OCTAVIA_TOKEN", hide_env_values = true)]
    token: Option<String>,
    #[arg(long,global=true,default_value_os_t=default_dir())]
    data_dir: PathBuf,
    #[arg(long, global = true)]
    json: bool,
    #[arg(long, global = true)]
    ca: Option<PathBuf>,
    #[arg(long, global = true)]
    insecure: bool,
    #[command(subcommand)]
    cmd: Cmd,
}
fn default_dir() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into()))
            .join("Octavia")
    } else {
        "/var/lib/octavia".into()
    }
}
#[derive(Subcommand)]
enum Cmd {
    Status,
    #[command(subcommand)]
    Config(Config),
    #[command(subcommand)]
    Device(Device),
    #[command(subcommand)]
    Point(Point),
    #[command(subcommand)]
    Alarm(Alarm),
    #[command(subcommand)]
    Plugin(Plugin),
    #[command(subcommand)]
    Processor(Processor),
    #[command(subcommand)]
    Simulator(Simulator),
    #[command(subcommand)]
    Token(Token),
    History {
        point: String,
        #[arg(long, allow_hyphen_values = true)]
        from: String,
        #[arg(long, allow_hyphen_values = true)]
        to: String,
        #[arg(long)]
        buckets: Option<u32>,
        #[arg(long)]
        csv: bool,
    },
    Events {
        #[arg(long)]
        follow: bool,
        #[arg(long, allow_hyphen_values = true, default_value = "-1h")]
        from: String,
        #[arg(long, allow_hyphen_values = true, default_value = "now")]
        to: String,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
    Service {
        action: String,
        #[arg(long)]
        purge: bool,
        #[arg(long)]
        install_dir: Option<PathBuf>,
    },
}
#[derive(Subcommand)]
enum Config {
    Get,
    History,
    Validate {
        #[arg(short, long)]
        file: PathBuf,
    },
    Apply {
        #[arg(short, long)]
        file: PathBuf,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        base_version: Option<u64>,
    },
    Diff {
        from: u64,
        to: u64,
    },
    Rollback {
        version: u64,
    },
}
#[derive(Subcommand)]
enum Device {
    List,
    Get { id: String },
}
#[derive(Subcommand)]
enum Point {
    List {
        #[arg(long)]
        device: Option<String>,
    },
    Read {
        #[arg(required = true, value_delimiter = ',')]
        ids: Vec<String>,
    },
    Write {
        id: String,
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
}
#[derive(Subcommand)]
enum Alarm {
    List,
    Ack {
        id: String,
    },
    Unshelve {
        id: String,
    },
    Shelve {
        id: String,
        #[arg(
            long = "for",
            required_unless_present = "until",
            conflicts_with = "until"
        )]
        duration: Option<String>,
        #[arg(long)]
        until: Option<String>,
    },
}
#[derive(Subcommand)]
enum Plugin {
    List,
    Restart { instance: String },
}
#[derive(Subcommand)]
enum Processor {
    Reload { id: String, path: String },
}
#[derive(Subcommand)]
enum Simulator {
    Fault {
        device: String,
        r#type: String,
        #[arg(long = "for")]
        duration: Option<String>,
        #[arg(long, value_delimiter = ',')]
        points: Option<Vec<String>>,
        #[arg(long)]
        value: Option<String>,
        #[arg(long)]
        delay: Option<String>,
        #[arg(long)]
        magnitude: Option<f64>,
        #[arg(long)]
        quality: Option<String>,
        #[arg(long)]
        rate: Option<f64>,
    },
}
#[derive(Subcommand)]
enum Token {
    List,
    Create {
        name: String,
        #[arg(long)]
        role: String,
    },
    Revoke {
        name: String,
    },
}

fn timestamp(s: &str) -> Result<i64> {
    let t = if s == "now" {
        SystemTime::now()
    } else if let Some(d) = s.strip_prefix('-') {
        SystemTime::now()
            .checked_sub(humantime::parse_duration(d)?)
            .context("time overflow")?
    } else {
        humantime::parse_rfc3339(s)?
    };
    Ok(t.duration_since(SystemTime::UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}
fn scalar(s: String) -> Value {
    serde_json::from_str(&s).unwrap_or(Value::String(s))
}
async fn doc(path: PathBuf) -> Result<Value> {
    Ok(serde_yaml::from_slice(&fs::read(path).await?)?)
}
async fn request(cmd: Cmd) -> Result<(&'static str, Value)> {
    use Cmd::*;
    Ok(match cmd {
        Status => ("node.health", json!({})),
        Config(self::Config::Get) => ("config.get", json!({})),
        Config(self::Config::History) => ("config.history", json!({})),
        Config(self::Config::Diff { from, to }) => ("config.diff", json!({ "from":from,"to":to})),
        Config(self::Config::Rollback { version }) => {
            ("config.rollback", json!({"version":version}))
        }
        Config(self::Config::Validate { file }) => {
            ("config.validate", json!({"doc":doc(file).await?}))
        }
        Config(self::Config::Apply {
            file,
            dry_run,
            base_version,
        }) => {
            let d = doc(file).await?;
            (
                "config.apply",
                json!({"baseVersion":base_version.or(d["version"].as_u64()),"doc":d,"dryRun":dry_run}),
            )
        }
        Device(self::Device::List) => ("device.list", json!({})),
        Device(self::Device::Get { id }) => ("device.get", json!({"id":id})),
        Point(self::Point::List { device }) => ("point.list", json!({"device":device})),
        Point(self::Point::Read { ids }) => ("point.read", json!({"ids":ids})),
        Point(self::Point::Write { id, value }) => {
            ("point.write", json!({"id":id,"value":scalar(value)}))
        }
        History {
            point,
            from,
            to,
            buckets,
            ..
        } => (
            "history.query",
            json!({"points":[point],"from":timestamp(&from)?,"to":timestamp(&to)?,"buckets":buckets}),
        ),
        Events {
            from,
            to,
            kind,
            limit,
            ..
        } => (
            "events.query",
            json!({"from":timestamp(&from)?,"to":timestamp(&to)?,"kind":kind,"limit":limit}),
        ),
        Alarm(self::Alarm::List) => ("alarm.list", json!({})),
        Alarm(self::Alarm::Ack { id }) => ("alarm.ack", json!({"id":id})),
        Alarm(self::Alarm::Unshelve { id }) => ("alarm.unshelve", json!({"id":id})),
        Alarm(self::Alarm::Shelve {
            id,
            duration,
            until,
        }) => (
            "alarm.shelve",
            json!({"id":id,"for":duration,"until":until.as_deref().map(timestamp).transpose()?}),
        ),
        Plugin(self::Plugin::List) => ("plugin.list", json!({})),
        Plugin(self::Plugin::Restart { instance }) => {
            ("plugin.restart", json!({"instance":instance}))
        }
        Processor(self::Processor::Reload { id, path }) => {
            ("processor.reload", json!({"id":id,"path":path}))
        }
        Simulator(self::Simulator::Fault {
            device,
            r#type,
            duration,
            points,
            value,
            delay,
            magnitude,
            quality,
            rate,
        }) => (
            "simulator.inject_fault",
            json!({"device":device,"type":r#type,"for":duration,"value":value.map(scalar),"delay":delay,"magnitude":magnitude,"quality":quality,"points":points,"rate":rate}),
        ),
        Token(self::Token::List) => ("token.list", json!({})),
        Token(self::Token::Create { name, role }) => {
            ("token.create", json!({"name":name,"role":role}))
        }
        Token(self::Token::Revoke { name }) => ("token.revoke", json!({"name":name})),
        Service {
            action,
            purge,
            install_dir,
        } => {
            service_command(&action, purge, install_dir.as_deref())?;
            return Ok(("", json!({"ok":true})));
        }
    })
}
fn output(v: Value, raw: bool, csv: bool) -> Result<()> {
    if raw {
        println!("{v}");
        return Ok(());
    }
    let rows = v
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(std::slice::from_ref(&v));
    let Some(obj) = rows.first().and_then(Value::as_object) else {
        println!("{v}");
        return Ok(());
    };
    let keys = obj.keys().cloned().collect::<Vec<_>>();
    let mut table = vec![keys.clone()];
    for row in rows {
        table.push(
            keys.iter()
                .map(|k| match &row[k] {
                    Value::String(s) => s.clone(),
                    Value::Null => String::new(),
                    x => x.to_string(),
                })
                .collect(),
        )
    }
    if csv {
        let mut w = csv::Writer::from_writer(std::io::stdout());
        for row in table {
            w.write_record(row)?
        }
        w.flush()?;
    } else {
        let widths = (0..keys.len())
            .map(|i| {
                table
                    .iter()
                    .map(|r| r[i].chars().count())
                    .max()
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>();
        for row in table {
            println!(
                "{}",
                row.iter()
                    .zip(&widths)
                    .map(|(s, w)| format!("{s:w$}"))
                    .collect::<Vec<_>>()
                    .join("  ")
            )
        }
    }
    Ok(())
}
struct Client(tokio::sync::mpsc::Sender<()>);
impl ClientHandler for Client {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::default().with_protocol_version(ProtocolVersion::V_2025_11_25)
    }
    async fn on_resource_updated(
        &self,
        _: ResourceUpdatedNotificationParam,
        _: NotificationContext<RoleClient>,
    ) {
        let _ = self.0.try_send(());
    }
}

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = Args::parse();
    if let Cmd::Service {
        action,
        purge,
        install_dir,
    } = &args.cmd
    {
        service_command(action, *purge, install_dir.as_deref())?;
        return Ok(());
    }
    let csv = matches!(args.cmd, Cmd::History { csv: true, .. });
    let follow = matches!(args.cmd, Cmd::Events { follow: true, .. });
    let (name, mut body) = request(args.cmd).await?;
    let token = match args.token {
        Some(t) => t,
        None => fs::read_to_string(args.data_dir.join("admin.token")).await?,
    };
    let mut builder = reqwest::Client::builder().tls_danger_accept_invalid_certs(args.insecure);
    if let Some(path) = args.ca {
        builder = builder.tls_certs_merge([reqwest::Certificate::from_pem(&fs::read(path).await?)?])
    }
    let transport = StreamableHttpClientTransport::with_client(
        builder.build()?,
        StreamableHttpClientTransportConfig::with_uri(args.url).auth_header(token.trim()),
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let client = Client(tx).serve(transport).await?;
    if follow {
        #[allow(deprecated)]
        client
            .subscribe(SubscribeRequestParams::new("octavia://events/recent"))
            .await?;
    }
    loop {
        let mut params = body.as_object().context("invalid arguments")?.clone();
        params.retain(|k, v| !v.is_null() || k == "value" && name == "point.write");
        let r = client
            .call_tool(CallToolRequestParams::new(name).with_arguments(params))
            .await?;
        if r.is_error == Some(true) {
            bail!(
                "{}",
                r.content
                    .first()
                    .and_then(|c| c.as_text())
                    .map(|t| t.text.as_str())
                    .unwrap_or("tool error")
            )
        }
        output(
            serde_json::from_str(
                &r.content
                    .first()
                    .and_then(|c| c.as_text())
                    .context("missing result")?
                    .text,
            )?,
            args.json,
            csv,
        )?;
        if !follow || rx.recv().await.is_none() {
            break;
        }
        body["from"] = body["to"].take();
        body["to"] = json!(timestamp("now")?);
    }
    client.cancel().await?;
    Ok(())
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
struct WindowsServiceDefinition {
    name: &'static str,
    executable: PathBuf,
    arguments: Vec<String>,
    data_dir: PathBuf,
    reset_seconds: u32,
    restart_delays_ms: [u32; 3],
}
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_service_definition(
    install_dir: &Path,
    data_dir: &Path,
) -> Result<WindowsServiceDefinition> {
    anyhow::ensure!(
        install_dir.is_absolute(),
        "install directory must be absolute"
    );
    anyhow::ensure!(data_dir.is_absolute(), "data directory must be absolute");
    Ok(WindowsServiceDefinition {
        name: "Octavia",
        executable: install_dir.join("octavia-engine.exe"),
        arguments: vec!["service-run".into()],
        data_dir: data_dir.to_owned(),
        reset_seconds: 86_400,
        restart_delays_ms: [2_000, 2_000, 10_000],
    })
}

fn require_systemd(dir: &Path) -> Result<()> {
    anyhow::ensure!(
        dir.exists(),
        "service management needs systemd, which is not running on this host"
    );
    Ok(())
}

// Integration tests probe a fixture before any privilege checks on every platform.
// Even an existing fixture must never enable real systemctl or sc.exe operations.
fn probe_service_for_test(dir: &Path) -> Result<()> {
    require_systemd(dir)?;
    bail!("service operations disabled by OCTAVIA_SERVICE_SYSTEMD_DIR")
}

fn service_command(action: &str, purge: bool, install_dir: Option<&Path>) -> Result<()> {
    if let Some(dir) = std::env::var_os("OCTAVIA_SERVICE_SYSTEMD_DIR") {
        return probe_service_for_test(Path::new(&dir));
    }
    #[cfg(unix)]
    {
        use std::fs;
        use std::process::Command;
        let unit = "/etc/systemd/system/octavia.service";
        let install_dir = install_dir.map(PathBuf::from).unwrap_or(
            std::env::current_exe()?
                .parent()
                .context("executable has no directory")?
                .to_owned(),
        );
        if action == "install" {
            let is_root = Command::new("id")
                .arg("-u")
                .output()
                .map(|output| String::from_utf8_lossy(&output.stdout).trim() == "0")
                .unwrap_or(false);
            if !is_root {
                bail!("service install requires root")
            }
        }
        require_systemd(Path::new("/run/systemd/system"))?;
        match action {
            "install" => {
                if !install_dir.is_absolute() {
                    bail!("install directory must be absolute")
                }
                // The user may not exist yet; that is the case handled here, not an error to print.
                if !Command::new("id")
                    .args(["-u", "octavia"])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()?
                    .success()
                {
                    let status = Command::new("useradd")
                        .args([
                            "--system",
                            "--no-create-home",
                            "--shell",
                            "/usr/sbin/nologin",
                            "octavia",
                        ])
                        .status()?;
                    anyhow::ensure!(status.success(), "failed to create system user octavia");
                }
                fs::create_dir_all("/var/lib/octavia")?;
                fs::set_permissions("/var/lib/octavia", fs::Permissions::from_mode(0o750))?;
                let status = Command::new("chown")
                    .args(["octavia:octavia", "/var/lib/octavia"])
                    .status()?;
                anyhow::ensure!(status.success(), "failed to set data directory owner");
                fs::write(
                    unit,
                    octavia_config::systemd_service_unit(&install_dir)
                        .map_err(anyhow::Error::msg)?,
                )?;
                let status = Command::new("systemctl").args(["daemon-reload"]).status()?;
                anyhow::ensure!(status.success(), "systemctl daemon-reload failed");
                let status = Command::new("systemctl")
                    .args(["enable", "octavia"])
                    .status()?;
                anyhow::ensure!(status.success(), "systemctl enable failed");
                // Restart, not just start: on a reinstall the old engine keeps running the
                // replaced binary and the old unit settings until it is restarted.
                let status = Command::new("systemctl")
                    .args(["restart", "octavia"])
                    .status()?;
                anyhow::ensure!(status.success(), "systemctl restart failed");
            }
            "uninstall" => {
                let _ = Command::new("systemctl")
                    .args(["disable", "--now", "octavia"])
                    .status();
                let _ = fs::remove_file(unit);
                if purge {
                    let _ = fs::remove_dir_all("/var/lib/octavia");
                }
            }
            "start" | "stop" | "status" => {
                let s = Command::new("systemctl")
                    .args([action, "octavia"])
                    .status()?;
                anyhow::ensure!(s.success(), "systemctl failed");
            }
            _ => bail!("unknown service action"),
        }
    }
    #[cfg(windows)]
    {
        let install_dir = install_dir.map(PathBuf::from).unwrap_or(
            std::env::current_exe()?
                .parent()
                .context("executable has no directory")?
                .to_owned(),
        );
        let data_dir = PathBuf::from(
            std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into()),
        )
        .join("Octavia");
        let definition = windows_service_definition(&install_dir, &data_dir)?;
        let admin = std::process::Command::new("net")
            .args(["session"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        anyhow::ensure!(
            admin,
            "Windows service management requires Administrator privileges"
        );
        let run_sc = |args: &[&str]| -> Result<()> {
            let status = std::process::Command::new("sc.exe").args(args).status()?;
            anyhow::ensure!(status.success(), "sc.exe command failed");
            Ok(())
        };
        match action {
            "install" => {
                std::fs::create_dir_all(&data_dir)?;
                let _ = std::process::Command::new("icacls")
                    .args([
                        data_dir.to_string_lossy().as_ref(),
                        "/inheritance:r",
                        "/grant:r",
                        "SYSTEM:(OI)(CI)F",
                        "Administrators:(OI)(CI)F",
                    ])
                    .status();
                let bin = format!(
                    "binPath= \"{} service-run\"",
                    definition.executable.display()
                );
                run_sc(&[
                    "create",
                    "Octavia",
                    &bin,
                    "start=",
                    "auto",
                    "DisplayName=",
                    "Octavia",
                ])?;
                run_sc(&[
                    "failure",
                    "Octavia",
                    "reset=",
                    "86400",
                    "actions=",
                    "restart/2000/restart/2000/restart/10000",
                ])?;
                run_sc(&["start", "Octavia"])?;
            }
            "uninstall" => {
                let _ = run_sc(&["stop", "Octavia"]);
                run_sc(&["delete", "Octavia"])?;
                if purge {
                    std::fs::remove_dir_all(data_dir)?;
                }
            }
            "start" | "stop" | "status" => run_sc(&[action, "Octavia"])?,
            _ => bail!("unknown service action"),
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ac_m7_09_invalid_cli_arguments() {
        for cmd in [
            "status",
            "config get",
            "config apply",
            "config validate",
            "config diff",
            "config history",
            "config rollback",
            "device list",
            "device get",
            "point list",
            "point read",
            "point write",
            "history",
            "events",
            "alarm list",
            "alarm ack",
            "alarm shelve",
            "alarm unshelve",
            "plugin list",
            "plugin restart",
            "processor reload",
            "simulator fault",
            "token create",
            "token list",
            "token revoke",
            "service",
        ] {
            assert!(
                Args::try_parse_from(
                    std::iter::once("octavia")
                        .chain(cmd.split_whitespace())
                        .chain(["--unknown"])
                )
                .is_err(),
                "{cmd}"
            );
        }
        assert!(timestamp("-1h").is_ok());
        assert!(timestamp("2026-12-01T00:00:00Z").is_ok());
        assert!(timestamp("invalid").is_err());
    }
    #[test]
    fn ac_m7_09_systemd_dir_override() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let missing = dir.join("Cargo.toml").join("systemd");
        assert!(probe_service_for_test(&missing)
            .unwrap_err()
            .to_string()
            .contains("systemd, which is not running"));
        assert!(probe_service_for_test(dir)
            .unwrap_err()
            .to_string()
            .contains("service operations disabled"));
    }

    #[test]
    fn ac_m10_02_unit_definition() {
        #[cfg(unix)]
        {
            let u =
                octavia_config::systemd_service_unit(Path::new("/usr/bin")).expect("absolute path");
            assert!(u.contains("Type=notify"));
            assert!(u.contains("WatchdogSec=15"));
            assert!(u.contains("TimeoutAbortSec=5"));
            assert!(u.contains("Restart=always"));
            assert!(u.contains("User=octavia"));
            assert!(u.contains("ExecStart=/usr/bin/octavia-engine run --data-dir /var/lib/octavia"));
            assert!(octavia_config::systemd_service_unit(Path::new("relative")).is_err());
        }
        // An absolute path on the platform running the test ("/opt/octavia" has no
        // drive letter, so Windows does not treat it as absolute).
        let (install, data) = if cfg!(windows) {
            (
                Path::new(r"C:\Octavia"),
                Path::new(r"C:\ProgramData\Octavia"),
            )
        } else {
            (Path::new("/opt/octavia"), Path::new("/var/lib/octavia"))
        };
        assert_eq!(
            windows_service_definition(install, data)
                .expect("definition")
                .restart_delays_ms,
            [2_000, 2_000, 10_000]
        );
        assert!(windows_service_definition(Path::new("relative"), data).is_err());
    }
}
