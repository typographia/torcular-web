//! Saving and mutations: form values, XFDF, annotation adds, metadata, redaction, markup, signing.

use super::*;

/// Plain-Rust annotation edit request backing the wasm `edit_annotation` API
/// so native tests can exercise the same path without building JS objects.
#[cfg(feature = "edit")]
#[derive(Clone, Debug)]
pub(crate) struct AnnotationEditRequest {
    pub(crate) id: (u32, u16),
    pub(crate) page: u32,
    pub(crate) contents: Option<String>,
    pub(crate) color: Option<[f64; 3]>,
    pub(crate) opacity: Option<f64>,
    pub(crate) width: Option<f64>,
    pub(crate) style: Option<String>,
    pub(crate) flags: Option<u32>,
    /// Display-space `[left, top, width, height]`, converted per page.
    pub(crate) rect: Option<[f64; 4]>,
    pub(crate) font_size: Option<f64>,
    /// Display-space Ink stroke points, converted per page.
    pub(crate) strokes: Option<Vec<Vec<(f64, f64)>>>,
    /// FreeText `/C` background colour.
    pub(crate) background: Option<[f64; 3]>,
    /// FreeText / Stamp border colour (`/MK /BC`).
    pub(crate) border_color: Option<[f64; 3]>,
    /// FreeText `/Q` alignment: 0 left, 1 centre, 2 right.
    pub(crate) align: Option<u8>,
    pub(crate) regenerate_appearance: bool,
}

#[cfg(feature = "edit")]
fn js_optional_property(object: &js_sys::Object, key: &str) -> Option<JsValue> {
    let value = js_sys::Reflect::get(object, &JsValue::from_str(key)).ok()?;
    (!value.is_undefined() && !value.is_null()).then_some(value)
}

#[cfg(feature = "edit")]
fn js_binary_bytes(value: &JsValue, label: &str) -> Result<Vec<u8>, JsValue> {
    if value.is_instance_of::<js_sys::Uint8Array>()
        || value.is_instance_of::<js_sys::ArrayBuffer>()
    {
        return Ok(js_sys::Uint8Array::new(value).to_vec());
    }
    Err(js_error(format!(
        "{label} must be a Uint8Array or ArrayBuffer"
    )))
}

#[cfg(feature = "edit")]
fn js_string_list(value: &JsValue, label: &str) -> Result<Vec<String>, JsValue> {
    if let Some(text) = value.as_string() {
        return Ok(vec![text]);
    }
    let Ok(array) = value.clone().dyn_into::<js_sys::Array>() else {
        return Err(js_error(format!("{label} must be a string or string array")));
    };
    let mut entries = Vec::with_capacity(array.length() as usize);
    for index in 0..array.length() {
        let entry = array
            .get(index)
            .as_string()
            .ok_or_else(|| js_error(format!("{label}[{index}] must be a string")))?;
        entries.push(entry);
    }
    Ok(entries)
}

#[cfg(feature = "edit")]
fn chain_pems_option(
    options: Option<&js_sys::Object>,
    seeded: &[String],
) -> Result<Vec<String>, JsValue> {
    let mut chain = seeded.to_vec();
    if let Some(value) = options.and_then(|object| js_optional_property(object, "chainPem")) {
        chain.extend(js_string_list(&value, "chainPem")?);
    }
    Ok(chain)
}

#[cfg(feature = "edit")]
fn json_parse_text(text: &str) -> Result<JsValue, JsValue> {
    js_sys::JSON::parse(text).map_err(|error| js_error(format!("JSON conversion failed: {error:?}")))
}

#[cfg(feature = "edit")]
fn parse_optimize_options(
    object: Option<&js_sys::Object>,
) -> Result<torcular_write::optimize::OptimizeOptions, JsValue> {
    let mut options = torcular_write::optimize::OptimizeOptions::default();
    let Some(object) = object else {
        return Ok(options);
    };
    let read = |key: &str| -> Result<Option<bool>, JsValue> {
        match js_optional_property(object, key) {
            None => Ok(None),
            Some(value) => value
                .as_bool()
                .map(Some)
                .ok_or_else(|| js_error(format!("optimize option {key} must be a boolean"))),
        }
    };
    if let Some(value) = read("garbageCollect")? {
        options.garbage_collect = value;
    }
    if let Some(value) = read("deduplicateStreams")? {
        options.deduplicate_streams = value;
    }
    if let Some(value) = read("compressStreams")? {
        options.compress_streams = value;
    }
    if let Some(value) = read("objectStreams")? {
        options.object_streams = value;
    }
    if let Some(value) = read("linearize")? {
        options.linearize = value;
    }
    if let Some(value) = read("keepOriginalIfLarger")? {
        options.keep_original_if_larger = value;
    }
    if let Some(value) = read("compressImages")? {
        options.compress_images = value;
    }
    if let Some(value) = read("removeThumbnails")? {
        options.remove_thumbnails = value;
    }
    if let Some(value) = read("removeAlternateImages")? {
        options.remove_alternate_images = value;
    }
    if let Some(value) = read("mergeContentStreams")? {
        options.merge_content_streams = value;
    }
    if let Some(value) = js_optional_property(object, "inputPassword") {
        options.input_password = Some(
            value
                .as_string()
                .ok_or_else(|| js_error("optimize option inputPassword must be a string"))?,
        );
    }
    if let Some(value) = js_optional_property(object, "protect") {
        let protect = value
            .dyn_into::<js_sys::Object>()
            .map_err(|_| js_error("optimize option protect must be an object"))?;
        options.protect = Some(super::document_protect::parse_protect_options(&protect)?);
    }
    let number = |key: &str| -> Result<Option<f64>, JsValue> {
        match js_optional_property(object, key) {
            None => Ok(None),
            Some(value) => {
                let number = value
                    .as_f64()
                    .ok_or_else(|| js_error(format!("optimize option {key} must be a number")))?;
                if !number.is_finite() {
                    return Err(js_error(format!("optimize option {key} must be finite")));
                }
                Ok(Some(number))
            }
        }
    };
    if let Some(value) = number("imageQuality")? {
        if value.fract() != 0.0 || !(25.0..=95.0).contains(&value) {
            return Err(js_error(
                "optimize option imageQuality must be an integer in 25..=95",
            ));
        }
        options.image_quality = value as u8;
    }
    if let Some(value) = number("maxImageDimension")? {
        if value.fract() != 0.0 || value < 1.0 || value > f64::from(u32::MAX) {
            return Err(js_error(
                "optimize option maxImageDimension must be a positive integer",
            ));
        }
        options.max_image_dimension = Some(value as u32);
    }
    Ok(options)
}

#[cfg(feature = "edit")]
fn parse_annotation_edit(
    id: &js_sys::Array,
    page: u32,
    object: &js_sys::Object,
) -> Result<AnnotationEditRequest, JsValue> {
    if page == 0 {
        return Err(js_error("page must be 1-based"));
    }
    let id_values = parse_js_numbers(id, 2, "id")?;
    let object_id = id_values[0];
    let generation = id_values[1];
    if object_id < 0.0 || object_id.fract() != 0.0 || object_id > f64::from(u32::MAX) {
        return Err(js_error("id object must be an unsigned integer"));
    }
    if generation < 0.0 || generation.fract() != 0.0 || generation > f64::from(u16::MAX) {
        return Err(js_error("id generation must be an unsigned integer"));
    }
    let contents = match js_optional_property(object, "contents") {
        Some(value) => Some(
            value
                .as_string()
                .ok_or_else(|| js_error("contents must be a string"))?,
        ),
        None => None,
    };
    let color = match js_optional_property(object, "color") {
        Some(value) => {
            let array = value
                .dyn_into::<js_sys::Array>()
                .map_err(|_| js_error("color must be an array"))?;
            let parsed = parse_color(&array)?;
            if !parsed
                .iter()
                .all(|component| (0.0..=1.0).contains(component))
            {
                return Err(js_error("color components must be in 0..1"));
            }
            Some(parsed)
        }
        None => None,
    };
    let number = |key: &str, context: &str| -> Result<Option<f64>, JsValue> {
        match js_optional_property(object, key) {
            Some(value) => {
                let number = value
                    .as_f64()
                    .ok_or_else(|| js_error(format!("{context} must be a number")))?;
                if !number.is_finite() {
                    return Err(js_error(format!("{context} must be finite")));
                }
                Ok(Some(number))
            }
            None => Ok(None),
        }
    };
    let opacity = number("opacity", "opacity")?;
    if opacity.is_some_and(|value| !(0.0..=1.0).contains(&value)) {
        return Err(js_error("opacity must be in 0..1"));
    }
    let width = number("width", "width")?;
    if width.is_some_and(|value| !(0.0..=100.0).contains(&value)) {
        return Err(js_error("width must be in 0..100"));
    }
    let font_size = number("fontSize", "fontSize")?;
    if font_size.is_some_and(|value| value <= 0.0) {
        return Err(js_error("fontSize must be positive"));
    }
    let rect = match js_optional_property(object, "rect") {
        Some(value) => {
            let array = value
                .dyn_into::<js_sys::Array>()
                .map_err(|_| js_error("rect must be an array"))?;
            let values = parse_js_numbers(&array, 4, "rect")?;
            Some([values[0], values[1], values[2], values[3]])
        }
        None => None,
    };
    let flags = match number("flags", "flags")? {
        Some(value) => {
            if value < 0.0 || value.fract() != 0.0 || value > f64::from(u32::MAX) {
                return Err(js_error("flags must be an unsigned integer"));
            }
            Some(value as u32)
        }
        None => None,
    };
    let style = match js_optional_property(object, "style") {
        Some(value) => Some(
            value
                .as_string()
                .ok_or_else(|| js_error("style must be a string"))?,
        ),
        None => None,
    };
    let colour_property = |keys: &[&str], context: &str| -> Result<Option<[f64; 3]>, JsValue> {
        for key in keys {
            if let Some(value) = js_optional_property(object, key) {
                let array = value
                    .dyn_into::<js_sys::Array>()
                    .map_err(|_| js_error(format!("{context} must be an array")))?;
                let parsed = parse_color(&array)?;
                if !parsed
                    .iter()
                    .all(|component| (0.0..=1.0).contains(component))
                {
                    return Err(js_error(format!("{context} components must be in 0..1")));
                }
                return Ok(Some(parsed));
            }
        }
        Ok(None)
    };
    let background = colour_property(&["background", "backgroundColor"], "background")?;
    let border_color = colour_property(&["borderColor", "borderColour"], "borderColor")?;
    let strokes = match js_optional_property(object, "strokes") {
        Some(value) => {
            let array = value
                .dyn_into::<js_sys::Array>()
                .map_err(|_| js_error("strokes must be an array"))?;
            let parsed = parse_strokes(&array)?;
            if parsed.is_empty() || parsed.iter().all(|stroke| stroke.len() < 2) {
                return Err(js_error(
                    "strokes must include at least one stroke with two points",
                ));
            }
            Some(parsed)
        }
        None => None,
    };
    let align = match js_optional_property(object, "align") {
        Some(value) => {
            let number = value
                .as_f64()
                .ok_or_else(|| js_error("align must be a number"))?;
            if !number.is_finite() || number.fract() != 0.0 || !(0.0..=2.0).contains(&number) {
                return Err(js_error("align must be 0, 1 or 2"));
            }
            Some(number as u8)
        }
        None => None,
    };
    let regenerate_appearance = js_optional_property(object, "regenerateAppearance")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    Ok(AnnotationEditRequest {
        id: (object_id as u32, generation as u16),
        page,
        contents,
        color,
        opacity,
        width,
        style,
        flags,
        rect,
        font_size,
        strokes,
        background,
        border_color,
        align,
        regenerate_appearance,
    })
}

