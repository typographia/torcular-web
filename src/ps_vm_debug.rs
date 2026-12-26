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
    DebugRegister, FontMetrics, HostCommand, HostRegister, ImageAlphaKind, ImageAlphaMask,
    ImageFilter, ImageSpec, PageContent, PageSnapshot, RunOutcome, StepOutcome, TraceFrame, Vm,
    VmCheckpoint, VmErrorReport, VmMode, VmPattern, VmShading, VmShadingKind, VmSoftMask,
    VmTileStyle, HOST_COMMAND_ARGS,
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

fn number_array(values: &[f64]) -> js_sys::Array {
    let array = js_sys::Array::new_with_length(values.len() as u32);
    for (index, value) in values.iter().enumerate() {
        array.set(index as u32, JsValue::from_f64(*value));
    }
    array
}

fn image_alpha_js(alpha: Option<&ImageAlphaMask>) -> JsValue {
    let Some(mask) = alpha else {
        return JsValue::NULL;
    };
    let object = js_sys::Object::new();
    match &mask.kind {
        ImageAlphaKind::Coverage {
            width,
            height,
            data,
        } => {
            set_property(&object, "kind", JsValue::from_str("coverage"));
            set_property(&object, "width", JsValue::from_f64(f64::from(*width)));
            set_property(&object, "height", JsValue::from_f64(f64::from(*height)));
            set_property(
                &object,
                "data",
                js_sys::Uint8Array::from(data.as_slice()).into(),
            );
        }
        ImageAlphaKind::Ranges {
            bits,
            components,
            ranges,
        } => {
            set_property(&object, "kind", JsValue::from_str("ranges"));
            set_property(&object, "bits", JsValue::from_f64(f64::from(*bits)));
            set_property(
                &object,
                "components",
                JsValue::from_f64(f64::from(*components)),
            );
            let values: Vec<f64> = ranges.iter().map(|value| *value as f64).collect();
            set_property(&object, "ranges", number_array(&values).into());
        }
    }
    set_property(
        &object,
        "matte",
        match mask.matte {
            Some(matte) => number_array(&[
                f64::from(matte[0]),
                f64::from(matte[1]),
                f64::from(matte[2]),
            ])
            .into(),
            None => JsValue::NULL,
        },
    );
    object.into()
}

