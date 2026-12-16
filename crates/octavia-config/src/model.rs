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
    pub engine: Params,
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
    pub unit: Option<String>,
    pub scan: String,
    #[serde(default)]
    pub pipeline: Vec<Step>,
    pub storage: Option<Params>,
    pub priority: Option<i32>,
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
    scan: String,
    #[serde(default)]
    pipeline: Vec<Step>,
    storage: Option<Params>,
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
                        scan: g.scan.clone(),
                        pipeline: g.pipeline.clone(),
                        storage: g.storage.clone(),
                        unit: None,
                        priority: None,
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
