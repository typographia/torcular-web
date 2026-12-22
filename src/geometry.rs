//! Outline, link, structure and annotation geometry in display and user space.

use super::*;

pub(crate) fn set_optional_string(object: &js_sys::Object, key: &str, value: Option<&str>) {
    match value {
        Some(value) => set_property(object, key, &JsValue::from_str(value)),
        None => set_property(object, key, &JsValue::NULL),
    }
}

pub(crate) fn outline_item_to_js(item: &OutlineItem) -> JsValue {
    let object = js_sys::Object::new();
    set_property(&object, "title", &JsValue::from_str(&item.title));
    set_property(
        &object,
        "page",
        &item
            .page
            .map_or(JsValue::NULL, |page| JsValue::from_f64(f64::from(page))),
    );
    set_property(
        &object,
        "count",
        &item
            .count
            .map_or(JsValue::NULL, |count| JsValue::from_f64(f64::from(count))),
    );
    set_property(
        &object,
        "style",
        &item
            .style
            .map_or(JsValue::NULL, |style| JsValue::from_f64(f64::from(style))),
    );
    match item.color {
        Some([r, g, b]) => {
            let color = js_sys::Array::new();
            color.push(&JsValue::from_f64(f64::from(r)));
            color.push(&JsValue::from_f64(f64::from(g)));
            color.push(&JsValue::from_f64(f64::from(b)));
            set_property(&object, "color", &color);
        }
        None => set_property(&object, "color", &JsValue::NULL),
    }
    set_optional_string(&object, "action", item.action.as_deref());
    let children = js_sys::Array::new();
    for child in &item.children {
        children.push(&outline_item_to_js(child));
    }
    set_property(&object, "children", &children);
    object.into()
}

pub(crate) fn link_target_to_js(target: &LinkTarget) -> JsValue {
    let object = js_sys::Object::new();
    match target {
        LinkTarget::Page(page) => {
            set_property(&object, "type", &JsValue::from_str("page"));
            set_property(&object, "page", &JsValue::from_f64(f64::from(*page)));
        }
        LinkTarget::Uri(uri) => {
            set_property(&object, "type", &JsValue::from_str("uri"));
            set_property(&object, "uri", &JsValue::from_str(uri));
        }
        LinkTarget::Named(name) => {
            set_property(&object, "type", &JsValue::from_str("named"));
            set_property(&object, "name", &JsValue::from_str(name));
        }
        LinkTarget::NamedAction(action) => {
            set_property(&object, "type", &JsValue::from_str("action"));
            set_property(&object, "action", &JsValue::from_str(action));
        }
        LinkTarget::JavaScript(script) => {
            set_property(&object, "type", &JsValue::from_str("javascript"));
            set_property(&object, "script", &JsValue::from_str(script));
        }
        LinkTarget::Remote { file, page } => {
            set_property(&object, "type", &JsValue::from_str("remote"));
            set_optional_string(&object, "file", file.as_deref());
            set_property(
                &object,
                "page",
                &page.map_or(JsValue::NULL, |page| JsValue::from_f64(f64::from(page))),
            );
        }
        LinkTarget::Embedded { name, file, page } => {
            set_property(&object, "type", &JsValue::from_str("embedded"));
            set_optional_string(&object, "name", name.as_deref());
            set_optional_string(&object, "file", file.as_deref());
            set_property(
                &object,
                "page",
                &page.map_or(JsValue::NULL, |page| JsValue::from_f64(f64::from(page))),
            );
        }
        LinkTarget::SetOcgState {
            states,
            preserve_rb,
        } => {
            set_property(&object, "type", &JsValue::from_str("setOcgState"));
            let list = js_sys::Array::new();
            for state in states {
                list.push(&JsValue::from_str(state));
            }
            set_property(&object, "states", &list);
            set_property(&object, "preserveRb", &JsValue::from_bool(*preserve_rb));
        }
        LinkTarget::None => {
            set_property(&object, "type", &JsValue::from_str("none"));
        }
    }
    object.into()
}

pub(crate) fn display_point(info: &PageInfo, x: i64, y: i64) -> (f64, f64) {
    let crop = &info.page_box.crop;
    let left = crop.left as f64 / 1_000_000.0;
    let bottom = crop.bottom as f64 / 1_000_000.0;
    let right = crop.right as f64 / 1_000_000.0;
    let top = crop.top as f64 / 1_000_000.0;
    let x = x as f64 / 1_000_000.0;
    let y = y as f64 / 1_000_000.0;
    match info.page_box.rotate.rem_euclid(360) {
        90 => (y - bottom, x - left),
        180 => (right - x, y - bottom),
        270 => (top - y, right - x),
        _ => (x - left, top - y),
    }
}

