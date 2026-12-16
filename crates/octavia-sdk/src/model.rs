//! 数据模型（设计文档第 3 节）及其与 gRPC 类型的互相转换。

use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::proto::common::v1 as pb;

/// 引擎内部的点位索引。由配置服务在应用配置时分配，只在进程内和插件协议里使用；
/// 永久身份是配置里的 `pointId` 字符串。
pub type PointHandle = u32;

/// 点位值。处理管线只处理数值（`F64`、`I64`、`Bool` 按 0/1），`Str` 原样透传到存储和输出。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    F64(f64),
    I64(i64),
    Bool(bool),
    Str(String),
}

impl Value {
    /// 处理管线使用的数值；`Str` 没有数值。
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::F64(v) => Some(*v),
            // 管线按 f64 处理整数；超过 2^53 的整数会丢精度，这是设计接受的取舍。
            Value::I64(v) => Some(*v as f64),
            Value::Bool(v) => Some(if *v { 1.0 } else { 0.0 }),
            Value::Str(_) => None,
        }
    }
}

/// 16 位质量码。高 2 位沿用 OPC UA：00 Good、01 Uncertain、10 Bad；低 14 位为子码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Quality(pub u16);

/// 质量等级（质量码的高 2 位）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QualityClass {
    Good,
    Uncertain,
    Bad,
}

impl Quality {
    const CLASS_MASK: u16 = 0xC000;
    const SUBCODE_MASK: u16 = 0x3FFF;
    const GOOD_BITS: u16 = 0x0000;
    const UNCERTAIN_BITS: u16 = 0x4000;
    const BAD_BITS: u16 = 0x8000;

    // 子码。
    pub const SUB_NONE: u16 = 0;
    pub const SUB_COMM_FAILURE: u16 = 1;
    pub const SUB_TIMEOUT: u16 = 2;
    pub const SUB_CONFIG_ERROR: u16 = 3;
    pub const SUB_OVER_RANGE: u16 = 4;
    pub const SUB_FROZEN: u16 = 5;
    pub const SUB_SPIKE: u16 = 6;
    pub const SUB_INVALID_VALUE: u16 = 7;
    pub const SUB_PROCESSOR_ERROR: u16 = 8;

    pub const GOOD: Quality = Quality(Self::GOOD_BITS);
    pub const UNCERTAIN: Quality = Quality(Self::UNCERTAIN_BITS);
    pub const BAD: Quality = Quality(Self::BAD_BITS);

    pub const BAD_COMM_FAILURE: Quality = Quality(Self::BAD_BITS | Self::SUB_COMM_FAILURE);
    pub const BAD_TIMEOUT: Quality = Quality(Self::BAD_BITS | Self::SUB_TIMEOUT);
    pub const BAD_CONFIG_ERROR: Quality = Quality(Self::BAD_BITS | Self::SUB_CONFIG_ERROR);
    pub const BAD_INVALID_VALUE: Quality = Quality(Self::BAD_BITS | Self::SUB_INVALID_VALUE);
    pub const UNCERTAIN_OVER_RANGE: Quality = Quality(Self::UNCERTAIN_BITS | Self::SUB_OVER_RANGE);
    pub const UNCERTAIN_FROZEN: Quality = Quality(Self::UNCERTAIN_BITS | Self::SUB_FROZEN);
    pub const UNCERTAIN_SPIKE: Quality = Quality(Self::UNCERTAIN_BITS | Self::SUB_SPIKE);

    /// 等级。高 2 位为 11（OPC UA 保留）时按 Bad 处理。
    pub fn class(self) -> QualityClass {
        match self.0 & Self::CLASS_MASK {
            Self::GOOD_BITS => QualityClass::Good,
            Self::UNCERTAIN_BITS => QualityClass::Uncertain,
            _ => QualityClass::Bad,
        }
    }

    pub fn subcode(self) -> u16 {
        self.0 & Self::SUBCODE_MASK
    }

