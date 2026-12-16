include!("../../common.rs");
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Params {
    mode: Mode,
    alpha: Option<f64>,
    window: Option<usize>,
}
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Mean,
    Median,
    Ema,
}
#[derive(Serialize, Deserialize)]
struct State {
    p: Params,
    history: std::collections::VecDeque<f64>,
}
impl State {
    fn new(p: Params) -> Result<Self, String> {
        match (p.mode, p.alpha, p.window) {
            (Mode::Ema, Some(a), None) if a > 0. && a <= 1. => (),
            (Mode::Mean | Mode::Median, None, Some(1..)) => (),
            _ => {
                return Err(
                    "ema requires alpha in (0,1], mean/median require positive window".into(),
                )
            }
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
        if let Some(a) = p.alpha {
            o.value = q.back().map_or(x, |v| a * x + (1. - a) * v);
            q.clear();
            q.push_back(o.value);
            return;
        }
        if q.len() == n {
            q.pop_front();
        }
        q.push_back(x);
        o.value = if matches!(p.mode, Mode::Mean) {
            q.iter().sum::<f64>() / q.len() as f64
        } else {
            let mut v: Vec<_> = q.iter().copied().collect();
            v.sort_unstable_by(f64::total_cmp);
            v[v.len() / 2].midpoint(v[(v.len() - 1) / 2])
        };
    }
}
#[cfg(test)]
fn cases() {
    use serde_json::json;
    assert!(Operator::configure(1, json!({"mode":"ema","alpha":0}).to_string()).is_err());
    for mode in ["mean", "median"] {
        set(json!({"mode":mode,"window":2}));
        sample(1.);
        assert_eq!(sample(3.).value, 2.);
        assert_eq!(sample(7.).value, 5.);
    }
    set(json!({"mode":"ema","alpha":1}));
    assert_eq!(sample(4.).value, 4.);
    assert!(Operator::configure(1, json!({"mode":"mean","window":0}).to_string()).is_err());
    set(json!({"mode":"median","window":3}));
    sample(1.);
    sample(7.);
    assert_eq!(sample(2.).value, 2.);
    set(json!({"mode":"ema","alpha":0.5}));
    sample(1.);
    run(1, 50., 0, 0x8001);
    assert_eq!(sample(3.).value, 2.);
}
