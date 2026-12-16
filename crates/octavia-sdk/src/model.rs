use crate::proto::common as pb;
pub use pb::{value::Kind as Value, EventKind, Severity};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("missing {0}")]
    Missing(&'static str),
    #[error("invalid quality {0}")]
    Quality(u32),
    #[error(transparent)]
    Enum(#[from] prost::UnknownEnumValue),
    #[error(transparent)]
    Id(#[from] uuid::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

impl From<Value> for pb::Value {
    fn from(value: Value) -> Self {
        Self { kind: Some(value) }
    }
}
impl TryFrom<pb::Value> for Value {
    type Error = ModelError;
    fn try_from(v: pb::Value) -> Result<Self, Self::Error> {
        v.kind.ok_or(ModelError::Missing("value kind"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quality(u16);
impl Quality {
    pub const COMM_FAILURE: u16 = 1;
    pub const TIMEOUT: u16 = 2;
    pub const CONFIG_ERROR: u16 = 3;
    pub const OUT_OF_RANGE: u16 = 4;
    pub const FROZEN: u16 = 5;
    pub const SPIKE: u16 = 6;
    pub const INVALID_VALUE: u16 = 7;
    pub const OPERATOR_ERROR: u16 = 8;

    pub const fn good() -> Self {
        Self(0)
    }
    /// Only the low 14 bits of the subcode are used.
    pub const fn uncertain(code: u16) -> Self {
        Self(0x4000 | (code & 0x3fff))
    }
    /// Only the low 14 bits of the subcode are used.
    pub const fn bad(code: u16) -> Self {
        Self(0x8000 | (code & 0x3fff))
    }
    pub const fn bits(self) -> u16 {
        self.0
    }
    pub const fn subcode(self) -> u16 {
        self.0 & 0x3fff
    }
    pub const fn is_good(self) -> bool {
        self.0 >> 14 == 0
    }
    pub const fn is_uncertain(self) -> bool {
        self.0 >> 14 == 1
    }
    pub const fn is_bad(self) -> bool {
        self.0 >> 14 == 2
    }
}
impl From<Quality> for pb::Quality {
    fn from(q: Quality) -> Self {
        Self { bits: q.0.into() }
    }
}
impl TryFrom<pb::Quality> for Quality {
    type Error = ModelError;
    fn try_from(q: pb::Quality) -> Result<Self, Self::Error> {
        if q.bits >= 0xc000 {
            return Err(ModelError::Quality(q.bits));
        }
        Ok(Self(q.bits as u16))
    }
}

pub type PointHandle = u32;
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    /// Internal alarm bits LL, L, H, HH (low to high). Not serialized to protobuf.
    pub flags: u32,
    pub point: PointHandle,
    pub source_ts: i64,
    pub server_ts: i64,
    pub value: Value,
    pub quality: Quality,
}
impl From<Sample> for pb::Sample {
    fn from(s: Sample) -> Self {
        Self {
            point: s.point,
            source_ts: s.source_ts,
            server_ts: s.server_ts,
            value: Some(s.value.into()),
            quality: Some(s.quality.into()),
        }
    }
}
impl TryFrom<pb::Sample> for Sample {
    type Error = ModelError;
    fn try_from(s: pb::Sample) -> Result<Self, Self::Error> {
        Ok(Self {
            flags: 0,
            point: s.point,
            source_ts: s.source_ts,
            server_ts: s.server_ts,
            value: s.value.ok_or(ModelError::Missing("value"))?.try_into()?,
            quality: s
                .quality
                .ok_or(ModelError::Missing("quality"))?
                .try_into()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub id: Uuid,
    pub ts: i64,
    pub kind: EventKind,
    pub source: String,
    pub severity: Severity,
    pub payload: serde_json::Value,
}
impl From<Event> for pb::Event {
    fn from(e: Event) -> Self {
        Self {
            id: e.id.to_string(),
            ts: e.ts,
            kind: e.kind as i32,
            source: e.source,
            severity: e.severity as i32,
            payload_json: e.payload.to_string(),
        }
    }
}
impl TryFrom<pb::Event> for Event {
    type Error = ModelError;
    fn try_from(e: pb::Event) -> Result<Self, Self::Error> {
        Ok(Self {
            id: e.id.parse()?,
            ts: e.ts,
            kind: match EventKind::try_from(e.kind)? {
                EventKind::Unspecified => return Err(ModelError::Missing("kind")),
                value => value,
            },
            source: e.source,
            severity: match Severity::try_from(e.severity)? {
                Severity::Unspecified => return Err(ModelError::Missing("severity")),
                value => value,
            },
            payload: serde_json::from_str(&e.payload_json)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ac_m0_03_quality() {
        assert!(Quality::good().is_good());
        assert!(Quality::bad(1).is_bad());
        assert!(Quality::uncertain(2).is_uncertain());
        for (q, bits) in [
            (Quality::good(), 0),
            (Quality::uncertain(Quality::TIMEOUT), 0x4002),
            (Quality::bad(Quality::SPIKE), 0x8006),
        ] {
            assert_eq!(q.bits(), bits);
            assert_eq!(q.subcode(), bits & 0x3fff);
            assert_eq!(Quality::try_from(pb::Quality::from(q)).unwrap(), q);
        }
        for bits in [0xc000, 65536] {
            assert!(Quality::try_from(pb::Quality { bits }).is_err());
        }
    }
    #[test]
    fn ac_m0_03_value_sample() {
        for value in [
            Value::F64(1.25),
            Value::I64(i64::MIN),
            Value::Bool(false),
            Value::Str("状态".into()),
        ] {
            assert_eq!(
                Value::try_from(pb::Value::from(value.clone())).unwrap(),
                value
            );
            let s = Sample {
                flags: 0,
                point: u32::MAX,
                source_ts: -1,
                server_ts: 123,
                value,
                quality: Quality::bad(42),
            };
            assert_eq!(Sample::try_from(pb::Sample::from(s.clone())).unwrap(), s);
        }
        assert!(Sample::try_from(pb::Sample::default()).is_err());
    }
    #[test]
    fn ac_m0_03_event() {
        let e = Event {
            id: Uuid::new_v4(),
            ts: 45,
            source: "device".into(),
            kind: EventKind::DeviceState,
            severity: Severity::Major,
            payload: serde_json::json!({"ok":true}),
        };
        assert_eq!(Event::try_from(pb::Event::from(e.clone())).unwrap(), e);
    }

    #[test]
    fn ac_m0_03_event_rejects_unspecified_and_unknown_enums() {
        let valid = pb::Event {
            id: Uuid::new_v4().to_string(),
            kind: EventKind::Alarm as i32,
            severity: Severity::Info as i32,
            payload_json: "{}".into(),
            ..Default::default()
        };
        assert!(Event::try_from(valid.clone()).is_ok());
        for invalid in [0, 99] {
            assert!(Event::try_from(pb::Event {
                kind: invalid,
                ..valid.clone()
            })
            .is_err());
            assert!(Event::try_from(pb::Event {
                severity: invalid,
                ..valid.clone()
            })
            .is_err());
        }
    }
}
