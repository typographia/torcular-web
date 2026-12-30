//! JS conversion helpers: providers, error mapping, arrays, colours, reports, alpha.

use super::*;

pub(crate) struct HostJsProvider {
    pub(crate) callback: js_sys::Function,
}

#[cfg(all(feature = "js-browser", target_arch = "wasm32"))]
pub(crate) struct BrowserJsProvider;

#[cfg(all(feature = "js-browser", target_arch = "wasm32"))]
fn host_value(result: JsValue) -> Result<js::JsValue, js::JsError> {
    if result.is_undefined() {
        Ok(js::JsValue::Undefined)
    } else if result.is_null() {
        Ok(js::JsValue::Null)
    } else if let Some(value) = result.as_string() {
        Ok(js::JsValue::String(value))
    } else if let Some(value) = result.as_bool() {
        Ok(js::JsValue::Bool(value))
    } else if let Some(value) = result.as_f64() {
        Ok(js::JsValue::Number(value))
    } else {
        Err(js::JsError::UnsupportedValue("object"))
    }
}

#[cfg(all(feature = "js-browser", target_arch = "wasm32"))]
fn browser_eval() -> Result<js_sys::Function, js::JsError> {
    std::thread_local! {
        static EVAL: std::cell::RefCell<Option<js_sys::Function>> =
            const { std::cell::RefCell::new(None) };
    }
    EVAL.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            let eval = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("eval"))
                .ok()
                .and_then(|value| value.dyn_into::<js_sys::Function>().ok())
                .ok_or_else(|| {
                    js::JsError::Runtime("browser JavaScript runtime has no eval".to_string())
                })?;
            *slot = Some(eval);
        }
        Ok(slot.as_ref().expect("eval set above").clone())
    })
}

#[cfg(all(feature = "js-browser", target_arch = "wasm32"))]
impl js::JsProvider for BrowserJsProvider {
    fn eval(&mut self, request: &js::JsRequest<'_>) -> Result<js::JsValue, js::JsError> {
        let eval = browser_eval()?;
        let result = eval
            .call1(&JsValue::UNDEFINED, &JsValue::from_str(request.code))
            .map_err(|thrown| {
                let message = thrown
                    .as_string()
                    .unwrap_or_else(|| format!("browser JavaScript threw {thrown:?}"));
                js::JsError::Runtime(message)
            })?;
        host_value(result)
    }
}

impl js::JsProvider for HostJsProvider {
    fn eval(&mut self, request: &js::JsRequest<'_>) -> Result<js::JsValue, js::JsError> {
        let result = self
            .callback
            .call3(
                &JsValue::NULL,
                &JsValue::from_str(request.code),
                &JsValue::from_str(request.action.as_str()),
                &JsValue::from_str(request.field_name),
            )
            .map_err(|thrown| {
                let message = thrown
                    .as_string()
                    .unwrap_or_else(|| format!("host JavaScript threw {thrown:?}"));
                js::JsError::Runtime(message)
            })?;
        if result.is_undefined() {
            Ok(js::JsValue::Undefined)
        } else if result.is_null() {
            Ok(js::JsValue::Null)
        } else if let Some(value) = result.as_string() {
            Ok(js::JsValue::String(value))
        } else if let Some(value) = result.as_bool() {
            Ok(js::JsValue::Bool(value))
        } else if let Some(value) = result.as_f64() {
            Ok(js::JsValue::Number(value))
        } else {
            Err(js::JsError::UnsupportedValue("object"))
        }
    }
}

pub(crate) fn js_value_to_wasm(value: js::JsValue) -> JsValue {
    match value {
        js::JsValue::Undefined => JsValue::UNDEFINED,
        js::JsValue::Null => JsValue::NULL,
        js::JsValue::Bool(value) => JsValue::from_bool(value),
        js::JsValue::Number(value) => JsValue::from_f64(value),
        js::JsValue::String(value) => JsValue::from_str(&value),
    }
}

pub(crate) fn js_error(error: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&error.to_string())
}

pub(crate) fn parse_js_numbers(
    array: &js_sys::Array,
    expected: usize,
    context: &str,
) -> Result<Vec<f64>, JsValue> {
    if array.length() as usize != expected {
        return Err(js_error(format!(
            "{context} must have {expected} numbers, got {}",
            array.length()
        )));
    }
    let mut values = Vec::with_capacity(expected);
    for index in 0..array.length() {
        let item = array.get(index);
        let number = item
            .as_f64()
            .ok_or_else(|| js_error(format!("{context}[{index}] must be a number")))?;
        if !number.is_finite() {
            return Err(js_error(format!("{context}[{index}] must be finite")));
        }
        values.push(number);
    }
    Ok(values)
}

