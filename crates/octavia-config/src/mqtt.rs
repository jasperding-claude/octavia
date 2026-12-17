use crate::Period;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
fn prefix() -> String {
    "octavia".into()
}
fn qos() -> u8 {
    1
}
#[derive(Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Params {
    pub broker: String,
    pub client_id: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub ca: Option<String>,
    pub client_cert: Option<String>,
    pub client_key: Option<String>,
    #[serde(default = "prefix")]
    pub prefix: String,
    #[serde(default)]
    pub topics: Topics,
    #[serde(default = "qos")]
    #[schemars(range(max = 1))]
    pub qos: u8,
    #[serde(default)]
    pub retain: bool,
    #[serde(default)]
    pub fields: Fields,
    #[serde(default)]
    pub queue: Queue,
    pub keep_alive: Option<Period>,
}
#[derive(Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Topics {
    pub device: bool,
    pub point: bool,
    pub events: bool,
    pub device_template: String,
    pub point_template: String,
}
impl Default for Topics {
    fn default() -> Self {
        Self {
            device: true,
            point: false,
            events: true,
            device_template: "{prefix}/{node}/{device}".into(),
            point_template: "{prefix}/{node}/{device}/{point}".into(),
        }
    }
}
#[derive(Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Fields {
    pub name: bool,
    pub unit: bool,
}
impl Default for Fields {
    fn default() -> Self {
        Self {
            name: true,
            unit: true,
        }
    }
}
#[derive(Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Queue {
    #[schemars(range(min = 1))]
    pub capacity_bytes: u64,
    pub dir: Option<String>,
}
impl Default for Queue {
    fn default() -> Self {
        Self {
            capacity_bytes: 256 << 20,
            dir: None,
        }
    }
}
pub fn schema() -> String {
    schemars::schema_for!(Params).to_value().to_string()
}
impl Params {
    pub fn endpoint(&self) -> Result<(&str, u16), String> {
        let (scheme, addr) = self.broker.split_once("://").ok_or("broker scheme")?;
        let (host, port) = addr.rsplit_once(':').ok_or("broker port")?;
        if !matches!(scheme, "tcp" | "tls")
            || host.is_empty()
            || host.contains(['/', '@', '?', '#', '\0'])
            || host.contains(char::is_whitespace)
            || (host.contains(':')
                && host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::Ipv6Addr>()
                    .is_err())
        {
            return Err("invalid broker".into());
        }
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or("invalid port")?;
        if self.qos > 1
            || self.queue.capacity_bytes == 0
            || self.password.is_some() && self.username.is_none()
            || self.client_cert.is_some() != self.client_key.is_some()
            || self.client_cert.is_some() && self.ca.is_none()
            || scheme == "tcp" && self.ca.is_some()
            || self
                .keep_alive
                .as_ref()
                .is_some_and(|p| !(1..=65535).contains(&p.0.as_secs()) || p.0.subsec_nanos() != 0)
            || [
                &self.client_id,
                &self.ca,
                &self.client_key,
                &self.client_cert,
                &self.queue.dir,
            ]
            .iter()
            .any(|v| v.as_ref().is_some_and(String::is_empty))
        {
            return Err("invalid MQTT credentials, QoS, queue or keepAlive".into());
        }
        if self.prefix.is_empty() || self.prefix.contains(['{', '}', '#', '+', '\0']) {
            return Err("invalid topic prefix".into());
        }
        for (t, point) in [
            (&self.topics.device_template, false),
            (&self.topics.point_template, true),
        ] {
            let mut rest = t
                .replace("{prefix}", "")
                .replace("{node}", "")
                .replace("{device}", "");
            if point {
                rest = rest.replace("{point}", "")
            }
            if t.is_empty() || rest.contains(['+', '#', '\0', '{', '}']) {
                return Err("invalid topic".into());
            }
        }
        Ok((host.trim_matches(['[', ']']), port))
    }
}

#[test]
#[allow(clippy::unwrap_used)]
fn ac_m9_01_params() {
    use serde_json::json;
    let parse = |v| {
        serde_json::from_value::<Params>(v)
            .ok()
            .filter(|p| p.endpoint().is_ok())
    };
    let base = json!({"broker":"tcp://localhost:1883"});
    let params = parse(base.clone()).unwrap();
    assert!(params.topics.device && params.topics.events && !params.topics.point);
    assert_eq!(params.queue.capacity_bytes, 256 << 20);
    assert_eq!(params.qos, 1);
    for invalid in [
        json!({"broker":"mqtt://localhost:1883"}),
        json!({"broker":"tcp://:1"}),
        json!({"broker":"tls://broker:0"}),
        json!({"qos":2}),
        json!({"keepAlive":"500ms"}),
        json!({"queue":{"capacityBytes":0}}),
        json!({"topics":{"pointTemplate":"{id}"}}),
        json!({"topics":{"deviceTemplate":"test/#"}}),
        json!({"clientKey":"without-cert"}),
        json!({"password":"without-user"}),
    ] {
        let mut input = base.clone();
        input
            .as_object_mut()
            .unwrap()
            .extend(invalid.as_object().unwrap().clone());
        assert!(parse(input).is_none());
    }
}
