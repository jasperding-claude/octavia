//! Synchronous component calls. Run on a blocking worker.
use anyhow::{ensure, Result};
use std::{collections::BTreeMap, path::Path};
use wasmtime::{
    component::{Component, Linker},
    Config, Engine, Store, StoreLimits, StoreLimitsBuilder,
};
wasmtime::component::bindgen!({path:"../../wit/processor.wit",world:"processor"});
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub fuel: u64,
    pub memory: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            fuel: 500_000_000,
            memory: 16 << 20,
        }
    }
}
#[derive(Clone)]
pub struct Module {
    component: Component,
    limits: Limits,
}
type Live = (Processor, Store<StoreLimits>);
impl Module {
    pub fn load(path: impl AsRef<Path>, limits: Limits) -> Result<Self> {
        let engine = Engine::new(Config::new().wasm_component_model(true).consume_fuel(true))?;
        Ok(Self {
            component: Component::from_file(&engine, path)?,
            limits,
        })
    }
    fn start(&self) -> Result<Live> {
        let engine = self.component.engine();
        let mut linker = Linker::new(engine);
        linker.define_unknown_imports_as_traps(&self.component)?;
        let mut store = Store::new(
            engine,
            StoreLimitsBuilder::new()
                .memory_size(self.limits.memory)
                .memories(1)
                .trap_on_grow_failure(true)
                .build(),
        );
        store.limiter(|l| l);
        store.set_fuel(self.limits.fuel)?;
        let guest = Processor::instantiate(&mut store, &self.component, &linker)?;
        Ok((guest, store))
    }
    pub fn instantiate(&self) -> Result<Instance> {
        Ok(Instance {
            module: self.clone(),
            live: Some(self.start()?),
            checkpoint: None,
            params: BTreeMap::new(),
        })
    }
}
pub struct Instance {
    module: Module,
    live: Option<Live>,
    checkpoint: Option<Vec<u8>>,
    params: BTreeMap<u32, String>,
}
impl Instance {
    fn recover(&mut self) -> Result<()> {
        let (guest, mut store) = self.module.start()?;
        if let Some(bytes) = &self.checkpoint {
            store.set_fuel(self.module.limits.fuel)?;
            guest
                .call_restore(&mut store, bytes)?
                .map_err(anyhow::Error::msg)?;
        }
        for (point, p) in &self.params {
            store.set_fuel(self.module.limits.fuel)?;
            guest
                .call_configure(&mut store, *point, p)?
                .map_err(anyhow::Error::msg)?;
        }
        self.live = Some((guest, store));
        Ok(())
    }
    fn call<T>(
        &mut self,
        f: impl FnOnce(&Processor, &mut Store<StoreLimits>) -> Result<T>,
    ) -> Result<T> {
        if self.live.is_none() {
            self.recover()?
        }
        let (guest, store) = self
            .live
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("missing guest"))?;
        store.set_fuel(self.module.limits.fuel)?;
        let result = f(guest, store);
        if result.is_err() {
            self.live = None;
            let _ = self.recover();
        }
        result
    }
    pub fn describe(&mut self) -> Result<String> {
        self.call(|g, s| g.call_describe(s))
    }
    pub fn configure(&mut self, point: u32, p: &str) -> Result<()> {
        self.call(|g, s| g.call_configure(s, point, p))?
            .map_err(anyhow::Error::msg)?;
        self.params.insert(point, p.into());
        Ok(())
    }
    pub fn process(&mut self, input: &[Sample]) -> Result<Vec<Output>> {
        self.call(|g, s| {
            let out = g.call_process(s, input)?;
            ensure!(out.len() == input.len(), "wrong result length");
            ensure!(
                out.iter()
                    .zip(input)
                    .all(|(o, i)| o.quality < 0xc000 && o.quality >> 14 >= i.quality >> 14),
                "invalid quality"
            );
            Ok(out)
        })
    }
    pub fn snapshot(&mut self) -> Result<Vec<u8>> {
        let bytes = self.call(|g, s| g.call_snapshot(s))?;
        self.checkpoint = Some(bytes.clone());
        self.params.clear();
        Ok(bytes)
    }
    pub fn restore(&mut self, bytes: &[u8]) -> Result<()> {
        self.call(|g, s| g.call_restore(s, bytes))?
            .map_err(anyhow::Error::msg)?;
        self.checkpoint = Some(bytes.to_owned());
        self.params.clear();
        Ok(())
    }
}
