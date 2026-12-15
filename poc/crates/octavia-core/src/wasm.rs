//! Host side of WebAssembly processing operators. A module is sandboxed: it only sees
//! its own linear memory, gets a fuel budget per batch, and a trap or bad output
//! never reaches the engine — the batch passes through unprocessed instead.

use anyhow::{anyhow, Context, Result};
use wasmtime::{Config, Engine, Instance, Memory, Module, Store, TypedFunc};

use crate::driver::Sample;

const REC_SIZE: usize = 24; // value f64, handle u32, quality u32, changed u32, pad u32

pub struct Operator {
    store: Store<()>,
    memory: Memory,
    reserve: TypedFunc<u32, u32>,
    process: TypedFunc<u32, u32>,
    pub version: u32,
    pub path: String,
    fuel: u64,
}

pub fn engine() -> Engine {
    let mut cfg = Config::new();
    cfg.consume_fuel(true);
    Engine::new(&cfg).expect("wasmtime engine")
}

impl Operator {
    pub fn load(engine: &Engine, path: &str, scale: f64, offset: f64, deadband: f64, fuel: u64) -> Result<Self> {
        let module = Module::from_file(engine, path).map_err(anyhow::Error::from).with_context(|| format!("load {path}"))?;
        let mut store = Store::new(engine, ());
        store.set_fuel(fuel)?;
        let instance = Instance::new(&mut store, &module, &[])?;
        let memory = instance.get_memory(&mut store, "memory").ok_or_else(|| anyhow!("no memory export"))?;
        let version: TypedFunc<(), u32> = instance.get_typed_func(&mut store, "version")?;
        let configure: TypedFunc<(f64, f64, f64), ()> = instance.get_typed_func(&mut store, "configure")?;
        let reserve = instance.get_typed_func(&mut store, "reserve")?;
        let process = instance.get_typed_func(&mut store, "process")?;
        let version = version.call(&mut store, ())?;
        configure.call(&mut store, (scale, offset, deadband))?;
        Ok(Self { store, memory, reserve, process, version, path: path.to_string(), fuel })
    }

    /// Runs the operator over the batch in place. Returns a `changed` flag per sample.
    pub fn run(&mut self, samples: &mut [Sample]) -> Result<Vec<bool>> {
        let n = samples.len();
        self.store.set_fuel(self.fuel)?;
        let ptr = self.reserve.call(&mut self.store, n as u32)? as usize;
        {
            let mem = self.memory.data_mut(&mut self.store);
            let buf = mem.get_mut(ptr..ptr + n * REC_SIZE).ok_or_else(|| anyhow!("reserve out of bounds"))?;
            for (i, s) in samples.iter().enumerate() {
                let r = &mut buf[i * REC_SIZE..(i + 1) * REC_SIZE];
                r[0..8].copy_from_slice(&s.value.to_le_bytes());
                r[8..12].copy_from_slice(&s.handle.to_le_bytes());
                r[12..16].copy_from_slice(&s.quality.to_le_bytes());
                r[16..24].fill(0);
            }
        }
        self.process.call(&mut self.store, n as u32)?;
        let mem = self.memory.data(&self.store);
        let buf = mem.get(ptr..ptr + n * REC_SIZE).ok_or_else(|| anyhow!("output out of bounds"))?;
        let mut changed = Vec::with_capacity(n);
        for (i, s) in samples.iter_mut().enumerate() {
            let r = &buf[i * REC_SIZE..(i + 1) * REC_SIZE];
            s.value = f64::from_le_bytes(r[0..8].try_into().unwrap());
            s.quality = u32::from_le_bytes(r[12..16].try_into().unwrap());
            changed.push(u32::from_le_bytes(r[16..20].try_into().unwrap()) != 0);
        }
        Ok(changed)
    }
}
