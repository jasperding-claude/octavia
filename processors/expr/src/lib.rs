include!("../../common.rs");
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Params {
    expr: String,
}
mod parse;
use parse::{Node, Parser};
#[derive(Serialize, Deserialize)]
struct State {
    tree: Node,
}
impl State {
    fn new(p: Params) -> Result<Self, String> {
        let tree = Parser(&p.expr).parse_all()?;
        Ok(Self { tree })
    }
    fn apply(&mut self, s: Sample, o: &mut Output) {
        let x = s.value;
        o.value = self.tree.eval(x);
        if !o.value.is_finite() {
            o.quality = 0x8007
        }
    }
}
#[cfg(test)]
fn cases() {
    use serde_json::json;
    assert!(Operator::configure(1, json!({"expr":"y+1"}).to_string()).is_err());
    for (expr, y) in [
        ("sqrt(abs(-x)) + max(2,3) * min(1,2)", 5.),
        ("sin(0)+cos(0)-tan(0)+ln(exp(0))+log10(10)", 2.),
        ("2^3^2/(x+4)", 64.),
    ] {
        set(json!({"expr":expr}));
        assert_eq!(sample(4.).value, y);
    }
    for bad in ["x+", "sqrt()", "min(x)", "max(1,)", "1 2", "(x", "sin(x,2)"] {
        assert!(Operator::configure(1, json!({"expr":bad}).to_string()).is_err());
    }
    set(json!({"expr":"sqrt(x)"}));
    assert_eq!(sample(-1.).quality, 0x8007);
}