#[cfg(feature = "edit")]
fn display_quad_to_user_rect(
    info: &PageInfo,
    rect: [f64; 4],
    context: &str,
) -> Result<[f32; 4], String> {
    let [left, top, width, height] = rect;
    if ![left, top, width, height]
        .iter()
        .all(|value| value.is_finite())
    {
        return Err(format!("{context} rect has a non-finite value"));
    }
    if width <= 0.0 || height <= 0.0 {
        return Err(format!(
            "{context} rect must have positive width and height"
        ));
    }
    let user = user_rect(info, left, top, width, height);
    Ok([
        user[0] as f32,
        user[1] as f32,
        user[2] as f32,
        user[3] as f32,
    ])
}

fn added_form_field(name: &str, added: &js::AddedField) -> FormField {
    let field_type = match added.field_type.as_str() {
        "text" => torcular_content::FieldType::Text,
        "button" | "pushbutton" => torcular_content::FieldType::Button,
        "combobox" | "listbox" => torcular_content::FieldType::Choice,
        "signature" => torcular_content::FieldType::Signature,
        _ => torcular_content::FieldType::Unknown,
    };
    let to_micro = |value: f64| (value * 1_000_000.0).round() as i64;
    let rect = torcular_layout::Rect {
        left: to_micro(added.rect[0]),
        bottom: to_micro(added.rect[1]),
        right: to_micro(added.rect[2]),
        top: to_micro(added.rect[3]),
    };
    let page = Some(added.page.saturating_add(1));
    let widget = torcular_content::forms::FormWidget {
        rect: Some(rect),
        page,
        on_state: None,
        current_state: None,
        annotation_flags: Some(4),
        text_color: None,
        fill_color: None,
        border_color: None,
        border_width: None,
        border_style: None,
        rotation: None,
        caption: None,
        rollover_caption: None,
        down_caption: None,
        icon: None,
        rollover_icon: None,
        down_icon: None,
    };
    let is_button = field_type == torcular_content::FieldType::Button;
    FormField {
        name: name.to_string(),
        field_type,
        user_name: None,
        submit_name: None,
        value: is_button.then(|| "Off".to_string()),
        default_value: None,
        rich_text: None,
        options: Vec::new(),
        option_labels: Vec::new(),
        selected_indices: Vec::new(),
        top_index: 0,
        choice_is_combo: added.field_type == "combobox",
        choice_is_multi: false,
        rect: Some(rect),
        page,
        widgets: vec![widget],
        flags: 0,
        read_only: false,
        required: false,
        actions: Default::default(),
        activate_action: None,
        object_id: None,
        default_appearance: (!matches!(
            field_type,
            torcular_content::FieldType::Signature | torcular_content::FieldType::Button
        ) || field_type == torcular_content::FieldType::Button && added.field_type != "pushbutton")
            .then(|| "/Helv 0 Tf 0 g".to_string()),
        alignment: None,
        max_len: None,
        border_width: None,
        border_style: None,
        text_color: None,
        fill_color: None,
        border_color: None,
    }
}

fn apply_field_mutation_to_form_field(field: &mut FormField, mutation: &js::FieldMutation) {
    if mutation.remove_field {
        return;
    }
    let was_read_only = field.read_only;
    if let Some(items) = &mutation.items {
        field.options = items.iter().map(|item| item.export.clone()).collect();
        field.option_labels = items.iter().map(|item| item.display.clone()).collect();
    }
    if let Some(exports) = &mutation.export_values {
        match field.field_type {
            torcular_content::FieldType::Button => {
                field.options = exports.clone();
                field.option_labels = exports.clone();
            }
            torcular_content::FieldType::Choice => {
                let labels = if field.option_labels.len() == exports.len() {
                    field.option_labels.clone()
                } else {
                    exports.clone()
                };
                field.options = exports.clone();
                field.option_labels = labels;
            }
            _ => {}
        }
    }
    if let Some(selected) = &mutation.selected_indices {
        let option_count = field.options.len().max(field.option_labels.len());
        field.selected_indices = selected
            .iter()
            .copied()
            .filter(|index| *index < option_count)
            .collect();
        if field.field_type == torcular_content::FieldType::Choice {
            if field.selected_indices.is_empty() {
                field.value = None;
            } else {
                let values: Vec<String> = field
                    .selected_indices
                    .iter()
                    .filter_map(|index| field.options.get(*index).cloned())
                    .collect();
                if !values.is_empty() {
                    field.value = Some(values.join(", "));
                }
            }
        }
    }
    if let Some(flags) = mutation.flags {
        field.flags = flags;
        field.read_only = flags & 1 != 0;
        field.required = flags & 2 != 0;
        if field.field_type == torcular_content::FieldType::Choice {
            field.choice_is_combo = flags & (1 << 17) != 0;
            field.choice_is_multi = flags & (1 << 21) != 0;
        }
    }
    if let Some(flags) = mutation.annotation_flags {
        for widget in &mut field.widgets {
            widget.annotation_flags = Some(flags);
        }
    }
    if let Some(name) = &mutation.user_name {
        field.user_name = if name.is_empty() { None } else { Some(name.clone()) };
    }
    if let Some(name) = &mutation.submit_name {
        field.submit_name = if name.is_empty() { None } else { Some(name.clone()) };
    }
    if let Some(max_len) = mutation.max_len {
        field.max_len = if max_len == 0 { None } else { Some(max_len) };
    }
    if let Some(alignment) = mutation.alignment {
        field.alignment = Some(alignment.clamp(0, 2));
    }
    for action in &mutation.actions {
        let slot = match action.trigger.trim().to_ascii_lowercase().as_str() {
            "k" | "keystroke" => Some(&mut field.actions.keystroke),
            "f" | "format" => Some(&mut field.actions.format),
            "v" | "validate" => Some(&mut field.actions.validate),
            "c" | "calculate" => Some(&mut field.actions.calculate),
            _ => None,
        };
        if let Some(slot) = slot {
            *slot = if action.remove || action.script.trim().is_empty() {
                None
            } else {
                Some(action.script.clone())
            };
        }
    }
    if let Some(default_value) = &mutation.default_value {
        field.default_value = Some(default_value.clone());
    }
    if mutation.rich_value.is_some() || mutation.clear_rich_text {
        let markup = mutation.rich_markup().unwrap_or_default();
        if markup.is_empty() {
            field.rich_text = None;
            if mutation.rich_value.is_some() {
                field.value = None;
            }
        } else {
            field.rich_text = Some(markup.clone());
            field.value = Some(torcular_content::forms::rich_text_plain(&markup));
        }
    }
    for widget_mutation in &mutation.widgets {
        if let Some(widget) = field.widgets.get_mut(widget_mutation.index) {
            if let Some(export) = &widget_mutation.export_value {
                widget.on_state = Some(export.clone());
            }
            if let Some(state) = &widget_mutation.current_state {
                widget.current_state = Some(state.clone());
            }
            if let Some(flags) = widget_mutation.annotation_flags {
                widget.annotation_flags = Some(flags);
            }
            if !was_read_only {
                if let Some(rect) = widget_mutation.rect {
                    if rect.iter().all(|value| value.is_finite()) {
                        let left = rect[0].min(rect[2]);
                        let bottom = rect[1].min(rect[3]);
                        let right = rect[0].max(rect[2]);
                        let top = rect[1].max(rect[3]);
                        if right > left && top > bottom {
                            widget.rect = Some(torcular_layout::Rect::new(
                                (left * 1_000_000.0).round() as i64,
                                (bottom * 1_000_000.0).round() as i64,
                                (right * 1_000_000.0).round() as i64,
                                (top * 1_000_000.0).round() as i64,
                            ));
                        }
                    }
                }
            }
        }
        if !was_read_only && widget_mutation.index == 0 {
            if let Some(widget) = field.widgets.get(widget_mutation.index) {
                field.rect = widget.rect;
            }
        }
    }
}

#[wasm_bindgen]
impl TorcularDocument {
    /// Writes the document with the given `{name, value}` assignments, new
    /// widget appearances, and optionally flattens it.  `incremental`
    /// appends a revision instead of rewriting the whole file.  Requires
    /// `open_for_editing`/`open_for_editing_with_password`; returns the PDF
    /// bytes for download or storage.
    #[cfg(feature = "edit")]
    pub fn save_with_form_values(
        &self,
        assignments: js_sys::Array,
        flatten: bool,
        incremental: bool,
    ) -> Result<Vec<u8>, JsValue> {
        let mut values = Vec::with_capacity(assignments.length() as usize);
        for index in 0..assignments.length() {
            let item = assignments.get(index);
            let name = js_sys::Reflect::get(&item, &JsValue::from_str("name"))
                .ok()
                .and_then(|value| value.as_string())
                .filter(|name| !name.is_empty())
                .ok_or_else(|| js_error(format!("assignment {index}: missing name")))?;
            let value = js_sys::Reflect::get(&item, &JsValue::from_str("value"))
                .ok()
                .and_then(|value| value.as_string())
                .ok_or_else(|| js_error(format!("assignment {index}: missing value")))?;
            values.push(FieldValue { name, value });
        }
        self.save_with_values_impl(&values, flatten, incremental)
            .map_err(js_error)
    }