pub(crate) fn parse_number_array(
    value: &JsValue,
    expected: usize,
    context: &str,
) -> Result<Vec<f64>, JsValue> {
    let array = value
        .clone()
        .dyn_into::<js_sys::Array>()
        .map_err(|_| js_error(format!("{context} must be an array")))?;
    parse_js_numbers(&array, expected, context)
}

/// `{key: string}` pairs from a JS object; non-string values are skipped so a
/// caller can pass a partial metadata object.
pub(crate) fn object_string_pairs(object: &js_sys::Object) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for key in js_sys::Object::keys(object).iter() {
        let Some(name) = key.as_string() else {
            continue;
        };
        let Ok(value) = js_sys::Reflect::get(object, &key) else {
            continue;
        };
        if let Some(text) = value.as_string() {
            pairs.push((name, text));
        }
    }
    pairs
}

/// Maps the JS metadata key set onto the writer's `InfoEdits`.  Unknown keys
/// are ignored: the object is a partial update, not a schema.
#[cfg(feature = "edit")]
pub(crate) fn info_edits_from_pairs(pairs: &[(String, String)]) -> InfoEdits {
    let mut edits = InfoEdits::default();
    for (key, value) in pairs {
        match key.as_str() {
            "title" => edits.title = Some(value.clone()),
            "author" => edits.author = Some(value.clone()),
            "subject" => edits.subject = Some(value.clone()),
            "keywords" => edits.keywords = Some(value.clone()),
            "creator" => edits.creator = Some(value.clone()),
            "producer" => edits.producer = Some(value.clone()),
            "creationDate" | "creation_date" => edits.creation_date = Some(value.clone()),
            "modDate" | "modificationDate" | "modification_date" => {
                edits.modification_date = Some(value.clone());
            }
            _ => {}
        }
    }
    edits
}

/// `[page, left, bottom, right, top]` rows in PDF user space.
#[cfg(feature = "edit")]
pub(crate) fn region_rows(rows: &[[f64; 5]]) -> Vec<RedactionRegion> {
    rows.iter()
        .map(|row| RedactionRegion {
            page: row[0].max(1.0) as u32,
            rect: [row[1], row[2], row[3], row[4]],
        })
        .collect()
}

#[cfg(feature = "edit")]
pub(crate) fn parse_region_rows(regions: &js_sys::Array) -> Result<Vec<[f64; 5]>, JsValue> {
    let mut rows = Vec::with_capacity(regions.length() as usize);
    for value in regions.iter() {
        let numbers = parse_js_numbers(&js_sys::Array::from(&value), 5, "region")?;
        rows.push([numbers[0], numbers[1], numbers[2], numbers[3], numbers[4]]);
    }
    if rows.is_empty() {
        return Err(js_error("redaction needs at least one region"));
    }
    Ok(rows)
}

