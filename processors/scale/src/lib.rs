include!("../../common.rs");
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Params {
    k: Option<f64>,
    b: Option<f64>,
    raw: Option<[f64; 2]>,
    engineering: Option<[f64; 2]>,
}

#[derive(Serialize, Deserialize)]
struct State {
    p: Params,
}
impl State {
    fn new(p: Params) -> Result<Self, String> {
        match (p.raw, p.engineering) {
            (Some([a, b]), Some(_)) if a != b && p.k.is_none() && p.b.is_none() => (),
            (None, None) if p.k.is_some() => (),
            _ => {
                return Err(
                    "provide k and optional b or nonzero raw span and engineering range".into(),
                )
            }
        }
        Ok(Self { p })
    }
    fn apply(&mut self, s: Sample, o: &mut Output) {
        let x = s.value;
        let p = &self.p;
        o.value = if let (Some([a, b]), Some([c, d])) = (p.raw, p.engineering) {
            c + (x - a) / (b - a) * (d - c)
        } else {
            x * p.k.unwrap_or(1.) + p.b.unwrap_or_default()
        };
    }
}
#[cfg(test)]
fn cases() {
    use serde_json::json;
    assert!(Operator::configure(1, json!({"raw":[1,1],"engineering":[0,1]}).to_string()).is_err());
    set(json!({"k":0,"b":2}));
    assert_eq!(sample(4.).value, 2.);
    set(json!({"raw":[1,2],"engineering":[4,6]}));
    assert_eq!(sample(2.).value, 6.);
    set(json!({"k":-2}));
    assert_eq!(sample(3.).value, -6.);
    assert!(Operator::configure(
        1,
        json!({"k":1,"raw":[0,1],"engineering":[2,3]}).to_string()
    )
    .is_err());
}
