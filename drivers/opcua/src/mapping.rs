use super::*;
use opcua::types::{DataTypeId as T, DataValue, StatusCode as Code, Variant as V};

fn decode(v: V) -> Option<Value> {
    Some(match v {
        V::Boolean(x) => Value::Bool(x),
        V::SByte(x) => Value::I64(x.into()),
        V::Byte(x) => Value::I64(x.into()),
        V::Int16(x) => Value::I64(x.into()),
        V::UInt16(x) => Value::I64(x.into()),
        V::Int32(x) => Value::I64(x.into()),
        V::UInt32(x) => Value::I64(x.into()),
        V::Int64(x) => Value::I64(x),
        V::UInt64(x) => Value::I64(x.try_into().ok()?),
        V::Float(x) => Value::F64(x.into()),
        V::Double(x) => Value::F64(x),
        V::String(x) => Value::Str(x.to_string()),
        V::LocalizedText(x) => Value::Str(x.text.to_string()),
        V::DateTime(x) => Value::I64(x.as_chrono().timestamp_millis()),
        _ => return None,
    })
}
pub fn measurement(point: u32, d: DataValue) -> octavia_sdk::proto::common::Sample {
    let code = d.status.unwrap_or(Code::Good);
    let value = if code.is_bad() {
        Err(match code.bits() & 0xffff0000 {
            x if x == Code::BadNodeIdUnknown.bits() || x == Code::BadNodeIdInvalid.bits() => {
                Quality::CONFIG_ERROR
            }
            x if x == Code::BadTimeout.bits() => Quality::TIMEOUT,
            x if [
                Code::BadCommunicationError,
                Code::BadNoCommunication,
                Code::BadNotConnected,
                Code::BadServerNotConnected,
                Code::BadConnectionClosed,
                Code::BadConnectionRejected,
                Code::BadServerHalted,
                Code::BadSecureChannelClosed,
                Code::BadSessionClosed,
            ]
            .iter()
            .any(|c| c.bits() == x) =>
            {
                Quality::COMM_FAILURE
            }
            _ => 0,
        })
    } else {
        d.value.and_then(decode).ok_or(Quality::INVALID_VALUE)
    };
    let uncertain = code.is_uncertain() && value.is_ok();
    let mut result = sample(
        point,
        value,
        d.source_timestamp.map(|t| t.as_chrono().timestamp_millis()),
    );
    if uncertain {
        result.quality = Some(Quality::uncertain(0).into())
    }
    result
}

pub fn encode(t: T, x: Value) -> Option<V> {
    let int = || match x {
        Value::I64(v) => Some(i128::from(v)),
        Value::F64(v) if v.is_finite() && v.fract() == 0. => Some(v as i128),
        _ => None,
    };
    let float = || match x {
        Value::I64(v) => Some(v as f64),
        Value::F64(v) if v.is_finite() => Some(v),
        _ => None,
    };
    Some(match t {
        T::Boolean => match x {
            Value::Bool(b) => V::Boolean(b),
            _ => return None,
        },
        T::SByte => V::SByte(int()?.try_into().ok()?),
        T::Byte => V::Byte(int()?.try_into().ok()?),
        T::Int16 => V::Int16(int()?.try_into().ok()?),
        T::UInt16 => V::UInt16(int()?.try_into().ok()?),
        T::Int32 => V::Int32(int()?.try_into().ok()?),
        T::UInt32 => V::UInt32(int()?.try_into().ok()?),
        T::Int64 => V::Int64(int()?.try_into().ok()?),
        T::UInt64 => V::UInt64(int()?.try_into().ok()?),
        T::Float => {
            let f = float()? as f32;
            if !f.is_finite() {
                return None;
            }
            V::Float(f)
        }
        T::Double => V::Double(float()?),
        T::String => match x {
            Value::Str(s) => s.into(),
            _ => return None,
        },
        T::LocalizedText => match x {
            Value::Str(s) => opcua::types::LocalizedText::new("", &s).into(),
            _ => return None,
        },
        T::DateTime => {
            let ms = int()?.try_into().ok()?;
            if !(-11644473600000..=253402300799999).contains(&ms) {
                return None;
            }
            opcua::types::DateTime::from(chrono::DateTime::from_timestamp_millis(ms)?).into()
        }
        _ => return None,
    })
}
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    #[test]
    fn ac_m8_05_mapping() {
        for (c, q) in [
            (Code::Uncertain, Quality::uncertain(0)),
            (Code::BadTimeout, Quality::bad(Quality::TIMEOUT)),
            (Code::BadNodeIdInvalid, Quality::bad(Quality::CONFIG_ERROR)),
            (
                Code::BadCommunicationError,
                Quality::bad(Quality::COMM_FAILURE),
            ),
        ] {
            let mut d = DataValue::new_now(1i16);
            d.status = Some(c);
            assert_eq!(Sample::try_from(measurement(0, d)).unwrap().quality, q);
        }
        for v in [32768., -32769., 0.5, f64::NAN] {
            assert!(encode(T::Int16, Value::F64(v)).is_none())
        }
        assert_eq!(encode(T::Int16, Value::F64(-123.)), Some(V::Int16(-123)));
    }
}
