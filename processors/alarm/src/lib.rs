include!("../../common.rs");
#[derive(Serialize, Deserialize, JsonSchema)]
struct Params {
    ll: Option<f64>,
    l: Option<f64>,
    h: Option<f64>,
    hh: Option<f64>,
    #[serde(default)]
    deadband: f64,
}

#[derive(Serialize, Deserialize)]
struct State {
    p: Params,
    bits: u32,
}
impl State {
    fn new(p: Params) -> Result<Self, String> {
        let levels: Vec<_> = [p.ll, p.l, p.h, p.hh].into_iter().flatten().collect();
        if levels.is_empty() || !levels.is_sorted() || p.deadband < 0. {
            return Err("expected ordered thresholds and nonnegative deadband".into());
        }
        Ok(Self { bits: 0, p })
    }
    fn apply(&mut self, s: Sample, o: &mut Output) {
        let x = s.value;
        let p = &self.p;
        for (i, v) in [p.ll, p.l, p.h, p.hh].into_iter().enumerate() {
            if let Some(v) = v {
                let bit = 1 << i;
                let delta = if i < 2 { v - x } else { x - v };
                if delta >= 0. {
                    self.bits |= bit
                } else if delta < -p.deadband {
                    self.bits &= !bit
                }
            }
        }
        o.flags = self.bits;
    }
}
#[cfg(test)]
fn cases() {
    use serde_json::json;
    assert!(Operator::configure(1, json!({}).to_string()).is_err());
    set(json!({"ll":1,"l":2,"h":5,"hh":6,"deadband":1}));
    assert_eq!(sample(1.).flags, 3);
    assert_eq!(sample(2.).flags, 3);
    assert_eq!(sample(6.).flags, 12);
    assert_eq!(sample(4.).flags, 4);
    assert!(Operator::configure(1, json!({"ll":5,"l":3}).to_string()).is_err());
    assert!(Operator::configure(1, json!({"hh":5,"deadband":-1}).to_string()).is_err());
    set(json!({"h":0,"delay":"1s","severityH":"Major","message":"high"}));
    assert_eq!(sample(0.).flags, 4);
    assert_eq!(sample(-0.1).flags, 0);
}
