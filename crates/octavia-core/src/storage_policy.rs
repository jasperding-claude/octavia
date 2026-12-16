use super::*;
use octavia_config::{Priority, StoragePolicy};
use octavia_sdk::proto::storage::StoredSample;

struct Point {
    id: String,
    low: bool,
    policy: StoragePolicy,
    last: Option<Sample>,
    alarm: bool,
}
impl Point {
    fn keep(&mut self, s: &Sample, alarm: bool) -> bool {
        let keep = match self.policy {
            StoragePolicy::All => return true,
            StoragePolicy::OnChange { deadband } => self.last.as_ref().is_none_or(|old| {
                old.quality != s.quality
                    || match (&s.value, &old.value) {
                        (Value::F64(a), Value::F64(b)) => {
                            (a - b).abs() > deadband || a.is_nan() != b.is_nan()
                        }
                        (Value::I64(a), Value::I64(b)) => {
                            u128::from(a.abs_diff(*b)) > deadband as u128
                        }
                        (a, b) => a != b,
                    }
            }),
            StoragePolicy::Sample { period } => {
                let slot = |ts: i64| {
                    (i128::from(ts) * 1_000_000).div_euclid((period.0.as_nanos() as i128).max(1))
                };
                self.last
                    .as_ref()
                    .is_none_or(|old| slot(s.source_ts) > slot(old.source_ts))
            }
            StoragePolicy::AlarmOnly => return std::mem::replace(&mut self.alarm, alarm) || alarm,
        };
        if keep {
            self.last = Some(s.clone())
        }
        keep
    }
}
#[derive(Default)]
pub(super) struct Hub {
    pub outputs: HashMap<String, wal::Sender>,
    points: HashMap<u32, Point>,
    pub needs_alarm: bool,
}
impl Hub {
    pub fn configure(&mut self, doc: &ConfigDocument, handles: &HashMap<String, u32>) {
        self.needs_alarm = false;
        let mut old = std::mem::take(&mut self.points);
        for p in doc
            .channels
            .iter()
            .flat_map(|c| &c.devices)
            .flat_map(|d| &d.points)
        {
            let h = handles[&p.id];
            let mut point = old
                .remove(&h)
                .filter(|o| o.policy == p.storage)
                .unwrap_or_else(|| Point {
                    id: p.id.clone(),
                    policy: p.storage,
                    last: None,
                    low: false,
                    alarm: false,
                });
            point.low = p.priority == Priority::Low;
            self.needs_alarm |= p.storage == StoragePolicy::AlarmOnly;
            self.points.insert(h, point);
        }
    }
    pub fn samples(&mut self, samples: &[Sample], alarm: impl Fn(u32) -> bool) {
        if self.outputs.is_empty() {
            return;
        }
        let mut batch = vec![];
        for s in samples {
            if let Some(p) = self.points.get_mut(&s.point) {
                if p.keep(s, p.policy == StoragePolicy::AlarmOnly && alarm(s.point)) {
                    batch.push((
                        StoredSample {
                            point_id: p.id.clone(),
                            sample: Some(s.clone().into()),
                        },
                        p.low,
                    ))
                }
            }
        }
        if !batch.is_empty() {
            for tx in self.outputs.values() {
                let _ = tx.send(wal::Input::Samples(batch.clone()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_m6_02_on_change_compares_last_stored_and_quality() {
        let mut policy = Point {
            id: "p".into(),
            low: false,
            policy: StoragePolicy::OnChange { deadband: 1. },
            last: None,
            alarm: false,
        };
        let mut s = Sample {
            point: 1,
            value: Value::F64(0.),
            quality: Quality::good(),
            source_ts: 0,
            server_ts: 0,
            flags: 0,
        };
        for (value, expected) in [
            (Value::F64(0.), true),
            (Value::F64(1.), false),
            (Value::F64(1.1), true),
            (Value::I64(i64::MAX), true),
            (Value::I64(i64::MAX - 1), false),
            (Value::I64(i64::MAX - 2), true),
            (Value::Bool(true), true),
            (Value::Bool(true), false),
            (Value::Bool(false), true),
            (Value::Str("a".into()), true),
            (Value::Str("a".into()), false),
            (Value::Str("b".into()), true),
        ] {
            s.value = value;
            assert_eq!(policy.keep(&s, false), expected);
        }
        s.quality = Quality::bad(Quality::INVALID_VALUE);
        assert!(policy.keep(&s, false));
    }
}
