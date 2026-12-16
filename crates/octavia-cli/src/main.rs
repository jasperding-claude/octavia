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
use std::{path::PathBuf, time::SystemTime};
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
        Service { .. } => bail!("not available until M10"),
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
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = Args::parse();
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
}
