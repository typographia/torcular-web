//! Web adapter for Torcular.
//!
//! This crate is the only place that knows about `wasm-bindgen`, `web-sys`
//! and browser canvases.  The engine crates stay DOM-free; they produce the
//! display list and the CPU raster, and this adapter blits the RGBA pixels to
//! a 2D canvas.
//!
//! [`TorcularDocument`] keeps the parsed document and a page cache so a worker
//! can draw a page tile by tile without re-parsing the file per tile;
//! `page_version`/`invalidate` are the damage API.  Worker and
//! `OffscreenCanvas` glue builds on the same core entry points without
//! changing this API's contract (`examples/worker.js`).

use wasm_bindgen::prelude::*;
use wasm_bindgen::Clamped;

use torcular_content::{document_form_fields, document_info, FontSearch, Interpreter, PageInfo};
use torcular_js as js;
use torcular_render::{render, DisplayList, Viewport};
use torcular_syntax::{lopdf::Document, PdfFile};

/// Host-delegated JavaScript provider for the browser.
///
/// The page (or, better, a worker/iframe realm) supplies a callback that
/// evaluates the self-contained program and returns its completion value.
/// Torcular owns the PDF semantics; the host owns the realm.
struct HostJsProvider {
    callback: js_sys::Function,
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

fn js_value_to_wasm(value: js::JsValue) -> JsValue {
    match value {
        js::JsValue::Undefined => JsValue::UNDEFINED,
        js::JsValue::Null => JsValue::NULL,
        js::JsValue::Bool(value) => JsValue::from_bool(value),
        js::JsValue::Number(value) => JsValue::from_f64(value),
        js::JsValue::String(value) => JsValue::from_str(&value),
    }
}

fn js_error(error: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&error.to_string())
}

