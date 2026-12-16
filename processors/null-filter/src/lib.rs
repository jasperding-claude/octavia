include!("../../common.rs");
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Params {
    mode: Mode,
    #[serde(default)]
    negative: bool,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Drop,
    Bad,
}
#[derive(Serialize, Deserialize)]
struct State {
    p: Params,
}
impl State {
    fn new(p: Params) -> Result<Self, String> {
        Ok(Self { p })
    }
    fn apply(&mut self, s: Sample, o: &mut Output) {
        let x = s.value;
        let p = &self.p;
        if !x.is_finite() || p.negative && x < 0. {
            match p.mode {
                Mode::Drop => o.keep = false,
                Mode::Bad if o.quality < 0x8000 => o.quality = 0x8007,
                _ => (),
            }
        }
    }
}
#[cfg(test)]
fn cases() {
    use serde_json::json;
    assert!(Operator::configure(1, json!({}).to_string()).is_err());
    set(json!({"mode":"drop","negative":true}));
    assert!(!sample(-1.).keep);
    assert!(sample(0.).keep);
    assert!(!sample(f64::NAN).keep);
    set(json!({"mode":"bad"}));
    assert_eq!(sample(f64::INFINITY).quality, 0x8007);
    assert_eq!(sample(-1.).quality, 0);
    set(json!({"mode":"drop"}));
    assert!(!run(1, f64::NEG_INFINITY, 0, 0x8001).keep);
}
