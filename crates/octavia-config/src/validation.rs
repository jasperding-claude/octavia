use crate::*;
use semver::{Version, VersionReq};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    sync::LazyLock,
};

pub trait PluginCatalog {
    fn params_schema(&self, id: &str, req: &VersionReq) -> Option<Value>;
    fn validate_address(
        &self,
        driver_id: &str,
        address: &str,
        data_type: &str,
    ) -> Result<(), String>;
}
#[derive(Default)]
pub struct StaticCatalog {
    pub schemas: BTreeMap<String, BTreeMap<Version, Value>>,
    pub address_check: Option<AddressCheck>,
}
pub type AddressCheck = fn(&str, &str, &str) -> Result<(), String>;
impl PluginCatalog for StaticCatalog {
    fn params_schema(&self, id: &str, req: &VersionReq) -> Option<Value> {
        self.schemas
            .get(id)?
            .iter()
            .rev()
            .find(|(v, _)| req.matches(v))
            .map(|(_, s)| s.clone())
    }
    fn validate_address(&self, d: &str, a: &str, t: &str) -> Result<(), String> {
        self.address_check.map_or(Ok(()), |check| check(d, a, t))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{path}: {message}")]
pub struct ValidationError {
    pub path: String,
    pub message: String,
}
type Errors = Vec<ValidationError>;
fn error(path: &str, message: impl ToString) -> ValidationError {
    ValidationError {
        path: path.into(),
        message: message.to_string(),
    }
}
fn escape(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}

pub fn document_schema() -> Value {
    let mut schema = json!(schemars::schema_for!(ConfigDocument));
    // Select one branch so invalid point fields retain their individual paths.
    let entry = &mut schema["$defs"]["Entry"];
    if let Some(branches) = entry["anyOf"].as_array() {
        *entry = json!({"type":"object","if":{"required":["generate"]},"then":branches[1],"else":branches[0]});
    }
    schema
}
static STRUCTURE: LazyLock<Result<jsonschema::Validator, String>> = LazyLock::new(|| {
    jsonschema::options()
        .should_validate_formats(true)
        .with_format("plugin-ref", |s: &str| s.parse::<PluginRef>().is_ok())
        .with_format("period", |s: &str| humantime::parse_duration(s).is_ok())
        .build(&document_schema())
        .map_err(|e| e.to_string())
});

fn check(v: &jsonschema::Validator, value: &Value, path: &str, errors: &mut Errors) {
    for e in v.iter_errors(value) {
        let mut p = format!("{path}{}", e.instance_path());
        if let jsonschema::error::ValidationErrorKind::Required {
            property: Value::String(key),
        } = e.kind()
        {
            p.push('/');
            p.push_str(&escape(key));
        }
        errors.push(error(&p, e))
    }
}
pub fn parse_yaml(s: &str, c: &dyn PluginCatalog) -> Result<ConfigDocument, Errors> {
    parse_value(
        serde_norway::from_str(s).map_err(|e| vec![error("", e)])?,
        c,
    )
}
pub fn parse_json(s: &str, c: &dyn PluginCatalog) -> Result<ConfigDocument, Errors> {
    parse_value(serde_json::from_str(s).map_err(|e| vec![error("", e)])?, c)
}
pub fn parse_value(value: Value, c: &dyn PluginCatalog) -> Result<ConfigDocument, Errors> {
    let mut errors = vec![];
    check(
        STRUCTURE.as_ref().map_err(|e| vec![error("", e)])?,
        &value,
        "",
        &mut errors,
    );
    if !errors.is_empty() {
        return Err(errors);
    }
    let doc = serde_path_to_error::deserialize(value).map_err(|e| {
        let path = e
            .path()
            .iter()
            .map(|s| format!("/{}", escape(&s.to_string())))
            .collect::<String>();
        vec![error(&path, e.inner())]
    })?;
    validate(&doc, c)?;
    Ok(doc)
}

struct Checks<'a> {
    catalog: &'a dyn PluginCatalog,
    errors: Errors,
    validators: BTreeMap<String, Result<jsonschema::Validator, String>>,
}
impl Checks<'_> {
    fn plugin(&mut self, p: &PluginRef, params: &Params, path: &str, key: &str) {
        let validator = self
            .validators
            .entry(String::from(p.clone()))
            .or_insert_with(|| {
                let schema = self
                    .catalog
                    .params_schema(&p.id, &p.req)
                    .or_else(|| {
                        if key == "use" && !p.id.contains('.') {
                            self.catalog
                                .params_schema(&format!("octavia.processor.{}", p.id), &p.req)
                        } else {
                            None
                        }
                    })
                    .ok_or_else(|| format!("missing plugin {}", p.id))?;
                jsonschema::validator_for(&schema).map_err(|e| e.to_string())
            });
        match validator {
            Ok(v) => check(
                v,
                &json!(params),
                &if key == "use" {
                    path.into()
                } else {
                    format!("{path}/params")
                },
                &mut self.errors,
            ),
            Err(e) => self.errors.push(error(&format!("{path}/{key}"), e)),
        }
    }
    fn pipeline(&mut self, doc: &ConfigDocument, steps: &[Step], path: &str) {
        for (i, s) in steps.iter().enumerate() {
            let p = format!("{path}/{i}");
            if let Err(e) = s.alarm_levels() {
                self.errors.push(error(&p, e.to_string()))
            }
            if let Some(name) = s.operator.strip_prefix("tpl/") {
                if let Some(value) = s.params.get("overrides") {
                    match serde_json::from_value::<Vec<Step>>(value.clone()) {
                        Ok(overrides) => self.pipeline(doc, &overrides, &format!("{p}/overrides")),
                        Err(e) => self.errors.push(error(&format!("{p}/overrides"), e)),
                    }
                }
                if !doc.pipeline_templates.contains_key(name) {
                    self.errors
                        .push(error(&format!("{p}/use"), "unknown template"))
                }
            } else {
                match s.operator.parse() {
                    Ok(plugin) => {
                        // Older plugin schemas reject additional properties.
                        // Core-owned fields were checked by alarm_levels above.
                        if matches!(
                            s.operator.split('@').next(),
                            Some("alarm" | "octavia.processor.alarm")
                        ) {
                            let mut params = s.params.clone();
                            for key in [
                                "delay",
                                "delayLl",
                                "delayL",
                                "delayH",
                                "delayHh",
                                "severity",
                                "severityLl",
                                "severityL",
                                "severityH",
                                "severityHh",
                                "message",
                            ] {
                                params.remove(key);
                            }
                            self.plugin(&plugin, &params, &p, "use")
                        } else {
                            self.plugin(&plugin, &s.params, &p, "use")
                        }
                    }
                    Err(e) => self.errors.push(error(&format!("{p}/use"), e)),
                }
            }
        }
    }
    fn unique<'a>(&mut self, ids: &mut HashSet<&'a str>, id: &'a str, path: &str) {
        if !ids.insert(id) {
            self.errors
                .push(error(&format!("{path}/id"), "duplicate id"))
        }
    }
}
/// Reserve string ports for RTU or recognizable Unix/Windows serial devices.
/// COM numbers compare case-insensitively. Numeric TCP ports are shared.
fn serial(params: &Params) -> Option<String> {
    let port = params.get("port")?.as_str()?;
    let upper = port.to_ascii_uppercase();
    if upper
        .strip_prefix("COM")
        .is_some_and(|n| n.parse::<u32>().is_ok())
    {
        return Some(upper);
    }
    (port.starts_with("/dev/") || params.get("mode").and_then(Value::as_str) == Some("rtu"))
        .then(|| port.into())
}
pub fn validate(doc: &ConfigDocument, catalog: &dyn PluginCatalog) -> Result<(), Errors> {
    let mut v = Checks {
        catalog,
        errors: vec![],
        validators: BTreeMap::new(),
    };
    let mut ports = HashSet::new();
    let mut channels = HashSet::new();
    let mut devices = HashSet::new();
    let mut points = HashSet::new();
    for (i, c) in doc.channels.iter().enumerate() {
        let path = format!("/channels/{i}");
        v.unique(&mut channels, &c.id, &path);
        v.plugin(&c.driver, &c.params, &path, "driver");
        if serial(&c.params).is_some_and(|port| !ports.insert(port)) {
            v.errors
                .push(error(&format!("{path}/params/port"), "serial port in use"))
        }
        for (j, d) in c.devices.iter().enumerate() {
            let device = format!("{path}/devices/{j}");
            v.unique(&mut devices, &d.id, &device);
            for (k, p) in d.points.iter().enumerate() {
                let point = format!("{device}/points/{k}");
                v.unique(&mut points, &p.id, &point);
                if !d.scan_groups.contains_key(&p.scan) {
                    v.errors
                        .push(error(&format!("{point}/scan"), "unknown scan group"))
                }
                match p.storage {
                    StoragePolicy::Sample { period }
                        if period.0.is_zero()
                            || d.scan_groups
                                .get(&p.scan)
                                .is_some_and(|scan| period.0 < scan.0) =>
                    {
                        v.errors.push(error(
                            &format!("{point}/storage/period"),
                            "must be positive and at least the scan period",
                        ))
                    }
                    StoragePolicy::OnChange { deadband } if deadband < 0. => v.errors.push(error(
                        &format!("{point}/storage/deadband"),
                        "negative deadband",
                    )),
                    _ => (),
                }
                if let Err(e) = catalog.validate_address(&c.driver.id, &p.address, &p.data_type) {
                    v.errors.push(error(&format!("{point}/address"), e))
                }
                v.pipeline(doc, &p.pipeline, &format!("{point}/pipeline"));
            }
        }
    }
    for (name, steps) in &doc.pipeline_templates {
        v.pipeline(doc, steps, &format!("/pipelineTemplates/{}", escape(name)))
    }
    let mut storage = HashSet::new();
    for (i, s) in doc.storage.iter().enumerate() {
        let path = format!("/storage/{i}");
        if !s.valid_id() {
            v.errors
                .push(error(&format!("{path}/id"), "invalid directory name"))
        }
        if s.plugin.id == "octavia.storage.sqlite" {
            if s.params
                .get("path")
                .is_some_and(|v| v.as_str().is_none_or(str::is_empty))
            {
                v.errors.push(error(
                    &format!("{path}/params/path"),
                    "expected a database directory",
                ))
            }
            if s.params
                .get("cacheMb")
                .is_some_and(|v| v.as_u64().is_none_or(|mb| !(1..=2097151).contains(&mb)))
            {
                v.errors.push(error(
                    &format!("{path}/params/cacheMb"),
                    "expected 1..2097151 MiB",
                ))
            }
        }
        v.unique(&mut storage, &s.id, &path);
        v.plugin(&s.plugin, &s.params, &path, "plugin")
    }
    let mut sinks = HashSet::new();
    for (i, s) in doc.sinks.iter().enumerate() {
        let path = format!("/sinks/{i}");
        if !s.valid_id() {
            v.errors.push(error(&path, "invalid sink id"))
        }
        if s.plugin.id == "octavia.sink.mqtt" {
            if let Err(e) =
                serde_json::from_value::<crate::mqtt::Params>(serde_json::json!(s.params))
                    .map_err(|e| e.to_string())
                    .and_then(|p| p.endpoint().map(|_| ()))
            {
                v.errors.push(error(&path, &e))
            }
        }
        v.unique(&mut sinks, &s.id, &path);
        v.plugin(&s.plugin, &s.params, &path, "plugin")
    }
    if v.errors.is_empty() {
        Ok(())
    } else {
        Err(v.errors)
    }
}