    /// 保留等级，替换子码。
    pub fn with_subcode(self, subcode: u16) -> Quality {
        Quality((self.0 & Self::CLASS_MASK) | (subcode & Self::SUBCODE_MASK))
    }

    pub fn is_good(self) -> bool {
        self.class() == QualityClass::Good
    }

    pub fn is_bad(self) -> bool {
        self.class() == QualityClass::Bad
    }

    /// 从协议里的 `uint32` 转换。超出 16 位的值不可信，按 Bad / 无效值处理。
    pub fn from_wire(raw: u32) -> Quality {
        u16::try_from(raw).map_or(Quality::BAD_INVALID_VALUE, Quality)
    }

    pub fn to_wire(self) -> u32 {
        u32::from(self.0)
    }
}

impl fmt::Display for Quality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let class = match self.class() {
            QualityClass::Good => "Good",
            QualityClass::Uncertain => "Uncertain",
            QualityClass::Bad => "Bad",
        };
        write!(f, "{class}/{}", self.subcode())
    }
}

/// 一个采样。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub point: PointHandle,
    /// 源时间戳，Unix 毫秒。
    pub source_ts: i64,
    /// 引擎收到的时间，Unix 毫秒。
    pub server_ts: i64,
    pub value: Value,
    pub quality: Quality,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventKind {
    Alarm,
    DeviceState,
    PluginState,
    ConfigChange,
    Audit,
    Buffer,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Severity {
    Info,
    Warning,
    Minor,
    Major,
    Critical,
}

/// 事件：报警、设备上下线、插件重启、配置变更、有副作用的 MCP 调用等。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: Uuid,
    pub ts: i64,
    pub kind: EventKind,
    pub source: String,
    pub severity: Severity,
    pub payload: serde_json::Value,
}

impl Event {
    /// 新建一个事件，自动生成 id。
    pub fn new(
        ts: i64,
        kind: EventKind,
        source: impl Into<String>,
        severity: Severity,
        payload: serde_json::Value,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            ts,
            kind,
            source: source.into(),
            severity,
            payload,
        }
    }
}