/// Snapshot of the page/device state that a host renderer needs at the exact
/// instruction that emitted a command.  The VM keeps colour and line state in
/// its context/host register banks instead of duplicating it on each command,
/// so the render bridge reads both banks when it drains.
fn render_state_js(vm: &Vm<()>) -> JsValue {
    let context = |register: ContextRegister| f64::from(vm.read_context(register));
    let host = |register: HostRegister| f64::from(vm.read_host(register));
    let object = js_sys::Object::new();
    set_property(
        &object,
        "ctm",
        number_array(&[
            context(ContextRegister::MatrixA),
            context(ContextRegister::MatrixB),
            context(ContextRegister::MatrixC),
            context(ContextRegister::MatrixD),
            context(ContextRegister::MatrixE),
            context(ContextRegister::MatrixF),
        ])
        .into(),
    );
    set_property(
        &object,
        "lineWidth",
        JsValue::from_f64(context(ContextRegister::LineWidth)),
    );
    set_property(
        &object,
        "miterLimit",
        JsValue::from_f64(context(ContextRegister::MiterLimit)),
    );
    set_property(
        &object,
        "lineCap",
        JsValue::from_f64(host(HostRegister::LineCap)),
    );
    set_property(
        &object,
        "lineJoin",
        JsValue::from_f64(host(HostRegister::LineJoin)),
    );
    set_property(
        &object,
        "fillAlpha",
        JsValue::from_f64(context(ContextRegister::FillAlpha)),
    );
    set_property(
        &object,
        "strokeAlpha",
        JsValue::from_f64(context(ContextRegister::StrokeAlpha)),
    );
    set_property(
        &object,
        "fill",
        number_array(&[
            context(ContextRegister::FillRed),
            context(ContextRegister::FillGreen),
            context(ContextRegister::FillBlue),
            host(HostRegister::FillColorSpace),
            host(HostRegister::FillCyan),
            host(HostRegister::FillMagenta),
            host(HostRegister::FillYellow),
            host(HostRegister::FillBlack),
        ])
        .into(),
    );
    set_property(
        &object,
        "stroke",
        number_array(&[
            context(ContextRegister::StrokeRed),
            context(ContextRegister::StrokeGreen),
            context(ContextRegister::StrokeBlue),
            host(HostRegister::StrokeColorSpace),
            host(HostRegister::StrokeCyan),
            host(HostRegister::StrokeMagenta),
            host(HostRegister::StrokeYellow),
            host(HostRegister::StrokeBlack),
        ])
        .into(),
    );
    let dash_count = host(HostRegister::DashCount).max(0.0).min(8.0) as usize;
    let mut dash = Vec::with_capacity(dash_count);
    for register in [
        HostRegister::Dash0,
        HostRegister::Dash1,
        HostRegister::Dash2,
        HostRegister::Dash3,
        HostRegister::Dash4,
        HostRegister::Dash5,
        HostRegister::Dash6,
        HostRegister::Dash7,
    ]
    .into_iter()
    .take(dash_count)
    {
        dash.push(host(register));
    }
    set_property(&object, "dash", number_array(&dash).into());
    set_property(
        &object,
        "dashPhase",
        JsValue::from_f64(context(ContextRegister::DashPhase)),
    );
    set_property(
        &object,
        "text",
        number_array(&[
            host(HostRegister::TextFont),
            host(HostRegister::TextSize),
            host(HostRegister::TextRenderMode),
            host(HostRegister::TextCharSpacing),
            host(HostRegister::TextWordSpacing),
            host(HostRegister::TextHorizontalScale),
            host(HostRegister::TextRise),
            host(HostRegister::TextMatrixA),
            host(HostRegister::TextMatrixB),
            host(HostRegister::TextMatrixC),
            host(HostRegister::TextMatrixD),
            host(HostRegister::TextMatrixE),
            host(HostRegister::TextMatrixF),
        ])
        .into(),
    );
    set_property(
        &object,
        "page",
        number_array(&[
            host(HostRegister::PageRotation),
            host(HostRegister::PageBoxX),
            host(HostRegister::PageBoxY),
            host(HostRegister::PageBoxWidth),
            host(HostRegister::PageBoxHeight),
            host(HostRegister::DeviceDpi),
            context(ContextRegister::PageWidth),
            context(ContextRegister::PageHeight),
            context(ContextRegister::OriginX),
            context(ContextRegister::OriginY),
        ])
        .into(),
    );
    set_property(
        &object,
        "blendMode",
        JsValue::from_f64(host(HostRegister::BlendMode)),
    );
    set_property(
        &object,
        "fillProfile",
        JsValue::from_f64(host(HostRegister::FillProfile)),
    );
    set_property(
        &object,
        "strokeProfile",
        JsValue::from_f64(host(HostRegister::StrokeProfile)),
    );
    set_property(
        &object,
        "renderIntent",
        JsValue::from_f64(host(HostRegister::RenderIntent)),
    );
    set_property(
        &object,
        "blackPoint",
        JsValue::from_f64(host(HostRegister::BlackPoint)),
    );
    set_property(
        &object,
        "softMask",
        JsValue::from_f64(host(HostRegister::SoftMask)),
    );
    set_property(
        &object,
        "overprint",
        JsValue::from_f64(host(HostRegister::Overprint)),
    );
    object.into()
}

fn render_command_js(command: &HostCommand, state: &JsValue) -> JsValue {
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
    set_property(&object, "state", state.clone());
    object.into()
}

