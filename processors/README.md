# Processor components

Run `cargo build --release --target wasm32-wasip2` here. The default members exclude the two failure fixtures in `testing/`. Copy an operator's `plugin.json` and its named module from `target/wasm32-wasip2/release/` into `plugins/<id>/<version>/`. Sign the directory for production. The integration harness uses a temporary development catalog.

A short name such as `scale` resolves to `octavia.processor.scale`. A version requirement can follow `@`. Parameters are fields of the step itself. Template overrides replace the complete parameter set of the first matching `use` in the expanded template.

```yaml
pipelineTemplates:
  temperature:
    - { use: scale, k: 0.1, b: 1 }
    - { use: smooth, mode: mean, window: 4 }
# On a point
pipeline:
  - use: tpl/temperature
    overrides: [{ use: scale, k: 0.2 }]
```

| Operator | Parameters and behavior |
| --- | --- |
| scale | `k` and optional `b` (default zero), or two endpoint pairs `raw` and `engineering`. |
| expr | `expr` uses variable `x`, arithmetic, right-associative `^`, parentheses, sqrt, abs, sin, cos, tan, ln, log10, exp, min and max. |
| null-filter | `mode` is `drop` or `bad` for nonfinite numbers. Set `negative` to true to include negative values. |
| range | Inclusive `min` and `max`. Optional `clamp` defaults to false. |
| spike | `max_jump` from the last good value, or `window` of at least two good values for a three-population-standard-deviation test after warmup. |
| smooth | `mode` is `mean` or `median` with positive `window`, or `ema` with `alpha` in (0, 1]. |
| deadband | `absolute` or `percent` of the magnitude of the last emitted value. Equal-to-band changes are suppressed. |
| round | `decimals` (0–15) or `significant` (1–16). Halfway cases round away from zero. |
| freeze | Positive `duration_ms` measured by source timestamps, with optional nonnegative `tolerance` from the anchor value (default zero). |
| alarm | One or more of `ll`, `l`, `h`, `hh` set bits 0–3 respectively on reaching the limit. Clearing requires returning beyond `deadband` (default zero). |

Strings bypass processing. Integers and booleans travel through all stages as f64. The final conversion rounds integers and treats values greater than 0.5 as true. Operator statistics in each device snapshot use `reads` for batch calls and `failures` for failed calls. Latency percentiles use the latest 512 calls.

Run the timing case from the repository root with `cargo test --release -p octavia-tests --test m4 ac_m4_08 -- --ignored --nocapture`. It times submission through receipt of the processed batch, including shard scheduling and all five stages.