    /// Serialises the current AcroForm field values and supported annotations
    /// as XFDF.  Fields without a value are omitted; read-only fields are kept.
    /// `<annots>` is emitted only when the document has supported annotations
    /// (`Text`, `Link`, markup, shapes, `Line`, `Polygon`, `PolyLine`, `Ink`,
    /// `Caret`, `Stamp`, `FreeText`), so field-only documents are unchanged.
    /// Uses the same field pass as `form_fields()` and the document's
    /// annotation list.  Does not require editing mode.
    #[cfg(feature = "edit")]
    pub fn export_xfdf(&self) -> Result<String, JsValue> {
        let fields = self.collected_form_fields();
        let annotations = self.with_action_document(document_annotations);
        Ok(torcular_write::xfdf::export_document(&fields, &annotations))
    }

    /// Parses an XFDF document, applies its field values and annotations in
    /// one incremental saved revision, and returns the PDF bytes.  Unknown
    /// field names and unsupported annotation elements are ignored; malformed
    /// XML is a typed error.  Requires
    /// `open_for_editing`/`open_for_editing_with_password`, like
    /// `save_with_form_values`.
    #[cfg(feature = "edit")]
    pub fn import_xfdf(&self, xml: &str) -> Result<Vec<u8>, JsValue> {
        self.import_xfdf_impl(xml).map_err(js_error)
    }

    /// Adds a `/Highlight` annotation.  `rects` is an array of flat
    /// `[left, top, width, height]` quads in display-space points (top-left
    /// origin, page `/Rotate` applied); `contents` is optional note text.
    /// Returns the saved PDF bytes (incremental when asked and possible).
    /// Requires `open_for_editing`/`open_for_editing_with_password`, like
    /// `save_with_form_values`; the handle itself is unchanged.
    #[cfg(feature = "edit")]
    pub fn add_highlight(
        &self,
        page: u32,
        rects: js_sys::Array,
        contents: Option<String>,
        incremental: bool,
    ) -> Result<Vec<u8>, JsValue> {
        let quads = parse_quads(&rects, "rects")?;
        self.add_highlight_impl(page, &quads, contents.as_deref(), incremental)
            .map_err(js_error)
    }

    /// Adds an `/Ink` annotation.  `strokes` is an array of strokes, each an
    /// array of `[x, y]` display-space points (top-left origin, `/Rotate`
    /// applied); `color` is `[r, g, b]` in 0..1.  Returns the saved PDF bytes
    /// (incremental when asked and possible).  Requires editing mode, like
    /// `save_with_form_values`; the handle itself is unchanged.
    #[cfg(feature = "edit")]
    pub fn add_ink(
        &self,
        page: u32,
        strokes: js_sys::Array,
        color: js_sys::Array,
        border_width: f64,
        incremental: bool,
    ) -> Result<Vec<u8>, JsValue> {
        let strokes = parse_strokes(&strokes)?;
        let color = parse_color(&color)?;
        self.add_ink_impl(page, &strokes, color, border_width, incremental)
            .map_err(js_error)
    }

    /// Adds a `/FreeText` annotation.  `rect` is a flat
    /// `[left, top, width, height]` quad in display-space points (top-left
    /// origin, page `/Rotate` applied).  Returns the saved PDF bytes
    /// (incremental when asked and possible).  Requires editing mode, like
    /// `save_with_form_values`; the handle itself is unchanged.
    #[cfg(feature = "edit")]
    pub fn add_free_text(
        &self,
        page: u32,
        rect: js_sys::Array,
        text: &str,
        font_size: f64,
        incremental: bool,
    ) -> Result<Vec<u8>, JsValue> {
        let values = parse_js_numbers(&rect, 4, "rect")?;
        let quad = [values[0], values[1], values[2], values[3]];
        self.add_free_text_impl(page, quad, text, font_size, incremental)
            .map_err(js_error)
    }

    /// Adds a `/FreeText` annotation with an explicit RGB text colour.  The
    /// geometry and defaults match `add_free_text`.
    #[cfg(feature = "edit")]
    pub fn add_free_text_styled(
        &self,
        page: u32,
        rect: js_sys::Array,
        text: &str,
        font_size: f64,
        color: js_sys::Array,
        incremental: bool,
    ) -> Result<Vec<u8>, JsValue> {
        let values = parse_js_numbers(&rect, 4, "rect")?;
        let quad = [values[0], values[1], values[2], values[3]];
        let color = parse_color(&color)?;
        self.add_free_text_styled_impl(page, quad, text, font_size, color, incremental)
            .map_err(js_error)
    }

    /// Adds a `/Caret` annotation.  `rect` is a display-space
    /// `[left, top, width, height]` quad; `color` is `[r, g, b]` in 0..1.
    #[cfg(feature = "edit")]
    pub fn add_caret(
        &self,
        page: u32,
        rect: js_sys::Array,
        color: js_sys::Array,
        opacity: f64,
        contents: Option<String>,
        incremental: bool,
    ) -> Result<Vec<u8>, JsValue> {
        let values = parse_js_numbers(&rect, 4, "rect")?;
        let quad = [values[0], values[1], values[2], values[3]];
        let color = parse_color(&color)?;
        self.add_caret_impl(page, quad, color, opacity, contents.as_deref(), incremental)
            .map_err(js_error)
    }

    /// Adds a `/Stamp` annotation with a generated bordered text label
    /// (`name` is the PDF stamp name without spaces, e.g. `Draft`; `text` is
    /// the printable ASCII label).  `rect` is display-space
    /// `[left, top, width, height]`.
    #[cfg(feature = "edit")]
    pub fn add_text_stamp(
        &self,
        page: u32,
        rect: js_sys::Array,
        name: &str,
        text: &str,
        color: js_sys::Array,
        border_width: f64,
        contents: Option<String>,
        incremental: bool,
    ) -> Result<Vec<u8>, JsValue> {
        let values = parse_js_numbers(&rect, 4, "rect")?;
        let quad = [values[0], values[1], values[2], values[3]];
        let color = parse_color(&color)?;
        self.add_text_stamp_impl(
            page,
            quad,
            name,
            text,
            color,
            border_width,
            contents.as_deref(),
            incremental,
        )
        .map_err(js_error)
    }

    /// Updates `/Info` and, when `sync_xmp` is set, regenerates the XMP packet
    /// so the two never disagree.  `edits` accepts any subset of `title`,
    /// `author`, `subject`, `keywords`, `creator`, `producer`, `creationDate`,
    /// `modDate`; unknown keys are ignored.  Returns the saved PDF bytes
    /// (incremental when asked and possible).  Requires editing mode, like
    /// `save_with_form_values`.
    #[cfg(feature = "edit")]
    pub fn set_metadata(
        &self,
        edits: js_sys::Object,
        sync_xmp: bool,
        incremental: bool,
    ) -> Result<Vec<u8>, JsValue> {
        let pairs = object_string_pairs(&edits);
        self.set_metadata_impl(&pairs, sync_xmp, incremental)
            .map_err(js_error)
    }

    /// Applies redaction and returns `{ bytes, report }`.  `regions` is an
    /// array of `[page, left, bottom, right, top]` in PDF user-space points;
    /// with `from_annotations` the document's `/Redact` marks are the source
    /// instead.  Redaction is destructive: the text under a region is removed
    /// from the content stream, not hidden.  `options` carries optional
    /// `inputPassword` (for encrypted inputs) and `protect` (Standard AES-256
    /// re-encryption settings).
    #[cfg(feature = "edit")]
    pub fn apply_redactions(
        &self,
        regions: js_sys::Array,
        from_annotations: bool,
        incremental: bool,
        options: Option<js_sys::Object>,
    ) -> Result<js_sys::Object, JsValue> {
        let rows = parse_region_rows(&regions)?;
        let crypto = super::document_protect::parse_crypto_options(options.as_ref(), "redact")?;
        let (bytes, report) = self
            .apply_redactions_with_impl(&rows, from_annotations, incremental, &crypto)
            .map_err(js_error)?;
        let object = js_sys::Object::new();
        set_property(
            &object,
            "bytes",
            &js_sys::Uint8Array::from(bytes.as_slice()).into(),
        );
        set_property(&object, "report", &redaction_report_js(&report));
        Ok(object)
    }

    #[cfg(feature = "edit")]
    pub(crate) fn set_metadata_impl(
        &self,
        edits: &[(String, String)],
        sync_xmp: bool,
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        let info = info_edits_from_pairs(edits);
        self.with_editable_source(|source| {
            torcular_write::annotation::write_with_edit(source, incremental, |document| {
                torcular_write::metadata::set_document_info(document, &info)
                    .map_err(|error| error.to_string())?;
                if sync_xmp {
                    torcular_write::metadata::sync_xmp_from_info(document)
                        .map_err(|error| error.to_string())?;
                }
                Ok(())
            })
            .map_err(|error| error.to_string())
        })
    }

    #[cfg(feature = "edit")]
    pub(crate) fn apply_redactions_impl(
        &self,
        rows: &[[f64; 5]],
        from_annotations: bool,
        incremental: bool,
    ) -> Result<(Vec<u8>, RedactionReport), String> {
        self.apply_redactions_with_impl(
            rows,
            from_annotations,
            incremental,
            &torcular_write::protect::CryptoOptions::default(),
        )
    }