/// Converts premultiplied RGBA (the CPU raster's format) to the straight
/// alpha that `ImageData` expects.  Opaque and fully transparent pixels pass
/// through untouched.
fn straight_alpha(premultiplied: &[u8]) -> Vec<u8> {
    let mut rgba = premultiplied.to_vec();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha != 255 && alpha != 0 {
            for channel in &mut pixel[..3] {
                // Un-premultiply with rounding; the input satisfies c <= a.
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    rgba
}

/// One selectable text line in PDF points (origin bottom-left).
#[derive(Clone, Debug, PartialEq)]
struct TextLine {
    text: String,
    /// Display-space bbox in points, top-down (the canvas' coordinate system).
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    /// Baseline start of the first run, display space, top-down.
    origin_x: f64,
    origin_y: f64,
    /// Text axis in display space; 0 = left-to-right, 90 = top-to-bottom.
    orientation: i32,
    font_size: f64,
    rtl: bool,
}

fn set_property(object: &js_sys::Object, key: &str, value: &JsValue) {
    let _ = js_sys::Reflect::set(object, &JsValue::from_str(key), value);
}

/// One cached page raster: the straight-alpha RGBA bytes that tile blits
/// and `ImageData` consume, sized width*height*4 of the page raster.
struct PageCache {
    page: u32,
    dpi: f32,
    rgba: Vec<u8>,
}

/// A parsed document held across calls so workers can render tiles without
/// re-parsing the file and without re-rasterising an unchanged page.
#[wasm_bindgen]
pub struct TorcularDocument {
    document: Document,
    pages: Vec<PageInfo>,
    cache: Option<PageCache>,
    /// Per-page damage counters; bumped on fill and by `invalidate`.
    versions: Vec<u32>,
    /// Number of page rasters the cache produced (renders, not tile blits).
    renders: u32,
    /// Host-supplied JavaScript realm.  When absent, the `js-qjs` build
    /// feature may provide an in-wasm engine; otherwise scripts are reported
    /// as unavailable and stored field values are kept.
    js_provider: Option<HostJsProvider>,
    #[cfg(feature = "js-qjs")]
    qjs: Option<js::qjs::QjsProvider>,
}

#[wasm_bindgen]
impl TorcularDocument {
    /// Parses the PDF once and keeps it for later tile renders.
    #[wasm_bindgen(constructor)]
    pub fn open(bytes: &[u8]) -> Result<TorcularDocument, JsValue> {
        let file = PdfFile::from_bytes(bytes.to_vec());
        let document = file.document().map_err(js_error)?;
        let info = document_info(&document).map_err(js_error)?;
        let count = info.pages.len();
        Ok(Self {
            document,
            pages: info.pages,
            cache: None,
            versions: vec![0; count],
            renders: 0,
            js_provider: None,
            #[cfg(feature = "js-qjs")]
            qjs: None,
        })
    }

    /// Installs the host JavaScript realm.
    ///
    /// `callback(program, action, fieldName)` must evaluate `program` and
    /// return its completion value.  The program is self-contained: Torcular
    /// generated the AcroForm environment, so the host decides only *where*
    /// JavaScript runs (worker, iframe, native runtime), not what PDF
    /// semantics mean.  Do not call `eval` in the page realm for untrusted
    /// documents; use an isolated realm with resource limits.
    pub fn set_js_provider(&mut self, callback: js_sys::Function) {
        self.js_provider = Some(HostJsProvider { callback });
    }

    pub fn clear_js_provider(&mut self) {
        self.js_provider = None;
    }

    pub fn has_js_provider(&self) -> bool {
        self.js_provider.is_some()
    }

    /// Runs one `/AA` action through the host provider (or the built-in
    /// engine when the `js-qjs` feature is enabled).
    ///
    /// Returns the produced field value for `calculate`/`format`, and the
    /// `event.rc` decision as a boolean for `validate`/`keystroke`.
    pub fn run_field_action(&mut self, field_name: &str, action: &str) -> Result<JsValue, JsValue> {
        let result = self
            .run_field_action_impl(field_name, action, None)
            .map_err(js_error)?;
        if matches!(action, "calculate" | "format") {
            Ok(result.value.map(js_value_to_wasm).unwrap_or(JsValue::NULL))
        } else {
            Ok(JsValue::from_bool(result.accepted))
        }
    }

    /// Runs a keystroke action with the edit the user is making.  Returns
    /// whether the keystroke is accepted (`event.rc`).
    pub fn run_field_keystroke(
        &mut self,
        field_name: &str,
        change: &str,
        selection_start: i32,
        selection_end: i32,
    ) -> Result<bool, JsValue> {
        let result = self
            .run_field_action_impl(
                field_name,
                "keystroke",
                Some((change, i64::from(selection_start), i64::from(selection_end))),
            )
            .map_err(js_error)?;
        Ok(result.accepted)
    }

    fn run_field_action_impl(
        &mut self,
        field_name: &str,
        action: &str,
        keystroke: Option<(&str, i64, i64)>,
    ) -> Result<js::ActionResult, String> {
        let kind = match action {
            "calculate" => js::ActionKind::Calculate,
            "format" => js::ActionKind::Format,
            "validate" => js::ActionKind::Validate,
            "keystroke" => js::ActionKind::Keystroke,
            other => return Err(format!("unknown field action {other:?}")),
        };
        let fields = document_form_fields(&self.document);
        let field = fields
            .iter()
            .find(|field| field.name == field_name)
            .ok_or_else(|| format!("no field named {field_name:?}"))?;
        let script = match kind {
            js::ActionKind::Calculate => field.actions.calculate.as_deref(),
            js::ActionKind::Format => field.actions.format.as_deref(),
            js::ActionKind::Validate => field.actions.validate.as_deref(),
            js::ActionKind::Keystroke => field.actions.keystroke.as_deref(),
        }
        .ok_or_else(|| format!("field {field_name:?} has no {} action", kind.as_str()))?;

        let mut event = js::FieldEvent::new(
            field.name.clone(),
            field
                .value
                .clone()
                .map(js::JsValue::String)
                .unwrap_or_else(|| js::JsValue::String(String::new())),
        )
        .with_target(field.name.clone());
        if let Some((change, start, end)) = keystroke {
            event = event.with_change(change).with_selection(start, end);
        }
        let entries = fields
            .iter()
            .map(|candidate| {
                js::FieldEntry::new(
                    candidate.name.clone(),
                    candidate
                        .value
                        .clone()
                        .map(js::JsValue::String)
                        .unwrap_or_else(|| js::JsValue::String(String::new())),
                )
            })
            .collect::<Vec<_>>();

        if let Some(host) = self.js_provider.as_mut() {
            js::run_action(host, kind, &event, script, &entries).map_err(|error| error.to_string())
        } else {
            #[cfg(feature = "js-qjs")]
            {
                if self.qjs.is_none() {
                    self.qjs =
                        Some(js::qjs::QjsProvider::new().map_err(|error| error.to_string())?);
                }
                let provider = self.qjs.as_mut().expect("initialised above");
                js::run_action(provider, kind, &event, script, &entries)
                    .map_err(|error| error.to_string())
            }
            #[cfg(not(feature = "js-qjs"))]
            {
                Err(js::JsError::Unavailable.to_string())
            }
        }
    }

    /// Number of pages in the document.
    pub fn page_count(&self) -> u32 {
        self.pages.len() as u32
    }

    /// Raster size of a page (1-based) at `dpi` as `[width, height]`, using
    /// the same rounding as the CPU renderer.
    pub fn page_size(&self, page: u32, dpi: f32) -> Result<Box<[u32]>, JsValue> {
        self.page_size_impl(page, dpi)
            .map(|size| Box::new(size) as Box<[u32]>)
            .map_err(js_error)
    }

    /// Tile grid covering a page at `dpi` as `[columns, rows]`.
    pub fn tile_grid(&self, page: u32, dpi: f32, tile: u32) -> Result<Box<[u32]>, JsValue> {
        self.tile_grid_impl(page, dpi, tile)
            .map(|grid| Box::new(grid) as Box<[u32]>)
            .map_err(js_error)
    }

    /// Damage token for a page: it changes when the page's cached raster is
    /// filled or dropped, so callers can keep their own tile copies.
    pub fn page_version(&self, page: u32) -> Result<u32, JsValue> {
        self.page_version_impl(page).map_err(js_error)
    }

    /// Drops the cached raster of a page and bumps its damage token.
    pub fn invalidate(&mut self, page: u32) -> Result<(), JsValue> {
        self.invalidate_impl(page).map_err(js_error)
    }

    /// Number of page rasters the cache has produced so far.  Diagnostics
    /// for callers that want to observe reuse; not a damage token.
    pub fn render_count(&self) -> u32 {
        self.renders
    }

    /// Rasterises the tile at column `tx`, row `ty` (tile size `tile`
    /// device pixels) and returns straight-alpha RGBA bytes sized
    /// `tw*th*4` for the (possibly clipped) edge tiles.
    ///
    /// The page raster comes from the cache when the page and dpi match;
    /// otherwise the page renders once and the cache is replaced.
    pub fn render_tile(
        &mut self,
        page: u32,
        dpi: f32,
        tx: u32,
        ty: u32,
        tile: u32,
    ) -> Result<Vec<u8>, JsValue> {
        self.render_tile_impl(page, dpi, tx, ty, tile)
            .map_err(js_error)
    }

    /// Raster size of a page at `dpi`; shared by the wasm surface and tests.
    fn page_size_impl(&self, page: u32, dpi: f32) -> Result<[u32; 2], String> {
        if !dpi.is_finite() || dpi <= 0.0 {
            return Err("dpi must be a positive finite number".to_string());
        }
        let info = self.page_info(page)?;
        let viewport = Viewport::from_page_box(&info.page_box, dpi);
        Ok([viewport.pixel_width(), viewport.pixel_height()])
    }

    /// Tile grid covering a page at `dpi`; shared by the wasm surface and tests.
    fn tile_grid_impl(&self, page: u32, dpi: f32, tile: u32) -> Result<[u32; 2], String> {
        if tile == 0 {
            return Err("tile size must be positive".to_string());
        }
        let [width, height] = self.page_size_impl(page, dpi)?;
        Ok([width.div_ceil(tile), height.div_ceil(tile)])
    }

    /// Damage token for a page; see `page_version`.
    fn page_version_impl(&self, page: u32) -> Result<u32, String> {
        let slot = (self.page_info(page)?.index - 1) as usize;
        Ok(self.versions[slot])
    }

    /// Drops a page's cached raster and bumps its damage token.
    fn invalidate_impl(&mut self, page: u32) -> Result<(), String> {
        let page_index = self.page_info(page)?.index;
        self.versions[(page_index - 1) as usize] =
            self.versions[(page_index - 1) as usize].wrapping_add(1);
        if let Some(cache) = &self.cache {
            if cache.page == page_index {
                self.cache = None;
            }
        }
        Ok(())
    }

    /// Rasterises one tile; shared by the wasm surface and tests.
    fn render_tile_impl(
        &mut self,
        page: u32,
        dpi: f32,
        tx: u32,
        ty: u32,
        tile: u32,
    ) -> Result<Vec<u8>, String> {
        if !dpi.is_finite() || dpi <= 0.0 {
            return Err("dpi must be a positive finite number".to_string());
        }
        if tile == 0 {
            return Err("tile size must be positive".to_string());
        }
        let info = self.page_info(page)?.clone();
        let viewport = Viewport::from_page_box(&info.page_box, dpi);
        let width = viewport.pixel_width();
        let height = viewport.pixel_height();
        let cols = width.div_ceil(tile);
        let rows = height.div_ceil(tile);
        if tx >= cols || ty >= rows {
            return Err(format!("tile ({tx},{ty}) outside the {cols}x{rows} grid"));
        }

        let fresh =
            !matches!(&self.cache, Some(cache) if cache.page == info.index && cache.dpi == dpi);
        if fresh {
            let display_list = self.page_display_list(&info)?;
            let pixmap = render(&display_list, &viewport).map_err(|error| error.message)?;
            let rgba = straight_alpha(pixmap.data());
            self.cache = Some(PageCache {
                page: info.index,
                dpi,
                rgba,
            });
            self.renders += 1;
            let slot = (info.index - 1) as usize;
            self.versions[slot] = self.versions[slot].wrapping_add(1);
        }
        let cache = self.cache.as_ref().expect("filled above");

        let x0 = (tx * tile) as usize;
        let y0 = (ty * tile) as usize;
        let tw = (width as usize - x0).min(tile as usize);
        let th = (height as usize - y0).min(tile as usize);
        let mut out = vec![0u8; tw * th * 4];
        for row in 0..th {
            let src = ((y0 + row) * width as usize + x0) * 4;
            let dst = row * tw * 4;
            out[dst..dst + tw * 4].copy_from_slice(&cache.rgba[src..src + tw * 4]);
        }
        Ok(out)
    }

    /// Text lines of a page for a DOM selection layer, in PDF points.
    ///
    /// Each entry is `{text, left, top, width, height, originX, originY,
    /// orientation, fontSize, rtl}` in display-space points with the origin
    /// at the top-left of the page; page `/Rotate` is applied.  Invisible
    /// OCR text (render mode 3) is included: it is the selectable layer of a
    /// scanned document.  This is extraction geometry, not a raster: the
    /// canvas still shows the CPU-rendered pixels.
    pub fn page_text_runs(&self, page: u32) -> Result<js_sys::Array, JsValue> {
        let lines = self.page_text_lines_impl(page).map_err(js_error)?;
        let array = js_sys::Array::new();
        for line in lines {
            let object = js_sys::Object::new();
            set_property(&object, "text", &JsValue::from_str(&line.text));
            set_property(&object, "left", &JsValue::from_f64(line.left));
            set_property(&object, "top", &JsValue::from_f64(line.top));
            set_property(&object, "width", &JsValue::from_f64(line.width));
            set_property(&object, "height", &JsValue::from_f64(line.height));
            set_property(&object, "originX", &JsValue::from_f64(line.origin_x));
            set_property(&object, "originY", &JsValue::from_f64(line.origin_y));
            set_property(
                &object,
                "orientation",
                &JsValue::from_f64(f64::from(line.orientation)),
            );
            set_property(&object, "fontSize", &JsValue::from_f64(line.font_size));
            set_property(&object, "rtl", &JsValue::from_bool(line.rtl));
            array.push(&object);
        }
        Ok(array)
    }

    fn page_text_lines_impl(&self, page: u32) -> Result<Vec<TextLine>, String> {
        let info = self.page_info(page)?.clone();
        let search = FontSearch::default();
        let mut interpreter = Interpreter::for_page_with_search(
            &self.document,
            info.object_id,
            info.index,
            info.page_box.clone(),
            &search,
        );
        interpreter
            .run_page(&self.document, info.object_id)
            .map_err(|error| error.message)?;
        let (layout, _display_list) = interpreter.finish_page();
        let mut lines = Vec::new();
        let crop = &info.page_box.crop;
        let crop_left = crop.left as f64 / 1_000_000.0;
        let crop_bottom = crop.bottom as f64 / 1_000_000.0;
        let crop_right = crop.right as f64 / 1_000_000.0;
        let crop_top = crop.top as f64 / 1_000_000.0;
        let rotate = info.page_box.rotate.rem_euclid(360);
        // Map PDF user space (bottom-left origin) to the canvas' display
        // space (top-left origin), including page /Rotate.
        let map_point = |x: f64, y: f64| -> (f64, f64) {
            match rotate {
                90 => (y - crop_bottom, x - crop_left),
                180 => (crop_right - x, y - crop_bottom),
                270 => (crop_top - y, crop_right - x),
                _ => (x - crop_left, crop_top - y),
            }
        };
        for block in &layout.blocks {
            for line in &block.lines {
                let first = line.runs.first();
                let line_rtl = line
                    .runs
                    .iter()
                    .any(|run| run.dir == torcular_layout::TextDirection::Rtl);
                // RTL lines keep the logical line text; otherwise each run is
                // its own span so table cells and newspaper columns do not
                // merge into one selectable block.  Line grouping in the
                // layout IR still keeps them on one baseline for text flow.
                let runs: Vec<(String, torcular_layout::Rect, torcular_layout::Point, f64)> =
                    if line.runs.len() > 1 && !line_rtl {
                        line.runs
                            .iter()
                            .filter(|run| !run.text.trim().is_empty())
                            .map(|run| {
                                let mut bbox: Option<torcular_layout::Rect> = None;
                                for index in &run.glyphs {
                                    if let Some(glyph) = layout.glyphs.get(*index) {
                                        bbox = Some(match bbox {
                                            Some(current) => current.union(glyph.bbox_tight),
                                            None => glyph.bbox_tight,
                                        });
                                    }
                                }
                                let bbox = bbox.unwrap_or_else(|| {
                                    let x0 = run.origin.x.min(run.origin.x + run.advance.x);
                                    let x1 = run.origin.x.max(run.origin.x + run.advance.x);
                                    let y0 = run.origin.y.min(run.origin.y + run.advance.y);
                                    let y1 = run.origin.y.max(run.origin.y + run.advance.y);
                                    torcular_layout::Rect::new(x0, y0, x1, y1)
                                });
                                (
                                    run.text.clone(),
                                    bbox,
                                    run.origin,
                                    run.font_size as f64 / 1_000_000.0,
                                )
                            })
                            .collect()
                    } else {
                        vec![(
                            line.text.clone(),
                            line.bbox,
                            first
                                .map(|run| run.origin)
                                .unwrap_or(torcular_layout::Point::new(
                                    line.bbox.left,
                                    line.bbox.bottom,
                                )),
                            first
                                .map(|run| run.font_size as f64 / 1_000_000.0)
                                .unwrap_or(0.0),
                        )]
                    };
                for (text, bbox, origin, font_size) in runs {
                    if text.trim().is_empty() {
                        continue;
                    }
                    let (origin_x, origin_y) =
                        map_point(origin.x as f64 / 1_000_000.0, origin.y as f64 / 1_000_000.0);
                    let corners = [
                        map_point(
                            bbox.left as f64 / 1_000_000.0,
                            bbox.bottom as f64 / 1_000_000.0,
                        ),
                        map_point(
                            bbox.left as f64 / 1_000_000.0,
                            bbox.top as f64 / 1_000_000.0,
                        ),
                        map_point(
                            bbox.right as f64 / 1_000_000.0,
                            bbox.bottom as f64 / 1_000_000.0,
                        ),
                        map_point(
                            bbox.right as f64 / 1_000_000.0,
                            bbox.top as f64 / 1_000_000.0,
                        ),
                    ];
                    let left = corners
                        .iter()
                        .map(|(x, _)| *x)
                        .fold(f64::INFINITY, f64::min);
                    let right = corners
                        .iter()
                        .map(|(x, _)| *x)
                        .fold(f64::NEG_INFINITY, f64::max);
                    let top = corners
                        .iter()
                        .map(|(_, y)| *y)
                        .fold(f64::INFINITY, f64::min);
                    let bottom = corners
                        .iter()
                        .map(|(_, y)| *y)
                        .fold(f64::NEG_INFINITY, f64::max);
                    let mut orientation = (line.orientation - rotate).rem_euclid(360);
                    if orientation > 180 {
                        orientation -= 360;
                    }
                    lines.push(TextLine {
                        text,
                        left,
                        top,
                        width: right - left,
                        height: bottom - top,
                        origin_x,
                        origin_y,
                        orientation,
                        font_size,
                        rtl: line_rtl,
                    });
                }
            }
        }
        Ok(lines)
    }

    fn page_info(&self, page: u32) -> Result<&PageInfo, String> {
        self.pages
            .iter()
            .find(|candidate| candidate.index == page)
            .ok_or_else(|| format!("page {page} not found (1..={})", self.pages.len()))
    }

    fn page_display_list(&mut self, info: &PageInfo) -> Result<DisplayList, String> {
        let search = FontSearch::default();
        let mut interpreter = Interpreter::for_page_with_search(
            &self.document,
            info.object_id,
            info.index,
            info.page_box.clone(),
            &search,
        );
        interpreter
            .run_page(&self.document, info.object_id)
            .map_err(|error| error.message)?;
        // Annotation appearances are page ink; a failure is not fatal for the
        // page content itself.
        let _ = interpreter.run_annotations(&self.document, info.object_id, &search);
        let (_layout, display_list) = interpreter.finish_page();
        Ok(display_list)
    }
}

/// Number of pages in a PDF byte slice.
#[wasm_bindgen]
pub fn page_count(bytes: &[u8]) -> Result<u32, JsValue> {
    let file = PdfFile::from_bytes(bytes.to_vec());
    let document = file.document().map_err(js_error)?;
    let info = document_info(&document).map_err(js_error)?;
    Ok(info.pages.len() as u32)
}

/// Rasterises one page (1-based) at `dpi` and draws it into a 2D canvas.
///
/// The canvas is resized to the raster dimensions.  The browser canvas is
/// only a presentation surface: glyphs, paths and images are rasterised by the
/// same CPU backend as the native CLI, never by Canvas2D `fillText`.
#[wasm_bindgen]
pub fn render_page_to_canvas(
    bytes: &[u8],
    page: u32,
    dpi: f32,
    canvas: web_sys::HtmlCanvasElement,
) -> Result<(), JsValue> {
    if !dpi.is_finite() || dpi <= 0.0 {
        return Err(js_error("dpi must be a positive finite number"));
    }
    let mut document = TorcularDocument::open(bytes)?;
    let info = document.page_info(page)?.clone();
    let display_list = document.page_display_list(&info)?;
    let viewport = Viewport::from_page_box(&info.page_box, dpi);
    let pixmap = render(&display_list, &viewport).map_err(js_error)?;
    let width = pixmap.width();
    let height = pixmap.height();

    canvas.set_width(width);
    canvas.set_height(height);
    let context = canvas
        .get_context("2d")?
        .ok_or_else(|| js_error("canvas has no 2d context"))?
        .dyn_into::<web_sys::CanvasRenderingContext2d>()
        .map_err(|_| js_error("canvas context is not 2d"))?;
    let image = web_sys::ImageData::new_with_u8_clamped_array_and_sh(
        Clamped(straight_alpha(pixmap.data()).as_slice()),
        width,
        height,
    )?;
    context.put_image_data(&image, 0.0, 0.0)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use torcular_syntax::lopdf::{dictionary, Document as LopdfDocument, Object, Stream};

    fn sample_pdf() -> Vec<u8> {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf 10 10 Td (hello) Tj ET".to_vec(),
        ));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
        });
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    /// A two-page sample for cache and damage tests.
    fn two_page_pdf() -> Vec<u8> {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let mut kids = Vec::new();
        for text in [b"first".as_slice(), b"second".as_slice()] {
            let content_id = document.add_object(Stream::new(
                dictionary! {},
                format!(
                    "BT /F1 12 Tf 10 10 Td ({}) Tj ET",
                    String::from_utf8_lossy(text)
                )
                .into_bytes(),
            ));
            let page_id = document.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => content_id,
            });
            kids.push(Object::Reference(page_id));
        }
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => 2,
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn reports_the_page_count_without_a_browser() {
        assert_eq!(page_count(&sample_pdf()).unwrap(), 1);
    }

    #[test]
    fn text_lines_come_from_the_page_content() {
        let document = TorcularDocument::open(&sample_pdf()).unwrap();
        let lines = document.page_text_lines_impl(1).unwrap();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].text, "hello");
        assert!(lines[0].width > 0.0);
        assert!(lines[0].height > 0.0);
    }

    #[test]
    fn text_runs_follow_page_rotation() {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf 10 10 Td (rotated) Tj ET".to_vec(),
        ));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Rotate" => 90,
            "Contents" => content_id,
        });
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();

        let handle = TorcularDocument::open(&bytes).unwrap();
        assert_eq!(handle.page_size_impl(1, 72.0).unwrap(), [792, 612]);
        let lines = handle.page_text_lines_impl(1).unwrap();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].text, "rotated");
        // Display space is top-down and the page is rotated 90 degrees, so
        // the unrotated origin (10, 10) stays near the top-left and the text
        // axis becomes top-to-bottom.
        assert!((lines[0].origin_x - 10.0).abs() < 0.5, "{lines:?}");
        assert!((lines[0].origin_y - 10.0).abs() < 0.5, "{lines:?}");
        assert_eq!(lines[0].orientation, -90);
    }

    #[test]
    fn text_layer_splits_table_cells_per_run() {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let font_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let resources_id = document.add_object(dictionary! {
            "Font" => dictionary! { "F1" => font_id },
        });
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf 10 10 Td (A) Tj 300 0 Td (B) Tj ET".to_vec(),
        ));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Resources" => resources_id,
            "Contents" => content_id,
        });
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();

        let handle = TorcularDocument::open(&bytes).unwrap();
        let lines = handle.page_text_lines_impl(1).unwrap();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0].text.trim(), "A");
        assert_eq!(lines[1].text, "B");
    }

    #[test]
    fn invisible_ocr_text_is_selectable() {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let font_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let resources_id = document.add_object(dictionary! {
            "Font" => dictionary! { "F1" => font_id },
        });
        // Render mode 3 is how scanned PDFs carry an invisible OCR layer.
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf 3 Tr 10 10 Td (OCR layer) Tj ET".to_vec(),
        ));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Resources" => resources_id,
            "Contents" => content_id,
        });
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();

        let handle = TorcularDocument::open(&bytes).unwrap();
        let lines = handle.page_text_lines_impl(1).unwrap();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].text, "OCR layer");
    }

    #[test]
    fn page_size_matches_the_rendered_pixmap() {
        let document = TorcularDocument::open(&sample_pdf()).unwrap();
        let size = document.page_size_impl(1, 72.0).unwrap();
        assert_eq!(size, [612, 792]);
    }

    #[test]
    fn tiles_reassemble_the_full_raster() {
        let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
        let tile = 128u32;
        let [cols, rows] = document.tile_grid_impl(1, 72.0, tile).unwrap();
        let [width, height] = document.page_size_impl(1, 72.0).unwrap();
        let mut stitched = vec![0u8; width as usize * height as usize * 4];
        for ty in 0..rows {
            for tx in 0..cols {
                let tile_bytes = document.render_tile_impl(1, 72.0, tx, ty, tile).unwrap();
                let tw = (width - tx * tile).min(tile) as usize;
                let th = (height - ty * tile).min(tile) as usize;
                assert_eq!(tile_bytes.len(), tw * th * 4);
                for row in 0..th {
                    let dst = (ty as usize * tile as usize + row) * width as usize * 4
                        + tx as usize * tile as usize * 4;
                    let src = row * tw * 4;
                    stitched[dst..dst + tw * 4].copy_from_slice(&tile_bytes[src..src + tw * 4]);
                }
            }
        }
        // The stitched tiles must equal a straight full-page raster.
        let mut full = TorcularDocument::open(&sample_pdf()).unwrap();
        let info = full.page_info(1).unwrap().clone();
        let display_list = full.page_display_list(&info).unwrap();
        let viewport = Viewport::from_page_box(&info.page_box, 72.0);
        let pixmap = render(&display_list, &viewport).unwrap();
        assert_eq!(stitched, straight_alpha(pixmap.data()));
    }

    #[test]
    fn cache_reuses_one_raster_and_invalidate_bumps_the_version() {
        let mut document = TorcularDocument::open(&two_page_pdf()).unwrap();
        assert_eq!(document.page_version_impl(1).unwrap(), 0);
        document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
        let renders_after_first = document.render_count();
        assert_eq!(renders_after_first, 1);
        document.render_tile_impl(1, 72.0, 1, 0, 256).unwrap();
        assert_eq!(document.render_count(), renders_after_first);

        // A different dpi is a cache miss; a different page evicts.
        document.render_tile_impl(1, 144.0, 0, 0, 256).unwrap();
        assert_eq!(document.render_count(), renders_after_first + 1);
        document.render_tile_impl(2, 144.0, 0, 0, 256).unwrap();
        assert_eq!(document.render_count(), renders_after_first + 2);

        // Damage: invalidate bumps only that page's version and forces a
        // re-render.
        let before = document.page_version_impl(1).unwrap();
        let other = document.page_version_impl(2).unwrap();
        document.invalidate_impl(1).unwrap();
        assert_eq!(document.page_version_impl(1).unwrap(), before + 1);
        assert_eq!(document.page_version_impl(2).unwrap(), other);
        document.render_tile_impl(1, 144.0, 0, 0, 256).unwrap();
        assert_eq!(document.render_count(), renders_after_first + 3);
    }

    #[test]
    fn out_of_range_tiles_and_pages_are_errors_not_panics() {
        let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
        assert!(document.render_tile_impl(9, 72.0, 0, 0, 256).is_err());
        assert!(document.render_tile_impl(1, 72.0, 99, 0, 256).is_err());
        assert!(document.render_tile_impl(1, 72.0, 0, 0, 0).is_err());
        assert!(document.render_tile_impl(1, -1.0, 0, 0, 256).is_err());
        assert!(document.tile_grid_impl(1, 72.0, 0).is_err());
    }

    #[test]
    fn straight_alpha_recovers_partial_alpha_colours() {
        // Premultiplied channels satisfy c <= a, so with a = 51 the straight
        // colour is c * 255 / 51.
        let premultiplied = [51u8, 34, 17, 51];
        let straight = straight_alpha(&premultiplied);
        assert_eq!(straight[3], 51);
        assert_eq!(straight[0], 255);
        assert_eq!(straight[1], (34 * 255 / 51) as u8);
        assert_eq!(straight[2], (17 * 255 / 51) as u8);
        // Opaque and fully transparent pixels stay untouched.
        let edges = [10u8, 20, 30, 255, 0, 0, 0, 0];
        assert_eq!(straight_alpha(&edges), edges.to_vec());
    }
}
