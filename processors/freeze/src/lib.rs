include!("../../common.rs");
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Params {
    duration_ms: i64,
    #[serde(default)]
    tolerance: f64,
}

#[derive(Serialize, Deserialize)]
struct State {
    p: Params,
    start: Option<(f64, i64)>,
}
impl State {
    fn new(p: Params) -> Result<Self, String> {
        if p.duration_ms <= 0 || p.tolerance < 0. {
            return Err("need positive duration_ms and nonnegative tolerance".into());
        }
        Ok(Self { start: None, p })
    }
    fn apply(&mut self, s: Sample, o: &mut Output) {
        let x = s.value;
        let p = &self.p;
        if !x.is_finite() {
            return;
        }
        if let Some((v, t)) = self.start {
            if s.ts >= t && (x - v).abs() <= p.tolerance {
                if s.ts.saturating_sub(t) >= p.duration_ms {
                    o.quality = 0x4005
                }
                return;
            }
        }
        self.start = Some((x, s.ts));
    }
}
#[cfg(test)]
fn cases() {
    use serde_json::json;
    assert!(Operator::configure(1, json!({"duration_ms":0}).to_string()).is_err());
    set(json!({"duration_ms":5,"tolerance":1}));
    sample(0.);
    assert_eq!(run(1, 1., 5, 0).quality, 0x4005);
    assert_eq!(run(1, 2., 6, 0).quality, 0);
    assert!(Operator::configure(1, json!({"duration_ms":1,"tolerance":-1}).to_string()).is_err());
    set(json!({"duration_ms":1}));
    sample(3.);
    assert_eq!(run(1, 3., 1, 0).quality, 0x4005);
}