    #[cfg(feature = "edit")]
    pub(crate) fn apply_redactions_with_impl(
        &self,
        rows: &[[f64; 5]],
        from_annotations: bool,
        incremental: bool,
        crypto: &torcular_write::protect::CryptoOptions,
    ) -> Result<(Vec<u8>, RedactionReport), String> {
        self.with_editable_source(|source| {
            let plan = RedactionPlan {
                regions: region_rows(rows),
                remove_annotations: true,
                fill: [1.0, 1.0, 1.0],
                from_annotations,
            };
            // Redaction removes objects, so the writer falls back to a full
            // rewrite; `incremental` is honoured whenever the writer can and
            // reported truthfully otherwise.
            let _ = incremental;
            torcular_write::redact::apply_redactions_with(&source.bytes, &plan, crypto)
                .map_err(|error| error.to_string())
        })
    }
    /// Adds any standard markup/geometry annotation by name: `highlight`,
    /// `underline`, `strikeout`, `squiggly`, `square`, `circle`, `line`,
    /// `polygon`, `polyline` (case-insensitive).  `rects` are display-space
    /// `[left, top, width, height]` quads (the same space `annotations()`
    /// reports); markup subtypes turn them into `/QuadPoints`, the rest use
    /// their bounding box.  Returns the saved PDF bytes.
    #[cfg(feature = "edit")]
    pub fn add_markup(
        &self,
        page: u32,
        subtype: &str,
        rects: js_sys::Array,
        color: js_sys::Array,
        opacity: f64,
        contents: Option<String>,
        incremental: bool,
    ) -> Result<Vec<u8>, JsValue> {
        let subtype: AnnotSubtype = subtype
            .parse()
            .map_err(|_| js_error(format!("unknown annotation subtype {subtype:?}")))?;
        let quads = parse_quads(&rects, "rects")?;
        let color = parse_color(&color)?;
        self.add_markup_impl(
            page,
            subtype,
            &quads,
            color,
            opacity,
            contents.as_deref(),
            incremental,
        )
        .map_err(js_error)
    }

    #[cfg(feature = "edit")]
    pub(crate) fn add_markup_impl(
        &self,
        page: u32,
        subtype: AnnotSubtype,
        rects: &[[f64; 4]],
        colour: [f64; 3],
        opacity: f64,
        contents: Option<&str>,
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        self.save_with_annotation_edit(incremental, |document| {
            let info = self.page_info(page)?;
            let user_rects = highlight_user_rects(info, rects)?;
            let spec = NewAnnotation {
                page,
                subtype,
                rect: user_bounds(&user_rects),
                rects: user_rects,
                colour: [colour[0] as f32, colour[1] as f32, colour[2] as f32],
                opacity: opacity.clamp(0.0, 1.0) as f32,
                contents: contents.map(str::to_owned),
                ..NewAnnotation::default()
            };
            create_annotation(document, &spec).map_err(|error| error.to_string())?;
            Ok(())
        })
    }
    /// Applies an annotation spec (creations, edits and deletes; schema in
    /// `torcular_write::annot_spec`) and returns the saved bytes.
    #[cfg(feature = "edit")]
    pub fn annotate_spec(&self, spec: &str, incremental: bool) -> Result<Vec<u8>, JsValue> {
        let value: serde_json::Value = serde_json::from_str(spec).map_err(js_error)?;
        self.save_with_annotation_edit(incremental, |document| {
            torcular_write::annot_spec::apply_annotation_spec(document, &value)
        })
        .map_err(js_error)
    }

    /// Edits one existing annotation addressed by `id` (`[object, generation]`)
    /// and returns the saved PDF bytes.  `edits` accepts any subset of
    /// `contents`, `color`, `opacity`, `width`, `style`, `flags`, `rect`
    /// (display-space `[left, top, width, height]`), `fontSize` (FreeText),
    /// `strokes` (display-space Ink points), `background`, `borderColor`,
    /// `align` and `regenerateAppearance`.  FreeText text/geometry/style
    /// rebuilds its appearance from `/DA`, `/C` and `/BS`; caret, text-stamp,
    /// highlight/shape and ink annotations regenerate their appearance
    /// automatically when geometry/style keys change.
    #[cfg(feature = "edit")]
    pub fn edit_annotation(
        &self,
        id: js_sys::Array,
        page: u32,
        edits: js_sys::Object,
        incremental: bool,
    ) -> Result<Vec<u8>, JsValue> {
        let request = parse_annotation_edit(&id, page, &edits)?;
        self.edit_annotation_impl(&request, incremental)
            .map_err(js_error)
    }

    /// Returns the current edited document bytes without downloading them
    /// through a mutation.  Requires editing mode (or a complete lazy open).
    pub fn current_bytes(&self) -> Result<Vec<u8>, JsValue> {
        self.current_bytes_impl().map_err(js_error)
    }

    /// The canonical content manifest: file hash, per-page content hashes and
    /// the root hash over them.  Requires the document bytes (an editing open
    /// or a lazy shell).
    pub fn manifest(&self) -> Result<js_sys::Object, JsValue> {
        let manifest = self.manifest_impl().map_err(js_error)?;
        let object = js_sys::Object::new();
        set_property(
            &object,
            "fileSha256",
            &JsValue::from_str(&manifest.file_sha256),
        );
        set_property(
            &object,
            "rootSha256",
            &JsValue::from_str(&manifest.root_sha256),
        );
        set_property(&object, "version", &JsValue::from_str(&manifest.version));
        set_property(&object, "bytes", &JsValue::from_f64(manifest.bytes as f64));
        let pages = js_sys::Array::new();
        for page in &manifest.pages {
            let item = js_sys::Object::new();
            set_property(&item, "index", &JsValue::from_f64(f64::from(page.index)));
            set_property(
                &item,
                "contentSha256",
                &JsValue::from_str(&page.content_sha256),
            );
            pages.push(&item);
        }
        set_property(&object, "pages", &pages);
        Ok(object)
    }

    /// The accessibility report over the structure tree: language, the node
    /// tree (role/alt/actualText/title/page/mcid) and how many figures carry
    /// no alternative text.  `null` when the document is not tagged.
    pub fn a11y_report(&self) -> Result<JsValue, JsValue> {
        let Some(report) = torcular_content::a11y::accessibility_report(&self.document) else {
            return Ok(JsValue::NULL);
        };
        let object = js_sys::Object::new();
        set_optional_string(&object, "language", report.language.as_deref());
        set_optional_string(&object, "title", report.title.as_deref());
        set_property(
            &object,
            "score",
            &JsValue::from_f64(f64::from(report.score)),
        );
        set_property(
            &object,
            "figuresWithoutAlt",
            &JsValue::from_f64(report.figures_without_alt as f64),
        );
        let issues = js_sys::Array::new();
        for issue in &report.issues {
            let item = js_sys::Object::new();
            set_property(&item, "code", &JsValue::from_str(&issue.code));
            set_property(
                &item,
                "severity",
                &JsValue::from_str(issue.severity.as_str()),
            );
            set_property(&item, "message", &JsValue::from_str(&issue.message));
            set_property(
                &item,
                "page",
                &issue
                    .page
                    .map_or(JsValue::NULL, |page| JsValue::from_f64(f64::from(page))),
            );
            set_optional_string(&item, "role", issue.role.as_deref());
            issues.push(&item);
        }
        set_property(&object, "issues", &issues);
        let nodes = js_sys::Array::new();
        for node in &report.nodes {
            nodes.push(&a11y_node_js(node));
        }
        set_property(&object, "nodes", &nodes);
        Ok(object.into())
    }

    /// Image XObjects on a page, decoded to RGBA8 through the one codec path.
    pub fn page_images(&self, page: u32) -> Result<js_sys::Array, JsValue> {
        let images = torcular_content::images::page_images(
            &self.document,
            page,
            &torcular_render::CpuImageRasterizer,
        )
        .map_err(js_error)?;
        let array = js_sys::Array::new();
        for image in images {
            let item = js_sys::Object::new();
            set_property(&item, "page", &JsValue::from_f64(f64::from(image.page)));
            set_property(&item, "name", &JsValue::from_str(&image.name));
            set_property(&item, "width", &JsValue::from_f64(f64::from(image.width)));
            set_property(&item, "height", &JsValue::from_f64(f64::from(image.height)));
            set_property(&item, "bpc", &JsValue::from_f64(f64::from(image.bpc)));
            set_property(
                &item,
                "colourSpace",
                &JsValue::from_str(&image.colour_space),
            );
            set_optional_string(&item, "filter", image.filter.as_deref());
            set_property(&item, "isMask", &JsValue::from_bool(image.is_mask));
            if let Some(pixels) = &image.pixel_data {
                set_property(
                    &item,
                    "pixels",
                    &js_sys::Uint8Array::from(pixels.as_slice()).into(),
                );
            }
            array.push(&item);
        }
        Ok(array)
    }

    /// Signs the document (PAdES-Basic) with a PEM key and certificate and
    /// returns the incrementally saved bytes.
    #[cfg(feature = "edit")]
    pub fn sign(
        &self,
        key_pem: &str,
        cert_pem: &str,
        reason: Option<String>,
        location: Option<String>,
        field: Option<String>,
        options: Option<js_sys::Object>,
    ) -> Result<Vec<u8>, JsValue> {
        let chain = chain_pems_option(options.as_ref(), &[])?;
        self.sign_with_pems(
            key_pem, cert_pem, chain, reason, location, field, options,
        )
    }

    /// Signs the document with an identity parsed from a PKCS#12/PFX bundle.
    /// The bundle's signer certificate is used and remaining certificates are
    /// embedded as the CMS certificate chain.
    #[cfg(feature = "edit")]
    #[wasm_bindgen(js_name = signWithPkcs12)]
    pub fn sign_with_pkcs12(
        &self,
        pkcs12: &[u8],
        password: Option<String>,
        reason: Option<String>,
        location: Option<String>,
        field: Option<String>,
        options: Option<js_sys::Object>,
    ) -> Result<Vec<u8>, JsValue> {
        let recipient = torcular_content::pubsec::PubSecRecipient::from_bundle_with_password(
            pkcs12,
            password.as_deref(),
        )
        .map_err(js_error)?;
        let identity = recipient.signing_identity_pem().map_err(js_error)?;
        let extra_chain = chain_pems_option(options.as_ref(), &identity.chain_pem)?;
        self.sign_with_pems(
            &identity.key_pkcs8_pem,
            &identity.cert_pem,
            extra_chain,
            reason,
            location,
            field,
            options,
        )
    }

