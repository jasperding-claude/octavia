use anyhow::{bail, ensure, Context, Result};
use std::{collections::HashMap, f64::consts::TAU};
pub type Wave = Box<dyn FnMut(f64) -> f64 + Send>;
pub fn seconds(s: &str) -> Result<f64> {
    let v = s
        .parse()
        .or_else(|_| humantime::parse_duration(s).map(|d| d.as_secs_f64()))?;
    ensure!(v >= 0. && v.is_finite(), "invalid time");
    Ok(v)
}
// SplitMix64 indexed by step, independent of request frequency and ordering.
pub fn random(seed: u64, i: u64) -> f64 {
    let mut x = seed.wrapping_add(i.wrapping_add(1).wrapping_mul(0x9e3779b97f4a7c15));
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    ((x ^ (x >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}
pub fn parse(address: &str, seed: u64) -> Result<Wave> {
    let mut waves = address
        .split('+')
        .map(|s| term(s.trim(), seed))
        .collect::<Result<Vec<_>>>()?;
    Ok(Box::new(move |t| waves.iter_mut().map(|w| w(t)).sum()))
}
fn term(s: &str, seed: u64) -> Result<Wave> {
    let (k, body) = s
        .strip_suffix(')')
        .and_then(|x| x.split_once('('))
        .context("expected kind(key=value)")?;
    let mut args = HashMap::new();
    for arg in body.split(',').filter(|_| !body.is_empty()) {
        let (name, val) = arg.split_once('=').context("expected key=value")?;
        ensure!(
            args.insert(name.trim(), val.trim()).is_none(),
            "duplicate key"
        );
    }
    macro_rules! get {
        ($key:literal,$default:expr) => {
            args.remove($key).unwrap_or($default)
        };
        ($key:literal) => {
            args.remove($key).context($key)?
        };
    }
    macro_rules! num {
        ($($a:tt)*) => {{
            let n = get!($($a)*).parse::<f64>()?;
            ensure!(n.is_finite(), "nonfinite");
            n
        }};
    }
    let wave: Wave = match k {
        "const" => {
            let x = num!("v");
            Box::new(move |_| x)
        }
        "sine" | "triangle" | "square" | "sawtooth" => {
            let a = num!("amp", "1");
            let p = seconds(get!("period", "1"))?;
            ensure!(p > 0., "period");
            let b = num!("offset", "0");
            let phase = num!("phase", "0") / TAU;
            let kind = k.to_owned();
            Box::new(move |t| {
                let x = (t / p + phase).rem_euclid(1.);
                b + a * match kind.as_str() {
                    "sine" => (TAU * x).sin(),
                    "square" => {
                        if x < 0.5 {
                            1.
                        } else {
                            -1.
                        }
                    }
                    "triangle" => 1. - 4. * (x - 0.5).abs(),
                    _ => 2. * x - 1.,
                }
            })
        }
        "walk" | "lag" => {
            let seed = args
                .remove("seed")
                .map(str::parse)
                .transpose()?
                .unwrap_or(seed);
            if k == "walk" {
                let step = num!("step", "1");
                let lo = num!("min", "-100");
                let hi = num!("max", "100");
                ensure!(lo <= hi, "bounds");
                // Cache the last position. Rewind for a freeze or out-of-order read
                // without retaining one value per second for the session lifetime.
                let initial = 0f64.clamp(lo, hi);
                let (mut index, mut value) = (0, initial);
                Box::new(move |t| {
                    let target = t as u64;
                    if target < index {
                        index = 0;
                        value = initial;
                    }
                    while index < target {
                        index += 1;
                        let delta = if random(seed, index) < 0.5 {
                            step
                        } else {
                            -step
                        };
                        value = (value + delta).clamp(lo, hi);
                    }
                    value
                })
            } else {
                let target = num!("target");
                let tau = seconds(get!("tau", "1"))?;
                ensure!(tau > 0., "tau");
                let noise = num!("noise", "0");
                Box::new(move |t| {
                    target * (1. - (-t / tau).exp())
                        + noise * (2. * random(seed, (t * 1000.) as u64) - 1.)
                })
            }
        }
        "steps" | "csv" => {
            let (values, speed, repeat): (Vec<f64>, _, _) = if k == "steps" {
                let hold = seconds(get!("hold", "1"))?;
                ensure!(hold > 0., "hold");
                (
                    get!("values")
                        .split(';')
                        .map(str::parse)
                        .collect::<Result<_, _>>()?,
                    1. / hold,
                    true,
                )
            } else {
                let mut r = csv::Reader::from_path(get!("file"))?;
                let col = get!("column");
                let i = r
                    .headers()?
                    .iter()
                    .position(|h| h == col)
                    .or_else(|| col.parse().ok())
                    .context("column")?;
                let mut v = vec![];
                for row in r.records() {
                    v.push(row?.get(i).context("column")?.parse()?)
                }
                (v, num!("speed", "1"), get!("loop", "true").parse()?)
            };
            ensure!(!values.is_empty() && speed > 0., "sequence");
            Box::new(move |t| {
                let i = (t * speed) as usize;
                values[if repeat {
                    i % values.len()
                } else {
                    i.min(values.len() - 1)
                }]
            })
        }
        _ => bail!("unknown waveform"),
    };
    ensure!(args.is_empty(), "unknown argument");
    Ok(wave)
}
