//! JS debug bridge for the PostScript VM.
//!
//! The register names, snapshot fields and control semantics are the contract
//! documented in `docs/notes/ps-vm-debug-registers.md`.  The bridge is a thin
//! wasm-bindgen wrapper; all hot-path state lives in `torcular_content::ps_vm`
//! and is gated by `debug_enabled` there.

use super::*;
use std::sync::Arc;
use torcular_content::ps_ir::PsProgram;
use torcular_content::ps_vm::{
    compile_program_spanned, parse_ps_program_spanned, ContextRegister, ControlRegister,
    DebugRegister, PageSnapshot, PageSnapshotCache, RunOutcome, StepOutcome, TraceFrame, Vm,
    VmCheckpoint, VmErrorReport, VmMode,
};

fn error_js(error: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&error.to_string())
}

fn set_property(object: &js_sys::Object, key: &str, value: JsValue) {
    let _ = js_sys::Reflect::set(object, &JsValue::from_str(key), &value);
}

fn frame_js(frame: &TraceFrame) -> JsValue {
    let object = js_sys::Object::new();
    set_property(&object, "step", JsValue::from_f64(frame.step as f64));
    set_property(&object, "proc", JsValue::from_f64(f64::from(frame.proc)));
    set_property(&object, "pc", JsValue::from_f64(f64::from(frame.pc)));
    set_property(
        &object,
        "opcode",
        JsValue::from_f64(f64::from(frame.opcode)),
    );
    set_property(
        &object,
        "stackDepth",
        JsValue::from_f64(f64::from(frame.stack_depth)),
    );
    object.into()
}

fn span_js(span: Option<torcular_content::ps_ir::SourceSpan>) -> JsValue {
    let Some(span) = span else {
        return JsValue::NULL;
    };
    let object = js_sys::Object::new();
    set_property(&object, "start", JsValue::from_f64(f64::from(span.start)));
    set_property(&object, "end", JsValue::from_f64(f64::from(span.end)));
    set_property(&object, "line", JsValue::from_f64(f64::from(span.line)));
    set_property(&object, "column", JsValue::from_f64(f64::from(span.column)));
    object.into()
}

fn error_report_js(report: Option<&VmErrorReport>) -> JsValue {
    let Some(report) = report else {
        return JsValue::NULL;
    };
    let object = js_sys::Object::new();
    set_property(
        &object,
        "error",
        JsValue::from_str(&report.error.to_string()),
    );
    set_property(&object, "proc", JsValue::from_f64(f64::from(report.proc)));
    set_property(&object, "pc", JsValue::from_f64(f64::from(report.pc)));
    set_property(&object, "step", JsValue::from_f64(report.step as f64));
    set_property(
        &object,
        "stackDepth",
        JsValue::from_f64(f64::from(report.stack_depth)),
    );
    set_property(
        &object,
        "executionDepth",
        JsValue::from_f64(f64::from(report.execution_depth)),
    );
    set_property(&object, "source", span_js(report.source));
    object.into()
}

fn control_register(name: &str) -> Result<ControlRegister, JsValue> {
    match name {
        "step_limit" => Ok(ControlRegister::StepLimit),
        "debug_enabled" => Ok(ControlRegister::DebugEnabled),
        "sample_period" => Ok(ControlRegister::SamplePeriod),
        other => Err(error_js(format!("unknown VM control register {other:?}"))),
    }
}

fn debug_register(name: &str) -> Result<DebugRegister, JsValue> {
    Ok(match name {
        "steps" => DebugRegister::Steps,
        "stack_depth" => DebugRegister::StackDepth,
        "stack_peak" => DebugRegister::StackPeak,
        "execution_depth" => DebugRegister::ExecutionDepth,
        "dict_depth" => DebugRegister::DictDepth,
        "dict_bindings" => DebugRegister::DictBindings,
        "pages_emitted" => DebugRegister::PagesEmitted,
        "last_opcode" => DebugRegister::LastOpcode,
        "dictionary_lookups" => DebugRegister::DictionaryLookups,
        "procedures_entered" => DebugRegister::ProceduresEntered,
        "errors" => DebugRegister::Errors,
        "current_proc" => DebugRegister::CurrentProc,
        "current_pc" => DebugRegister::CurrentPc,
        "trace_count" => DebugRegister::TraceCount,
        "sample_count" => DebugRegister::SampleCount,
        "breakpoint_hits" => DebugRegister::BreakpointHits,
        other => return Err(error_js(format!("unknown VM debug register {other:?}"))),
    })
}

/// One independent JS-facing PostScript VM instance.  Create two (one for the
/// original side, one for the translated side) rather than sharing state.
#[wasm_bindgen]
pub struct TorcularPsVm {
    vm: Vm<()>,
    program: Option<Arc<PsProgram>>,
}

impl Default for TorcularPsVm {
    fn default() -> Self {
        Self {
            vm: Vm::with_host(()),
            program: None,
        }
    }
}