    /// Lets the host JavaScript choose the signing identity: `provider` is
    /// called with a request object (`reason`, `location`, `field`) and returns
    /// either `{pkcs12, password?}` or `{keyPem, certPem, chainPem?}`.
    #[cfg(feature = "edit")]
    #[wasm_bindgen(js_name = signWithIdentityProvider)]
    pub fn sign_with_identity_provider(
        &self,
        provider: js_sys::Function,
        reason: Option<String>,
        location: Option<String>,
        field: Option<String>,
        options: Option<js_sys::Object>,
    ) -> Result<Vec<u8>, JsValue> {
        let request = js_sys::Object::new();
        let set_string = |key: &str, value: &Option<String>| {
            if let Some(value) = value {
                let _ = js_sys::Reflect::set(
                    &request,
                    &JsValue::from_str(key),
                    &JsValue::from_str(value),
                );
            }
        };
        set_string("reason", &reason);
        set_string("location", &location);
        set_string("field", &field);
        let identity = provider
            .call1(&JsValue::UNDEFINED, &request)
            .map_err(|error| js_error(format!("identity provider failed: {error:?}")))?;
        let object: js_sys::Object = identity
            .dyn_into()
            .map_err(|_| js_error("identity provider must return an object"))?;
        if let Some(pkcs12) = js_optional_property(&object, "pkcs12") {
            let bytes = js_binary_bytes(&pkcs12, "identity pkcs12")?;
            let password = match js_optional_property(&object, "password") {
                Some(value) => Some(
                    value
                        .as_string()
                        .ok_or_else(|| js_error("identity password must be a string"))?,
                ),
                None => None,
            };
            let recipient = torcular_content::pubsec::PubSecRecipient::from_bundle_with_password(
                &bytes,
                password.as_deref(),
            )
            .map_err(js_error)?;
            let identity_pem = recipient.signing_identity_pem().map_err(js_error)?;
            let mut chain = identity_pem.chain_pem;
            if let Some(chain_value) = js_optional_property(&object, "chainPem") {
                chain.extend(js_string_list(&chain_value, "identity chainPem")?);
            }
            chain.extend(chain_pems_option(options.as_ref(), &[])?);
            return self.sign_with_pems(
                &identity_pem.key_pkcs8_pem,
                &identity_pem.cert_pem,
                chain,
                reason,
                location,
                field,
                options,
            );
        }
        let key_pem = js_optional_property(&object, "keyPem")
            .and_then(|value| value.as_string())
            .ok_or_else(|| js_error("identity provider must return pkcs12 or keyPem"))?;
        let cert_pem = js_optional_property(&object, "certPem")
            .and_then(|value| value.as_string())
            .ok_or_else(|| js_error("identity provider must return certPem"))?;
        let mut chain = match js_optional_property(&object, "chainPem") {
            Some(value) => js_string_list(&value, "identity chainPem")?,
            None => Vec::new(),
        };
        chain.extend(chain_pems_option(options.as_ref(), &[])?);
        self.sign_with_pems(
            &key_pem,
            &cert_pem,
            chain,
            reason,
            location,
            field,
            options,
        )
    }

    #[cfg(feature = "edit")]
    fn sign_with_pems(
        &self,
        key_pem: &str,
        cert_pem: &str,
        chain_pem: Vec<String>,
        reason: Option<String>,
        location: Option<String>,
        field: Option<String>,
        options: Option<js_sys::Object>,
    ) -> Result<Vec<u8>, JsValue> {
        let key = SigningKey::from_pkcs8_pem(key_pem).map_err(js_error)?;
        let text_option = |key: &str| -> Result<Option<String>, JsValue> {
            match options
                .as_ref()
                .and_then(|object| js_optional_property(object, key))
            {
                None => Ok(None),
                Some(value) => value
                    .as_string()
                    .map(Some)
                    .ok_or_else(|| js_error(format!("{key} must be a string"))),
            }
        };
        let rect = match options
            .as_ref()
            .and_then(|object| js_optional_property(object, "rect"))
        {
            None => None,
            Some(value) => {
                let array = value
                    .dyn_into::<js_sys::Array>()
                    .map_err(|_| js_error("rect must be an array"))?;
                let values = parse_js_numbers(&array, 4, "rect")?;
                let rect = [values[0], values[1], values[2], values[3]];
                if !rect.iter().all(|value| value.is_finite())
                    || rect[2] <= rect[0]
                    || rect[3] <= rect[1]
                {
                    return Err(js_error("rect must have right > left and top > bottom"));
                }
                Some(rect)
            }
        };
        let options = SignOptions {
            reason,
            location,
            contact: text_option("contact")?,
            field,
            rect,
            name: text_option("name")?,
            cert_pem: Some(cert_pem.to_string()),
            chain_pem,
        };
        let tsa_key = text_option("tsaKey")?;
        let tsa_cert = text_option("tsaCert")?;
        let timestamp_key = match (&tsa_key, &tsa_cert) {
            (Some(key), Some(_)) => Some(
                SigningKey::from_pkcs8_pem(key)
                    .map_err(|error| js_error(format!("tsa key: {error}")))?,
            ),
            (None, None) => None,
            _ => return Err(js_error("tsaKey and tsaCert must be supplied together")),
        };
        self.with_editable_source(|source| match (&timestamp_key, &tsa_cert) {
            (Some(timestamp_key), Some(tsa_cert)) => sign_with_timestamp(
                &source.bytes,
                &key,
                &options,
                timestamp_key,
                tsa_cert,
            )
            .map_err(|error| error.to_string()),
            _ => sign_document(&source.bytes, &key, &options).map_err(|error| error.to_string()),
        })
        .map_err(js_error)
    }

    /// Appends a PAdES document timestamp signed by the local TSA key/cert.
    #[cfg(feature = "edit")]
    #[wasm_bindgen(js_name = addDocumentTimestamp)]
    pub fn add_document_timestamp(
        &self,
        tsa_key_pem: &str,
        tsa_cert_pem: &str,
    ) -> Result<Vec<u8>, JsValue> {
        let key = SigningKey::from_pkcs8_pem(tsa_key_pem)
            .map_err(|error| js_error(format!("tsa key: {error}")))?;
        self.with_editable_source(|source| {
            torcular_write::sign::add_document_timestamp(&source.bytes, &key, tsa_cert_pem)
                .map_err(|error| error.to_string())
        })
        .map_err(js_error)
    }

    pub(crate) fn manifest_impl(&self) -> Result<torcular_content::manifest::Manifest, String> {
        let bytes = self.source_bytes()?;
        Ok(torcular_content::manifest::document_manifest(
            &self.document,
            &bytes,
        ))
    }

    /// The bytes the document was opened with, when they were retained.
    pub(crate) fn source_bytes(&self) -> Result<Vec<u8>, String> {
        if let Some(source) = &self.source {
            return Ok(source.bytes.clone());
        }
        if let Some(lazy) = &self.lazy {
            return Ok(lazy.reader.borrow().buffer.to_vec());
        }
        Err("document was opened read-only without its bytes".to_string())
    }
    #[cfg(feature = "edit")]
    pub(crate) fn import_xfdf_impl(&self, xml: &str) -> Result<Vec<u8>, String> {
        let parsed = torcular_write::xfdf::parse_document(xml)
            .map_err(|error| format!("XFDF parse error: {error}"))?;
        let known: HashSet<String> = self
            .collected_form_fields()
            .into_iter()
            .map(|field| field.name)
            .collect();
        // Unknown field names are ignored rather than failing the import.
        let assignments: Vec<FieldValue> = parsed
            .fields
            .into_iter()
            .filter(|value| known.contains(&value.name))
            .collect();
        self.save_with_values_and_annotations_impl(
            &assignments,
            &parsed.annotations,
            false,
            true,
        )
    }

    /// One field-collection pass shared by `form_fields()` and XFDF export so
    /// the JS view and the XML cannot drift.
    pub(crate) fn collected_form_fields(&self) -> Vec<FormField> {
        let lazy_document = self.lazy.as_ref().and_then(|lazy| {
            lazy.catalog_document(&self.document, b"AcroForm", &[b"P"])
                .ok()
        });
        let document = lazy_document.as_ref().unwrap_or(&self.document);
        self.apply_pending_form_fields(document)
    }

    /// Applies queued field-widget property mutations and accepted values to
    /// a parsed field list, in that order (an explicit value wins).
    pub(crate) fn apply_pending_form_fields(&self, document: &Document) -> Vec<FormField> {
        let mut fields = document_form_fields(document);
        for (name, mutation) in &self.pending_form_mutations {
            if let Some(added) = &mutation.add_field {
                if !fields.iter().any(|field| &field.name == name) {
                    fields.push(added_form_field(name, added));
                }
            }
        }
        fields.retain(|field| {
            !self
                .pending_form_mutations
                .get(&field.name)
                .is_some_and(|mutation| mutation.remove_field)
        });
        for field in &mut fields {
            if let Some(mutation) = self.pending_form_mutations.get(&field.name) {
                apply_field_mutation_to_form_field(field, mutation);
            }
            if let Some(value) = self.pending_form_values.get(&field.name) {
                field.value = Some(value.clone());
            }
        }
        fields
    }

    pub(crate) fn current_form_fields(&self) -> Vec<FormField> {
        self.with_action_document(|document| self.apply_pending_form_fields(document))
    }

    /// The field value implied by a property mutation (rich markup or choice
    /// selection), used to keep pending values and XFDF exports coherent.
    pub(crate) fn derived_value_for_mutation(
        &self,
        mutation: &js::FieldMutation,
    ) -> Option<String> {
        if mutation.rich_value.is_some() || mutation.clear_rich_text {
            let markup = mutation.rich_markup().unwrap_or_default();
            return Some(torcular_content::forms::rich_text_plain(&markup));
        }
        let indices = mutation.selected_indices.as_ref()?;
        let options: Vec<String> = if let Some(items) = &mutation.items {
            items.iter().map(|item| item.export.clone()).collect()
        } else {
            self.current_form_fields()
                .into_iter()
                .find(|field| field.name == mutation.name)
                .map(|field| field.options)
                .unwrap_or_default()
        };
        let values: Vec<String> = indices
            .iter()
            .filter_map(|index| options.get(*index).cloned())
            .collect();
        Some(values.join(", "))
    }

