include!("../../common.rs");
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Params {
    min: f64,
    max: f64,
    #[serde(default)]
    clamp: bool,
}

#[derive(Serialize, Deserialize)]
struct State {
    p: Params,
}
impl State {
    fn new(p: Params) -> Result<Self, String> {
        if p.min > p.max {
            return Err("min exceeds max".into());
        }
        Ok(Self { p })
    }
    fn apply(&mut self, s: Sample, o: &mut Output) {
        let x = s.value;
        let p = &self.p;
        if x < p.min || x > p.max {
            o.quality = 0x4004;
            if p.clamp {
                o.value = x.clamp(p.min, p.max)
            }
        }
    }
}
#[cfg(test)]
fn cases() {
    use serde_json::json;
    assert!(Operator::configure(1, json!({"min":2,"max":1}).to_string()).is_err());
    set(json!({"min":0,"max":1,"clamp":true}));
    assert_eq!(sample(0.).quality, 0);
    assert_eq!(sample(2.).value, 1.);
    assert_eq!(sample(-1.).quality, 0x4004);
    set(json!({"min":1,"max":1}));
    assert_eq!(sample(1.).quality, 0);
    assert_eq!(sample(2.).value, 2.);
}