#[wasm_bindgen]
impl TorcularPsVm {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads a fresh PS program; `mode` is 0 = PostScript, 1 = Type4.
    #[wasm_bindgen(js_name = loadSource)]
    pub fn load_source(&mut self, source: &str, mode: u32) -> Result<(), JsValue> {
        let (tokens, spans) = parse_ps_program_spanned(source).map_err(error_js)?;
        let program = compile_program_spanned(&tokens, &spans);
        let mode = match mode {
            0 => VmMode::PostScript,
            1 => VmMode::Type4,
            other => return Err(error_js(format!("unknown VM mode {other}"))),
        };
        self.program = Some(Arc::clone(&program));
        self.vm = Vm::with_program((), program, mode);
        Ok(())
    }

    /// 0 = Completed, 1 = PageBoundary, 2 = Breakpoint.
    pub fn run(&mut self) -> Result<u32, JsValue> {
        match self.vm.run().map_err(error_js)? {
            RunOutcome::Completed => Ok(0),
            RunOutcome::PageBoundary => Ok(1),
            RunOutcome::Breakpoint => Ok(2),
        }
    }

    #[wasm_bindgen(js_name = runLimited)]
    pub fn run_limited(&mut self, limit: f64) -> Result<u32, JsValue> {
        if !limit.is_finite() || limit < 0.0 {
            return Err(error_js("limit must be a non-negative finite number"));
        }
        match self.vm.run_limited(limit as u64).map_err(error_js)? {
            RunOutcome::Completed => Ok(0),
            RunOutcome::PageBoundary => Ok(1),
            RunOutcome::Breakpoint => Ok(2),
        }
    }

    /// 0 = Executed, 1 = PageBoundary, 2 = Completed.
    pub fn step(&mut self) -> Result<u32, JsValue> {
        match self.vm.step().map_err(error_js)? {
            StepOutcome::Executed => Ok(0),
            StepOutcome::PageBoundary => Ok(1),
            StepOutcome::Completed => Ok(2),
        }
    }

    #[wasm_bindgen(js_name = readControl)]
    pub fn read_control(&self, name: &str) -> Result<f64, JsValue> {
        Ok(self.vm.read_control(control_register(name)?) as f64)
    }

    #[wasm_bindgen(js_name = writeControl)]
    pub fn write_control(&mut self, name: &str, value: f64) -> Result<(), JsValue> {
        if !value.is_finite() || value < 0.0 {
            return Err(error_js(
                "control value must be a non-negative finite number",
            ));
        }
        self.vm
            .write_control(control_register(name)?, value as u64)
            .map_err(error_js)
    }

    #[wasm_bindgen(js_name = readDebug)]
    pub fn read_debug(&self, name: &str) -> Result<f64, JsValue> {
        Ok(self.vm.read_debug(debug_register(name)?) as f64)
    }

    #[wasm_bindgen(js_name = readOpcodeCount)]
    pub fn read_opcode_count(&self, opcode: u8) -> f64 {
        self.vm.read_opcode_count(opcode) as f64
    }

    #[wasm_bindgen(js_name = traceCount)]
    pub fn trace_count(&self) -> f64 {
        self.vm.read_debug(DebugRegister::TraceCount) as f64
    }

    pub fn trace(&self) -> js_sys::Array {
        self.vm
            .trace()
            .iter()
            .map(frame_js)
            .collect::<js_sys::Array>()
    }

    pub fn samples(&self) -> js_sys::Array {
        self.vm
            .samples()
            .iter()
            .map(frame_js)
            .collect::<js_sys::Array>()
    }

    #[wasm_bindgen(js_name = lastError)]
    pub fn last_error(&self) -> JsValue {
        error_report_js(self.vm.last_error())
    }

    #[wasm_bindgen(js_name = resetDebug)]
    pub fn reset_debug(&mut self) {
        self.vm.reset_debug();
    }

    #[wasm_bindgen(js_name = setBreakpoint)]
    pub fn set_breakpoint(&mut self, proc: u32, pc: u32) {
        self.vm.set_breakpoint(proc, pc);
    }

    #[wasm_bindgen(js_name = clearBreakpoint)]
    pub fn clear_breakpoint(&mut self, proc: u32, pc: u32) {
        self.vm.clear_breakpoint(proc, pc);
    }

    #[wasm_bindgen(js_name = clearBreakpoints)]
    pub fn clear_breakpoints(&mut self) {
        self.vm.clear_breakpoints();
    }

    #[wasm_bindgen(js_name = currentSpan)]
    pub fn current_span(&self) -> JsValue {
        span_js(self.vm.current_span())
    }

    #[wasm_bindgen(js_name = sourceSpan)]
    pub fn source_span(&self, proc: u32, pc: u32) -> JsValue {
        span_js(self.vm.source_span(proc, pc))
    }

