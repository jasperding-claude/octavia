use serde::{Deserialize, Serialize};
#[derive(Serialize, Deserialize)]
pub enum Node {
    X,
    Number(f64),
    Call(String, Box<Node>, Option<Box<Node>>),
}
impl Node {
    pub fn eval(&self, x: f64) -> f64 {
        match self {
            Self::X => x,
            Self::Number(v) => *v,
            Self::Call(f, a, b) => {
                let a = a.eval(x);
                let b = b.as_ref().map_or(0., |v| v.eval(x));
                match f.as_str() {
                    "+" => a + b,
                    "-" => a - b,
                    "*" => a * b,
                    "/" => a / b,
                    "^" => a.powf(b),
                    "sqrt" => a.sqrt(),
                    "abs" => a.abs(),
                    "sin" => a.sin(),
                    "cos" => a.cos(),
                    "tan" => a.tan(),
                    "ln" => a.ln(),
                    "log10" => a.log10(),
                    "exp" => a.exp(),
                    "min" => a.min(b),
                    "max" => a.max(b),
                    _ => f64::NAN,
                }
            }
        }
    }
}
pub struct Parser<'a>(pub &'a str);
impl Parser<'_> {
    fn take(&mut self, t: &str) -> bool {
        self.0 = self.0.trim_start();
        if let Some(s) = self.0.strip_prefix(t) {
            self.0 = s;
            true
        } else {
            false
        }
    }
    pub fn parse_all(mut self) -> Result<Node, String> {
        let node = self.parse(0)?;
        if !self.0.trim().is_empty() {
            return Err("unexpected trailing input".into());
        }
        Ok(node)
    }
    fn parse(&mut self, min: u8) -> Result<Node, String> {
        let mut lhs = if self.take("x") {
            Node::X
        } else if self.take("-") {
            Node::Call(
                "-".into(),
                Box::new(Node::Number(0.)),
                Some(Box::new(self.parse(3)?)),
            )
        } else if self.take("+") {
            self.parse(3)?
        } else if self.0.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            let n = self
                .0
                .find(|c: char| !c.is_ascii_digit() && c != '.')
                .unwrap_or(self.0.len());
            let v = self.0[..n].parse().map_err(|_| "invalid number")?;
            self.0 = &self.0[n..];
            Node::Number(v)
        } else {
            let f = [
                "sqrt", "abs", "sin", "cos", "tan", "ln", "log10", "exp", "min", "max",
            ]
            .into_iter()
            .find(|f| self.take(f));
            if !self.take("(") {
                return Err("expected x, number or function".into());
            }
            let a = self.parse(0)?;
            let b = if matches!(f, Some("min" | "max")) {
                if !self.take(",") {
                    return Err("expected second argument".into());
                }
                Some(Box::new(self.parse(0)?))
            } else {
                None
            };
            if !self.take(")") {
                return Err("expected closing parenthesis".into());
            }
            if let Some(f) = f {
                Node::Call(f.into(), Box::new(a), b)
            } else {
                a
            }
        };
        loop {
            self.0 = self.0.trim_start();
            let Some(op) = self.0.chars().next() else {
                break;
            };
            let prec = match op {
                '+' | '-' => 1,
                '*' | '/' => 2,
                '^' => 3,
                _ => break,
            };
            if prec < min {
                break;
            }
            self.0 = &self.0[1..];
            lhs = Node::Call(
                op.to_string(),
                Box::new(lhs),
                Some(Box::new(self.parse(prec + u8::from(op != '^'))?)),
            )
        }
        Ok(lhs)
    }
}