pub(crate) fn structure_page_number(
    page: Option<torcular_syntax::ObjectId>,
    pages: &[PageInfo],
) -> JsValue {
    page.and_then(|id| pages.iter().find(|info| info.object_id == id))
        .map_or(JsValue::NULL, |info| {
            JsValue::from_f64(f64::from(info.index))
        })
}

pub(crate) fn structure_element_to_js(element: &StructureElement, pages: &[PageInfo]) -> JsValue {
    let object = js_sys::Object::new();
    set_property(&object, "type", &JsValue::from_str("element"));
    set_property(
        &object,
        "structureType",
        &JsValue::from_str(&element.structure_type),
    );
    set_optional_string(&object, "title", element.title.as_deref());
    set_optional_string(&object, "language", element.language.as_deref());
    set_optional_string(&object, "altText", element.alt_text.as_deref());
    set_optional_string(&object, "actualText", element.actual_text.as_deref());
    set_property(
        &object,
        "mcid",
        &element
            .mcid
            .map_or(JsValue::NULL, |mcid| JsValue::from_f64(f64::from(mcid))),
    );
    set_property(&object, "page", &structure_page_number(element.page, pages));
    let kids = js_sys::Array::new();
    for kid in &element.kids {
        kids.push(&structure_kid_to_js(kid, pages));
    }
    set_property(&object, "kids", &kids);
    object.into()
}

pub(crate) fn structure_kid_to_js(kid: &StructureKid, pages: &[PageInfo]) -> JsValue {
    match kid {
        StructureKid::Element(element) => structure_element_to_js(element, pages),
        StructureKid::MarkedContent { page, mcid } => {
            let object = js_sys::Object::new();
            set_property(&object, "type", &JsValue::from_str("markedContent"));
            set_property(&object, "mcid", &JsValue::from_f64(f64::from(*mcid)));
            set_property(&object, "page", &structure_page_number(*page, pages));
            object.into()
        }
        StructureKid::ObjectReference { page, object: id } => {
            let object = js_sys::Object::new();
            set_property(&object, "type", &JsValue::from_str("objectReference"));
            set_property(&object, "object", &JsValue::from_f64(f64::from(id.0)));
            set_property(&object, "generation", &JsValue::from_f64(f64::from(id.1)));
            set_property(&object, "page", &structure_page_number(*page, pages));
            object.into()
        }
    }
}

/// Maps a display-space point (top-left origin, `/Rotate` applied) back to PDF
/// user space.  This is the inverse of `display_point`/`display_rect`.
pub(crate) fn display_to_user_point(info: &PageInfo, left: f64, top: f64) -> (f64, f64) {
    let crop = &info.page_box.crop;
    let crop_left = crop.left as f64 / 1_000_000.0;
    let crop_bottom = crop.bottom as f64 / 1_000_000.0;
    let crop_right = crop.right as f64 / 1_000_000.0;
    let crop_top = crop.top as f64 / 1_000_000.0;
    match info.page_box.rotate.rem_euclid(360) {
        90 => (top + crop_left, left + crop_bottom),
        180 => (crop_right - left, top + crop_bottom),
        270 => (crop_right - top, crop_top - left),
        _ => (left + crop_left, crop_top - top),
    }
}

