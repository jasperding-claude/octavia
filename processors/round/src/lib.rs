include!("../../common.rs");
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Params {
    decimals: Option<i32>,
    significant: Option<i32>,
}

#[derive(Serialize, Deserialize)]
struct State {
    p: Params,
}
impl State {
    fn new(p: Params) -> Result<Self, String> {
        if !matches!(
            (p.decimals, p.significant),
            (Some(0..=15), None) | (None, Some(1..=16))
        ) {
            return Err("expected decimals 0..15 or significant 1..16".into());
        }
        Ok(Self { p })
    }
    fn apply(&mut self, s: Sample, o: &mut Output) {
        let x = s.value;
        let p = &self.p;
        if x == 0. || !x.is_finite() {
            return;
        }
        let n = p.decimals.unwrap_or_else(|| {
            p.significant.unwrap_or_default() - 1 - x.abs().log10().floor() as i32
        });
        let f = 10f64.powi(n);
        if (x * f).is_finite() && f > 0. {
            o.value = (x * f).round() / f
        }
    }
}
#[cfg(test)]
fn cases() {
    use serde_json::json;
    assert!(Operator::configure(1, json!({"significant":0}).to_string()).is_err());
    set(json!({"decimals":0}));
    assert_eq!(sample(-1.5).value, -2.);
    set(json!({"significant":1}));
    assert_eq!(sample(129.).value, 100.);
    assert_eq!(sample(0.).value, 0.);
    for bad in [
        json!({"decimals":-1}),
        json!({"decimals":16}),
        json!({"significant":17}),
    ] {
        assert!(Operator::configure(1, bad.to_string()).is_err());
    }
    set(json!({"decimals":2}));
    assert_eq!(sample(1.234).value, 1.23);
}
