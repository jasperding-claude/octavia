use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
wit_bindgen::generate!({path:"../../wit/processor.wit"});
struct Operator;
// Keep handles sorted, so ordered device reads normally advance one slot.
// Sparse or interleaved reads fall back to a binary search.
thread_local! {static STATES:RefCell<Vec<(u32,State)>>=const{RefCell::new(Vec::new())};}
impl Guest for Operator {
    fn describe() -> String {
        serde_json::json!({"id":concat!("octavia.processor.",env!("CARGO_PKG_NAME")),"version":env!("CARGO_PKG_VERSION"),"paramsSchema":schemars::schema_for!(Params)}).to_string()
    }
    fn configure(point: u32, params: String) -> Result<(), String> {
        let p = serde_json::from_str(&params).map_err(|e| e.to_string())?;
        let state = State::new(p)?;
        STATES.with_borrow_mut(|m| match m.binary_search_by_key(&point, |v| v.0) {
            Ok(i) => m[i].1 = state,
            Err(i) => m.insert(i, (point, state)),
        });
        Ok(())
    }
    fn process(batch: Vec<Sample>) -> Vec<Output> {
        STATES.with_borrow_mut(|m| {
            let mut next = 0;
            batch
                .into_iter()
                .map(|s| {
                    let mut out = Output {
                        value: s.value,
                        quality: s.quality,
                        flags: 0,
                        keep: true,
                    };
                    if s.quality < 0x8000 || env!("CARGO_PKG_NAME") == "null-filter" {
                        let index = if m.get(next).is_some_and(|v| v.0 == s.point) {
                            Some(next)
                        } else {
                            m.binary_search_by_key(&s.point, |v| v.0).ok()
                        };
                        if let Some(i) = index {
                            next = i + 1;
                            m[i].1.apply(s, &mut out);
                        }
                    }
                    out
                })
                .collect()
        })
    }
    fn snapshot() -> Vec<u8> {
        STATES.with_borrow(|m| serde_json::to_vec(m).unwrap_or_default())
    }
    fn restore(state: Vec<u8>) -> Result<(), String> {
        let map: Vec<(u32, State)> = serde_json::from_slice(&state).map_err(|e| e.to_string())?;
        if map.windows(2).any(|w| w[0].0 >= w[1].0) {
            return Err("invalid snapshot point order".into());
        }
        STATES.with_borrow_mut(|m| *m = map);
        Ok(())
    }
}
// wit-bindgen generates the component ABI.
#[allow(unsafe_code)]
mod abi {
    use super::*;
    export!(Operator);
}
#[cfg(test)]
fn run(point: u32, value: f64, ts: i64, quality: u16) -> Output {
    Operator::process(vec![Sample {
        point,
        value,
        ts,
        quality,
    }])[0]
}
#[test]
fn ac_m4_01_exports() {
    let desc: serde_json::Value = serde_json::from_str(&Operator::describe()).unwrap();
    assert!(desc["paramsSchema"].is_object());
    assert!(Operator::configure(1, "?".into()).is_err());
    assert!(Operator::restore(vec![0]).is_err());
    cases();
    let snapshot = Operator::snapshot();
    STATES.with_borrow_mut(|m| m.clear());
    Operator::restore(snapshot.clone()).unwrap();
    assert_eq!(Operator::snapshot(), snapshot);
    assert_eq!(run(1, 1., 1, 0x8001).quality, 0x8001);
    assert!(run(1, 1., 2, 0x4001).quality >= 0x4000);
}
#[cfg(test)]
fn set(params: serde_json::Value) {
    Operator::configure(1, params.to_string()).unwrap()
}
#[cfg(test)]
fn sample(x: f64) -> Output {
    run(1, x, 0, 0)
}