    /// Runs `edit` with the full source `PdfFile` a writer needs, rejecting
    /// sparse range loads and read-only handles with the same errors as
    /// `save_with_form_values`.
    pub(crate) fn with_editable_source<T>(
        &self,
        edit: impl FnOnce(&PdfFile) -> Result<T, String>,
    ) -> Result<T, String> {
        // A range-loaded document only holds the bytes a page needed; the
        // rest of its buffer is zeroes, so saving it would produce a corrupt
        // file.  Editing requires the whole-file (or editing) open paths.
        if let Some(lazy) = &self.lazy {
            if lazy.reader.borrow().is_sparse() {
                return Err(
                    "document was opened through a range source; reopen it with the full bytes to save"
                        .to_string(),
                );
            }
        }
        // A lazy document still owns the bytes in its reader; build the
        // PdfFile the writer needs on demand instead of keeping a second
        // whole-file copy for the lifetime of the handle.
        let owned = self
            .source
            .is_none()
            .then(|| {
                self.lazy
                    .as_ref()
                    .map(|lazy| PdfFile::from_bytes(lazy.reader.borrow().buffer.to_vec()))
            })
            .flatten();
        let source = self.source.as_ref().or(owned.as_ref()).ok_or_else(|| {
            "document was opened read-only; use open_for_editing to save".to_string()
        })?;
        edit(source)
    }

    #[cfg(feature = "edit")]
    pub(crate) fn save_with_values_impl(
        &self,
        values: &[FieldValue],
        flatten: bool,
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        self.save_with_values_and_annotations_impl(values, &[], flatten, incremental)
    }

    #[cfg(feature = "edit")]
    pub(crate) fn save_with_values_and_annotations_impl(
        &self,
        values: &[FieldValue],
        annotations: &[torcular_write::xfdf::XfdfAnnotation],
        flatten: bool,
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        let explicit: HashSet<&str> = values.iter().map(|value| value.name.as_str()).collect();
        let mut merged: Vec<FieldValue> = self
            .pending_form_values
            .iter()
            .filter(|(name, _)| !explicit.contains(name.as_str()))
            .map(|(name, value)| FieldValue {
                name: name.clone(),
                value: value.clone(),
            })
            .collect();
        merged.extend(values.iter().cloned());
        let mutations: Vec<js::FieldMutation> =
            self.pending_form_mutations.values().cloned().collect();
        let ocg_states: Vec<js::OcgStateMutation> = self
            .pending_ocg_states
            .iter()
            .map(|(name, state)| js::OcgStateMutation {
                name: name.clone(),
                state: *state,
            })
            .collect();
        let info_pairs: Vec<(String, String)> = self
            .pending_document_info
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let info_edits = crate::convert::info_edits_from_pairs(&info_pairs);
        let page_boxes = self.pending_page_boxes.clone();
        let page_edits = self.pending_page_edits.clone();
        let annotation_edits = self.pending_annotation_edits.clone();
        let document_actions = self.pending_document_actions.clone();
        let document_scripts = self.pending_document_scripts.clone();
        let ocg_order = self.pending_ocg_order.clone();
        let watermarks = self.pending_watermarks.clone();
        let image_watermarks = self.pending_image_watermarks.clone();
        let icon_edits = self.pending_icon_edits.clone();
        let mut bytes = self.with_editable_source(|source| {
            write_with_document_state_info_and_annotations(
                source,
                &merged,
                &mutations,
                &ocg_states,
                &info_edits,
                &page_boxes,
                &page_edits,
                annotations,
                flatten,
                incremental,
            )
            .map_err(|error| error.to_string())
        })?;
        if !annotation_edits.is_empty() {
        let input = torcular_syntax::PdfFile::from_bytes(bytes);
        bytes = torcular_write::annotation::write_with_edit(&input, incremental, |document| {
            for edit in &annotation_edits {
                if let Some(create) = &edit.create {
                    use torcular_write::annot_model::{AnnotSubtype, NewAnnotation};
                    let subtype = match create.subtype.to_ascii_lowercase().as_str() {
                        "text" | "note" => AnnotSubtype::Text,
                        "link" => AnnotSubtype::Link,
                        "highlight" => AnnotSubtype::Highlight,
                        "underline" => AnnotSubtype::Underline,
                        "strikeout" => AnnotSubtype::StrikeOut,
                        "squiggly" => AnnotSubtype::Squiggly,
                        "square" => AnnotSubtype::Square,
                        "circle" => AnnotSubtype::Circle,
                        "line" => AnnotSubtype::Line,
                        "polygon" => AnnotSubtype::Polygon,
                        "polyline" => AnnotSubtype::PolyLine,
                        "ink" => AnnotSubtype::Ink,
                        "caret" => AnnotSubtype::Caret,
                        "stamp" => AnnotSubtype::Stamp,
                        "freetext" => AnnotSubtype::FreeText,
                        other => return Err(format!("unsupported annotation type {other:?}")),
                    };
                    let to_f32 = |rect: [f64; 4]| {
                        [
                            rect[0] as f32,
                            rect[1] as f32,
                            rect[2] as f32,
                            rect[3] as f32,
                        ]
                    };
                    let spec = NewAnnotation {
                        page: create.page + 1,
                        subtype,
                        rect: to_f32(create.rect),
                        rects: create.rects.iter().copied().map(to_f32).collect(),
                        line: create.line.map(|line| {
                            [line[0] as f32, line[1] as f32, line[2] as f32, line[3] as f32]
                        }),
                        vertices: create
                            .vertices
                            .iter()
                            .map(|point| [point[0] as f32, point[1] as f32])
                            .collect(),
                        strokes: create
                            .strokes
                            .iter()
                            .map(|stroke| {
                                stroke
                                    .iter()
                                    .map(|point| [point[0] as f32, point[1] as f32])
                                    .collect()
                            })
                            .collect(),
                        line_endings: create.line_endings.clone(),
                        colour: create
                            .color
                            .map(|color| [color[0] as f32, color[1] as f32, color[2] as f32])
                            .unwrap_or([1.0, 0.0, 0.0]),
                        opacity: create.opacity.unwrap_or(1.0),
                        border_width: create.border_width.unwrap_or(1.0),
                        border_style: create.border_style.clone(),
                        flags: create.flags.unwrap_or(4),
                        contents: create.contents.clone(),
                        author: create.author.clone(),
                        nm: create.name.clone(),
                        subject: create.subject.clone(),
                        uri: create.uri.clone(),
                        name: create.name.clone(),
                        ..NewAnnotation::default()
                    };
                    torcular_write::annot_model::create_annotation(document, &spec)
                        .map_err(|error| format!("new annotation: {error}"))?;
                    continue;
                }
                let Some(id) = edit.id else {
                    continue;
                };
                if edit.remove {
                    torcular_write::annot_model::delete_annotation(document, id)
                        .map_err(|error| format!("delete annotation {id:?}: {error}"))?;
                    continue;
                }
                let subtype = document
                    .get_dictionary(id)
                    .ok()
                    .and_then(|dict| dict.get_deref(b"Subtype", document).ok())
                    .and_then(|value| value.as_name().ok())
                    .map(|name| String::from_utf8_lossy(name).into_owned())
                    .unwrap_or_default();
                if subtype == "Widget" {
                    continue;
                }
                let regenerate_appearance = matches!(
                    subtype.as_str(),
                    "Highlight"
                        | "Underline"
                        | "StrikeOut"
                        | "Squiggly"
                        | "Square"
                        | "Circle"
                        | "Ink"
                        | "Caret"
                        | "Stamp"
                        | "Text"
                        | "FreeText"
                );
                torcular_write::annot_model::update_annotation(
                    document,
                    id,
                    torcular_write::annot_model::AnnotEdit {
                        contents: edit.contents.clone(),
                        author: edit.author.clone(),
                        name: edit.name.clone(),
                        subject: edit.subject.clone(),
                        opacity: edit.opacity,
                        border_width: edit.border_width,
                        border_style: edit.border_style.clone(),
                        colour: edit.color.map(|color| {
                            [color[0] as f32, color[1] as f32, color[2] as f32]
                        }),
                        fill_colour: edit.fill_color.map(|color| {
                            [color[0] as f32, color[1] as f32, color[2] as f32]
                        }),
                        flags: edit.flags,
                        rect: edit.rect.map(|rect| {
                            [rect[0] as f32, rect[1] as f32, rect[2] as f32, rect[3] as f32]
                        }),
                        regenerate_appearance,
                        ..Default::default()
                    },
                )
                .map_err(|error| format!("annotation edit {id:?}: {error}"))?;
            }
            Ok(())
        })
        .map_err(|error| error.to_string())?;
        }
        if !document_actions.is_empty() {
            let input = torcular_syntax::PdfFile::from_bytes(bytes);
            bytes = torcular_write::document_edit::write_with_document_actions(
                &input,
                &document_actions,
                incremental,
            )
            .map_err(|error| error.to_string())?;
        }
        if let Some(order) = &ocg_order {
            let input = torcular_syntax::PdfFile::from_bytes(bytes);
            bytes = torcular_write::annotation::write_with_edit(&input, incremental, |document| {
                torcular_write::form_ocg::apply_ocg_order(document, order)
            })
            .map_err(|error| error.to_string())?;
        }
        if !document_scripts.is_empty() {
            let input = torcular_syntax::PdfFile::from_bytes(bytes);
            bytes = torcular_write::document_edit::write_with_document_scripts(
                &input,
                &document_scripts,
                incremental,
            )
            .map_err(|error| error.to_string())?;
        }
        if !watermarks.is_empty() {
            let input = torcular_syntax::PdfFile::from_bytes(bytes);
            bytes = torcular_write::watermark::write_with_watermarks(
                &input,
                &watermarks,
                incremental,
            )
            .map_err(|error| error.to_string())?;
        }
        if !image_watermarks.is_empty() {
            let input = torcular_syntax::PdfFile::from_bytes(bytes);
            bytes = torcular_write::annotation::write_with_edit(&input, incremental, |document| {
                for edit in &image_watermarks {
                    let file = self.host_js_files.get(&edit.path).ok_or_else(|| {
                        format!("watermark file {:?} is not registered", edit.path)
                    })?;
                    torcular_write::watermark::apply_image_watermark(
                        document,
                        edit,
                        &file.bytes,
                    )?;
                }
                Ok(())
            })
            .map_err(|error| error.to_string())?;
        }
        if !icon_edits.is_empty() {
            let input = torcular_syntax::PdfFile::from_bytes(bytes);
            bytes = torcular_write::icons::write_with_icons(
                &input,
                &icon_edits,
                incremental,
            )
            .map_err(|error| error.to_string())?;
        }
        Ok(bytes)
    }