#[cfg(feature = "edit")]
pub(crate) fn redaction_report_js(report: &RedactionReport) -> JsValue {
    let object = js_sys::Object::new();
    set_property(
        &object,
        "pagesTouched",
        &JsValue::from_f64(report.pages_touched as f64),
    );
    set_property(
        &object,
        "operationsRemoved",
        &JsValue::from_f64(report.operations_removed as f64),
    );
    set_property(
        &object,
        "annotationsRemoved",
        &JsValue::from_f64(report.annotations_removed as f64),
    );
    set_property(
        &object,
        "thumbnailsRemoved",
        &JsValue::from_f64(report.thumbnails_removed as f64),
    );
    set_property(
        &object,
        "vectorPathsRemoved",
        &JsValue::from_f64(report.vector_paths_removed as f64),
    );
    set_property(
        &object,
        "vectorPathsClipped",
        &JsValue::from_f64(report.vector_paths_clipped as f64),
    );
    set_property(
        &object,
        "imagePixelsRedacted",
        &JsValue::from_f64(report.image_pixels_redacted as f64),
    );
    set_property(
        &object,
        "layersRemoved",
        &JsValue::from_f64(report.layers_removed as f64),
    );
    set_property(
        &object,
        "objectsRemoved",
        &JsValue::from_f64(report.objects_removed as f64),
    );
    set_property(
        &object,
        "savedIncrementally",
        &JsValue::from_bool(report.saved_incrementally),
    );
    set_property(
        &object,
        "inputEncrypted",
        &JsValue::from_bool(report.input_encrypted),
    );
    set_property(
        &object,
        "outputEncrypted",
        &JsValue::from_bool(report.output_encrypted),
    );
    object.into()
}
pub(crate) fn a11y_node_js(node: &torcular_content::a11y::A11yNode) -> JsValue {
    let object = js_sys::Object::new();
    set_property(&object, "role", &JsValue::from_str(&node.role));
    set_optional_string(&object, "alt", node.alt.as_deref());
    set_optional_string(&object, "actualText", node.actual_text.as_deref());
    set_optional_string(&object, "title", node.title.as_deref());
    set_optional_string(&object, "lang", node.lang.as_deref());
    set_property(
        &object,
        "page",
        &node
            .page
            .map_or(JsValue::NULL, |page| JsValue::from_f64(f64::from(page))),
    );
    set_property(
        &object,
        "mcid",
        &node
            .mcid
            .map_or(JsValue::NULL, |mcid| JsValue::from_f64(f64::from(mcid))),
    );
    let kids = js_sys::Array::new();
    for kid in &node.kids {
        kids.push(&a11y_node_js(kid));
    }
    set_property(&object, "kids", &kids);
    object.into()
}
pub(crate) fn parse_quads(rects: &js_sys::Array, context: &str) -> Result<Vec<[f64; 4]>, JsValue> {
    let mut quads = Vec::with_capacity(rects.length() as usize);
    for index in 0..rects.length() {
        let values = parse_number_array(&rects.get(index), 4, &format!("{context}[{index}]"))?;
        quads.push([values[0], values[1], values[2], values[3]]);
    }
    Ok(quads)
}

pub(crate) fn parse_strokes(strokes: &js_sys::Array) -> Result<Vec<Vec<(f64, f64)>>, JsValue> {
    let mut out = Vec::with_capacity(strokes.length() as usize);
    for stroke_index in 0..strokes.length() {
        let stroke = strokes
            .get(stroke_index)
            .dyn_into::<js_sys::Array>()
            .map_err(|_| js_error(format!("strokes[{stroke_index}] must be an array")))?;
        let mut points = Vec::with_capacity(stroke.length() as usize);
        for point_index in 0..stroke.length() {
            let values = parse_number_array(
                &stroke.get(point_index),
                2,
                &format!("strokes[{stroke_index}][{point_index}]"),
            )?;
            points.push((values[0], values[1]));
        }
        out.push(points);
    }
    Ok(out)
}

pub(crate) fn parse_color(color: &js_sys::Array) -> Result<[f64; 3], JsValue> {
    let values = parse_js_numbers(color, 3, "color")?;
    Ok([values[0], values[1], values[2]])
}

/// Converts premultiplied RGBA (the CPU raster's format) to the straight
/// alpha that `ImageData` expects.  Opaque and fully transparent pixels pass
/// through untouched.
#[cfg(test)]
pub(crate) fn straight_alpha(premultiplied: &[u8]) -> Vec<u8> {
    let mut rgba = premultiplied.to_vec();
    un_premultiply(&mut rgba);
    rgba
}

/// Un-premultiplies RGBA bytes in place.
#[cfg(test)]
pub(crate) fn un_premultiply(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha != 255 && alpha != 0 {
            for channel in &mut pixel[..3] {
                // Un-premultiply with rounding; the input satisfies c <= a.
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
}

/// Consumes a finished page raster and returns straight-alpha RGBA.
///
/// The CPU renderer flattens every page onto white, so `alpha` is 255 for
/// every pixel and the un-premultiply is a no-op; taking the pixmap's buffer
/// therefore avoids allocating/copying a second page-sized vector and avoids
/// rescanning it.  Kept for tests that exercise arbitrary premultiplied input.
#[cfg(test)]
pub(crate) fn straight_alpha_owned(pixmap: torcular_render::Pixmap) -> Vec<u8> {
    let mut rgba = pixmap.take();
    if rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 255) {
        un_premultiply(&mut rgba);
    }
    rgba
}

pub(crate) fn opaque_rgba_owned(pixmap: torcular_render::Pixmap) -> Vec<u8> {
    pixmap.take()
}
