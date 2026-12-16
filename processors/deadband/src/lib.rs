include!("../../common.rs");
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Params {
    absolute: Option<f64>,
    percent: Option<f64>,
}

#[derive(Serialize, Deserialize)]
struct State {
    p: Params,
    last: Option<f64>,
}
impl State {
    fn new(p: Params) -> Result<Self, String> {
        if p.absolute.is_some() == p.percent.is_some()
            || p.absolute.or(p.percent).is_some_and(|b| b < 0.)
        {
            return Err("expected one nonnegative absolute or percent band".into());
        }
        Ok(Self { last: None, p })
    }
    fn apply(&mut self, s: Sample, o: &mut Output) {
        let x = s.value;
        let p = &self.p;
        if !x.is_finite() {
            return;
        }
        if let Some(v) = self.last {
            if (x - v).abs()
                <= p.absolute
                    .unwrap_or_else(|| v.abs() * p.percent.unwrap_or_default() / 100.)
            {
                o.keep = false;
                return;
            }
        }
        self.last = Some(x);
    }
}
#[cfg(test)]
fn cases() {
    use serde_json::json;
    assert!(Operator::configure(1, json!({}).to_string()).is_err());
    set(json!({"absolute":0}));
    assert!(sample(1.).keep);
    assert!(!sample(1.).keep);
    set(json!({"percent":10}));
    assert!(sample(-10.).keep);
    assert!(!sample(-11.).keep);
    assert!(sample(-12.).keep);
    assert!(Operator::configure(1, json!({"absolute":-1}).to_string()).is_err());
    assert!(Operator::configure(1, json!({"percent":-1}).to_string()).is_err());
}