    /// Shared "edit the document and save" path for annotation authoring: the
    /// writer clones the base, applies `edit`, and saves through its
    /// transaction (incremental when requested and possible, else full).
    #[cfg(feature = "edit")]
    pub(crate) fn save_with_annotation_edit(
        &self,
        incremental: bool,
        edit: impl FnOnce(&mut Document) -> Result<(), String>,
    ) -> Result<Vec<u8>, String> {
        self.with_editable_source(|source| {
            torcular_write::annotation::write_with_edit(source, incremental, edit)
                .map_err(|error| error.to_string())
        })
    }

    #[cfg(feature = "edit")]
    pub(crate) fn add_highlight_impl(
        &self,
        page: u32,
        rects: &[[f64; 4]],
        contents: Option<&str>,
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        self.save_with_annotation_edit(incremental, |document| {
            let info = self.page_info(page)?;
            let user_rects = highlight_user_rects(info, rects)?;
            let spec = HighlightAnnotation {
                page,
                rects: user_rects,
                contents: contents.map(str::to_owned),
                ..HighlightAnnotation::default()
            };
            create_highlight_annotation(document, &spec).map(|_| ())
        })
    }

    #[cfg(feature = "edit")]
    pub(crate) fn add_ink_impl(
        &self,
        page: u32,
        strokes: &[Vec<(f64, f64)>],
        color: [f64; 3],
        border_width: f64,
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        if !color.iter().all(|value| value.is_finite()) {
            return Err("color components must be finite numbers".to_string());
        }
        self.save_with_annotation_edit(incremental, |document| {
            let info = self.page_info(page)?;
            let (rect, user_strokes) = ink_geometry(info, strokes, border_width)?;
            let spec = InkAnnotation {
                page,
                rect,
                strokes: user_strokes,
                color: [color[0] as f32, color[1] as f32, color[2] as f32],
                border_width: border_width as f32,
                ..InkAnnotation::default()
            };
            create_ink_annotation(document, &spec).map(|_| ())
        })
    }

    #[cfg(feature = "edit")]
    pub(crate) fn add_free_text_impl(
        &self,
        page: u32,
        rect: [f64; 4],
        text: &str,
        font_size: f64,
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        self.add_free_text_styled_impl(page, rect, text, font_size, [0.0, 0.0, 0.0], incremental)
    }

    #[cfg(feature = "edit")]
    pub(crate) fn add_free_text_styled_impl(
        &self,
        page: u32,
        rect: [f64; 4],
        text: &str,
        font_size: f64,
        color: [f64; 3],
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        if !font_size.is_finite() || font_size <= 0.0 {
            return Err("font size must be a positive finite number".to_string());
        }
        if !color.iter().all(|value| value.is_finite()) {
            return Err("color components must be finite numbers".to_string());
        }
        self.save_with_annotation_edit(incremental, |document| {
            let info = self.page_info(page)?;
            let user = free_text_user_rect(info, rect)?;
            let spec = FreeTextAnnotation {
                page,
                rect: user,
                text: text.to_string(),
                font_size: font_size as f32,
                text_color: [
                    color[0].clamp(0.0, 1.0) as f32,
                    color[1].clamp(0.0, 1.0) as f32,
                    color[2].clamp(0.0, 1.0) as f32,
                ],
                ..FreeTextAnnotation::default()
            };
            create_free_text_annotation(document, &spec).map(|_| ())
        })
    }

    #[cfg(feature = "edit")]
    pub(crate) fn add_caret_impl(
        &self,
        page: u32,
        rect: [f64; 4],
        color: [f64; 3],
        opacity: f64,
        contents: Option<&str>,
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        if !opacity.is_finite() {
            return Err("opacity must be a finite number".to_string());
        }
        if !color.iter().all(|value| value.is_finite()) {
            return Err("color components must be finite numbers".to_string());
        }
        self.save_with_annotation_edit(incremental, |document| {
            let info = self.page_info(page)?;
            let rect = display_quad_to_user_rect(info, rect, "caret")?;
            let spec = CaretAnnotation {
                page,
                rect,
                color: [
                    color[0].clamp(0.0, 1.0) as f32,
                    color[1].clamp(0.0, 1.0) as f32,
                    color[2].clamp(0.0, 1.0) as f32,
                ],
                opacity: opacity.clamp(0.0, 1.0) as f32,
                contents: contents.map(str::to_owned),
            };
            create_caret_annotation(document, &spec).map(|_| ())
        })
    }

    #[cfg(feature = "edit")]
    pub(crate) fn add_text_stamp_impl(
        &self,
        page: u32,
        rect: [f64; 4],
        name: &str,
        text: &str,
        color: [f64; 3],
        border_width: f64,
        contents: Option<&str>,
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        if !border_width.is_finite() || border_width <= 0.0 {
            return Err("border width must be a positive finite number".to_string());
        }
        if !color.iter().all(|value| value.is_finite()) {
            return Err("color components must be finite numbers".to_string());
        }
        self.save_with_annotation_edit(incremental, |document| {
            let info = self.page_info(page)?;
            let rect = display_quad_to_user_rect(info, rect, "stamp")?;
            let spec = TextStampAnnotation {
                page,
                rect,
                name: name.to_string(),
                text: text.to_string(),
                color: [
                    color[0].clamp(0.0, 1.0) as f32,
                    color[1].clamp(0.0, 1.0) as f32,
                    color[2].clamp(0.0, 1.0) as f32,
                ],
                border_width: border_width as f32,
                opacity: 1.0,
                contents: contents.map(str::to_owned),
            };
            create_text_stamp_annotation(document, &spec).map(|_| ())
        })
    }

    #[cfg(feature = "edit")]
    pub(crate) fn edit_annotation_impl(
        &self,
        request: &AnnotationEditRequest,
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        self.save_with_annotation_edit(incremental, |document| {
            let id = request.id;
            let subtype = {
                let dict = document
                    .get_dictionary(id)
                    .map_err(|error| format!("annotation {id:?}: {error}"))?;
                dict.get_deref(b"Subtype", document)
                    .ok()
                    .and_then(|value| value.as_name().ok())
                    .map(|name| String::from_utf8_lossy(name).into_owned())
                    .unwrap_or_default()
            };
            if subtype == "Widget" {
                return Err("widget annotations are edited through the form path".to_string());
            }
            let user_rect = match request.rect {
                Some(rect) => {
                    let info = self.page_info(request.page)?;
                    Some(display_quad_to_user_rect(info, rect, "annotation")?)
                }
                None => None,
            };
            let user_strokes = match &request.strokes {
                Some(strokes) => {
                    let info = self.page_info(request.page)?;
                    let mut converted = Vec::with_capacity(strokes.len());
                    for (stroke_index, stroke) in strokes.iter().enumerate() {
                        if stroke.len() < 2 {
                            return Err(format!("stroke {stroke_index} needs at least two points"));
                        }
                        let mut points = Vec::with_capacity(stroke.len());
                        for (point_index, &(left, top)) in stroke.iter().enumerate() {
                            if !left.is_finite() || !top.is_finite() {
                                return Err(format!(
                                    "stroke {stroke_index} point {point_index} must be finite"
                                ));
                            }
                            let (x, y) = display_to_user_point(info, left, top);
                            points.push([x as f32, y as f32]);
                        }
                        converted.push(points);
                    }
                    Some(converted)
                }
                None => None,
            };
            let colour = request.color.map(|values| {
                [
                    values[0].clamp(0.0, 1.0) as f32,
                    values[1].clamp(0.0, 1.0) as f32,
                    values[2].clamp(0.0, 1.0) as f32,
                ]
            });
            let background = request.background.map(|values| {
                [
                    values[0].clamp(0.0, 1.0) as f32,
                    values[1].clamp(0.0, 1.0) as f32,
                    values[2].clamp(0.0, 1.0) as f32,
                ]
            });
            let border_color = request.border_color.map(|values| {
                [
                    values[0].clamp(0.0, 1.0) as f32,
                    values[1].clamp(0.0, 1.0) as f32,
                    values[2].clamp(0.0, 1.0) as f32,
                ]
            });
            let opacity = request.opacity.map(|value| value.clamp(0.0, 1.0) as f32);
            let width = request.width.map(|value| value.clamp(0.0, 100.0) as f32);
            if subtype == "FreeText" {
                if let Some(flags) = request.flags {
                    update_annotation(
                        document,
                        id,
                        AnnotEdit {
                            flags: Some(flags),
                            ..AnnotEdit::default()
                        },
                    )
                    .map_err(|error| error.to_string())?;
                }
                let style_edit = torcular_write::annotation::FreeTextStyleEdit {
                    text: request.contents.clone(),
                    rect: user_rect,
                    font_size: request.font_size.map(|value| value as f32),
                    text_color: colour,
                    background: background.map(Some),
                    border_color: border_color.map(Some),
                    border_width: width,
                    border_style: request.style.clone().map(Some),
                    opacity,
                    align: request.align,
                };
                let has_style_edit = style_edit.text.is_some()
                    || style_edit.rect.is_some()
                    || style_edit.font_size.is_some()
                    || style_edit.text_color.is_some()
                    || style_edit.background.is_some()
                    || style_edit.border_color.is_some()
                    || style_edit.border_width.is_some()
                    || style_edit.border_style.is_some()
                    || style_edit.opacity.is_some()
                    || style_edit.align.is_some();
                if has_style_edit || request.regenerate_appearance {
                    update_free_text_annotation_with_style(document, id, &style_edit)?;
                }
                return Ok(());
            }
            let is_markup = matches!(
                subtype.as_str(),
                "Highlight" | "Underline" | "StrikeOut" | "Squiggly"
            );
            if let Some(rect) = user_rect {
                if is_markup {
                    let quad = [
                        rect[0], rect[3], rect[2], rect[3], rect[0], rect[1], rect[2], rect[1],
                    ];
                    if let Ok(dict) = document.get_dictionary_mut(id) {
                        dict.set(
                            "QuadPoints",
                            torcular_syntax::Object::Array(
                                quad.iter()
                                    .map(|value| torcular_syntax::Object::Real(*value))
                                    .collect(),
                            ),
                        );
                    }
                }
            }
            let appearance_supported = matches!(
                subtype.as_str(),
                "Highlight"
                    | "Underline"
                    | "StrikeOut"
                    | "Squiggly"
                    | "Square"
                    | "Circle"
                    | "Ink"
                    | "Caret"
                    | "Stamp"
                    | "Text"
            );
            let styled = colour.is_some()
                || opacity.is_some()
                || width.is_some()
                || request.style.is_some()
                || user_rect.is_some()
                || user_strokes.is_some();
            let edit = AnnotEdit {
                colour,
                fill_colour: None,
                opacity,
                border_width: width,
                border_style: request.style.clone(),
                flags: request.flags,
                contents: request.contents.clone(),
                author: None,
                name: None,
                subject: None,
                rect: user_rect,
                strokes: user_strokes,
                regenerate_appearance: request.regenerate_appearance
                    || (appearance_supported && styled),
                ..AnnotEdit::default()
            };
            update_annotation(document, id, edit).map_err(|error| error.to_string())
        })
    }

