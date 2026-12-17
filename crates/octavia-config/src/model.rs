use schemars::JsonSchema;
use semver::VersionReq;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, str::FromStr, time::Duration};

pub type Params = BTreeMap<String, Value>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "String", into = "String")]
#[schemars(with = "String", extend("format" = "plugin-ref"))]
pub struct PluginRef {
    pub id: String,
    pub req: VersionReq,
}

impl FromStr for PluginRef {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let (id, req) = s.split_once('@').unwrap_or((s, "*"));
        if id.is_empty() || id.contains(char::is_whitespace) {
            return Err("invalid plugin id".into());
        }
        Ok(Self {
            id: id.into(),
            req: req.parse().map_err(|e: semver::Error| e.to_string())?,
        })
    }
}
impl TryFrom<String> for PluginRef {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        s.parse()
    }
}
impl From<PluginRef> for String {
    fn from(p: PluginRef) -> Self {
        if p.req == VersionReq::STAR {
            p.id
        } else {
            format!("{}@{}", p.id, p.req)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "String", into = "String")]
#[schemars(with = "String", extend("format" = "period"))]
pub struct Period(pub Duration);
impl TryFrom<String> for Period {
    type Error = humantime::DurationError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        humantime::parse_duration(&s).map(Self)
    }
}
impl From<Period> for String {
    fn from(p: Period) -> Self {
        humantime::format_duration(p.0).to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigDocument {
    pub version: u64,
    pub node: Node,
    pub channels: Vec<Channel>,
    #[serde(default)]
    pub pipeline_templates: BTreeMap<String, Vec<Step>>,
    #[serde(default)]
    pub storage: Vec<Storage>,
    #[serde(default)]
    pub sinks: Vec<Sink>,
    #[serde(default)]
    pub engine: Engine,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Node {
    pub id: String,
    pub name: Option<String>,
    pub site: Option<String>,
    #[serde(default)]
    pub tags: Params,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Channel {
    pub id: String,
    pub driver: PluginRef,
    #[serde(default)]
    pub params: Params,
    pub devices: Vec<Device>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    #[serde(default)]
    pub params: Params,
    /// Inline driver settings such as unitId retain their original location.
    #[serde(flatten)]
    pub extra: Params,
    pub scan_groups: BTreeMap<String, Period>,
    #[serde(default)]
    pub write: bool,
    pub shadow: Option<Value>,
    #[serde(deserialize_with = "expand")]
    #[schemars(with = "Vec<Entry>")]
    pub points: Vec<Point>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub id: String,
    pub name: String,
    pub address: String,
    #[serde(rename = "type")]
    pub data_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<u32>,
    pub unit: Option<String>,
    pub scan: String,
    #[serde(default)]
    pub pipeline: Vec<Step>,
    #[serde(default)]
    pub storage: StoragePolicy,
    #[serde(default)]
    pub priority: Priority,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Step {
    #[serde(rename = "use")]
    pub operator: String,
    #[serde(flatten)]
    pub params: Params,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Storage {
    pub id: String,
    pub plugin: PluginRef,
    #[serde(default)]
    pub params: Params,
    pub retention: Option<Period>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Sink {
    pub id: String,
    pub plugin: PluginRef,
    #[serde(default)]
    pub params: Params,
    pub topic_template: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
enum Entry {
    Explicit(Point),
    Batch { generate: Generator },
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Generator {
    count: u32,
    start: u64,
    step: u64,
    id_prefix: String,
    name_prefix: String,
    address_start: u64,
    #[serde(rename = "type")]
    data_type: String,
    length: Option<u32>,
    scan: String,
    #[serde(default)]
    pipeline: Vec<Step>,
    #[serde(default)]
    storage: StoragePolicy,
    #[serde(default)]
    priority: Priority,
}
/// Both the numeric suffix and decimal address advance by step.
fn expand<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Point>, D::Error> {
    use serde::de::Error;
    let mut points = Vec::new();
    for entry in Vec::<Entry>::deserialize(d)? {
        match entry {
            Entry::Explicit(p) => points.push(p),
            Entry::Batch { generate: g } => {
                for i in 0..g.count {
                    let offset = u64::from(i)
                        .checked_mul(g.step)
                        .ok_or_else(|| D::Error::custom("step overflow"))?;
                    let n = g
                        .start
                        .checked_add(offset)
                        .ok_or_else(|| D::Error::custom("suffix overflow"))?;
                    let address = g
                        .address_start
                        .checked_add(offset)
                        .ok_or_else(|| D::Error::custom("address overflow"))?;
                    points.push(Point {
                        id: format!("{}{n}", g.id_prefix),
                        name: format!("{}{n}", g.name_prefix),
                        address: address.to_string(),
                        data_type: g.data_type.clone(),
                        length: g.length,
                        scan: g.scan.clone(),
                        pipeline: g.pipeline.clone(),
                        storage: g.storage,
                        unit: None,
                        priority: g.priority,
                    });
                }
            }
        }
    }
    Ok(points)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    #[test]
    fn plugin_requirements() {
        let p: PluginRef = "octavia.driver.modbus@2.x".parse().unwrap();
        assert_eq!(p.id, "octavia.driver.modbus");
        for (v, ok) in [
            ("1.9.9", false),
            ("2.0.0", true),
            ("2.7.3", true),
            ("3.0.0", false),
        ] {
            assert_eq!(p.req.matches(&v.parse().unwrap()), ok)
        }
        for s in ["op@1.2", "op@^1.2.3", "op"] {
            let p: PluginRef = s.parse().unwrap();
            assert!(p.req.matches(&"1.2.3".parse().unwrap()));
            assert_eq!(p, String::from(p.clone()).parse().unwrap())
        }
        assert!("op@bad".parse::<PluginRef>().is_err())
    }
    #[test]
    fn durations() {
        for (s, ms) in [("100ms", 100), ("5s", 5000), ("7d", 604800000)] {
            assert_eq!(
                Period::try_from(s.to_owned()).unwrap().0,
                Duration::from_millis(ms)
            )
        }
        assert!(Period::try_from("5invalid".to_owned()).is_err())
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum AlarmSeverity {
    Info,
    Warning,
    Minor,
    Major,
    Critical,
}

pub struct AlarmLevel {
    pub level: &'static str,
    pub bit: u32,
    pub limit: f64,
    pub delay: Duration,
    pub severity: AlarmSeverity,
    pub message: Option<String>,
}
impl Step {
    /// Parse core settings separately from operator thresholds. Per-level keys
    /// (e.g. delayHh, severityHh) override delay and the severity map.
    pub fn alarm_levels(&self) -> Result<Vec<AlarmLevel>, serde_json::Error> {
        let mut levels = vec![];
        if !matches!(
            self.operator.split('@').next(),
            Some("alarm" | "octavia.processor.alarm")
        ) {
            return Ok(levels);
        }
        let read = |key: &str| self.params.get(key).cloned();
        let delay = read("delay")
            .map(serde_json::from_value::<Period>)
            .transpose()?;
        let message = read("message")
            .map(serde_json::from_value::<String>)
            .transpose()?;
        let severities = read("severity")
            .map(serde_json::from_value::<BTreeMap<String, AlarmSeverity>>)
            .transpose()?
            .unwrap_or_default();
        if severities.keys().any(|key| {
            !matches!(
                key.as_str(),
                "LL" | "L" | "H" | "HH" | "ll" | "l" | "h" | "hh"
            )
        }) {
            return Err(serde::de::Error::custom(
                "expected severity keys LL, L, H or HH",
            ));
        }
        for (i, suffix) in ["Ll", "L", "H", "Hh"].iter().enumerate() {
            let level = ["LL", "L", "H", "HH"][i];
            let delay = read(&format!("delay{suffix}"))
                .map(serde_json::from_value::<Period>)
                .transpose()?
                .or(delay)
                .map_or(Duration::ZERO, |p| p.0);
            let severity = read(&format!("severity{suffix}"))
                .map(serde_json::from_value)
                .transpose()?
                .or_else(|| {
                    severities
                        .get(level)
                        .or_else(|| severities.get(&level.to_lowercase()))
                        .copied()
                })
                .unwrap_or(if level.len() == 2 {
                    AlarmSeverity::Major
                } else {
                    AlarmSeverity::Minor
                });
            if let Some(limit) = read(&level.to_lowercase()) {
                levels.push(AlarmLevel {
                    level,
                    bit: 1 << i,
                    limit: serde_json::from_value(limit)?,
                    delay,
                    severity,
                    message: message.clone(),
                })
            }
        }
        Ok(levels)
    }
}

#[test]
#[allow(clippy::unwrap_used)]
fn alarm_options() {
    use serde_json::json;
    let mut step: Step = serde_json::from_value(
        json!({"use":"alarm","h":1,"hh":2,"delay":"1s","delayHh":"2s","severity":{"H":"Warning"}}),
    )
    .unwrap();
    let levels = step.alarm_levels().unwrap();
    assert_eq!(levels[0].delay, Duration::from_secs(1));
    assert!(matches!(levels[0].severity, AlarmSeverity::Warning));
    assert_eq!(levels[1].delay, Duration::from_secs(2));
    for (key, value) in [
        ("delay", json!(1)),
        ("delayH", json!("bad")),
        ("severityH", json!("loud")),
        ("severity", json!(false)),
        ("severity", json!({"X":"Major"})),
        ("message", json!(3)),
    ] {
        step.params.insert(key.into(), value);
        assert!(step.alarm_levels().is_err());
        step.params.remove(key);
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "kebab-case", deny_unknown_fields)]
pub enum StoragePolicy {
    #[default]
    All,
    OnChange {
        #[serde(default)]
        #[schemars(range(min = 0))]
        deadband: f64,
    },
    Sample {
        period: Period,
    },
    AlarmOnly,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Engine {
    #[serde(default)]
    pub buffer: Buffer,
    #[serde(flatten)]
    pub extra: Params,
}
impl std::ops::Deref for Engine {
    type Target = Params;
    fn deref(&self) -> &Params {
        &self.extra
    }
}
impl std::ops::DerefMut for Engine {
    fn deref_mut(&mut self) -> &mut Params {
        &mut self.extra
    }
}

/// Default disk budget 1 GiB per instance, 64 MiB segments, spill after 2 seconds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Buffer {
    #[schemars(range(min = 1))]
    pub capacity_bytes: u64,
    #[schemars(range(min = 1))]
    pub segment_bytes: u64,
    pub spill_after: Period,
}
impl Default for Buffer {
    fn default() -> Self {
        Self {
            capacity_bytes: 1 << 30,
            segment_bytes: 1 << 26,
            spill_after: Period(Duration::from_secs(2)),
        }
    }
}
fn valid_directory_id(id: &str) -> bool {
    !id.is_empty() && !id.contains(['/', '\\', ':', '\0']) && !id.ends_with(['.', ' '])
}
impl Storage {
    pub fn valid_id(&self) -> bool {
        valid_directory_id(&self.id)
    }
}
impl Sink {
    pub fn valid_id(&self) -> bool {
        valid_directory_id(&self.id)
    }
}
