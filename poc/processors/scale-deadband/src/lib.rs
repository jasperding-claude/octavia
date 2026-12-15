//! Scale + NaN filter + deadband operator for Octavia, as a WebAssembly module.
//!
//! ABI (all exports are `extern "C"`):
//! - `version() -> u32`
//! - `configure(scale: f64, offset: f64, deadband: f64)`
//! - `reserve(n: u32) -> *mut Rec`   host writes `n` records here
//! - `process(n: u32) -> u32`        returns how many records changed beyond the deadband
//!
//! Per record: value = value * scale + offset; Bad quality or non-finite values are
//! never "changed"; a value is "changed" when |value - last| > deadband, where `last`
//! is the last value that was reported as changed for the same handle.
//! v2 additionally clamps the scaled value to [-1e6, 1e6] and marks it Uncertain if clamped.

#![no_std]

extern crate alloc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Rec {
    pub value: f64,
    pub handle: u32,
    pub quality: u32,
    pub changed: u32,
    pub _pad: u32,
}

struct State {
    scale: f64,
    offset: f64,
    deadband: f64,
    buf: Vec<Rec>,
    last: Vec<f64>,
}

struct Global(UnsafeCell<State>);
// Safety: wasm32-unknown-unknown modules are single-threaded.
unsafe impl Sync for Global {}

static STATE: Global = Global(UnsafeCell::new(State {
    scale: 1.0,
    offset: 0.0,
    deadband: 0.0,
    buf: Vec::new(),
    last: Vec::new(),
}));

fn state() -> &'static mut State {
    unsafe { &mut *STATE.0.get() }
}

#[global_allocator]
static ALLOC: dlmalloc::GlobalDlmalloc = dlmalloc::GlobalDlmalloc;

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}

#[no_mangle]
pub extern "C" fn version() -> u32 {
    if cfg!(feature = "v2") { 2 } else { 1 }
}

#[no_mangle]
pub extern "C" fn configure(scale: f64, offset: f64, deadband: f64) {
    let s = state();
    s.scale = scale;
    s.offset = offset;
    s.deadband = deadband;
}

#[no_mangle]
pub extern "C" fn reserve(n: u32) -> *mut Rec {
    let s = state();
    let empty = Rec { value: 0.0, handle: 0, quality: 0, changed: 0, _pad: 0 };
    s.buf.clear();
    s.buf.resize(n as usize, empty);
    s.buf.as_mut_ptr()
}

#[no_mangle]
pub extern "C" fn process(n: u32) -> u32 {
    // Test-only variant: a buggy operator that never returns. The host's fuel limit must stop it.
    #[cfg(feature = "runaway")]
    loop {
        unsafe { core::ptr::read_volatile(&n) };
    }
    #[allow(unreachable_code)]
    let s = state();
    let n = (n as usize).min(s.buf.len());
    let mut changed = 0;
    for i in 0..n {
        let mut r = s.buf[i];
        r.changed = 0;
        if r.quality < 2 && r.value.is_finite() {
            r.value = r.value * s.scale + s.offset;
            if cfg!(feature = "v2") && (r.value > 1e6 || r.value < -1e6) {
                r.value = r.value.clamp(-1e6, 1e6);
                r.quality = 1;
            }
            let h = r.handle as usize;
            if h >= s.last.len() {
                s.last.resize(h + 1, f64::NAN);
            }
            let last = s.last[h];
            if last.is_nan() || (r.value - last).abs() > s.deadband {
                s.last[h] = r.value;
                r.changed = 1;
                changed += 1;
            }
        } else {
            r.quality = 2;
        }
        s.buf[i] = r;
    }
    changed
}