/// Maps a display-space rectangle `(left, top, width, height)` back to PDF user
/// space `[x0, y0, x1, y1]`: the exact inverse of [`display_rect`] for every
/// `/Rotate` 0/90/180/270 and the page's crop box.
pub(crate) fn user_rect(info: &PageInfo, left: f64, top: f64, width: f64, height: f64) -> [f64; 4] {
    let (x0, y0) = display_to_user_point(info, left, top);
    let (x1, y1) = display_to_user_point(info, left + width, top + height);
    [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
}

/// Maps a PDF user-space rectangle to display space in points
/// (top-left origin, page `/Rotate` applied): `(left, top, width, height)`.
pub(crate) fn display_rect(info: &PageInfo, rect: torcular_layout::Rect) -> (f64, f64, f64, f64) {
    let crop = &info.page_box.crop;
    let crop_left = crop.left as f64 / 1_000_000.0;
    let crop_bottom = crop.bottom as f64 / 1_000_000.0;
    let crop_right = crop.right as f64 / 1_000_000.0;
    let crop_top = crop.top as f64 / 1_000_000.0;
    let rotate = info.page_box.rotate.rem_euclid(360);
    let map_point = |x: f64, y: f64| -> (f64, f64) {
        match rotate {
            90 => (y - crop_bottom, x - crop_left),
            180 => (crop_right - x, y - crop_bottom),
            270 => (crop_top - y, crop_right - x),
            _ => (x - crop_left, crop_top - y),
        }
    };
    let corners = [
        map_point(
            rect.left as f64 / 1_000_000.0,
            rect.bottom as f64 / 1_000_000.0,
        ),
        map_point(
            rect.left as f64 / 1_000_000.0,
            rect.top as f64 / 1_000_000.0,
        ),
        map_point(
            rect.right as f64 / 1_000_000.0,
            rect.bottom as f64 / 1_000_000.0,
        ),
        map_point(
            rect.right as f64 / 1_000_000.0,
            rect.top as f64 / 1_000_000.0,
        ),
    ];
    let left = corners.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
    let right = corners
        .iter()
        .map(|p| p.0)
        .fold(f64::NEG_INFINITY, f64::max);
    let top = corners.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let bottom = corners
        .iter()
        .map(|p| p.1)
        .fold(f64::NEG_INFINITY, f64::max);
    (left, top, right - left, bottom - top)
}

/// Converts display-space `[left, top, width, height]` highlight quads to
/// PDF user-space `[x0, y0, x1, y1]` rects.
/// The bounding box of already-converted PDF user-space rects.
pub(crate) fn user_bounds(rects: &[[f32; 4]]) -> [f32; 4] {
    let mut bounds = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for rect in rects {
        bounds[0] = bounds[0].min(rect[0]);
        bounds[1] = bounds[1].min(rect[1]);
        bounds[2] = bounds[2].max(rect[2]);
        bounds[3] = bounds[3].max(rect[3]);
    }
    bounds
}
pub(crate) fn highlight_user_rects(
    info: &PageInfo,
    rects: &[[f64; 4]],
) -> Result<Vec<[f32; 4]>, String> {
    if rects.is_empty() {
        return Err("highlight needs at least one rect".to_string());
    }
    let mut out = Vec::with_capacity(rects.len());
    for (index, &[left, top, width, height]) in rects.iter().enumerate() {
        if ![left, top, width, height]
            .iter()
            .all(|value| value.is_finite())
        {
            return Err(format!("highlight rect {index} has a non-finite value"));
        }
        if width <= 0.0 || height <= 0.0 {
            return Err(format!(
                "highlight rect {index} must have positive width and height"
            ));
        }
        let user = user_rect(info, left, top, width, height);
        out.push([
            user[0] as f32,
            user[1] as f32,
            user[2] as f32,
            user[3] as f32,
        ]);
    }
    Ok(out)
}

/// Converts one display-space `[left, top, width, height]` FreeText quad to a
/// PDF user-space `[x0, y0, x1, y1]` rect.
pub(crate) fn free_text_user_rect(info: &PageInfo, rect: [f64; 4]) -> Result<[f32; 4], String> {
    let [left, top, width, height] = rect;
    if ![left, top, width, height]
        .iter()
        .all(|value| value.is_finite())
    {
        return Err("freetext rect has a non-finite value".to_string());
    }
    if width <= 0.0 || height <= 0.0 {
        return Err("freetext rect must have positive width and height".to_string());
    }
    let user = user_rect(info, left, top, width, height);
    Ok([
        user[0] as f32,
        user[1] as f32,
        user[2] as f32,
        user[3] as f32,
    ])
}

/// Converts display-space ink strokes to PDF user-space points and derives the
/// user-space `/Rect` bounding them.  A flat horizontal/vertical stroke gets a
/// small pad of half the border width so `/Rect` remains positive.
pub(crate) fn ink_geometry(
    info: &PageInfo,
    strokes: &[Vec<(f64, f64)>],
    border_width: f64,
) -> Result<([f32; 4], Vec<Vec<[f32; 2]>>), String> {
    if !border_width.is_finite() || border_width <= 0.0 {
        return Err("border width must be a positive finite number".to_string());
    }
    if strokes.iter().all(|stroke| stroke.len() < 2) {
        return Err("ink needs at least one stroke with two points".to_string());
    }
    let mut converted = Vec::with_capacity(strokes.len());
    let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
    let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for (stroke_index, stroke) in strokes.iter().enumerate() {
        let mut converted_stroke = Vec::with_capacity(stroke.len());
        for (point_index, &(left, top)) in stroke.iter().enumerate() {
            if !left.is_finite() || !top.is_finite() {
                return Err(format!(
                    "ink stroke {stroke_index} point {point_index} has a non-finite value"
                ));
            }
            let (x, y) = display_to_user_point(info, left, top);
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
            converted_stroke.push([x as f32, y as f32]);
        }
        converted.push(converted_stroke);
    }
    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        return Err("ink needs at least one stroke with two points".to_string());
    }
    let mut rect = [min_x, min_y, max_x, max_y];
    let pad = border_width / 2.0;
    if rect[2] <= rect[0] {
        rect[0] -= pad;
        rect[2] += pad;
    }
    if rect[3] <= rect[1] {
        rect[1] -= pad;
        rect[3] += pad;
    }
    Ok((
        [
            rect[0] as f32,
            rect[1] as f32,
            rect[2] as f32,
            rect[3] as f32,
        ],
        converted,
    ))
}
#[wasm_bindgen]
impl TorcularDocument {
    /// Page matrices mapping display-space points to PDF user space, one
    /// `[a, b, c, d, e, f]` array per page (index = page - 1).  Hosts use it
    /// to convert annotation rects without re-deriving /Rotate and the crop
    /// offset.
    pub fn page_display_to_user_matrices(&self) -> js_sys::Array {
        let array = js_sys::Array::new();
        for info in &self.pages {
            let coefficients = display_to_user_coefficients(&info.page_box);
            let entry = js_sys::Array::new();
            for value in coefficients {
                entry.push(&JsValue::from_f64(value));
            }
            array.push(&entry);
        }
        array
    }

