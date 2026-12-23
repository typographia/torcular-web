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
    DebugRegister, FontMetrics, HostCommand, HostRegister, ImageFilter, ImageSpec, PageContent,
    PageSnapshot, RunOutcome, StepOutcome, TraceFrame, Vm, VmCheckpoint, VmErrorReport, VmMode,
    HOST_COMMAND_ARGS,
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

fn host_command_js(command: &HostCommand) -> JsValue {
    let object = js_sys::Object::new();
    set_property(
        &object,
        "opcode",
        JsValue::from_f64(f64::from(command.opcode)),
    );
    set_property(
        &object,
        "name",
        command
            .opcode_name()
            .map_or(JsValue::NULL, JsValue::from_str),
    );
    let args = js_sys::Array::new_with_length(HOST_COMMAND_ARGS as u32);
    for (index, value) in command.args.iter().enumerate() {
        args.set(index as u32, JsValue::from_f64(f64::from(*value)));
    }
    set_property(&object, "args", args.into());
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
        "host_command_count" => Ok(ControlRegister::HostCommandCount),
        "device_flags" => Ok(ControlRegister::DeviceFlags),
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

    /// 0 = Executed, 1 = PageBoundary, 2 = Completed, 3 = watchpoint.
    pub fn step(&mut self) -> Result<u32, JsValue> {
        match self.vm.step().map_err(error_js)? {
            StepOutcome::Executed => Ok(0),
            StepOutcome::PageBoundary => Ok(1),
            StepOutcome::Completed => Ok(2),
            StepOutcome::Breakpoint => Ok(3),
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

    /// Numeric operand values (top to bottom), for debugger UIs.
    #[wasm_bindgen(js_name = operands)]
    pub fn operands(&self) -> js_sys::Array {
        self.vm
            .operands()
            .iter()
            .filter_map(torcular_content::ps_vm::Value::as_number)
            .map(|value| JsValue::from_f64(f64::from(value)))
            .collect::<js_sys::Array>()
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

    /// Encodes a self-contained `PSVC` v6 checkpoint for the unit host.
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

    /// Stops after an instruction changes one context register.
    #[wasm_bindgen(js_name = setContextWatchpoint)]
    pub fn set_context_watchpoint(&mut self, name: &str) -> Result<(), JsValue> {
        let register = ContextRegister::from_name(name)
            .ok_or_else(|| error_js(format!("unknown context register {name:?}")))?;
        self.vm.set_context_watchpoint(register);
        Ok(())
    }

    #[wasm_bindgen(js_name = clearContextWatchpoint)]
    pub fn clear_context_watchpoint(&mut self, name: &str) -> Result<(), JsValue> {
        let register = ContextRegister::from_name(name)
            .ok_or_else(|| error_js(format!("unknown context register {name:?}")))?;
        self.vm.clear_context_watchpoint(register);
        Ok(())
    }

    /// Reads one numeric host/device register by name.
    #[wasm_bindgen(js_name = readHost)]
    pub fn read_host(&self, name: &str) -> Result<f64, JsValue> {
        let register = HostRegister::from_name(name)
            .ok_or_else(|| error_js(format!("unknown host register {name:?}")))?;
        Ok(f64::from(self.vm.read_host(register)))
    }

    /// Writes one numeric host/device register by name.
    #[wasm_bindgen(js_name = writeHost)]
    pub fn write_host(&mut self, name: &str, value: f64) -> Result<(), JsValue> {
        if !value.is_finite() {
            return Err(error_js("host register value must be finite"));
        }
        let register = HostRegister::from_name(name)
            .ok_or_else(|| error_js(format!("unknown host register {name:?}")))?;
        self.vm.write_host(register, value as f32);
        Ok(())
    }

    #[wasm_bindgen(js_name = clearHost)]
    pub fn clear_host(&mut self) {
        self.vm.clear_host();
    }

    /// Registers glyph advances for a numeric font id (simple 1-byte codes).
    #[wasm_bindgen(js_name = defineFont)]
    pub fn define_font(&mut self, id: u32, widths: &[f32], default_width: f32) {
        self.vm
            .define_font(id, FontMetrics::new(widths.to_vec(), default_width));
    }

    #[wasm_bindgen(js_name = clearFonts)]
    pub fn clear_fonts(&mut self) {
        self.vm.clear_fonts();
    }

    #[wasm_bindgen(js_name = gcSaves)]
    pub fn gc_saves(&mut self) {
        self.vm.gc_saves();
    }

    /// Registers 8-bit packed image samples for a numeric image id.
    #[wasm_bindgen(js_name = defineImage)]
    pub fn define_image(&mut self, id: u32, width: u32, height: u32, components: u8, data: &[u8]) {
        self.vm.define_image(
            id,
            ImageSpec {
                width,
                height,
                components,
                filter: ImageFilter::Raw,
                data: data.to_vec(),
            },
        );
    }

    /// Registers a DCT/JPX/CCITT/JBIG2 payload for a numeric image id.
    #[wasm_bindgen(js_name = defineImageFiltered)]
    pub fn define_image_filtered(
        &mut self,
        id: u32,
        width: u32,
        height: u32,
        components: u8,
        filter: u8,
        data: &[u8],
    ) -> Result<(), JsValue> {
        let filter = ImageFilter::from_u8(filter)
            .ok_or_else(|| error_js("unknown image filter".to_string()))?;
        self.vm.define_image(
            id,
            ImageSpec {
                width,
                height,
                components,
                filter,
                data: data.to_vec(),
            },
        );
        Ok(())
    }

    #[wasm_bindgen(js_name = clearImages)]
    pub fn clear_images(&mut self) {
        self.vm.clear_images();
    }

    /// Returns the registered image samples for `id`.
    #[wasm_bindgen(js_name = imageData)]
    pub fn image_data(&self, id: u32) -> Option<Vec<u8>> {
        self.vm.image_spec(id).map(|image| image.data.clone())
    }

    #[wasm_bindgen(js_name = saveFrameCount)]
    pub fn save_frame_count(&self) -> f64 {
        self.vm.save_frame_count() as f64
    }

    /// Reads one glyph advance (text-space units at font size 1).
    #[wasm_bindgen(js_name = fontWidth)]
    pub fn font_width(&self, id: u32, code: u16) -> Option<f32> {
        self.vm.font_metrics(id).map(|metrics| metrics.width(code))
    }

    /// Stops after an instruction changes one host/device register.
    #[wasm_bindgen(js_name = setHostWatchpoint)]
    pub fn set_host_watchpoint(&mut self, name: &str) -> Result<(), JsValue> {
        let register = HostRegister::from_name(name)
            .ok_or_else(|| error_js(format!("unknown host register {name:?}")))?;
        self.vm.set_host_watchpoint(register);
        Ok(())
    }

    #[wasm_bindgen(js_name = clearHostWatchpoint)]
    pub fn clear_host_watchpoint(&mut self, name: &str) -> Result<(), JsValue> {
        let register = HostRegister::from_name(name)
            .ok_or_else(|| error_js(format!("unknown host register {name:?}")))?;
        self.vm.clear_host_watchpoint(register);
        Ok(())
    }

    #[wasm_bindgen(js_name = clearWatchpoints)]
    pub fn clear_watchpoints(&mut self) {
        self.vm.clear_watchpoints();
    }

    #[wasm_bindgen(js_name = hostCommandCount)]
    pub fn host_command_count(&self) -> f64 {
        self.vm.host_command_count() as f64
    }

    /// Drains pending numeric host commands: `[{opcode, name, args:[...]}]`.
    #[wasm_bindgen(js_name = takeHostCommands)]
    pub fn take_host_commands(&mut self) -> js_sys::Array {
        self.vm
            .take_host_commands()
            .iter()
            .map(host_command_js)
            .collect::<js_sys::Array>()
    }

    /// Encodes a compact `PSPS` v3 page snapshot.  The program IR is kept by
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

    /// Encodes a self-contained `PSPC` v6 page content (program IR + context
    /// + compact VM snapshot).  Unlike `pageSnapshot`, this can be restored
    /// without separately retaining the program IR.
    #[wasm_bindgen(js_name = pageContent)]
    pub fn page_content(&self) -> Result<Vec<u8>, JsValue> {
        PageContent::from_vm(&self.vm)
            .and_then(|content| content.encode())
            .map_err(error_js)
    }

    /// Encodes minimal `PSPC` v6 page content: page program IR + context
    /// registers only (no VM stacks/dicts/save snapshot).  Use this when the
    /// page PS is self-contained and starts from a fresh VM.
    #[wasm_bindgen(js_name = pageProgramContent)]
    pub fn page_program_content(&self) -> Result<Vec<u8>, JsValue> {
        PageContent::from_vm_minimal(&self.vm)
            .encode()
            .map_err(error_js)
    }

    /// Restores a self-contained `PSPC` v6 page content, replacing the loaded
    /// program and VM state.  Debug counters and breakpoints are reset.
    #[wasm_bindgen(js_name = restorePageContent)]
    pub fn restore_page_content(&mut self, bytes: &[u8]) -> Result<(), JsValue> {
        let content = PageContent::decode(bytes).map_err(error_js)?;
        content.restore_vm(&mut self.vm).map_err(error_js)?;
        self.program = Some(std::sync::Arc::clone(content.program()));
        Ok(())
    }
}
