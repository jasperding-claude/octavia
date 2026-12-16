include!("../../common.rs");
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Params {
    max_jump: Option<f64>,
    window: Option<usize>,
}

#[derive(Serialize, Deserialize)]
struct State {
    p: Params,
    history: std::collections::VecDeque<f64>,
}
impl State {
    fn new(p: Params) -> Result<Self, String> {
        match (p.max_jump, p.window) {
            (Some(j), None) if j >= 0. => (),
            (None, Some(2..)) => (),
            _ => return Err("expected nonnegative max_jump or window >=2".into()),
        }
        Ok(Self {
            history: Default::default(),
            p,
        })
    }
    fn apply(&mut self, s: Sample, o: &mut Output) {
        let x = s.value;
        let p = &self.p;
        if !x.is_finite() {
            return;
        }
        let q = &mut self.history;
        let n = p.window.unwrap_or(1);
        if let Some(&v) = q.back() {
            let spike = if let Some(j) = p.max_jump {
                (x - v).abs() > j
            } else {
                let mean = q.iter().sum::<f64>() / n as f64;
                q.len() == n
                    && (x - mean).abs()
                        > 3. * (q.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n as f64).sqrt()
            };
            if spike {
                o.value = v;
                o.quality = 0x4006;
                return;
            }
        }
        if s.quality >= 0x4000 {
            return;
        }
        if q.len() == n {
            q.pop_front();
        }
        q.push_back(x);
    }
}
#[cfg(test)]
fn cases() {
    use serde_json::json;
    assert!(Operator::configure(1, json!({"window":1}).to_string()).is_err());
    for config in [json!({"max_jump":0}), json!({"window":2})] {
        set(config);
        sample(1.);
        assert_eq!(sample(1.).quality, 0);
        assert_eq!(sample(3.).quality, 0x4006);
        assert_eq!(sample(4.).value, 1.);
    }
    set(json!({"max_jump":2}));
    sample(1.);
    assert_eq!(sample(3.).quality, 0);
    assert_eq!(sample(6.).value, 3.);
}