    /// Page geometry for pdf.js-compatible viewports:
    /// `{view: [xMin, yMin, xMax, yMax], rotate, userUnit, ref: {num, gen}}`.
    /// `view` is the CropBox in PDF user space (before `/Rotate`), and
    /// `rotate` is the page's normalized `/Rotate` in degrees.
    #[wasm_bindgen(js_name = pageGeometry)]
    pub fn page_geometry(&self, page: u32) -> Result<JsValue, JsValue> {
        let info = self.page_info(page).map_err(js_error)?;
        let crop = &info.page_box.crop;
        let view = js_sys::Array::new();
        for value in [
            crop.left as f64 / 1_000_000.0,
            crop.bottom as f64 / 1_000_000.0,
            crop.right as f64 / 1_000_000.0,
            crop.top as f64 / 1_000_000.0,
        ] {
            view.push(&JsValue::from_f64(value));
        }
        let object = js_sys::Object::new();
        set_property(&object, "view", &view);
        set_property(
            &object,
            "rotate",
            &JsValue::from_f64(f64::from(info.page_box.rotate.rem_euclid(360))),
        );
        set_property(
            &object,
            "userUnit",
            &JsValue::from_f64(info.page_box.user_unit_micro as f64 / 1_000_000.0),
        );
        let reference = js_sys::Object::new();
        set_property(
            &reference,
            "num",
            &JsValue::from_f64(f64::from(info.object_id.0)),
        );
        set_property(
            &reference,
            "gen",
            &JsValue::from_f64(f64::from(info.object_id.1)),
        );
        set_property(&object, "ref", &reference);
        Ok(object.into())
    }
}

/// CropBox, normalized `/Rotate` and `/UserUnit` for tests and native hosts.
#[cfg(test)]
pub(crate) fn page_geometry_parts(info: &PageInfo) -> ([f64; 4], i32, f64) {
    let crop = &info.page_box.crop;
    (
        [
            crop.left as f64 / 1_000_000.0,
            crop.bottom as f64 / 1_000_000.0,
            crop.right as f64 / 1_000_000.0,
            crop.top as f64 / 1_000_000.0,
        ],
        info.page_box.rotate.rem_euclid(360),
        info.page_box.user_unit_micro as f64 / 1_000_000.0,
    )
}
/// Affine display -> user matrix for a page box: `ux = a*dx + b*dy + e`,
/// `uy = c*dx + d*dy + f` (display points are top-left origin after /Rotate).
pub(crate) fn display_to_user_coefficients(page_box: &torcular_layout::PageBox) -> [f64; 6] {
    let crop = &page_box.crop;
    let left = crop.left as f64 / 1_000_000.0;
    let bottom = crop.bottom as f64 / 1_000_000.0;
    let right = crop.right as f64 / 1_000_000.0;
    let top = crop.top as f64 / 1_000_000.0;
    match page_box.rotate.rem_euclid(360) {
        90 => [0.0, 1.0, 1.0, 0.0, bottom, left],
        180 => [-1.0, 0.0, 0.0, 1.0, right, bottom],
        270 => [0.0, -1.0, -1.0, 0.0, top, right],
        _ => [1.0, 0.0, 0.0, -1.0, left, top],
    }
}
