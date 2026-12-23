//! Browser/worker host bridge for the optional Type 4 wasm JIT.
//!
//! `examples/ps-jit-host.mjs` installs `globalThis.__torcularPsJit`; at the
//! first document open this module attaches the raw wasm exports (memory +
//! `__indirect_function_table` from `--keep-lld-exports`) and registers a
//! batch executor with `torcular-content`.  The hot path is a direct wasm
//! `call_indirect` through content's stub pool (`ps_jit::call_slot`); the JS
//! host only runs during compile/free (control plane).
//!
//! If the host or table is absent, or any compile/eval step fails, the
//! executor returns `None` and content keeps the interpreter path.

#[cfg(target_arch = "wasm32")]
mod imp {
    use std::cell::{Cell, RefCell};

    use wasm_bindgen::prelude::*;

    use torcular_content::ps_jit::{
        call_slot, compile_with, slot_table_index, MemoryMode, SCRATCH_BYTES, SLOT_COUNT,
    };

    // Control-plane JS imports (never called in the eval hot path).  The
    // memory/math/table are shared with the main wasm instance; see
    // examples/ps-jit-host.mjs.
    #[wasm_bindgen(inline_js = "
export function ps_jit_host_attach(exports) {
    const h = globalThis.__torcularPsJit;
    return h ? !!h.attach(exports) : false;
}
export function ps_jit_host_compile(ptr, len, slot, flags) {
    const h = globalThis.__torcularPsJit;
    return h ? (h.compile(ptr >>> 0, len >>> 0, slot >>> 0, flags >>> 0) | 0) : -1;
}
export function ps_jit_host_free(slot) {
    const h = globalThis.__torcularPsJit;
    if (h) h.free(slot >>> 0);
}
")]
    extern "C" {
        fn ps_jit_host_attach(exports: JsValue) -> bool;
        fn ps_jit_host_compile(ptr: u32, len: u32, slot: u32, flags: u32) -> i32;
        fn ps_jit_host_free(slot: u32);
    }

    // Raw main-wasm math exports.  The generated JIT module imports these
    // names from `env` when the host attaches them, making transcendental
    // calls wasm->wasm (no JS Math.* in the hot path).  They are also useful
    // if another caller wants a no-JS module.
    macro_rules! math_export {
        ($name:ident, $ty:ty, $body:expr) => {
            #[unsafe(no_mangle)]
            #[inline(never)]
            pub extern "C" fn $name($( $ty )*) -> f32 {
                let f: fn($ty) -> f32 = $body;
                f($( $ty )*)
            }
        };
    }
    // Explicit exports (two-argument variants spelled out below).
    #[wasm_bindgen]
    #[inline(never)]
    pub fn __torcular_ps_sin(x: f32) -> f32 {
        x.sin()
    }
    #[wasm_bindgen]
    #[inline(never)]
    pub fn __torcular_ps_cos(x: f32) -> f32 {
        x.cos()
    }
    #[wasm_bindgen]
    #[inline(never)]
    pub fn __torcular_ps_ln(x: f32) -> f32 {
        x.ln()
    }
    #[wasm_bindgen]
    #[inline(never)]
    pub fn __torcular_ps_log(x: f32) -> f32 {
        x.log10()
    }
    #[wasm_bindgen]
    #[inline(never)]
    pub fn __torcular_ps_exp(x: f32) -> f32 {
        x.exp()
    }
    #[wasm_bindgen]
    #[inline(never)]
    pub fn __torcular_ps_atan2(y: f32, x: f32) -> f32 {
        y.atan2(x)
    }
    #[wasm_bindgen]
    #[inline(never)]
    pub fn __torcular_ps_pow(a: f32, b: f32) -> f32 {
        a.powf(b)
    }

    struct Entry {
        source: String,
        inputs: usize,
        outputs: usize,
        /// Content stub-pool slot; `None` caches a rejected program.
        slot: Option<usize>,
    }