/// 协议数据转为模型时的错误。
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ConvertError {
    #[error("字段 {0} 缺失")]
    Missing(&'static str),
    #[error("字段 {field} 的值 {value} 未定义")]
    UnknownEnum { field: &'static str, value: i32 },
    #[error("事件 id 不是合法 UUID：{0}")]
    BadUuid(String),
    #[error("事件载荷不是合法 JSON：{0}")]
    BadPayload(String),
}

impl From<Value> for pb::Value {
    fn from(v: Value) -> Self {
        use pb::value::Kind;
        let kind = match v {
            Value::F64(x) => Kind::F64(x),
            Value::I64(x) => Kind::I64(x),
            Value::Bool(x) => Kind::Boolean(x),
            Value::Str(x) => Kind::Str(x),
        };
        pb::Value { kind: Some(kind) }
    }
}

impl TryFrom<pb::Value> for Value {
    type Error = ConvertError;

    fn try_from(v: pb::Value) -> Result<Self, Self::Error> {
        use pb::value::Kind;
        match v.kind.ok_or(ConvertError::Missing("value.kind"))? {
            Kind::F64(x) => Ok(Value::F64(x)),
            Kind::I64(x) => Ok(Value::I64(x)),
            Kind::Boolean(x) => Ok(Value::Bool(x)),
            Kind::Str(x) => Ok(Value::Str(x)),
        }
    }
}

impl From<Sample> for pb::Sample {
    fn from(s: Sample) -> Self {
        pb::Sample {
            handle: s.point,
            source_ts_ms: s.source_ts,
            server_ts_ms: s.server_ts,
            value: Some(s.value.into()),
            quality: s.quality.to_wire(),
        }
    }
}

impl From<pb::Sample> for Sample {
    /// 协议采样总能转成模型：缺值或值无法识别时，值记为 NaN、质量记为 Bad / 无效值，
    /// 让下游看得到这个点位，而不是悄悄丢掉。
    fn from(s: pb::Sample) -> Self {
        let (value, quality) = match s.value.map(Value::try_from) {
            Some(Ok(v)) => (v, Quality::from_wire(s.quality)),
            _ => (Value::F64(f64::NAN), Quality::BAD_INVALID_VALUE),
        };
        Sample {
            point: s.handle,
            source_ts: s.source_ts_ms,
            server_ts: s.server_ts_ms,
            value,
            quality,
        }
    }
}

impl From<EventKind> for pb::EventKind {
    fn from(k: EventKind) -> Self {
        match k {
            EventKind::Alarm => pb::EventKind::Alarm,
            EventKind::DeviceState => pb::EventKind::DeviceState,
            EventKind::PluginState => pb::EventKind::PluginState,
            EventKind::ConfigChange => pb::EventKind::ConfigChange,
            EventKind::Audit => pb::EventKind::Audit,
            EventKind::Buffer => pb::EventKind::Buffer,
            EventKind::System => pb::EventKind::System,
        }
    }
}

impl TryFrom<pb::EventKind> for EventKind {
    type Error = ConvertError;

    fn try_from(k: pb::EventKind) -> Result<Self, Self::Error> {
        Ok(match k {
            pb::EventKind::Alarm => EventKind::Alarm,
            pb::EventKind::DeviceState => EventKind::DeviceState,
            pb::EventKind::PluginState => EventKind::PluginState,
            pb::EventKind::ConfigChange => EventKind::ConfigChange,
            pb::EventKind::Audit => EventKind::Audit,
            pb::EventKind::Buffer => EventKind::Buffer,
            pb::EventKind::System => EventKind::System,
            pb::EventKind::Unspecified => {
                return Err(ConvertError::UnknownEnum {
                    field: "event.kind",
                    value: 0,
                });
            }
        })
    }
}

impl From<Severity> for pb::Severity {
    fn from(s: Severity) -> Self {
        match s {
            Severity::Info => pb::Severity::Info,
            Severity::Warning => pb::Severity::Warning,
            Severity::Minor => pb::Severity::Minor,
            Severity::Major => pb::Severity::Major,
            Severity::Critical => pb::Severity::Critical,
        }
    }
}

impl TryFrom<pb::Severity> for Severity {
    type Error = ConvertError;

    fn try_from(s: pb::Severity) -> Result<Self, Self::Error> {
        Ok(match s {
            pb::Severity::Info => Severity::Info,
            pb::Severity::Warning => Severity::Warning,
            pb::Severity::Minor => Severity::Minor,
            pb::Severity::Major => Severity::Major,
            pb::Severity::Critical => Severity::Critical,
            pb::Severity::Unspecified => {
                return Err(ConvertError::UnknownEnum {
                    field: "event.severity",
                    value: 0,
                });
            }
        })
    }
}

impl From<Event> for pb::Event {
    fn from(e: Event) -> Self {
        pb::Event {
            id: e.id.to_string(),
            ts_ms: e.ts,
            kind: pb::EventKind::from(e.kind).into(),
            source: e.source,
            severity: pb::Severity::from(e.severity).into(),
            payload_json: e.payload.to_string(),
        }
    }
}

impl TryFrom<pb::Event> for Event {
    type Error = ConvertError;

    fn try_from(e: pb::Event) -> Result<Self, Self::Error> {
        let kind = pb::EventKind::try_from(e.kind).map_err(|_| ConvertError::UnknownEnum {
            field: "event.kind",
            value: e.kind,
        })?;
        let severity =
            pb::Severity::try_from(e.severity).map_err(|_| ConvertError::UnknownEnum {
                field: "event.severity",
                value: e.severity,
            })?;
        let payload = if e.payload_json.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_str(&e.payload_json)
                .map_err(|err| ConvertError::BadPayload(err.to_string()))?
        };
        Ok(Event {
            id: Uuid::parse_str(&e.id).map_err(|_| ConvertError::BadUuid(e.id.clone()))?,
            ts: e.ts_ms,
            kind: kind.try_into()?,
            source: e.source,
            severity: severity.try_into()?,
            payload,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_classes_follow_opc_ua_top_bits() {
        assert_eq!(Quality::GOOD.class(), QualityClass::Good);
        assert_eq!(Quality(0x4000).class(), QualityClass::Uncertain);
        assert_eq!(Quality(0x8000).class(), QualityClass::Bad);
        // 11 是 OPC UA 保留位，按 Bad 处理。
        assert_eq!(Quality(0xC000).class(), QualityClass::Bad);
    }

    #[test]
    fn quality_subcodes_are_distinct_and_keep_class() {
        let subs = [
            Quality::SUB_COMM_FAILURE,
            Quality::SUB_TIMEOUT,
            Quality::SUB_CONFIG_ERROR,
            Quality::SUB_OVER_RANGE,
            Quality::SUB_FROZEN,
            Quality::SUB_SPIKE,
            Quality::SUB_INVALID_VALUE,
            Quality::SUB_PROCESSOR_ERROR,
        ];
        let mut seen = std::collections::HashSet::new();
        for s in subs {
            assert!(seen.insert(s), "子码 {s} 重复");
            let q = Quality::UNCERTAIN.with_subcode(s);
            assert_eq!(q.class(), QualityClass::Uncertain);
            assert_eq!(q.subcode(), s);
        }
        assert_eq!(Quality::BAD_TIMEOUT.subcode(), Quality::SUB_TIMEOUT);
        assert!(Quality::BAD_TIMEOUT.is_bad());
        assert_eq!(Quality::UNCERTAIN_SPIKE.to_string(), "Uncertain/6");
    }

    #[test]
    fn quality_from_wire_rejects_values_above_16_bits() {
        assert_eq!(Quality::from_wire(0x8001), Quality::BAD_COMM_FAILURE);
        assert_eq!(Quality::from_wire(0x1_0000), Quality::BAD_INVALID_VALUE);
    }

    #[test]
    fn value_as_f64_maps_bool_to_zero_and_one() {
        assert_eq!(Value::Bool(true).as_f64(), Some(1.0));
        assert_eq!(Value::Bool(false).as_f64(), Some(0.0));
        assert_eq!(Value::I64(-3).as_f64(), Some(-3.0));
        assert_eq!(Value::Str("x".into()).as_f64(), None);
    }

    #[test]
    fn sample_round_trips_through_proto() {
        for value in [
            Value::F64(1.5),
            Value::I64(i64::MIN),
            Value::Bool(true),
            Value::Str("运行".into()),
        ] {
            let s = Sample {
                point: 7,
                source_ts: 1_700_000_000_000,
                server_ts: 1_700_000_000_005,
                value,
                quality: Quality::UNCERTAIN_FROZEN,
            };
            let back = Sample::from(pb::Sample::from(s.clone()));
            assert_eq!(back, s);
        }
    }

    #[test]
    fn proto_sample_without_value_becomes_bad_invalid() {
        let s = Sample::from(pb::Sample {
            handle: 3,
            source_ts_ms: 1,
            server_ts_ms: 0,
            value: None,
            quality: 0,
        });
        assert_eq!(s.point, 3);
        assert_eq!(s.quality, Quality::BAD_INVALID_VALUE);
        assert!(matches!(s.value, Value::F64(v) if v.is_nan()));
    }

    #[test]
    fn event_round_trips_through_proto() {
        let e = Event::new(
            42,
            EventKind::DeviceState,
            "press-01",
            Severity::Major,
            serde_json::json!({ "state": "Offline" }),
        );
        let back = Event::try_from(pb::Event::from(e.clone())).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn event_with_unknown_kind_is_rejected() {
        let mut wire = pb::Event::from(Event::new(
            1,
            EventKind::System,
            "engine",
            Severity::Info,
            serde_json::Value::Null,
        ));
        wire.kind = 99;
        assert_eq!(
            Event::try_from(wire).unwrap_err(),
            ConvertError::UnknownEnum {
                field: "event.kind",
                value: 99
            }
        );
    }
}
