# Simulator

Join terms with +. Arguments use key=value, for example
`sine(amp=2,period=4s)+const(v=3)`. Times are seconds or durations such as 50ms.
Supported terms and keys (defaults shown where optional) are

- const(v), including plain text for string points
- sine, square, triangle and sawtooth (amp=1,period=1,offset=0,phase=0), phase in radians
- walk(step=1,min=-100,max=100,seed=device seed), starting at clamped zero with one signed step per second
- lag(target,tau=1,noise=0,seed=device seed), from zero with uniform noise per millisecond
- steps(values=1;5;3,hold=1), repeating
- csv(file,column,speed=1,loop=true), header name or zero-based index, rows per second

Numeric output supports float, int (truncate), bool (>0.5).
Session params accept seed and faults. Each fault uses type, start (default 0)
or every (first occurrence after that interval), for (default 1s),
probability per occurrence and optional points (addresses or numeric handles).
Types are comm, slow (delay), freeze, spike (magnitude), drift (rate),
limit (value and direction above/below), quality (quality uncertain/bad,
optional subcode, default INVALID_VALUE), invalid (value nan/inf/-inf/negative).
Write fault JSON as a string to _fault for immediate activation.