    thread_local! {
        static CACHE: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
        static NEXT_SLOT: Cell<usize> = const { Cell::new(0) };
        static FREE_SLOTS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
        static REGISTERED: Cell<bool> = const { Cell::new(false) };
        /// Reused operand-stack, host-state and tagged-heap scratch region.
        /// The heap is addressed relative to this buffer's pointer, so it
        /// never overlaps the main wasm module's own allocations.
        static SCRATCH: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
    }

    const MAX_PROGRAMS: usize = 64;

    pub(crate) fn ensure_registered() {
        if REGISTERED.with(Cell::get) {
            return;
        }
        if !ps_jit_host_attach(wasm_bindgen::exports()) {
            return;
        }
        torcular_content::set_type4_batch_executor(Some(execute));
        REGISTERED.with(|flag| flag.set(true));
    }

    fn allocate_slot() -> Option<usize> {
        if let Some(slot) = FREE_SLOTS.with(|free| free.borrow_mut().pop()) {
            return Some(slot);
        }
        NEXT_SLOT.with(|next| {
            let slot = next.get();
            if slot >= SLOT_COUNT {
                return None;
            }
            next.set(slot + 1);
            Some(slot)
        })
    }

    fn release_slot(slot: usize) {
        FREE_SLOTS.with(|free| free.borrow_mut().push(slot));
    }

    fn compile_slot(source: &str, inputs: usize, outputs: usize) -> Option<usize> {
        let compiled = compile_with(source, inputs, outputs, MemoryMode::Imported).ok()?;
        let slot = allocate_slot()?;
        let table_slot = slot_table_index(slot);
        let ptr = compiled.bytes.as_ptr() as usize as u32;
        let len = compiled.bytes.len() as u32;
        let status = ps_jit_host_compile(ptr, len, table_slot, 0);
        if status != 0 {
            release_slot(slot);
            return None;
        }
        Some(slot)
    }

    fn free_slot(slot: usize) {
        ps_jit_host_free(slot_table_index(slot));
        release_slot(slot);
    }

    fn slot_for(source: &str, inputs: usize, outputs: usize) -> Option<usize> {
        if let Some(slot) = CACHE.with(|cache| {
            cache
                .borrow()
                .iter()
                .find(|entry| {
                    entry.inputs == inputs && entry.outputs == outputs && entry.source == source
                })
                .map(|entry| entry.slot)
        }) {
            return slot;
        }
        let slot = compile_slot(source, inputs, outputs);
        let evicted = CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            if cache.len() >= MAX_PROGRAMS {
                Some(cache.remove(0).slot)
            } else {
                None
            }
        });
        if let Some(old) = evicted.flatten() {
            free_slot(old);
        }
        CACHE.with(|cache| {
            cache.borrow_mut().push(Entry {
                source: source.to_string(),
                inputs,
                outputs,
                slot,
            });
        });
        slot
    }

    fn execute(
        source: &str,
        inputs: usize,
        outputs: usize,
        input_data: &[f32],
    ) -> Option<Vec<f32>> {
        if inputs == 0 || outputs == 0 || input_data.len() % inputs != 0 {
            return None;
        }
        let slot = slot_for(source, inputs, outputs)?;
        let count = input_data.len() / inputs;
        if count == 0 {
            return Some(Vec::new());
        }
        let mut output = vec![0.0f32; count * outputs];
        let slots = SCRATCH_BYTES as usize / 4;
        let status = SCRATCH.with(|scratch| {
            let Ok(mut scratch) = scratch.try_borrow_mut() else {
                return None;
            };
            if scratch.len() < slots {
                scratch.resize(slots, 0.0);
            }
            Some(call_slot(
                slot,
                scratch.as_ptr() as usize as u32,
                input_data.as_ptr() as usize as u32,
                output.as_mut_ptr() as usize as u32,
                count as u32,
            ))
        })?;
        (status == 0).then_some(output)
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    pub(crate) fn ensure_registered() {}
}

pub(crate) use imp::ensure_registered;