/// Reads a `PSIR` header far enough to recover the procedure `(start, len)`
/// table.  The encoding is the public `PsProgram::encode` format; the bridge
/// only needs the table so the debugger can enumerate every procedure,
/// including empty ones.
fn encoded_proc_ranges(bytes: &[u8]) -> Option<Vec<(u32, u32)>> {
    fn take_u32(bytes: &[u8], pos: &mut usize) -> Option<u32> {
        let end = (*pos).checked_add(4)?;
        let slice = bytes.get(*pos..end)?;
        *pos = end;
        Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }
    fn skip_bytes(bytes: &[u8], pos: &mut usize) -> Option<()> {
        let len = take_u32(bytes, pos)? as usize;
        let end = (*pos).checked_add(len)?;
        bytes.get(*pos..end)?;
        *pos = end;
        Some(())
    }
    if bytes.get(0..4)? != b"PSIR" {
        return None;
    }
    let mut pos = 4usize;
    let version = take_u32(bytes, &mut pos)?;
    if version != 3 {
        return None;
    }
    let _entry = take_u32(bytes, &mut pos)?;
    for _ in 0..take_u32(bytes, &mut pos)? {
        skip_bytes(bytes, &mut pos)?;
    }
    for _ in 0..take_u32(bytes, &mut pos)? {
        skip_bytes(bytes, &mut pos)?;
    }
    let numbers = take_u32(bytes, &mut pos)? as usize;
    pos = pos.checked_add(numbers.checked_mul(4)?)?;
    bytes.get(..pos)?;
    let procs = take_u32(bytes, &mut pos)? as usize;
    let mut ranges = Vec::with_capacity(procs);
    for _ in 0..procs {
        let start = take_u32(bytes, &mut pos)?;
        let len = take_u32(bytes, &mut pos)?;
        ranges.push((start, len));
    }
    Some(ranges)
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

fn shading_js(id: u32, shading: &VmShading) -> JsValue {
    let object = js_sys::Object::new();
    set_property(&object, "id", JsValue::from_f64(f64::from(id)));
    set_property(
        &object,
        "matrix",
        number_array(&shading.matrix.map(f64::from)).into(),
    );
    match &shading.kind {
        VmShadingKind::Axial { start, end } => {
            set_property(&object, "kind", JsValue::from_str("axial"));
            set_property(
                &object,
                "start",
                number_array(&[f64::from(start[0]), f64::from(start[1])]).into(),
            );
            set_property(
                &object,
                "end",
                number_array(&[f64::from(end[0]), f64::from(end[1])]).into(),
            );
            set_property(
                &object,
                "coords",
                number_array(&[
                    f64::from(start[0]),
                    f64::from(start[1]),
                    f64::from(end[0]),
                    f64::from(end[1]),
                ])
                .into(),
            );
        }
        VmShadingKind::Radial {
            start,
            start_radius,
            end,
            end_radius,
        } => {
            set_property(&object, "kind", JsValue::from_str("radial"));
            set_property(
                &object,
                "start",
                number_array(&[f64::from(start[0]), f64::from(start[1])]).into(),
            );
            set_property(
                &object,
                "end",
                number_array(&[f64::from(end[0]), f64::from(end[1])]).into(),
            );
            set_property(
                &object,
                "startRadius",
                JsValue::from_f64(f64::from(*start_radius)),
            );
            set_property(
                &object,
                "endRadius",
                JsValue::from_f64(f64::from(*end_radius)),
            );
            set_property(
                &object,
                "coords",
                number_array(&[
                    f64::from(start[0]),
                    f64::from(start[1]),
                    f64::from(*start_radius),
                    f64::from(end[0]),
                    f64::from(end[1]),
                    f64::from(*end_radius),
                ])
                .into(),
            );
        }
        VmShadingKind::Raster {
            width,
            height,
            bottom_up,
            bounds,
            pixels,
        } => {
            set_property(&object, "kind", JsValue::from_str("raster"));
            set_property(&object, "width", JsValue::from_f64(f64::from(*width)));
            set_property(&object, "height", JsValue::from_f64(f64::from(*height)));
            set_property(&object, "bottomUp", JsValue::from_bool(*bottom_up));
            set_property(
                &object,
                "bounds",
                number_array(&bounds.map(f64::from)).into(),
            );
            set_property(
                &object,
                "pixels",
                js_sys::Uint8Array::from(&pixels[..]).into(),
            );
        }
    }
    let stops = js_sys::Array::new_with_length(shading.stops.len() as u32);
    for (index, (offset, color)) in shading.stops.iter().enumerate() {
        let stop = js_sys::Array::new_with_length(5);
        stop.set(0, JsValue::from_f64(f64::from(*offset)));
        for (channel, value) in color.iter().enumerate() {
            stop.set(channel as u32 + 1, JsValue::from_f64(f64::from(*value)));
        }
        stops.set(index as u32, stop.into());
    }
    set_property(&object, "stops", stops.into());
    let extend = js_sys::Array::new_with_length(2);
    extend.set(0, JsValue::from_bool(shading.extend[0]));
    extend.set(1, JsValue::from_bool(shading.extend[1]));
    set_property(&object, "extend", extend.into());
    set_property(
        &object,
        "background",
        match shading.background {
            Some(color) => number_array(&color.map(f64::from)).into(),
            None => JsValue::NULL,
        },
    );
    set_property(
        &object,
        "bbox",
        match shading.bbox {
            Some(bbox) => number_array(&bbox.map(f64::from)).into(),
            None => JsValue::NULL,
        },
    );
    object.into()
}

fn tile_style_js(style: &VmTileStyle) -> JsValue {
    let object = js_sys::Object::new();
    set_property(
        &object,
        "ctm",
        number_array(&style.ctm.map(f64::from)).into(),
    );
    set_property(
        &object,
        "lineWidth",
        JsValue::from_f64(f64::from(style.line_width)),
    );
    set_property(
        &object,
        "miterLimit",
        JsValue::from_f64(f64::from(style.miter_limit)),
    );
    set_property(
        &object,
        "lineCap",
        JsValue::from_f64(f64::from(style.line_cap)),
    );
    set_property(
        &object,
        "lineJoin",
        JsValue::from_f64(f64::from(style.line_join)),
    );
    set_property(
        &object,
        "fillAlpha",
        JsValue::from_f64(f64::from(style.fill_alpha)),
    );
    set_property(
        &object,
        "strokeAlpha",
        JsValue::from_f64(f64::from(style.stroke_alpha)),
    );
    set_property(
        &object,
        "fill",
        number_array(&style.fill.map(f64::from)).into(),
    );
    set_property(
        &object,
        "stroke",
        number_array(&style.stroke.map(f64::from)).into(),
    );
    let dash_count = usize::from(style.dash_count).min(style.dash.len());
    set_property(
        &object,
        "dash",
        number_array(
            &style.dash[..dash_count]
                .iter()
                .map(|value| f64::from(*value))
                .collect::<Vec<_>>(),
        )
        .into(),
    );
    set_property(
        &object,
        "dashPhase",
        JsValue::from_f64(f64::from(style.dash_phase)),
    );
    set_property(
        &object,
        "text",
        number_array(&style.text.map(f64::from)).into(),
    );
    set_property(
        &object,
        "blendMode",
        JsValue::from_f64(f64::from(style.blend_mode)),
    );
    set_property(
        &object,
        "fillProfile",
        JsValue::from_f64(f64::from(style.fill_profile)),
    );
    set_property(
        &object,
        "strokeProfile",
        JsValue::from_f64(f64::from(style.stroke_profile)),
    );
    set_property(
        &object,
        "renderIntent",
        JsValue::from_f64(f64::from(style.render_intent)),
    );
    set_property(
        &object,
        "blackPoint",
        JsValue::from_f64(f64::from(style.black_point)),
    );
    object.into()
}

fn pattern_js(id: u32, pattern: &VmPattern) -> JsValue {
    let object = js_sys::Object::new();
    set_property(&object, "id", JsValue::from_f64(f64::from(id)));
    set_property(
        &object,
        "matrix",
        number_array(&pattern.matrix.map(f64::from)).into(),
    );
    set_property(
        &object,
        "bbox",
        number_array(&pattern.bbox.map(f64::from)).into(),
    );
    set_property(
        &object,
        "xStep",
        JsValue::from_f64(f64::from(pattern.x_step)),
    );
    set_property(
        &object,
        "yStep",
        JsValue::from_f64(f64::from(pattern.y_step)),
    );
    set_property(&object, "colored", JsValue::from_bool(pattern.colored));
    set_property(&object, "matrixIncluded", JsValue::from_bool(true));
    let commands = js_sys::Array::new_with_length(pattern.commands.len() as u32);
    for (index, command) in pattern.commands.iter().enumerate() {
        let entry = js_sys::Object::new();
        set_property(
            &entry,
            "opcode",
            JsValue::from_f64(f64::from(command.opcode)),
        );
        set_property(
            &entry,
            "args",
            number_array(&command.args.map(f64::from)).into(),
        );
        set_property(
            &entry,
            "state",
            match &command.style {
                Some(style) => tile_style_js(style),
                None => JsValue::NULL,
            },
        );
        commands.set(index as u32, entry.into());
    }
    set_property(&object, "commands", commands.into());
    object.into()
}

fn tile_commands_js(commands: &[torcular_content::ps_vm::VmTileCommand]) -> js_sys::Array {
    let array = js_sys::Array::new_with_length(commands.len() as u32);
    for (index, command) in commands.iter().enumerate() {
        let entry = js_sys::Object::new();
        set_property(
            &entry,
            "opcode",
            JsValue::from_f64(f64::from(command.opcode)),
        );
        set_property(
            &entry,
            "args",
            number_array(&command.args.map(f64::from)).into(),
        );
        set_property(
            &entry,
            "state",
            match &command.style {
                Some(style) => tile_style_js(style),
                None => JsValue::NULL,
            },
        );
        array.set(index as u32, entry.into());
    }
    array
}

fn soft_mask_js(id: u32, mask: &VmSoftMask) -> JsValue {
    let object = js_sys::Object::new();
    set_property(&object, "id", JsValue::from_f64(f64::from(id)));
    set_property(
        &object,
        "bbox",
        number_array(&mask.bbox.map(f64::from)).into(),
    );
    set_property(&object, "luminosity", JsValue::from_bool(mask.luminosity));
    set_property(
        &object,
        "backdrop",
        match mask.backdrop {
            Some(backdrop) => number_array(&backdrop.map(f64::from)).into(),
            None => JsValue::NULL,
        },
    );
    set_property(
        &object,
        "transfer",
        match &mask.transfer {
            Some(table) => {
                let values: Vec<f64> = table.iter().map(|value| f64::from(*value)).collect();
                number_array(&values).into()
            }
            None => JsValue::NULL,
        },
    );
    set_property(&object, "commands", tile_commands_js(&mask.commands).into());
    object.into()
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

    /// Encodes a self-contained `PSVC` v22 checkpoint for the unit host.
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

    /// Registers glyph advances for a numeric font id.  `code_bytes` is an
    /// optional fixed source-code width (1 for simple fonts, 2 for CID/two-
    /// byte fonts); omitting it keeps the historical 1-byte behaviour.
    #[wasm_bindgen(js_name = defineFont)]
    pub fn define_font(
        &mut self,
        id: u32,
        widths: &[f32],
        default_width: f32,
        code_bytes: Option<u8>,
    ) {
        self.vm.define_font(
            id,
            FontMetrics::new_with_code_bytes(
                widths.to_vec(),
                default_width,
                code_bytes.unwrap_or(1),
            ),
        );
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
                alpha: None,
            },
        );
    }

    /// Registers an 8-bit `/ImageMask` coverage stencil for a numeric image id.
    #[wasm_bindgen(js_name = defineImageMask)]
    pub fn define_image_mask(&mut self, id: u32, width: u32, height: u32, data: &[u8]) {
        self.vm.define_image(
            id,
            ImageSpec {
                width,
                height,
                components: 1,
                filter: ImageFilter::Mask,
                data: data.to_vec(),
                alpha: None,
            },
        );
    }

    /// Registers a DCT/JPX/CCITT/JBIG2 payload or mask coverage for a numeric
    /// image id.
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
                alpha: None,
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

    /// Source-code shape and writing mode for a registered font:
    /// `{id, codeBytes, vertical, textMap?}`.  `codeBytes` is 1 fixed
    /// one-byte, 2 fixed two-byte big-endian, 3 Shift-JIS mixed one/two-byte
    /// or 4 GBK mixed one/two-byte; `vertical` selects vertical writing;
    /// `textMap` is an optional sparse source-code → text object from
    /// ToUnicode/Encoding overrides.  Returns null when the font id is not
    /// registered.
    #[wasm_bindgen(js_name = fontInfo)]
    pub fn font_info(&self, id: u32) -> JsValue {
        let Some(metrics) = self.vm.font_metrics(id) else {
            return JsValue::NULL;
        };
        let object = js_sys::Object::new();
        set_property(&object, "id", JsValue::from_f64(f64::from(id)));
        set_property(
            &object,
            "codeBytes",
            JsValue::from_f64(f64::from(metrics.code_bytes())),
        );
        set_property(
            &object,
            "vertical",
            JsValue::from_bool(metrics.is_vertical()),
        );
        if let Some(program) = &metrics.font_program {
            let label = match program.format {
                1 => "truetype",
                2 => "opentype",
                3 => "type1",
                _ => "cff",
            };
            set_property(&object, "fontFormat", JsValue::from_str(label));
            set_property(
                &object,
                "fontData",
                js_sys::Uint8Array::from(program.data.as_slice()).into(),
            );
        }
        if !metrics.text_map.is_empty() {
            let text_map = js_sys::Object::new();
            for (code, text) in &metrics.text_map {
                let _ = js_sys::Reflect::set(
                    &text_map,
                    &JsValue::from_str(&code.to_string()),
                    &JsValue::from_str(text),
                );
            }
            set_property(&object, "textMap", text_map.into());
        }
        object.into()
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

    /// Drains pending commands together with the register snapshot captured at
    /// the instruction that emitted them.  This is the render bridge: a plain
    /// `takeHostCommands` stream cannot describe fill/stroke colour or line
    /// state because the VM keeps those in its register banks.
    ///
    /// Each command is `{opcode, name, args, state}` where `state` is the
    /// per-instruction snapshot (CTM, colour, line, dash, text, page).  Runs at
    /// most `limit` instructions (`0` = until completion/boundary/breakpoint)
    /// and returns `{outcome, steps, commands}`; `outcome` is 0 completed,
    /// 1 page boundary, 2 breakpoint, 3 step limit.
    #[wasm_bindgen(js_name = runRenderCommands)]
    pub fn run_render_commands(&mut self, limit: f64) -> Result<JsValue, JsValue> {
        if !limit.is_finite() || limit < 0.0 {
            return Err(error_js("limit must be a non-negative finite number"));
        }
        let max_steps = limit as u64;
        let commands = js_sys::Array::new();
        let mut steps = 0u64;
        let outcome: u32;
        loop {
            let result = self.vm.step().map_err(error_js)?;
            steps += 1;
            let emitted = self.vm.take_host_commands();
            if !emitted.is_empty() {
                let state = render_state_js(&self.vm);
                for command in &emitted {
                    commands.push(&render_command_js(command, &state));
                }
            }
            match result {
                StepOutcome::Executed => {}
                StepOutcome::PageBoundary => {
                    outcome = 1;
                    break;
                }
                StepOutcome::Breakpoint => {
                    outcome = 2;
                    break;
                }
                StepOutcome::Completed => {
                    outcome = 0;
                    break;
                }
            }
            if max_steps != 0 && steps >= max_steps {
                outcome = 3;
                break;
            }
        }
        let object = js_sys::Object::new();
        set_property(&object, "outcome", JsValue::from_f64(f64::from(outcome)));
        set_property(&object, "steps", JsValue::from_f64(steps as f64));
        set_property(&object, "commands", commands.into());
        Ok(object.into())
    }

    /// Every instruction's source span as `{proc, pc, start, end, line,
    /// column}`.  The debugger uses it to map a clicked source line to IR
    /// locations; a line can cover several instructions.  Empty procedures are
    /// included in the scan (their range is read from the encoded IR table).
    #[wasm_bindgen(js_name = sourceMap)]
    pub fn source_map(&self) -> js_sys::Array {
        let array = js_sys::Array::new();
        let Some(program) = &self.program else {
            return array;
        };
        let Ok(encoded) = program.encode() else {
            return array;
        };
        let Some(ranges) = encoded_proc_ranges(&encoded) else {
            return array;
        };
        for (proc, (_, len)) in ranges.into_iter().enumerate() {
            let proc = proc as u32;
            for pc in 0..len {
                let Some(span) = program.span(proc, pc) else {
                    break;
                };
                let object = js_sys::Object::new();
                set_property(&object, "proc", JsValue::from_f64(f64::from(proc)));
                set_property(&object, "pc", JsValue::from_f64(f64::from(pc)));
                set_property(&object, "start", JsValue::from_f64(f64::from(span.start)));
                set_property(&object, "end", JsValue::from_f64(f64::from(span.end)));
                set_property(&object, "line", JsValue::from_f64(f64::from(span.line)));
                set_property(&object, "column", JsValue::from_f64(f64::from(span.column)));
                array.push(&object);
            }
        }
        array
    }

    /// Image geometry and payload for `id`: `{width, height, components,
    /// filter, filterName, imageMask, data, alphaMask}`.  Raw samples are
    /// 8-bit packed by component; mask data is 8-bit coverage (0 transparent,
    /// 255 paints with the current fill colour); DCT/JPX/CCITT/JBIG2 data is
    /// the encoded payload.  `alphaMask` is null or `{kind: "coverage",
    /// width, height, data, matte}` / `{kind: "ranges", bits, components,
    /// ranges, matte}` for raw `/SMask`/`/Matte` and `/Mask` metadata beside
    /// a codec payload.
    #[wasm_bindgen(js_name = imageInfo)]
    pub fn image_info(&self, id: u32) -> JsValue {
        let Some(image) = self.vm.image_spec(id) else {
            return JsValue::NULL;
        };
        let object = js_sys::Object::new();
        set_property(&object, "id", JsValue::from_f64(f64::from(id)));
        set_property(&object, "width", JsValue::from_f64(f64::from(image.width)));
        set_property(
            &object,
            "height",
            JsValue::from_f64(f64::from(image.height)),
        );
        set_property(
            &object,
            "components",
            JsValue::from_f64(f64::from(image.components)),
        );
        set_property(
            &object,
            "filter",
            JsValue::from_f64(f64::from(image.filter as u8)),
        );
        set_property(
            &object,
            "filterName",
            JsValue::from_str(image.filter.name()),
        );
        let image_mask = image.filter == ImageFilter::Mask;
        set_property(&object, "imageMask", JsValue::from_bool(image_mask));
        set_property(&object, "mask", JsValue::from_bool(image_mask));
        set_property(
            &object,
            "data",
            js_sys::Uint8Array::from(image.data.as_slice()).into(),
        );
        set_property(&object, "alphaMask", image_alpha_js(image.alpha.as_ref()));
        object.into()
    }

    /// Boxed shading geometry and stops for `id` used by the Canvas2D
    /// renderer, or null when the shading id is not registered.
    #[wasm_bindgen(js_name = shadingInfo)]
    pub fn shading_info(&self, id: u32) -> JsValue {
        let Some(shading) = self.vm.shading_spec(id) else {
            return JsValue::NULL;
        };
        shading_js(id, shading)
    }

    /// Serializable tiling-pattern cell for `id` used by the Canvas2D
    /// renderer, or null when the pattern id is not registered.
    #[wasm_bindgen(js_name = patternInfo)]
    pub fn pattern_info(&self, id: u32) -> JsValue {
        let Some(pattern) = self.vm.pattern_spec(id) else {
            return JsValue::NULL;
        };
        pattern_js(id, pattern)
    }

    /// Serializable soft-mask group for `id` used by the Canvas2D renderer,
    /// or null when the mask id is not registered.
    #[wasm_bindgen(js_name = softMaskInfo)]
    pub fn soft_mask_info(&self, id: u32) -> JsValue {
        let Some(mask) = self.vm.soft_mask_spec(id) else {
            return JsValue::NULL;
        };
        soft_mask_js(id, mask)
    }

    /// Encodes a compact `PSPS` v19 page snapshot.  The program IR is kept by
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

    /// Encodes a self-contained `PSPC` v21 page content (program IR + context
    /// + compact VM snapshot).  Unlike `pageSnapshot`, this can be restored
    /// without separately retaining the program IR.
    #[wasm_bindgen(js_name = pageContent)]
    pub fn page_content(&self) -> Result<Vec<u8>, JsValue> {
        PageContent::from_vm(&self.vm)
            .and_then(|content| content.encode())
            .map_err(error_js)
    }

    /// Encodes minimal `PSPC` v21 page content: page program IR + context
    /// registers only (no VM stacks/dicts/save snapshot).  Use this when the
    /// page PS is self-contained and starts from a fresh VM.
    #[wasm_bindgen(js_name = pageProgramContent)]
    pub fn page_program_content(&self) -> Result<Vec<u8>, JsValue> {
        PageContent::from_vm_minimal(&self.vm)
            .encode()
            .map_err(error_js)
    }

    /// Restores a self-contained `PSPC` v21 page content, replacing the loaded
    /// program and VM state.  Debug counters and breakpoints are reset.
    #[wasm_bindgen(js_name = restorePageContent)]
    pub fn restore_page_content(&mut self, bytes: &[u8]) -> Result<(), JsValue> {
        let content = PageContent::decode(bytes).map_err(error_js)?;
        content.restore_vm(&mut self.vm).map_err(error_js)?;
        self.program = Some(content.shared_program());
        Ok(())
    }

    /// Registers or replaces one sandboxed virtual file in the VM file table.
    #[wasm_bindgen(js_name = defineFile)]
    pub fn define_file(
        &mut self,
        name: &str,
        data: &[u8],
        readable: bool,
        writable: bool,
    ) -> Result<(), JsValue> {
        self.vm
            .define_file(name, data, readable, writable)
            .map_err(error_js)
    }

    /// Returns the current bytes of a sandboxed virtual file.
    #[wasm_bindgen(js_name = fileContents)]
    pub fn file_contents(&self, name: &str) -> Option<Vec<u8>> {
        self.vm.file_contents(name).map(|bytes| bytes.to_vec())
    }

    #[wasm_bindgen(js_name = fileExists)]
    pub fn file_exists(&self, name: &str) -> bool {
        self.vm.file_exists(name)
    }

    #[wasm_bindgen(js_name = fileNames)]
    pub fn file_names(&self) -> js_sys::Array {
        self.vm
            .file_names()
            .into_iter()
            .map(JsValue::from_str)
            .collect::<js_sys::Array>()
    }

    #[wasm_bindgen(js_name = removeFile)]
    pub fn remove_file(&mut self, name: &str) -> bool {
        self.vm.remove_file(name)
    }

    /// Reads a byte range from a sandboxed virtual file without opening a
    /// PostScript handle.
    #[wasm_bindgen(js_name = readFileAt)]
    pub fn read_file_at(&self, name: &str, offset: f64, max_len: u32) -> Result<Vec<u8>, JsValue> {
        let offset = js_file_offset(offset)?;
        self.vm
            .read_file_at(name, offset, max_len as usize)
            .map_err(error_js)
    }

    /// Writes bytes into a writable sandboxed virtual file at an explicit
    /// offset.
    #[wasm_bindgen(js_name = writeFileAt)]
    pub fn write_file_at(&mut self, name: &str, offset: f64, data: &[u8]) -> Result<(), JsValue> {
        let offset = js_file_offset(offset)?;
        self.vm.write_file_at(name, offset, data).map_err(error_js)
    }

    /// Exports the complete VM file table as standalone `PSFT` v1 bytes.
    #[wasm_bindgen(js_name = exportFileTable)]
    pub fn export_file_table(&self) -> Result<Vec<u8>, JsValue> {
        self.vm.export_file_table().map_err(error_js)
    }

    /// Imports and validates a standalone `PSFT` v1 file table.
    #[wasm_bindgen(js_name = importFileTable)]
    pub fn import_file_table(&mut self, bytes: &[u8]) -> Result<(), JsValue> {
        self.vm.import_file_table(bytes).map_err(error_js)
    }
}