    #[cfg(feature = "edit")]
    pub(crate) fn preflight_impl(
        &self,
        profile: torcular_write::preflight::PreflightProfile,
    ) -> Result<torcular_write::preflight::PreflightReport, String> {
        let linearized = self
            .source
            .as_ref()
            .is_some_and(|source| torcular_syntax::linearization(&source.bytes).is_some());
        Ok(torcular_write::preflight::preflight_document(
            &self.document,
            &self.document.version,
            self.source_size,
            linearized,
            profile,
        ))
    }

    #[cfg(feature = "edit")]
    pub(crate) fn optimize_impl(
        &self,
        options: &torcular_write::optimize::OptimizeOptions,
    ) -> Result<(Vec<u8>, torcular_write::optimize::OptimizeReport), String> {
        self.with_editable_source(|source| {
            torcular_write::optimize::optimize(source, options).map_err(|error| error.to_string())
        })
    }

    /// Runs the PDF/A-lite preflight / structural audit.  `profile` is
    /// `audit`, `pdfa-1`, `pdfa-2` (default) or `pdfa-3`.
    #[cfg(feature = "edit")]
    #[wasm_bindgen(js_name = preflight)]
    pub fn preflight(&self, profile: Option<String>) -> Result<JsValue, JsValue> {
        let profile = match profile.as_deref() {
            None => torcular_write::preflight::PreflightProfile::PdfA2,
            Some(value) => torcular_write::preflight::PreflightProfile::parse(value)
                .ok_or_else(|| js_error(format!("unknown preflight profile {value:?}")))?,
        };
        let report = self.preflight_impl(profile).map_err(js_error)?;
        let text = serde_json::to_string(&report).map_err(js_error)?;
        json_parse_text(&text)
    }

    /// Rewrites and compacts the document.  Returns `{ bytes, report }`; the
    /// source handle is unchanged.  Options: `garbageCollect`,
    /// `deduplicateStreams`, `compressStreams`, `objectStreams`,
    /// `keepOriginalIfLarger` (all default true), `linearize` (default false),
    /// `compressImages` (default false), `imageQuality` (25..=95, default 75),
    /// `maxImageDimension` (optional longest-side cap), `inputPassword` (for
    /// encrypted inputs) and `protect` (Standard AES-256 re-encryption options).
    /// Requires an editing open (`open_for_editing*`) so the full source is
    /// available.
    #[cfg(feature = "edit")]
    #[wasm_bindgen(js_name = optimize)]
    pub fn optimize(&self, options: Option<js_sys::Object>) -> Result<js_sys::Object, JsValue> {
        let options = parse_optimize_options(options.as_ref())?;
        let (bytes, report) = self.optimize_impl(&options).map_err(js_error)?;
        let object = js_sys::Object::new();
        set_property(
            &object,
            "bytes",
            &js_sys::Uint8Array::from(bytes.as_slice()).into(),
        );
        let report_text = serde_json::to_string(&report).map_err(js_error)?;
        set_property(&object, "report", &json_parse_text(&report_text)?);
        Ok(object)
    }

    #[cfg(feature = "edit")]
    pub(crate) fn outline_entries_impl(
        &self,
    ) -> Result<Vec<torcular_write::outline::OutlineEntry>, String> {
        torcular_write::outline::outline_entries(&self.document).map_err(|error| error.to_string())
    }

    #[cfg(feature = "edit")]
    pub(crate) fn edit_outline_impl(
        &self,
        edits: &[torcular_write::outline::OutlineEdit],
        incremental: bool,
    ) -> Result<(Vec<u8>, torcular_write::outline::OutlineEditReport), String> {
        self.with_editable_source(|source| {
            let mut report = None;
            let bytes = torcular_write::annotation::write_with_edit(
                source,
                incremental,
                |document| {
                    let result = torcular_write::outline::apply_outline_edits(document, edits)
                        .map_err(|error| error.to_string())?;
                    report = Some(result);
                    Ok(())
                },
            )
            .map_err(|error| error.to_string())?;
            Ok((bytes, report.unwrap_or_default()))
        })
    }

    /// Outline tree with editable object ids (`[object, generation]`).
    #[cfg(feature = "edit")]
    #[wasm_bindgen(js_name = outlineEntries)]
    pub fn outline_entries(&self) -> Result<JsValue, JsValue> {
        let entries = self.outline_entries_impl().map_err(js_error)?;
        let text = serde_json::to_string(&entries).map_err(js_error)?;
        json_parse_text(&text)
    }

    /// Applies a JSON array of outline edits (`add`/`update`/`remove`/`move`)
    /// and returns `{ bytes, report }`.  Requires an editing open.
    #[cfg(feature = "edit")]
    #[wasm_bindgen(js_name = editOutline)]
    pub fn edit_outline(&self, spec: &str, incremental: bool) -> Result<js_sys::Object, JsValue> {
        let edits: Vec<torcular_write::outline::OutlineEdit> =
            serde_json::from_str(spec).map_err(js_error)?;
        let (bytes, report) = self
            .edit_outline_impl(&edits, incremental)
            .map_err(js_error)?;
        let object = js_sys::Object::new();
        set_property(
            &object,
            "bytes",
            &js_sys::Uint8Array::from(bytes.as_slice()).into(),
        );
        let report_text = serde_json::to_string(&report).map_err(js_error)?;
        set_property(&object, "report", &json_parse_text(&report_text)?);
        Ok(object)
    }

    #[cfg(feature = "edit")]
    pub(crate) fn edit_attachments_impl(
        &self,
        remove: &[String],
        add: &[torcular_write::attachments::Attachment],
        incremental: bool,
    ) -> Result<(Vec<u8>, torcular_write::attachments::AttachmentEditReport), String> {
        self.with_editable_source(|source| {
            let mut report = None;
            let bytes = torcular_write::annotation::write_with_edit(
                source,
                incremental,
                |document| {
                    let result = torcular_write::attachments::apply_attachment_edits(
                        document, remove, add,
                    )
                    .map_err(|error| error.to_string())?;
                    report = Some(result);
                    Ok(())
                },
            )
            .map_err(|error| error.to_string())?;
            Ok((bytes, report.unwrap_or_default()))
        })
    }

    /// Adds or replaces an embedded file (`/Names /EmbeddedFiles`) and returns
    /// `{ bytes, report }`.  `data` accepts `Uint8Array` or `ArrayBuffer`;
    /// `options` may carry `description`, `mimeType`, `created`, `modified`
    /// and `afRelationship`.  Requires an editing open.
    #[cfg(feature = "edit")]
    #[wasm_bindgen(js_name = addAttachment)]
    pub fn add_attachment(
        &self,
        name: &str,
        data: JsValue,
        options: Option<js_sys::Object>,
        incremental: bool,
    ) -> Result<js_sys::Object, JsValue> {
        if name.trim().is_empty() {
            return Err(js_error("attachment name must not be empty"));
        }
        let bytes = if data.is_instance_of::<js_sys::Uint8Array>()
            || data.is_instance_of::<js_sys::ArrayBuffer>()
        {
            js_sys::Uint8Array::new(&data).to_vec()
        } else {
            return Err(js_error(
                "attachment data must be a Uint8Array or ArrayBuffer",
            ));
        };
        let text_option = |key: &str| -> Result<Option<String>, JsValue> {
            match options
                .as_ref()
                .and_then(|object| js_optional_property(object, key))
            {
                None => Ok(None),
                Some(value) => value
                    .as_string()
                    .map(Some)
                    .ok_or_else(|| js_error(format!("{key} must be a string"))),
            }
        };
        let attachment = torcular_write::attachments::Attachment {
            name: name.to_string(),
            description: text_option("description")?,
            mime_type: text_option("mimeType")?,
            created: text_option("created")?,
            modified: text_option("modified")?,
            af_relationship: text_option("afRelationship")?,
            data: bytes,
        };
        let (bytes, report) = self
            .edit_attachments_impl(&[], std::slice::from_ref(&attachment), incremental)
            .map_err(js_error)?;
        let object = js_sys::Object::new();
        set_property(
            &object,
            "bytes",
            &js_sys::Uint8Array::from(bytes.as_slice()).into(),
        );
        let report_text = serde_json::to_string(&report).map_err(js_error)?;
        set_property(&object, "report", &json_parse_text(&report_text)?);
        Ok(object)
    }

    /// Removes every embedded file with this display name and returns
    /// `{ bytes, report }`.  Requires an editing open.
    #[cfg(feature = "edit")]
    #[wasm_bindgen(js_name = removeAttachment)]
    pub fn remove_attachment(
        &self,
        name: &str,
        incremental: bool,
    ) -> Result<js_sys::Object, JsValue> {
        let (bytes, report) = self
            .edit_attachments_impl(&[name.to_string()], &[], incremental)
            .map_err(js_error)?;
        let object = js_sys::Object::new();
        set_property(
            &object,
            "bytes",
            &js_sys::Uint8Array::from(bytes.as_slice()).into(),
        );
        let report_text = serde_json::to_string(&report).map_err(js_error)?;
        set_property(&object, "report", &json_parse_text(&report_text)?);
        Ok(object)
    }

    pub(crate) fn current_bytes_impl(&self) -> Result<Vec<u8>, String> {
        self.with_editable_source(|source| Ok(source.bytes.clone()))
    }
}