    /// Encodes a self-contained `PSVC` v4 checkpoint for the unit host.
    pub fn checkpoint(&self) -> Result<Vec<u8>, JsValue> {
        self.vm.checkpoint().encode().map_err(error_js)
    }

    #[wasm_bindgen(js_name = restoreCheckpoint)]
    pub fn restore_checkpoint(&mut self, bytes: &[u8]) -> Result<(), JsValue> {
        let checkpoint = VmCheckpoint::<()>::decode(bytes).map_err(error_js)?;
        self.vm.restore_checkpoint(checkpoint);
        Ok(())
    }

    /// Reads one page/render context register by name.
    #[wasm_bindgen(js_name = readContext)]
    pub fn read_context(&self, name: &str) -> Result<f64, JsValue> {
        let register = ContextRegister::from_name(name)
            .ok_or_else(|| error_js(format!("unknown context register {name:?}")))?;
        Ok(f64::from(self.vm.read_context(register)))
    }

    /// Writes one page/render context register by name.
    #[wasm_bindgen(js_name = writeContext)]
    pub fn write_context(&mut self, name: &str, value: f64) -> Result<(), JsValue> {
        if !value.is_finite() {
            return Err(error_js("context value must be finite"));
        }
        let register = ContextRegister::from_name(name)
            .ok_or_else(|| error_js(format!("unknown context register {name:?}")))?;
        self.vm.write_context(register, value as f32);
        Ok(())
    }

    #[wasm_bindgen(js_name = clearContext)]
    pub fn clear_context(&mut self) {
        self.vm.clear_context();
    }

    /// Encodes a compact `PSPS` v1 page snapshot.  The program IR is kept by
    /// this VM and replaced by its 32-byte digest in the payload, so a page
    /// jump snapshot stays small regardless of program size.
    #[wasm_bindgen(js_name = pageSnapshot)]
    pub fn page_snapshot(&self) -> Result<Vec<u8>, JsValue> {
        self.vm
            .page_snapshot()
            .map(PageSnapshot::into_bytes)
            .map_err(error_js)
    }

    /// Restores a compact page snapshot against the loaded program (digest
    /// checked).  Debug counters and breakpoints are reset.
    #[wasm_bindgen(js_name = restorePageSnapshot)]
    pub fn restore_page_snapshot(&mut self, bytes: &[u8]) -> Result<(), JsValue> {
        let program = self
            .program
            .clone()
            .ok_or_else(|| error_js("no program loaded for page snapshot restore"))?;
        let snapshot = PageSnapshot::from_bytes(bytes.to_vec()).map_err(error_js)?;
        self.vm
            .restore_page_snapshot(&snapshot, program)
            .map_err(error_js)
    }
}

/// Bounded LRU cache of compact `PSPS` page snapshots for reader jumps.
///
/// Hosts keep one cache per document side (original/translated) and key by the
/// page number stored in the snapshot header.  Entries are validated on
/// insert; restoring still checks the program digest against the loaded VM.
#[wasm_bindgen]
pub struct TorcularPageSnapshotCache {
    cache: PageSnapshotCache,
}

#[wasm_bindgen]
impl TorcularPageSnapshotCache {
    #[wasm_bindgen(constructor)]
    pub fn new(max_entries: u32, max_bytes: f64) -> Self {
        let max_bytes = if max_bytes.is_finite() && max_bytes >= 0.0 {
            max_bytes as usize
        } else {
            0
        };
        Self {
            cache: PageSnapshotCache::new(max_entries as usize, max_bytes),
        }
    }

    /// Validates and stores snapshot bytes for `page`; returns whether the
    /// entry fit the byte budget and was inserted.
    pub fn insert(&mut self, page: u32, bytes: &[u8]) -> Result<bool, JsValue> {
        let snapshot = PageSnapshot::from_bytes(bytes.to_vec()).map_err(error_js)?;
        Ok(self.cache.insert(u64::from(page), snapshot))
    }

    /// Returns the cached snapshot bytes for `page` without decoding the VM.
    pub fn get(&mut self, page: u32) -> Option<Vec<u8>> {
        self.cache
            .get(u64::from(page))
            .map(|snapshot| snapshot.as_bytes().to_vec())
    }

    pub fn remove(&mut self, page: u32) -> bool {
        self.cache.remove(u64::from(page)).is_some()
    }

    pub fn clear(&mut self) {
        self.cache.clear();
    }

    #[wasm_bindgen(js_name = setLimits)]
    pub fn set_limits(&mut self, max_entries: u32, max_bytes: f64) {
        let max_bytes = if max_bytes.is_finite() && max_bytes >= 0.0 {
            max_bytes as usize
        } else {
            0
        };
        self.cache.set_limits(max_entries as usize, max_bytes);
    }

    pub fn len(&self) -> u32 {
        self.cache.len() as u32
    }

    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }

    pub fn bytes(&self) -> f64 {
        self.cache.bytes() as f64
    }
}