fn js_file_offset(offset: f64) -> Result<u64, JsValue> {
    if !offset.is_finite() || offset < 0.0 || offset.fract() != 0.0 || offset > u64::MAX as f64 {
        return Err(error_js("file offset must be a non-negative integer"));
    }
    Ok(offset as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn define_font_code_length_is_backward_compatible() {
        let mut vm = TorcularPsVm::new();
        vm.define_font(1, &[0.1, 0.2], 0.3, None);
        let metrics = vm.vm.font_metrics(1).expect("one-byte font");
        assert_eq!(metrics.code_bytes(), 1);
        vm.define_font(2, &[0.1, 0.2], 0.3, Some(2));
        let metrics = vm.vm.font_metrics(2).expect("two-byte font");
        assert_eq!(metrics.code_bytes(), 2);
        vm.define_font(3, &[0.1, 0.2], 0.3, Some(9));
        assert_eq!(vm.vm.font_metrics(3).unwrap().code_bytes(), 2);
    }

    #[test]
    fn font_info_source_exposes_encoding_shape_and_vertical_flag() {
        let mut vm = TorcularPsVm::new();
        vm.vm.define_font(
            4,
            FontMetrics::new_with_encoding(vec![0.5; 4], 0.25, 3, true),
        );
        let metrics = vm.vm.font_metrics(4).expect("registered font");
        assert_eq!(metrics.code_bytes(), 3);
        assert!(metrics.is_vertical());
    }
}
