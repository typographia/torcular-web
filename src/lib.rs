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

use std::collections::HashSet;
use std::sync::Arc;

use wasm_bindgen::prelude::*;
use wasm_bindgen::Clamped;

use torcular_content::forms::FormField;
use torcular_content::structure::{document_structure, StructureElement, StructureKid};
use torcular_content::{
    build_submit_request, document_annotations, document_attachments, document_form_fields,
    document_info, document_links, document_metadata, document_outlines, document_page_labels,
    FontSearch, HostFont, Interpreter, LinkTarget, OutlineItem, PageInfo,
};
use torcular_js as js;
use std::time::{Duration, Instant};
use torcular_render::{
    render, render_tile, with_render_deadline, DisplayList, Viewport,
};
use torcular_syntax::{
    lopdf::{Document, LoadOptions, Object as LopdfObject, Reader},
    PdfFile, DEFAULT_MAX_DECOMPRESSED_SIZE,
};
use torcular_write::annotation::{
    create_free_text_annotation, create_highlight_annotation, create_ink_annotation,
    FreeTextAnnotation, HighlightAnnotation, InkAnnotation,
};
use torcular_write::annot_model::{create_annotation, AnnotSubtype, NewAnnotation};
use torcular_write::formfill::{write_with_filled_form, FieldValue};
use torcular_write::metadata::InfoEdits;
use torcular_write::sign::{sign as sign_document, SignOptions, SigningKey};
use torcular_write::redact::{RedactionPlan, RedactionRegion, RedactionReport};

pub mod range_plan;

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

fn parse_js_numbers(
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

fn parse_number_array(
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
fn object_string_pairs(object: &js_sys::Object) -> Vec<(String, String)> {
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
fn info_edits_from_pairs(pairs: &[(String, String)]) -> InfoEdits {
    let mut edits = InfoEdits::default();
    for (key, value) in pairs {
        match key.as_str() {
            "title" => edits.title = Some(value.clone()),
            "author" => edits.author = Some(value.clone()),
            "subject" => edits.subject = Some(value.clone()),
            "keywords" => edits.keywords = Some(value.clone()),
            "creator" => edits.creator = Some(value.clone()),
            "producer" => edits.producer = Some(value.clone()),
            "creationDate" => edits.creation_date = Some(value.clone()),
            "modDate" | "modificationDate" => edits.modification_date = Some(value.clone()),
            _ => {}
        }
    }
    edits
}

/// `[page, left, bottom, right, top]` rows in PDF user space.
fn region_rows(rows: &[[f64; 5]]) -> Vec<RedactionRegion> {
    rows.iter()
        .map(|row| RedactionRegion {
            page: row[0].max(1.0) as u32,
            rect: [row[1], row[2], row[3], row[4]],
        })
        .collect()
}

fn parse_region_rows(regions: &js_sys::Array) -> Result<Vec<[f64; 5]>, JsValue> {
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

fn redaction_report_js(report: &RedactionReport) -> JsValue {
    let object = js_sys::Object::new();
    set_property(&object, "pagesTouched", &JsValue::from_f64(report.pages_touched as f64));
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
        "objectsRemoved",
        &JsValue::from_f64(report.objects_removed as f64),
    );
    set_property(
        &object,
        "savedIncrementally",
        &JsValue::from_bool(report.saved_incrementally),
    );
    object.into()
}
fn a11y_node_js(node: &torcular_content::a11y::A11yNode) -> JsValue {
    let object = js_sys::Object::new();
    set_property(&object, "role", &JsValue::from_str(&node.role));
    set_optional_string(&object, "alt", node.alt.as_deref());
    set_optional_string(&object, "actualText", node.actual_text.as_deref());
    set_optional_string(&object, "title", node.title.as_deref());
    set_optional_string(&object, "lang", node.lang.as_deref());
    set_property(
        &object,
        "page",
        &node.page.map_or(JsValue::NULL, |page| JsValue::from_f64(f64::from(page))),
    );
    set_property(
        &object,
        "mcid",
        &node.mcid.map_or(JsValue::NULL, |mcid| JsValue::from_f64(f64::from(mcid))),
    );
    let kids = js_sys::Array::new();
    for kid in &node.kids {
        kids.push(&a11y_node_js(kid));
    }
    set_property(&object, "kids", &kids);
    object.into()
}
fn parse_quads(rects: &js_sys::Array, context: &str) -> Result<Vec<[f64; 4]>, JsValue> {
    let mut quads = Vec::with_capacity(rects.length() as usize);
    for index in 0..rects.length() {
        let values = parse_number_array(&rects.get(index), 4, &format!("{context}[{index}]"))?;
        quads.push([values[0], values[1], values[2], values[3]]);
    }
    Ok(quads)
}

fn parse_strokes(strokes: &js_sys::Array) -> Result<Vec<Vec<(f64, f64)>>, JsValue> {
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

fn parse_color(color: &js_sys::Array) -> Result<[f64; 3], JsValue> {
    let values = parse_js_numbers(color, 3, "color")?;
    Ok([values[0], values[1], values[2]])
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
    /// Character ranges and display-space boxes for exact search highlights.
    /// Empty for reordered (RTL) or otherwise unmappable text.
    glyphs: Vec<LineGlyph>,
    /// Layout-line identity: the runs of one layout line share it even when
    /// the selectable layer splits them into separate spans.
    line_id: usize,
    /// Full layout-line text.  A query may span runs; searching this text and
    /// mapping through `run_start` finds cross-run matches.
    line_text: String,
    /// Char offset of this span's text inside `line_text`, when the mapping
    /// is exact.
    run_start: Option<usize>,
}

#[derive(Clone, Debug)]
struct SearchHit {
    page: u32,
    text: String,
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    match_start: f64,
    match_length: f64,
    char_indices: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct LineGlyph {
    /// Character offsets into `TextLine::text`.
    start: usize,
    end: usize,
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

/// Char offset of each run text inside the layout-line text, found by a
/// sequential scan.  `None` breaks the mapping and the search falls back to
/// proportional placement for that run.
fn run_char_offsets(line_text: &str, run_texts: &[&str]) -> Vec<Option<usize>> {
    let mut search_from = 0usize;
    let mut offsets = Vec::with_capacity(run_texts.len());
    for run in run_texts {
        if run.is_empty() {
            offsets.push(None);
            continue;
        }
        match line_text[search_from..].find(run) {
            Some(position) => {
                let absolute = search_from + position;
                offsets.push(Some(line_text[..absolute].chars().count()));
                search_from = absolute + run.len();
            }
            None => offsets.push(None),
        }
    }
    offsets
}

/// Quantise a display-space rectangle (top-down points) into the micro-point
/// `Rect` the shared search engine uses.  The adapter converts back.
fn rect_to_micro(left: f64, top: f64, width: f64, height: f64) -> torcular_layout::Rect {
    let micro = |value: f64| (value * 1_000_000.0).round() as i64;
    torcular_layout::Rect::new(
        micro(left),
        micro(top),
        micro(left + width),
        micro(top + height),
    )
}

fn set_property(object: &js_sys::Object, key: &str, value: &JsValue) {
    let _ = js_sys::Reflect::set(object, &JsValue::from_str(key), value);
}

/// The parsed display list of one page, reused by every tile/zoom render.
struct DisplayCache {
    page: u32,
    display: Arc<DisplayList>,
    bytes: usize,
}

/// How many page display lists stay parsed.  A viewer scrolls across a few
/// pages at a time; keeping a handful avoids re-interpreting on every page
/// turn without letting a 1000-page document pin memory.
const DISPLAY_CACHE_PAGES: usize = 4;

/// Byte budget for the parsed page display lists.  `DISPLAY_CACHE_PAGES`
/// alone lets four image-heavy pages pin hundreds of megabytes; this keeps
/// the cache at a bounded working set even when individual pages are large.
const DISPLAY_CACHE_BUDGET: usize = 48 * 1024 * 1024;

/// A full-page raster kept for pages small enough to afford one.  Large
/// pages (high dpi, poster sizes) bypass it and rasterise tile by tile, so
/// the working set stays bounded.
struct RasterCache {
    page: u32,
    dpi: f32,
    rgba: Vec<u8>,
}

/// Upper bound for a cached full-page raster (RGBA bytes).  Above it the
/// tile path is used even though it re-walks the display list per tile.
const FULL_RASTER_BUDGET: usize = 48 * 1024 * 1024;

/// A cached page's extracted text lines (search index / text layer source).
/// Unlike the display list this is cheap to rebuild but expensive to parse
/// on a range reader, so caching it avoids repeated object-fetches when the
/// viewer re-queries text (search, zoom, selection rebuild).
struct TextCacheEntry {
    page: u32,
    lines: Vec<TextLine>,
    bytes: usize,
}

/// LRU text-line cache, bounded by page count and bytes.  JS controls
/// eviction via `clearCache("text")` and `forgetPage` (which clears the
/// entry together with the display/raster caches).
struct TextCache {
    entries: Vec<TextCacheEntry>,
    bytes: usize,
    max_pages: usize,
    max_bytes: usize,
}

/// How many pages of extracted text stay cached (search, text layer).
const TEXT_CACHE_PAGES: usize = 8;
const TEXT_CACHE_BUDGET: usize = 8 * 1024 * 1024;

impl TextCache {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            bytes: 0,
            max_pages: TEXT_CACHE_PAGES,
            max_bytes: TEXT_CACHE_BUDGET,
        }
    }

    fn get(&mut self, page: u32) -> Option<Vec<TextLine>> {
        let position = self.entries.iter().position(|entry| entry.page == page)?;
        let entry = self.entries.remove(position);
        self.entries.push(entry);
        self.entries.last().map(|entry| entry.lines.clone())
    }

    fn put(&mut self, page: u32, lines: Vec<TextLine>) {
        let bytes = Self::estimated_bytes(&lines);
        self.forget(page);
        while !self.entries.is_empty()
            && (self.entries.len() >= self.max_pages
                || self.bytes.saturating_add(bytes) > self.max_bytes)
        {
            let removed = self.entries.remove(0);
            self.bytes = self.bytes.saturating_sub(removed.bytes);
        }
        self.entries.push(TextCacheEntry { page, lines, bytes });
        self.bytes += bytes;
    }

    fn forget(&mut self, page: u32) {
        if let Some(position) = self.entries.iter().position(|entry| entry.page == page) {
            let removed = self.entries.remove(position);
            self.bytes = self.bytes.saturating_sub(removed.bytes);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    fn estimated_bytes(lines: &[TextLine]) -> usize {
        std::mem::size_of::<Vec<TextLine>>()
            + lines
                .iter()
                .map(|line| {
                    std::mem::size_of::<TextLine>()
                        + line.text.capacity()
                        + line.line_text.capacity()
                        + line.glyphs.capacity() * std::mem::size_of::<LineGlyph>()
                })
                .sum::<usize>()
    }
}

/// Largest tile (per side) `render_tile` will allocate.  A caller-controlled
/// tile size must not be able to request a multi-gigabyte pixmap.
const MAX_TILE: u32 = 4096;

/// A browser callback `(offset, length) -> Uint8Array` used as the engine's
/// random-access source.  The callback is synchronous by design: the parser
/// asks for bytes in the middle of a parse, so a worker hands it sync-XHR or
/// FileReaderSync results.
#[cfg(target_arch = "wasm32")]
struct JsRangeSource {
    length: usize,
    read: js_sys::Function,
}

#[cfg(target_arch = "wasm32")]
impl std::fmt::Debug for JsRangeSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("JsRangeSource")
            .field("length", &self.length)
            .finish_non_exhaustive()
    }
}

#[cfg(target_arch = "wasm32")]
fn js_value_message(value: &JsValue) -> String {
    value
        .as_string()
        .or_else(|| {
            js_sys::Reflect::get(value, &JsValue::from_str("message"))
                .ok()
                .and_then(|message| message.as_string())
        })
        .unwrap_or_else(|| format!("{value:?}"))
}

#[cfg(target_arch = "wasm32")]
impl torcular_syntax::lopdf::RangeSource for JsRangeSource {
    fn len(&self) -> usize {
        self.length
    }

    fn read(&self, offset: usize, length: usize) -> Result<Vec<u8>, String> {
        let result = self
            .read
            .call2(
                &JsValue::NULL,
                &JsValue::from_f64(offset as f64),
                &JsValue::from_f64(length as f64),
            )
            .map_err(|error| js_value_message(&error))?;
        if let Some(bytes) = result.dyn_ref::<js_sys::Uint8Array>() {
            return Ok(bytes.to_vec());
        }
        if let Some(buffer) = result.dyn_ref::<js_sys::ArrayBuffer>() {
            return Ok(js_sys::Uint8Array::new(buffer).to_vec());
        }
        Err(format!(
            "range callback returned {}; expected a Uint8Array",
            result.js_typeof().as_string().unwrap_or_default()
        ))
    }
}

/// A lazily loaded document: the catalog, page tree and page dictionaries
/// live in `TorcularDocument::document`; every other object is fetched from
/// this reader when a page or metadata call needs it.
struct LazyReader {
    reader: std::cell::RefCell<Reader<'static>>,
}

impl LazyReader {
    /// Builds the closure but never fetches the page dictionaries in
    /// `skip_pages`.  A catalog accessor only needs page object *ids* (to map
    /// a destination), and following a page dictionary would pull in its
    /// content stream, fonts and images - the whole document for an outline.
    fn closure_with_pages(
        &self,
        shell: &Document,
        seeds: &[torcular_syntax::ObjectId],
        skip: &[&[u8]],
        skip_pages: &HashSet<torcular_syntax::ObjectId>,
    ) -> Result<Document, String> {
        let mut document = shell.clone();
        let mut queue: Vec<torcular_syntax::ObjectId> = seeds.to_vec();
        let mut visited: HashSet<torcular_syntax::ObjectId> = HashSet::new();
        while let Some(id) = queue.pop() {
            if skip_pages.contains(&id) {
                continue;
            }
            if !visited.insert(id) || visited.len() > 100_000 {
                continue;
            }
            if !document.objects.contains_key(&id) {
                let resolved = self.reader.borrow_mut().get_object(id, &mut HashSet::new());
                match resolved {
                    Ok(object) => {
                        if !document.objects.contains_key(&id) {
                            document.objects.insert(id, object);
                        }
                    }
                    // Eager loading also skips malformed objects; the page
                    // still renders with whatever resolved.
                    Err(_) => continue,
                }
            }
            let Some(object) = document.objects.get(&id) else {
                continue;
            };
            collect_refs(object, skip, &mut queue);
        }
        Ok(document)
    }

    /// One page plus everything it references.  Every other page object is
    /// excluded by id, so following /Parent or /Kids cannot pull in siblings.
    /// Skipping dictionary keys named `P` would also drop a resource whose
    /// name is `P` (a tiling pattern is commonly named that way).
    fn page_document(&self, shell: &Document, page: &PageInfo) -> Result<Document, String> {
        let skip_pages: HashSet<_> = shell
            .get_pages()
            .values()
            .copied()
            .filter(|id| *id != page.object_id)
            .collect();
        self.closure_with_pages(shell, &[page.object_id], &[], &skip_pages)
    }

    fn catalog_document(
        &self,
        shell: &Document,
        key: &[u8],
        skip: &[&[u8]],
    ) -> Result<Document, String> {
        let root = shell
            .trailer
            .get(b"Root")
            .and_then(LopdfObject::as_reference)
            .map_err(|error| error.to_string())?;
        // Start from the already-loaded catalog and follow only the requested
        // key.  Walking the catalog itself would collect /Pages, /Outlines,
        // /Names and every other indirect entry, turning a metadata query into
        // a whole-document fetch on a ranged reader.
        let document = shell.clone();
        let Some(LopdfObject::Dictionary(catalog)) = document.objects.get(&root) else {
            return Ok(document);
        };
        // A catalog entry may be an indirect object or written in place; an
        // in-place one stays in the shell dictionary, but the references it
        // contains still have to be fetched.
        fn add_seed(value: &LopdfObject, seeds: &mut Vec<torcular_syntax::ObjectId>) {
            match value {
                LopdfObject::Reference(id) => seeds.push(*id),
                LopdfObject::Array(_) | LopdfObject::Dictionary(_) => {
                    collect_refs(value, &[], seeds);
                }
                _ => {}
            }
        }
        let mut seeds = Vec::new();
        if let Ok(value) = catalog.get(key) {
            add_seed(value, &mut seeds);
        }
        // Outlines may name destinations through the catalog's old-style
        // /Dests dictionary or the /Names /Dests name tree.
        if key == b"Outlines" {
            for extra in [b"Dests".as_slice(), b"Names"] {
                if let Ok(value) = catalog.get(extra) {
                    add_seed(value, &mut seeds);
                }
            }
        }
        if seeds.is_empty() {
            return Ok(document);
        }
        let skip_pages: HashSet<_> = document.get_pages().values().copied().collect();
        self.closure_with_pages(&document, &seeds, skip, &skip_pages)
    }
}

fn collect_dict_refs(
    dict: &torcular_syntax::lopdf::Dictionary,
    skip: &[&[u8]],
    out: &mut Vec<torcular_syntax::ObjectId>,
) {
    // /Parent and /Kids are structural only on page-tree nodes.  Matching
    // those names everywhere would also drop a resource whose name happens to
    // be "P" (resource names are arbitrary).
    let page_tree_node = dict
        .get(b"Type")
        .and_then(LopdfObject::as_name)
        .map(|name| name == b"Page" || name == b"Pages")
        .unwrap_or(false);
    for (key, value) in dict.iter() {
        let name = key.as_slice();
        if skip.contains(&name) {
            continue;
        }
        if page_tree_node && (name == b"Parent" || name == b"Kids") {
            continue;
        }
        collect_refs(value, skip, out);
    }
}

/// Collects indirect references from one object, skipping dictionary keys in
/// `skip` (structural links that would pull in the whole document).
fn collect_refs(object: &LopdfObject, skip: &[&[u8]], out: &mut Vec<torcular_syntax::ObjectId>) {
    match object {
        LopdfObject::Reference(id) => out.push(*id),
        LopdfObject::Array(array) => {
            for value in array {
                collect_refs(value, skip, out);
            }
        }
        LopdfObject::Dictionary(dict) => {
            collect_dict_refs(dict, skip, out);
        }
        LopdfObject::Stream(stream) => {
            collect_dict_refs(&stream.dict, skip, out);
        }
        _ => {}
    }
}

/// A parsed document held across calls so workers can render tiles without
/// re-parsing the file and without re-rasterising an unchanged page.
#[wasm_bindgen]
pub struct TorcularDocument {
    document: Document,
    /// Original bytes, kept only by `open_for_editing` (form fill/save needs
    /// the source revision for an incremental update).
    source: Option<PdfFile>,
    pages: Vec<PageInfo>,
    /// Parsed pages, least-recently-used first.
    cache: Vec<DisplayCache>,
    /// JS-configurable display cache limits (defaults: 4 pages, 48 MB).
    display_max_pages: usize,
    display_max_bytes: usize,
    raster: Option<RasterCache>,
    /// Bundled faces plus embedder-supplied fonts (wasm has no filesystem).
    fonts: FontSearch,
    /// Present for `open_lazy`; on-demand object resolver.
    lazy: Option<LazyReader>,
    /// Per-page damage counters; bumped on fill and by `invalidate`.
    versions: Vec<u32>,
    /// Number of page display lists built (not tile blits).
    renders: u32,
    /// Cached page text lines (search index); JS evicts via `forgetPage`
    /// and `clearCache("text")`.
    text_cache: std::cell::RefCell<TextCache>,
    /// Host-supplied JavaScript realm.  When absent, the `js-qjs` build
    /// feature may provide an in-wasm engine; otherwise scripts are reported
    /// as unavailable and stored field values are kept.
    js_provider: Option<HostJsProvider>,
    #[cfg(feature = "js-qjs")]
    qjs: Option<js::qjs::QjsProvider>,
}

fn set_optional_string(object: &js_sys::Object, key: &str, value: Option<&str>) {
    match value {
        Some(value) => set_property(object, key, &JsValue::from_str(value)),
        None => set_property(object, key, &JsValue::NULL),
    }
}

fn outline_item_to_js(item: &OutlineItem) -> JsValue {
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

fn link_target_to_js(target: &LinkTarget) -> JsValue {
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

fn display_point(info: &PageInfo, x: i64, y: i64) -> (f64, f64) {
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

fn structure_page_number(page: Option<torcular_syntax::ObjectId>, pages: &[PageInfo]) -> JsValue {
    page.and_then(|id| pages.iter().find(|info| info.object_id == id))
        .map_or(JsValue::NULL, |info| {
            JsValue::from_f64(f64::from(info.index))
        })
}

fn structure_element_to_js(element: &StructureElement, pages: &[PageInfo]) -> JsValue {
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

fn structure_kid_to_js(kid: &StructureKid, pages: &[PageInfo]) -> JsValue {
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
fn display_to_user_point(info: &PageInfo, left: f64, top: f64) -> (f64, f64) {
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
fn user_rect(info: &PageInfo, left: f64, top: f64, width: f64, height: f64) -> [f64; 4] {
    let (x0, y0) = display_to_user_point(info, left, top);
    let (x1, y1) = display_to_user_point(info, left + width, top + height);
    [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
}

/// Maps a PDF user-space rectangle to display space in points
/// (top-left origin, page `/Rotate` applied): `(left, top, width, height)`.
fn display_rect(info: &PageInfo, rect: torcular_layout::Rect) -> (f64, f64, f64, f64) {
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
fn user_bounds(rects: &[[f32; 4]]) -> [f32; 4] {
    let mut bounds = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for rect in rects {
        bounds[0] = bounds[0].min(rect[0]);
        bounds[1] = bounds[1].min(rect[1]);
        bounds[2] = bounds[2].max(rect[2]);
        bounds[3] = bounds[3].max(rect[3]);
    }
    bounds
}
fn highlight_user_rects(info: &PageInfo, rects: &[[f64; 4]]) -> Result<Vec<[f32; 4]>, String> {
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
fn free_text_user_rect(info: &PageInfo, rect: [f64; 4]) -> Result<[f32; 4], String> {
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
fn ink_geometry(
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
pub fn verify_signatures(bytes: &[u8]) -> Result<js_sys::Array, JsValue> {
    verify_signatures_with_policy(bytes, &torcular_content::NoTrust)
}

/// Like verify_signatures, with a host-provided pin list of signer SHA-256
/// fingerprints.  The browser policy is independent of the native CLI
/// --trust-sha256/trust-store configuration.
#[wasm_bindgen]
pub fn verify_signatures_with_trust(
    bytes: &[u8],
    fingerprints: js_sys::Array,
) -> Result<js_sys::Array, JsValue> {
    let mut pins = Vec::new();
    for value in fingerprints.iter() {
        if let Some(value) = value.as_string() {
            pins.push(value);
        }
    }
    verify_signatures_with_policy(
        bytes,
        &torcular_content::FingerprintTrust::new(pins),
    )
}

/// Verify with a host-supplied PEM root bundle (one or more CERTIFICATE
/// blocks).  The browser can pass its own trust anchors without sharing the
/// native CLI policy.
#[wasm_bindgen]
pub fn verify_signatures_with_trust_pem(
    bytes: &[u8],
    pem: &str,
) -> Result<js_sys::Array, JsValue> {
    let trust = torcular_content::ChainTrust::from_pem(pem).map_err(js_error)?;
    verify_signatures_with_policy(bytes, &trust)
}

fn verify_signatures_with_policy(
    bytes: &[u8],
    trust: &dyn torcular_content::SignatureTrustProvider,
) -> Result<js_sys::Array, JsValue> {
    let file = PdfFile::from_bytes(bytes.to_vec());
    let document = file.document().map_err(js_error)?;
    let signatures = torcular_content::document_signatures(&document);
    let array = js_sys::Array::new();
    for signature in signatures {
        let verification = signature.verify_with_trust(bytes, trust);
        let object = js_sys::Object::new();
        let range = js_sys::Array::new();
        for value in &signature.byte_range {
            range.push(&JsValue::from_f64(*value as f64));
        }
        set_property(&object, "name", &JsValue::from_str(&signature.name));
        set_property(&object, "signed", &JsValue::from_bool(signature.signed));
        set_property(
            &object,
            "coversDocument",
            &JsValue::from_bool(torcular_content::byte_range_covers_document(
                &signature.byte_range,
                bytes.len() as u64,
            )),
        );
        set_property(&object, "byteRange", &range);
        set_optional_string(&object, "subFilter", signature.sub_filter.as_deref());
        set_optional_string(&object, "filter", signature.filter.as_deref());
        set_optional_string(&object, "signerName", signature.signer_name.as_deref());
        set_optional_string(&object, "signingTime", signature.signing_time.as_deref());
        set_optional_string(&object, "reason", signature.reason.as_deref());
        set_optional_string(&object, "location", signature.location.as_deref());
        set_optional_string(&object, "contactInfo", signature.contact_info.as_deref());
        set_property(
            &object,
            "contentsLength",
            &JsValue::from_f64(signature.contents_len as f64),
        );
        set_property(&object, "verified", &JsValue::from_bool(verification.verified));
        set_property(&object, "status", &JsValue::from_str(&verification.status));
        set_optional_string(&object, "error", verification.error.as_deref());
        set_optional_string(
            &object,
            "signerSubject",
            verification.signer_subject.as_deref(),
        );
        set_optional_string(
            &object,
            "signerIssuer",
            verification.signer_issuer.as_deref(),
        );
        set_optional_string(
            &object,
            "digestAlgorithm",
            verification.digest_algorithm.as_deref(),
        );
        set_property(
            &object,
            "signedAttributes",
            &JsValue::from_bool(verification.signed_attributes),
        );
        set_property(
            &object,
            "trusted",
            &JsValue::from_bool(verification.certificate_trusted),
        );
        set_optional_string(&object, "trustError", verification.trust_error.as_deref());
        set_optional_string(&object, "signerSha256", verification.signer_sha256.as_deref());
        array.push(&object);
    }
    Ok(array)
}

/// Expands a 1-based page spec (`1-3,7`) preserving first-seen order.
fn parse_page_spec(value: &str) -> Result<Vec<u32>, String> {
    let mut pages = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for part in value.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err("empty range".to_string());
        }
        let (start, end) = match part.split_once('-') {
            Some((start, end)) => (
                start
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| format!("invalid page {start:?}"))?,
                end.trim()
                    .parse::<u32>()
                    .map_err(|_| format!("invalid page {end:?}"))?,
            ),
            None => {
                let page = part
                    .parse::<u32>()
                    .map_err(|_| format!("invalid page {part:?}"))?;
                (page, page)
            }
        };
        if start == 0 || end < start {
            return Err(format!("invalid range {part:?}"));
        }
        for page in start..=end {
            if seen.insert(page) {
                pages.push(page);
            }
        }
    }
    if pages.is_empty() {
        return Err("empty range".to_string());
    }
    Ok(pages)
}

fn save_document_bytes(mut document: Document) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    document
        .save_to(&mut bytes)
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

/// Annotation data in display space, before JS marshalling.
#[derive(Clone, Debug, PartialEq)]
struct AnnotationInfo {
    page: u32,
    subtype: String,
    rect: Option<(f64, f64, f64, f64)>,
    quad_points: Vec<(f64, f64)>,
    contents: Option<String>,
    author: Option<String>,
    name: Option<String>,
    uri: Option<String>,
    modification_date: Option<String>,
    flags: u32,
    color: Option<[f32; 3]>,
}

#[wasm_bindgen]
impl TorcularDocument {
    /// Parses the PDF once and keeps it for later tile renders.
    #[wasm_bindgen(constructor)]
    pub fn open(bytes: &[u8]) -> Result<TorcularDocument, JsValue> {
        let file = PdfFile::from_bytes(bytes.to_vec());
        let document = file.document().map_err(js_error)?;
        Self::from_document(document, None).map_err(js_error)
    }

    /// Like `open`, but keeps the original bytes so form values can be
    /// written back with `save_with_form_values`.  Costs one copy of the
    /// file in wasm memory; use plain `open` for read-only viewing.
    pub fn open_for_editing(bytes: &[u8]) -> Result<TorcularDocument, JsValue> {
        let file = PdfFile::from_bytes(bytes.to_vec());
        let document = file.document().map_err(js_error)?;
        Self::from_document(document, Some(file)).map_err(js_error)
    }

    /// Parses a password-protected PDF with the user or owner password.
    ///
    /// The loader tries an empty user password first, so unprotected files
    /// can also be opened through this entry point.  An encrypted file with a
    /// non-empty password returns a "password required" error from `open`.
    pub fn open_with_password(bytes: &[u8], password: &str) -> Result<TorcularDocument, JsValue> {
        let file = PdfFile::from_bytes(bytes.to_vec());
        let document = file
            .document_with_password(Some(password))
            .map_err(js_error)?;
        Self::from_document(document, None).map_err(js_error)
    }

    /// `open_for_editing` for a password-protected document.
    pub fn open_for_editing_with_password(
        bytes: &[u8],
        password: &str,
    ) -> Result<TorcularDocument, JsValue> {
        let file = PdfFile::from_bytes(bytes.to_vec());
        let document = file
            .document_with_password(Some(password))
            .map_err(js_error)?;
        Self::from_document(document, Some(file)).map_err(js_error)
    }

    /// Opens a document lazily: only the catalog, page tree and page
    /// dictionaries are parsed; page content, fonts, images and annotations
    /// are fetched from the held bytes when a page is rendered or queried.
    /// Encrypted documents fall back to the eager loader.
    pub fn open_lazy(bytes: &[u8]) -> Result<TorcularDocument, JsValue> {
        Self::open_lazy_owned(bytes.to_vec())
    }

    /// `open_lazy` for an owned buffer, avoiding one whole-file copy when the
    /// bytes come straight from `PdfLoader`.
    fn open_lazy_owned(bytes: Vec<u8>) -> Result<TorcularDocument, JsValue> {
        let options = LoadOptions {
            max_decompressed_size: Some(DEFAULT_MAX_DECOMPRESSED_SIZE),
            intern_dictionaries: true,
            ..LoadOptions::default()
        };
        let reader = Reader::owned_with_options(bytes, options)
            .read_shell()
            .map_err(js_error)?;
        Self::from_shell_reader(reader)
    }

    /// Opens a document through a synchronous random-access callback.  The
    /// callback receives `(offset, length)` and must return a `Uint8Array`
    /// (or `ArrayBuffer`) of exactly that many bytes.  Only the header, the
    /// cross-reference tail, the page tree and the objects a page needs are
    /// requested; the rest of the file is never fetched.
    ///
    /// This must run where synchronous reads are allowed (a worker using
    /// synchronous XMLHttpRequest, FileReaderSync or an in-memory range
    /// reader).  Encrypted documents are rejected because the shell loader
    /// cannot authenticate them; fall back to `open_lazy`/`open` there.
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(js_name = openRanged)]
    pub fn open_ranged(length: usize, read: js_sys::Function) -> Result<TorcularDocument, JsValue> {
        let options = LoadOptions {
            max_decompressed_size: Some(DEFAULT_MAX_DECOMPRESSED_SIZE),
            intern_dictionaries: true,
            ..LoadOptions::default()
        };
        let source = JsRangeSource { length, read };
        let reader = Reader::with_range_source(Box::new(source), options)
            .read_shell()
            .map_err(js_error)?;
        Self::from_shell_reader(reader)
    }

    /// Diagnostics for the bounded-memory viewer: the logical file size, the
    /// range cache's fetched bytes, the current parse window, display-list
    /// pages and the full-page raster bytes.  Returned as a plain object.
    #[wasm_bindgen(js_name = debugStats)]
    pub fn debug_stats(&self) -> JsValue {
        let (file_bytes, fetched_bytes, window_bytes) = if let Some(lazy) = &self.lazy {
            lazy.reader.borrow().range_stats()
        } else {
            (0, 0, 0)
        };
        let object = js_sys::Object::new();
        set_property(&object, "fileBytes", &JsValue::from_f64(file_bytes as f64));
        set_property(
            &object,
            "fetchedBytes",
            &JsValue::from_f64(fetched_bytes as f64),
        );
        set_property(
            &object,
            "windowBytes",
            &JsValue::from_f64(window_bytes as f64),
        );
        set_property(
            &object,
            "displayPages",
            &JsValue::from_f64(self.cache.len() as f64),
        );
        set_property(
            &object,
            "displayBytes",
            &JsValue::from_f64(self.cache.iter().map(|entry| entry.bytes).sum::<usize>() as f64),
        );
        set_property(
            &object,
            "imageCacheBytes",
            &JsValue::from_f64(torcular_render::image_cache_bytes() as f64),
        );
        let text_cache = self.text_cache.borrow();
        set_property(
            &object,
            "textPages",
            &JsValue::from_f64(text_cache.entries.len() as f64),
        );
        set_property(
            &object,
            "textBytes",
            &JsValue::from_f64(text_cache.bytes as f64),
        );
        set_property(
            &object,
            "displayMaxPages",
            &JsValue::from_f64(self.display_max_pages as f64),
        );
        set_property(
            &object,
            "displayMaxBytes",
            &JsValue::from_f64(self.display_max_bytes as f64),
        );
        set_property(
            &object,
            "textMaxPages",
            &JsValue::from_f64(text_cache.max_pages as f64),
        );
        set_property(
            &object,
            "textMaxBytes",
            &JsValue::from_f64(text_cache.max_bytes as f64),
        );
        set_property(
            &object,
            "imageCacheBudget",
            &JsValue::from_f64(torcular_render::image_cache_budget() as f64),
        );
        set_property(
            &object,
            "rasterBytes",
            &JsValue::from_f64(self.raster.as_ref().map_or(0, |raster| raster.rgba.len()) as f64),
        );
        object.into()
    }

    /// Current size of the wasm linear memory in bytes.  Every fetched chunk,
    /// display list and raster lives there, so this is the number to compare
    /// against a document's file size when checking that range loading is
    /// really sparse.
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(js_name = wasmMemoryBytes)]
    pub fn wasm_memory_bytes() -> usize {
        core::arch::wasm32::memory_size::<0>() * 65536
    }

    /// Drops decoded images whose display lists are gone.  The worker calls
    /// this after releasing pages so their pixels do not linger until the
    /// image-cache budget evicts them.
    #[wasm_bindgen(js_name = pruneImageCache)]
    pub fn prune_image_cache() {
        torcular_render::prune_image_cache();
    }

    /// Configures cache budgets from JS.  Pass any subset of
    /// `{displayPages, displayBytes, textPages, textBytes, imageBytes}`;
    /// omitted fields keep their current values.  The caller (worker or
    /// embedder) owns the policy — this only applies the numbers.
    #[wasm_bindgen(js_name = setCacheLimits)]
    pub fn set_cache_limits(&mut self, limits: JsValue) -> Result<(), JsValue> {
        self.set_cache_limits_impl(&limits).map_err(js_error)
    }

    fn set_cache_limits_impl(&mut self, limits: &JsValue) -> Result<(), String> {
        let get = |key: &str| -> Option<f64> {
            js_sys::Reflect::get(limits, &JsValue::from_str(key))
                .ok()
                .and_then(|value| value.as_f64())
        };
        if let Some(n) = get("displayPages") {
            self.display_max_pages = (n as usize).max(1);
        }
        if let Some(n) = get("displayBytes") {
            self.display_max_bytes = n as usize;
        }
        if let Some(n) = get("textPages") {
            self.text_cache.borrow_mut().max_pages = n as usize;
        }
        if let Some(n) = get("textBytes") {
            self.text_cache.borrow_mut().max_bytes = n as usize;
        }
        if let Some(n) = get("imageBytes") {
            torcular_render::set_image_cache_budget(n as usize);
        }
        Ok(())
    }

    /// Clears a named cache from JS.  Kind is one of `"display"`, `"raster"`,
    /// `"images"`, `"text"`, `"annotations"` or `"all"`.  The caller (worker
    /// or embedder) decides *when* to evict; this method decides *how*.
    #[wasm_bindgen(js_name = clearCache)]
    pub fn clear_cache(&mut self, kind: &str) -> Result<(), JsValue> {
        self.clear_cache_impl(kind).map_err(js_error)
    }

    fn clear_cache_impl(&mut self, kind: &str) -> Result<(), String> {
        match kind {
            "display" => self.cache.clear(),
            "raster" => self.raster = None,
            "images" => torcular_render::clear_image_cache(),
            "text" => self.text_cache.borrow_mut().clear(),
            "all" => {
                self.cache.clear();
                self.raster = None;
                torcular_render::clear_image_cache();
                self.text_cache.borrow_mut().clear();
            }
            other => {
                return Err(format!(
                    "unknown cache kind {other:?}; expected display/raster/images/text/all"
                ));
            }
        }
        Ok(())
    }

    fn from_shell_reader(reader: Reader<'static>) -> Result<TorcularDocument, JsValue> {
        let document = reader.document.clone();
        let info = document_info(&document).map_err(|error| js_error(error.to_string()))?;
        let count = info.pages.len();
        Ok(Self {
            document,
            source: None,
            pages: info.pages,
            cache: Vec::new(),
            display_max_pages: DISPLAY_CACHE_PAGES,
            display_max_bytes: DISPLAY_CACHE_BUDGET,
            raster: None,
            fonts: FontSearch::default(),
            lazy: Some(LazyReader {
                reader: std::cell::RefCell::new(reader),
            }),
            versions: vec![0; count],
            renders: 0,
            text_cache: std::cell::RefCell::new(TextCache::new()),
            js_provider: None,
            #[cfg(feature = "js-qjs")]
            qjs: None,
        })
    }

    /// Writes the document with the given `{name, value}` assignments, new
    /// widget appearances, and optionally flattens it.  `incremental`
    /// appends a revision instead of rewriting the whole file.  Requires
    /// `open_for_editing`/`open_for_editing_with_password`; returns the PDF
    /// bytes for download or storage.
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

    /// Serialises the same AcroForm field list `form_fields()` exposes as
    /// XFDF.  Fields without a value are omitted; read-only fields are kept.
    pub fn export_xfdf(&self) -> Result<String, JsValue> {
        Ok(torcular_write::xfdf::export(&self.collected_form_fields()))
    }

    /// Parses an XFDF field set, applies its values and returns the saved
    /// PDF bytes.  Unknown field names are ignored.  Malformed XML is a
    /// typed error.  Requires `open_for_editing`/`open_for_editing_with_password`,
    /// like `save_with_form_values`; the save is incremental.
    pub fn import_xfdf(&self, xml: &str) -> Result<Vec<u8>, JsValue> {
        self.import_xfdf_impl(xml).map_err(js_error)
    }

    /// Adds a `/Highlight` annotation.  `rects` is an array of flat
    /// `[left, top, width, height]` quads in display-space points (top-left
    /// origin, page `/Rotate` applied); `contents` is optional note text.
    /// Returns the saved PDF bytes (incremental when asked and possible).
    /// Requires `open_for_editing`/`open_for_editing_with_password`, like
    /// `save_with_form_values`; the handle itself is unchanged.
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

    /// Updates `/Info` and, when `sync_xmp` is set, regenerates the XMP packet
    /// so the two never disagree.  `edits` accepts any subset of `title`,
    /// `author`, `subject`, `keywords`, `creator`, `producer`, `creationDate`,
    /// `modDate`; unknown keys are ignored.  Returns the saved PDF bytes
    /// (incremental when asked and possible).  Requires editing mode, like
    /// `save_with_form_values`.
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
    /// from the content stream, not hidden.
    pub fn apply_redactions(
        &self,
        regions: js_sys::Array,
        from_annotations: bool,
        incremental: bool,
    ) -> Result<js_sys::Object, JsValue> {
        let rows = parse_region_rows(&regions)?;
        let (bytes, report) = self
            .apply_redactions_impl(&rows, from_annotations, incremental)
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

    fn set_metadata_impl(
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

    fn apply_redactions_impl(
        &self,
        rows: &[[f64; 5]],
        from_annotations: bool,
        incremental: bool,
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
            torcular_write::redact::apply_redactions(&source.bytes, &plan)
                .map_err(|error| error.to_string())
        })
    }
    /// Adds any standard markup/geometry annotation by name: `highlight`,
    /// `underline`, `strikeout`, `squiggly`, `square`, `circle`, `line`,
    /// `polygon`, `polyline` (case-insensitive).  `rects` are display-space
    /// `[left, top, width, height]` quads (the same space `annotations()`
    /// reports); markup subtypes turn them into `/QuadPoints`, the rest use
    /// their bounding box.  Returns the saved PDF bytes.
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
        let subtype: AnnotSubtype = subtype.parse().map_err(|_| {
            js_error(format!("unknown annotation subtype {subtype:?}"))
        })?;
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

    fn add_markup_impl(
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
    /// The canonical content manifest: file hash, per-page content hashes and
    /// the root hash over them.  Requires the document bytes (an editing open
    /// or a lazy shell).
    pub fn manifest(&self) -> Result<js_sys::Object, JsValue> {
        let manifest = self.manifest_impl().map_err(js_error)?;
        let object = js_sys::Object::new();
        set_property(&object, "fileSha256", &JsValue::from_str(&manifest.file_sha256));
        set_property(&object, "rootSha256", &JsValue::from_str(&manifest.root_sha256));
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
        set_property(
            &object,
            "figuresWithoutAlt",
            &JsValue::from_f64(report.figures_without_alt as f64),
        );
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
    pub fn sign(
        &self,
        key_pem: &str,
        cert_pem: &str,
        reason: Option<String>,
        location: Option<String>,
        field: Option<String>,
    ) -> Result<Vec<u8>, JsValue> {
        let key = SigningKey::from_pkcs8_pem(key_pem).map_err(js_error)?;
        let options = SignOptions {
            reason,
            location,
            contact: None,
            field,
            rect: None,
            name: None,
            cert_pem: Some(cert_pem.to_string()),
        };
        self.with_editable_source(|source| {
            sign_document(&source.bytes, &key, &options).map_err(|error| error.to_string())
        })
        .map_err(js_error)
    }

    fn manifest_impl(&self) -> Result<torcular_content::manifest::Manifest, String> {
        let bytes = self.source_bytes()?;
        Ok(torcular_content::manifest::document_manifest(
            &self.document,
            &bytes,
        ))
    }

    /// The bytes the document was opened with, when they were retained.
    fn source_bytes(&self) -> Result<Vec<u8>, String> {
        if let Some(source) = &self.source {
            return Ok(source.bytes.clone());
        }
        if let Some(lazy) = &self.lazy {
            return Ok(lazy.reader.borrow().buffer.to_vec());
        }
        Err("document was opened read-only without its bytes".to_string())
    }
    fn import_xfdf_impl(&self, xml: &str) -> Result<Vec<u8>, String> {
        let parsed = torcular_write::xfdf::parse(xml)
            .map_err(|error| format!("XFDF parse error: {error}"))?;
        let known: HashSet<String> = self
            .collected_form_fields()
            .into_iter()
            .map(|field| field.name)
            .collect();
        // Unknown field names are ignored rather than failing the import.
        let assignments: Vec<FieldValue> = parsed
            .into_iter()
            .filter(|value| known.contains(&value.name))
            .collect();
        self.save_with_values_impl(&assignments, false, true)
    }

    /// One field-collection pass shared by `form_fields()` and XFDF export so
    /// the JS view and the XML cannot drift.
    fn collected_form_fields(&self) -> Vec<FormField> {
        let lazy_document = self.lazy.as_ref().and_then(|lazy| {
            lazy.catalog_document(&self.document, b"AcroForm", &[b"P"])
                .ok()
        });
        let document = lazy_document.as_ref().unwrap_or(&self.document);
        document_form_fields(document)
    }

    /// Runs `edit` with the full source `PdfFile` a writer needs, rejecting
    /// sparse range loads and read-only handles with the same errors as
    /// `save_with_form_values`.
    fn with_editable_source<T>(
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

    fn save_with_values_impl(
        &self,
        values: &[FieldValue],
        flatten: bool,
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        self.with_editable_source(|source| {
            write_with_filled_form(source, values, flatten, incremental)
                .map_err(|error| error.to_string())
        })
    }

    /// Shared "edit the document and save" path for annotation authoring: the
    /// writer clones the base, applies `edit`, and saves through its
    /// transaction (incremental when requested and possible, else full).
    fn save_with_annotation_edit(
        &self,
        incremental: bool,
        edit: impl FnOnce(&mut Document) -> Result<(), String>,
    ) -> Result<Vec<u8>, String> {
        self.with_editable_source(|source| {
            torcular_write::annotation::write_with_edit(source, incremental, edit)
                .map_err(|error| error.to_string())
        })
    }

    fn add_highlight_impl(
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

    fn add_ink_impl(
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

    fn add_free_text_impl(
        &self,
        page: u32,
        rect: [f64; 4],
        text: &str,
        font_size: f64,
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        if !font_size.is_finite() || font_size <= 0.0 {
            return Err("font size must be a positive finite number".to_string());
        }
        self.save_with_annotation_edit(incremental, |document| {
            let info = self.page_info(page)?;
            let user = free_text_user_rect(info, rect)?;
            let spec = FreeTextAnnotation {
                page,
                rect: user,
                text: text.to_string(),
                font_size: font_size as f32,
                ..FreeTextAnnotation::default()
            };
            create_free_text_annotation(document, &spec).map(|_| ())
        })
    }

    /// Returns a full document for a structural page edit.  Lazy documents
    /// are materialised from their held bytes; a sparse range load cannot be
    /// saved and is rejected, like `save_with_form_values`.
    fn structural_document(&self) -> Result<Document, String> {
        if let Some(lazy) = &self.lazy {
            if lazy.reader.borrow().is_sparse() {
                return Err(
                    "document was opened through a range source; reopen it with the full bytes to edit pages"
                        .to_string(),
                );
            }
            let file = PdfFile::from_bytes(lazy.reader.borrow().buffer.to_vec());
            return file.document().map_err(|error| error.to_string());
        }
        Ok(self.document.clone())
    }

    /// Extracts the pages in `spec` (`1-3,7`) into a new PDF and returns its
    /// bytes.
    #[wasm_bindgen(js_name = extractPages)]
    pub fn extract_pages(&self, spec: &str) -> Result<Vec<u8>, JsValue> {
        let pages = parse_page_spec(spec).map_err(js_error)?;
        let document = self.structural_document().map_err(js_error)?;
        torcular_write::pages::extract_pages(&document, &pages)
            .map_err(|error| js_error(error.to_string()))
    }

    /// Merges `other` after this document into a new PDF and returns its
    /// bytes.  The other document is parsed with an empty password.
    #[wasm_bindgen(js_name = mergeWith)]
    pub fn merge_with(&self, other: &[u8]) -> Result<Vec<u8>, JsValue> {
        let other_file = PdfFile::from_bytes(other.to_vec());
        let other = other_file.document().map_err(js_error)?;
        let document = self.structural_document().map_err(js_error)?;
        torcular_write::pages::merge(&[document, other])
            .map_err(|error| js_error(error.to_string()))
    }

    /// Removes the pages in `spec` (`1-3,7`) and returns the edited PDF
    /// bytes.  The handle itself is unchanged.
    #[wasm_bindgen(js_name = removePages)]
    pub fn remove_pages(&self, spec: &str) -> Result<Vec<u8>, JsValue> {
        let pages = parse_page_spec(spec).map_err(js_error)?;
        let mut document = self.structural_document().map_err(js_error)?;
        torcular_write::pages::remove_pages(&mut document, &pages)
            .map_err(|error| js_error(error.to_string()))?;
        save_document_bytes(document).map_err(js_error)
    }

    /// Adds `deg` (a multiple of 90) to the 1-based page's `/Rotate` and
    /// returns the edited PDF bytes.  The handle itself is unchanged.
    #[wasm_bindgen(js_name = rotatePage)]
    pub fn rotate_page(&self, page: u32, deg: i32) -> Result<Vec<u8>, JsValue> {
        let mut document = self.structural_document().map_err(js_error)?;
        torcular_write::pages::rotate_page(&mut document, page, deg)
            .map_err(|error| js_error(error.to_string()))?;
        save_document_bytes(document).map_err(js_error)
    }

    /// Moves the 1-based `from` page so it starts at `to` and returns the
    /// edited PDF bytes.  The handle itself is unchanged.
    #[wasm_bindgen(js_name = movePage)]
    pub fn move_page(&self, from: u32, to: u32) -> Result<Vec<u8>, JsValue> {
        let mut document = self.structural_document().map_err(js_error)?;
        torcular_write::pages::move_pages(
            &mut document,
            torcular_write::pages::PageSelection::Indices(vec![from]),
            to,
        )
        .map_err(|error| js_error(error.to_string()))?;
        save_document_bytes(document).map_err(js_error)
    }

    fn from_document(document: Document, source: Option<PdfFile>) -> Result<Self, String> {
        let info = document_info(&document).map_err(|error| error.to_string())?;
        let count = info.pages.len();
        Ok(Self {
            document,
            source,
            pages: info.pages,
            cache: Vec::new(),
            display_max_pages: DISPLAY_CACHE_PAGES,
            display_max_bytes: DISPLAY_CACHE_BUDGET,
            raster: None,
            fonts: FontSearch::default(),
            lazy: None,
            versions: vec![0; count],
            renders: 0,
            text_cache: std::cell::RefCell::new(TextCache::new()),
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
    /// Registers embedder-supplied fonts, replacing any previous set.
    ///
    /// Each entry is `{family: string, data: Uint8Array | ArrayBuffer,
    /// bold?: boolean, italic?: boolean}`.  Host faces take precedence over
    /// bundled faces with the same family name.  A wasm build has no system
    /// fonts, so a browser should feed its CJK-capable faces here; passing an
    /// empty array restores the bundled-only set.  All page caches are
    /// dropped and every page version is bumped so callers re-render.
    pub fn set_host_fonts(&mut self, fonts: js_sys::Array) -> Result<(), JsValue> {
        let mut hosts = Vec::with_capacity(fonts.length() as usize);
        for index in 0..fonts.length() {
            let item = fonts.get(index);
            let family = js_sys::Reflect::get(&item, &JsValue::from_str("family"))
                .ok()
                .and_then(|value| value.as_string())
                .filter(|family| !family.is_empty())
                .ok_or_else(|| js_error(format!("font {index}: missing family")))?;
            let data = js_sys::Reflect::get(&item, &JsValue::from_str("data"))
                .map_err(|_| js_error(format!("font {index}: missing data")))?;
            if !data.is_instance_of::<js_sys::Uint8Array>()
                && !data.is_instance_of::<js_sys::ArrayBuffer>()
            {
                return Err(js_error(format!(
                    "font {index}: data must be a Uint8Array or ArrayBuffer"
                )));
            }
            let bytes = js_sys::Uint8Array::new(&data).to_vec();
            if bytes.is_empty() {
                return Err(js_error(format!("font {index}: empty font data")));
            }
            let flag = |key: &str| {
                js_sys::Reflect::get(&item, &JsValue::from_str(key))
                    .ok()
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false)
            };
            hosts.push(HostFont {
                family,
                data: bytes,
                bold: flag("bold"),
                italic: flag("italic"),
            });
        }
        self.fonts = if hosts.is_empty() {
            FontSearch::default()
        } else {
            FontSearch::with_host_fonts(hosts)
        };
        self.cache.clear();
        self.raster = None;
        for version in &mut self.versions {
            *version = version.wrapping_add(1);
        }
        Ok(())
    }

    pub fn set_js_provider(&mut self, callback: js_sys::Function) {
        self.js_provider = Some(HostJsProvider { callback });
    }

    pub fn clear_js_provider(&mut self) {
        self.js_provider = None;
    }

    pub fn has_js_provider(&self) -> bool {
        self.js_provider.is_some()
    }

    /// Builds a submit-form request from a `/S /SubmitForm` action
    /// (ISO 32000-1 Table 238) carried by the named field's `/A` (or the
    /// document-level `/AcroForm` submit action when `field_name` is
    /// null).  Returns `{url, contentType, body}` — the engine encodes the
    /// field values (FDF by default, HTML or XFDF per `/Format`); the JS
    /// side performs the actual POST and decides where the result goes.
    #[wasm_bindgen(js_name = buildSubmitFormRequest)]
    pub fn build_submit_form_request(
        &self,
        field_name: Option<String>,
    ) -> Result<JsValue, JsValue> {
        self.build_submit_form_request_impl(field_name.as_deref())
            .map(JsValue::from)
            .map_err(js_error)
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

    /// Resolves the named field's `/A` `/SubmitForm` action (or the
    /// document-level AcroForm submit action when `field_name` is None)
    /// and builds the submit request payload.
    fn build_submit_form_request_impl(
        &self,
        field_name: Option<&str>,
    ) -> Result<js_sys::Object, String> {
        let lazy_form = self.lazy.as_ref().and_then(|lazy| {
            lazy.catalog_document(&self.document, b"AcroForm", &[b"P"])
                .ok()
        });
        let form_document = lazy_form.as_ref().unwrap_or(&self.document);
        let action_from = |id: torcular_syntax::ObjectId| -> Option<torcular_syntax::Object> {
            Some(form_document.get_object(id).ok()?.clone())
        };
        let action_object = match field_name {
            Some(field_name) => {
                let fields = document_form_fields(form_document);
                let field = fields
                    .iter()
                    .find(|field| field.name == field_name)
                    .ok_or_else(|| format!("no field named {field_name:?}"))?;
                field.activate_action.and_then(action_from)
            }
            None => None,
        };
        let action_object = action_object.or_else(|| {
            form_document
                .trailer
                .get(b"Root")
                .ok()
                .and_then(|object| form_document.dereference(object).ok())
                .map(|(_, object)| object)
                .and_then(|object| object.as_dict().ok())
                .and_then(|catalog| catalog.get(b"AcroForm").ok())
                .and_then(|object| form_document.dereference(object).ok())
                .map(|(_, object)| object)
                .and_then(|object| object.as_dict().ok())
                .and_then(|acroform| acroform.get(b"A").ok())
                .and_then(|object| form_document.dereference(object).ok())
                .map(|(_, object)| object.clone())
        });
        let action_object = action_object.ok_or_else(|| {
            "no submit-form action on the field or the AcroForm".to_string()
        })?;
        let request = build_submit_request(form_document, &action_object)
            .ok_or_else(|| "the action is not /SubmitForm".to_string())?;
        let object = js_sys::Object::new();
        set_property(&object, "url", &JsValue::from_str(&request.url));
        set_property(
            &object,
            "contentType",
            &JsValue::from_str(&request.content_type),
        );
        set_property(
            &object,
            "body",
            &js_sys::Uint8Array::from(request.body.as_slice()),
        );
        Ok(object)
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
        let lazy_form = self.lazy.as_ref().and_then(|lazy| {
            lazy.catalog_document(&self.document, b"AcroForm", &[b"P"])
                .ok()
        });
        let form_document = lazy_form.as_ref().unwrap_or(&self.document);
        let fields = document_form_fields(form_document);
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
        .with_target(field.name.clone())
        .with_page(field.page.map(|page| page.saturating_sub(1)));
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
                .with_page(candidate.page.map(|page| page.saturating_sub(1)))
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

    /// Document metadata as a plain object: title/author/subject/keywords/
    /// creator/producer/created/modified, version, pageCount and encrypted.
    pub fn metadata(&self) -> JsValue {
        let metadata = document_metadata(&self.document);
        let object = js_sys::Object::new();
        set_optional_string(&object, "title", metadata.title.as_deref());
        set_optional_string(&object, "author", metadata.author.as_deref());
        set_optional_string(&object, "subject", metadata.subject.as_deref());
        set_optional_string(&object, "keywords", metadata.keywords.as_deref());
        set_optional_string(&object, "creator", metadata.creator.as_deref());
        set_optional_string(&object, "producer", metadata.producer.as_deref());
        set_optional_string(&object, "created", metadata.creation_date.as_deref());
        set_optional_string(&object, "modified", metadata.modification_date.as_deref());
        set_property(
            &object,
            "version",
            &JsValue::from_str(&self.document.version),
        );
        set_property(
            &object,
            "pageCount",
            &JsValue::from_f64(f64::from(self.pages.len() as u32)),
        );
        set_property(
            &object,
            "encrypted",
            &JsValue::from_bool(self.document.was_encrypted()),
        );
        object.into()
    }

    /// Nested outline tree: `{title, page, count, style, color, action,
    /// children}`.  `page` is 1-based; URI/Launch bookmarks carry `action`
    /// instead.
    pub fn outline(&self) -> js_sys::Array {
        let array = js_sys::Array::new();
        let lazy_document = self.lazy.as_ref().and_then(|lazy| {
            lazy.catalog_document(&self.document, b"Outlines", &[b"P", b"EF"])
                .ok()
        });
        let document = lazy_document.as_ref().unwrap_or(&self.document);
        if let Ok(items) = document_outlines(document) {
            for item in items {
                array.push(&outline_item_to_js(&item));
            }
        }
        array
    }

    /// Link annotations with display-space rectangles in points (top-left
    /// origin, page `/Rotate` applied).  Pass `page` to restrict the result.
    pub fn links(&self, page: Option<u32>) -> js_sys::Array {
        let array = js_sys::Array::new();
        let lazy_document = page.and_then(|page| {
            let info = self.pages.iter().find(|info| info.index == page)?;
            self.lazy.as_ref()?.page_document(&self.document, info).ok()
        });
        let document = lazy_document.as_ref().unwrap_or(&self.document);
        for link in document_links(document) {
            if page.is_some_and(|page| page != link.page) {
                continue;
            }
            let Some(info) = self.pages.iter().find(|info| info.index == link.page) else {
                continue;
            };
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
            let rect = link.rect;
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
            let object = js_sys::Object::new();
            set_property(&object, "page", &JsValue::from_f64(f64::from(link.page)));
            set_property(&object, "left", &JsValue::from_f64(left));
            set_property(&object, "top", &JsValue::from_f64(top));
            set_property(&object, "width", &JsValue::from_f64(right - left));
            set_property(&object, "height", &JsValue::from_f64(bottom - top));
            set_property(&object, "target", &link_target_to_js(&link.target));
            array.push(&object);
        }
        array
    }

    /// Case-insensitive text search through the shared layout engine.  Returns
    /// one `{page, text, left, top, width, height, matchStart, matchLength,
    /// charIndices}` entry per hit (display-space points).  Pass `page` to
    /// search one page; without it every page is extracted, which is
    /// intentionally synchronous and belongs in a worker for large documents.
    pub fn search(&self, query: &str, page: Option<u32>) -> js_sys::Array {
        let array = js_sys::Array::new();
        for hit in self.search_hits_impl(query, page) {
            let object = js_sys::Object::new();
            set_property(&object, "page", &JsValue::from_f64(f64::from(hit.page)));
            set_property(&object, "text", &JsValue::from_str(&hit.text));
            set_property(&object, "left", &JsValue::from_f64(hit.left));
            set_property(&object, "top", &JsValue::from_f64(hit.top));
            set_property(&object, "width", &JsValue::from_f64(hit.width));
            set_property(&object, "height", &JsValue::from_f64(hit.height));
            set_property(&object, "matchStart", &JsValue::from_f64(hit.match_start));
            set_property(&object, "matchLength", &JsValue::from_f64(hit.match_length));
            let indices = js_sys::Array::new();
            for index in &hit.char_indices {
                indices.push(&JsValue::from_f64(f64::from(*index)));
            }
            set_property(&object, "charIndices", &indices);
            array.push(&object);
        }
        array
    }

    fn search_hits_impl(&self, query: &str, page: Option<u32>) -> Vec<SearchHit> {
        let mut hits = Vec::new();
        let needle = query.trim();
        if needle.is_empty() {
            return hits;
        }
        let pages: Vec<u32> = match page {
            Some(page) => vec![page],
            None => (1..=self.pages.len() as u32).collect(),
        };
        let policy = torcular_layout::search::SearchPolicy::default();
        for page in pages {
            let Ok(lines) = self.page_text_lines_impl(page) else {
                continue;
            };
            // One logical line may arrive as several per-run spans; group them
            // so a query can cross a font change, then hand the line to the
            // shared search engine.
            let mut owned: Vec<(String, torcular_layout::Rect, Vec<torcular_layout::Rect>)> =
                Vec::new();
            let mut index = 0usize;
            while index < lines.len() {
                let start = index;
                let line_id = lines[start].line_id;
                while index < lines.len() && lines[index].line_id == line_id {
                    index += 1;
                }
                let group = &lines[start..index];
                let first = &group[0];
                let rtl = group.iter().any(|line| line.rtl);

                let (mut box_left, mut box_top) = (f64::INFINITY, f64::INFINITY);
                let (mut box_right, mut box_bottom) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
                for run in group {
                    box_left = box_left.min(run.left);
                    box_top = box_top.min(run.top);
                    box_right = box_right.max(run.left + run.width);
                    box_bottom = box_bottom.max(run.top + run.height);
                }
                let line_rect = rect_to_micro(box_left, box_top, box_right - box_left, box_bottom - box_top);
                let line_text = first.line_text.clone();
                let char_count = line_text.chars().count();
                let mut char_boxes = vec![torcular_layout::Rect::ZERO; char_count];
                if !rtl {
                    let mut exact = true;
                    for run in group {
                        let Some(offset) = run.run_start else {
                            exact = false;
                            break;
                        };
                        for glyph in &run.glyphs {
                            let rect = rect_to_micro(glyph.left, glyph.top, glyph.width, glyph.height);
                            let from = glyph.start + offset;
                            let to = (glyph.end + offset).min(char_count);
                            for slot in from..to {
                                char_boxes[slot] = rect;
                            }
                        }
                    }
                    if !exact {
                        char_boxes.clear();
                    }
                }
                owned.push((line_text, line_rect, char_boxes));
            }
            let search_lines: Vec<torcular_layout::search::SearchLine<'_>> = owned
                .iter()
                .map(|(text, rect, boxes)| torcular_layout::search::SearchLine {
                    text,
                    rect: *rect,
                    char_boxes: boxes,
                })
                .collect();
            let page_hits = torcular_layout::search::search_page(
                &torcular_layout::search::SearchPage {
                    index: page,
                    lines: &search_lines,
                },
                needle,
                &policy,
            );
            for hit in page_hits {
                let left = hit.rect.left as f64 / 1_000_000.0;
                let top = hit.rect.bottom as f64 / 1_000_000.0;
                let width = (hit.rect.right - hit.rect.left) as f64 / 1_000_000.0;
                let height = (hit.rect.top - hit.rect.bottom) as f64 / 1_000_000.0;
                hits.push(SearchHit {
                    page: hit.page,
                    text: hit.line_text,
                    left,
                    top,
                    width: width.max(1.0),
                    height,
                    match_start: hit.match_start as f64,
                    match_length: hit.match_length as f64,
                    char_indices: hit.char_indices,
                });
            }
        }
        hits
    }

    /// Page labels (`/PageLabels`): `[{page, label}]` with 1-based pages.
    pub fn page_labels(&self) -> js_sys::Array {
        let array = js_sys::Array::new();
        let lazy_document = self.lazy.as_ref().and_then(|lazy| {
            lazy.catalog_document(&self.document, b"PageLabels", &[b"P"])
                .ok()
        });
        let document = lazy_document.as_ref().unwrap_or(&self.document);
        for label in document_page_labels(document) {
            let object = js_sys::Object::new();
            set_property(&object, "page", &JsValue::from_f64(f64::from(label.page)));
            set_property(&object, "label", &JsValue::from_str(&label.label));
            array.push(&object);
        }
        array
    }

    /// Embedded files (`/EmbeddedFiles`): metadata only, no payload bytes.
    pub fn attachments(&self) -> js_sys::Array {
        let array = js_sys::Array::new();
        let lazy_document = self.lazy.as_ref().and_then(|lazy| {
            lazy.catalog_document(&self.document, b"Names", &[b"EF", b"P"])
                .ok()
        });
        let document = lazy_document.as_ref().unwrap_or(&self.document);
        for attachment in document_attachments(document) {
            let object = js_sys::Object::new();
            set_property(&object, "name", &JsValue::from_str(&attachment.name));
            set_optional_string(&object, "description", attachment.description.as_deref());
            set_optional_string(&object, "mimeType", attachment.mime_type.as_deref());
            set_property(
                &object,
                "size",
                &attachment
                    .size
                    .map_or(JsValue::NULL, |size| JsValue::from_f64(size as f64)),
            );
            set_optional_string(
                &object,
                "modificationDate",
                attachment.modification_date.as_deref(),
            );
            array.push(&object);
        }
        array
    }

    /// Page annotations as data: `{page, subtype, rect, quadPoints, contents,
    /// author, name, flags, color, uri, modificationDate}`.  `rect` and
    /// `quadPoints` are display-space points (top-left origin, `/Rotate`
    /// applied).  Appearance streams are already painted by `render_tile`.
    pub fn annotations(&self, page: Option<u32>) -> js_sys::Array {
        let array = js_sys::Array::new();
        for annotation in self.annotations_impl(page) {
            let object = js_sys::Object::new();
            set_property(
                &object,
                "page",
                &JsValue::from_f64(f64::from(annotation.page)),
            );
            set_property(&object, "subtype", &JsValue::from_str(&annotation.subtype));
            set_optional_string(&object, "contents", annotation.contents.as_deref());
            set_optional_string(&object, "author", annotation.author.as_deref());
            set_optional_string(&object, "name", annotation.name.as_deref());
            set_optional_string(&object, "uri", annotation.uri.as_deref());
            set_optional_string(
                &object,
                "modificationDate",
                annotation.modification_date.as_deref(),
            );
            set_property(
                &object,
                "flags",
                &JsValue::from_f64(f64::from(annotation.flags)),
            );
            match annotation.color {
                Some([r, g, b]) => {
                    let color = js_sys::Array::new();
                    color.push(&JsValue::from_f64(f64::from(r)));
                    color.push(&JsValue::from_f64(f64::from(g)));
                    color.push(&JsValue::from_f64(f64::from(b)));
                    set_property(&object, "color", &color);
                }
                None => set_property(&object, "color", &JsValue::NULL),
            }
            match annotation.rect {
                Some((left, top, width, height)) => {
                    let rect_object = js_sys::Object::new();
                    set_property(&rect_object, "left", &JsValue::from_f64(left));
                    set_property(&rect_object, "top", &JsValue::from_f64(top));
                    set_property(&rect_object, "width", &JsValue::from_f64(width));
                    set_property(&rect_object, "height", &JsValue::from_f64(height));
                    set_property(&object, "rect", &rect_object);
                }
                None => set_property(&object, "rect", &JsValue::NULL),
            }
            let quads = js_sys::Array::new();
            for (x, y) in &annotation.quad_points {
                let pair = js_sys::Array::new();
                pair.push(&JsValue::from_f64(*x));
                pair.push(&JsValue::from_f64(*y));
                quads.push(&pair);
            }
            set_property(&object, "quadPoints", &quads);
            array.push(&object);
        }
        array
    }

    /// Plain-Rust annotation list backing `annotations()`; native tests use
    /// this because `js_sys::Array` cannot be constructed without wasm.
    fn annotations_impl(&self, page: Option<u32>) -> Vec<AnnotationInfo> {
        let mut out = Vec::new();
        let lazy_document = page.and_then(|page| {
            let info = self.pages.iter().find(|info| info.index == page)?;
            self.lazy.as_ref()?.page_document(&self.document, info).ok()
        });
        let document = lazy_document.as_ref().unwrap_or(&self.document);
        for annotation in document_annotations(document) {
            if page.is_some_and(|page| page != annotation.page) {
                continue;
            }
            let Some(info) = self.pages.iter().find(|info| info.index == annotation.page) else {
                continue;
            };
            let rect = annotation.rect.map(|rect| display_rect(info, rect));
            let quad_points = annotation
                .quad_points
                .iter()
                .map(|[x, y]| display_point(info, *x, *y))
                .collect();
            out.push(AnnotationInfo {
                page: annotation.page,
                subtype: annotation.subtype,
                rect,
                quad_points,
                contents: annotation.contents,
                author: annotation.author,
                name: annotation.name,
                uri: annotation.uri,
                modification_date: annotation.modification_date,
                flags: annotation.flags,
                color: annotation.color,
            });
        }
        out
    }

    /// Tagged-PDF structure tree, when present: `{kids, roleMap}`.  Elements
    /// carry role, title, language, alt/actual text, page, mcid and nested
    /// kids; marked-content and object references are leaves.  This is the
    /// data a viewer needs for an accessibility tree or reading-order UI.
    pub fn structure(&self) -> JsValue {
        let lazy_document = self.lazy.as_ref().and_then(|lazy| {
            lazy.catalog_document(&self.document, b"StructTreeRoot", &[])
                .ok()
        });
        let document = lazy_document.as_ref().unwrap_or(&self.document);
        let Some(tree) = document_structure(document) else {
            return JsValue::NULL;
        };
        let object = js_sys::Object::new();
        let kids = js_sys::Array::new();
        for kid in &tree.kids {
            kids.push(&structure_kid_to_js(kid, &self.pages));
        }
        set_property(&object, "kids", &kids);
        let roles = js_sys::Object::new();
        for (custom, standard) in &tree.role_map {
            set_property(&roles, custom, &JsValue::from_str(standard));
        }
        set_property(&object, "roleMap", &roles);
        object.into()
    }

    /// AcroForm fields as plain objects: `{name, fieldType, value,
    /// defaultValue, options, optionLabels, selectedIndices, readOnly,
    /// required, flags, maxLen, alignment, actions, rect}`.  `rect` is in
    /// PDF user-space points (`left/bottom/right/top`); a viewer maps it to
    /// display space for the widget's page.  See `save_with_form_values`,
    /// `export_xfdf` and `import_xfdf` for writing values back.
    pub fn form_fields(&self) -> js_sys::Array {
        let array = js_sys::Array::new();
        for field in self.collected_form_fields() {
            let object = js_sys::Object::new();
            set_property(&object, "name", &JsValue::from_str(&field.name));
            set_property(
                &object,
                "fieldType",
                &JsValue::from_str(field.field_type.as_str()),
            );
            set_optional_string(&object, "value", field.value.as_deref());
            set_optional_string(&object, "defaultValue", field.default_value.as_deref());
            let options = js_sys::Array::new();
            for option in &field.options {
                options.push(&JsValue::from_str(option));
            }
            set_property(&object, "options", &options);
            let labels = js_sys::Array::new();
            for label in &field.option_labels {
                labels.push(&JsValue::from_str(label));
            }
            set_property(&object, "optionLabels", &labels);
            let selected = js_sys::Array::new();
            for index in &field.selected_indices {
                selected.push(&JsValue::from_f64(*index as f64));
            }
            set_property(&object, "selectedIndices", &selected);
            set_property(&object, "readOnly", &JsValue::from_bool(field.read_only));
            set_property(&object, "required", &JsValue::from_bool(field.required));
            set_property(&object, "flags", &JsValue::from_f64(f64::from(field.flags)));
            set_property(
                &object,
                "maxLen",
                &field
                    .max_len
                    .map_or(JsValue::NULL, |value| JsValue::from_f64(value as f64)),
            );
            set_property(
                &object,
                "alignment",
                &field
                    .alignment
                    .map_or(JsValue::NULL, |value| JsValue::from_f64(value as f64)),
            );
            let actions = js_sys::Object::new();
            set_optional_string(&actions, "calculate", field.actions.calculate.as_deref());
            set_optional_string(&actions, "format", field.actions.format.as_deref());
            set_optional_string(&actions, "validate", field.actions.validate.as_deref());
            set_optional_string(&actions, "keystroke", field.actions.keystroke.as_deref());
            set_property(&object, "actions", &actions);
            let widgets = js_sys::Array::new();
            for widget in &field.widgets {
                let item = js_sys::Object::new();
                set_property(
                    &item,
                    "page",
                    &widget
                        .page
                        .map_or(JsValue::NULL, |page| JsValue::from_f64(f64::from(page))),
                );
                set_optional_string(&item, "onState", widget.on_state.as_deref());
                set_optional_string(&item, "currentState", widget.current_state.as_deref());
                if let Some(rect) = widget.rect {
                    let raw = js_sys::Object::new();
                    set_property(
                        &raw,
                        "left",
                        &JsValue::from_f64(rect.left as f64 / 1_000_000.0),
                    );
                    set_property(
                        &raw,
                        "bottom",
                        &JsValue::from_f64(rect.bottom as f64 / 1_000_000.0),
                    );
                    set_property(
                        &raw,
                        "right",
                        &JsValue::from_f64(rect.right as f64 / 1_000_000.0),
                    );
                    set_property(
                        &raw,
                        "top",
                        &JsValue::from_f64(rect.top as f64 / 1_000_000.0),
                    );
                    set_property(&item, "rect", &raw);
                    if let Some(page) = widget.page {
                        if let Some(info) = self.pages.iter().find(|info| info.index == page) {
                            let (left, top, width, height) = display_rect(info, rect);
                            let display = js_sys::Object::new();
                            set_property(&display, "left", &JsValue::from_f64(left));
                            set_property(&display, "top", &JsValue::from_f64(top));
                            set_property(&display, "width", &JsValue::from_f64(width));
                            set_property(&display, "height", &JsValue::from_f64(height));
                            set_property(&item, "displayRect", &display);
                        }
                    }
                } else {
                    set_property(&item, "rect", &JsValue::NULL);
                }
                widgets.push(&item);
            }
            set_property(&object, "widgets", &widgets);
            set_property(
                &object,
                "page",
                &field
                    .page
                    .map_or(JsValue::NULL, |page| JsValue::from_f64(f64::from(page))),
            );
            if let (Some(page), Some(rect)) = (field.page, field.rect) {
                if let Some(info) = self.pages.iter().find(|info| info.index == page) {
                    let (left, top, width, height) = display_rect(info, rect);
                    let display = js_sys::Object::new();
                    set_property(&display, "left", &JsValue::from_f64(left));
                    set_property(&display, "top", &JsValue::from_f64(top));
                    set_property(&display, "width", &JsValue::from_f64(width));
                    set_property(&display, "height", &JsValue::from_f64(height));
                    set_property(&object, "displayRect", &display);
                }
            }
            match field.rect {
                Some(rect) => {
                    let object_rect = js_sys::Object::new();
                    set_property(
                        &object_rect,
                        "left",
                        &JsValue::from_f64(rect.left as f64 / 1_000_000.0),
                    );
                    set_property(
                        &object_rect,
                        "bottom",
                        &JsValue::from_f64(rect.bottom as f64 / 1_000_000.0),
                    );
                    set_property(
                        &object_rect,
                        "right",
                        &JsValue::from_f64(rect.right as f64 / 1_000_000.0),
                    );
                    set_property(
                        &object_rect,
                        "top",
                        &JsValue::from_f64(rect.top as f64 / 1_000_000.0),
                    );
                    set_property(&object, "rect", &object_rect);
                }
                None => set_property(&object, "rect", &JsValue::NULL),
            }
            array.push(&object);
        }
        array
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

    /// Releases the display list and full-page raster of a page without
    /// changing its damage token.  The viewer calls this for pages that
    /// scrolled out of its bounded render window; rendering it again rebuilds
    /// the same display list from the document.
    pub fn forget_page(&mut self, page: u32) -> Result<(), JsValue> {
        self.forget_page_impl(page).map_err(js_error)
    }

    /// Small page preview for a thumbnail sidebar or page picker:
    /// `{width, height, data: Uint8Array}` with straight-alpha RGBA.
    /// `max_width` is clamped to 16..=1024 device pixels; the page keeps its
    /// aspect ratio and `/Rotate` is applied.
    pub fn page_thumbnail(&mut self, page: u32, max_width: u32) -> Result<JsValue, JsValue> {
        let (width, height, pixels) = self.thumbnail_impl(page, max_width).map_err(js_error)?;
        let object = js_sys::Object::new();
        set_property(&object, "width", &JsValue::from_f64(f64::from(width)));
        set_property(&object, "height", &JsValue::from_f64(f64::from(height)));
        set_property(
            &object,
            "data",
            &js_sys::Uint8Array::from(pixels.as_slice()),
        );
        Ok(object.into())
    }

    fn thumbnail_impl(&mut self, page: u32, max_width: u32) -> Result<(u32, u32, Vec<u8>), String> {
        let max_width = max_width.clamp(16, 1024);
        let info = self.page_info(page)?.clone();
        let base = Viewport::from_page_box(&info.page_box, 72.0);
        let base_width = base.pixel_width().max(1);
        let dpi = 72.0 * max_width as f32 / base_width as f32;
        let [width, height] = self.page_size_impl(page, dpi)?;
        // Thumbnails must not populate the page display-list/raster caches:
        // the next real page render would evict them, and keeping a decoded
        // full-resolution image per thumbnail defeats the bounded working set.
        let display = self.page_display_list(&info)?;
        let viewport = Viewport::from_page_box(&info.page_box, dpi);
        // Bypass the decoded-image cache: a sidebar sweep of 500 thumbnails
        // would otherwise evict the page-render working set with
        // full-resolution pixmaps nobody looks at twice.
        //
        // Also cap the decoded images at twice the thumbnail width: a page
        // with a 4000x3000 photograph decodes to 48 MB only to be drawn
        // into a 100-pixel sidebar tile.  Twice the width keeps a device
        // pixel of headroom; page renders never set the cap, so their
        // pixels are unchanged.
        let decode_cap = (max_width * 2).clamp(256, 1024);
        let pixels = torcular_render::with_image_cache_disabled(|| {
            torcular_render::with_image_decode_cap(Some(decode_cap), || {
                render(&display, &viewport)
                    .map(|pixmap| straight_alpha(pixmap.data()))
                    .map_err(|error| error.message)
            })
        })?;
        torcular_render::prune_image_cache();
        Ok((width, height, pixels))
    }

    /// Number of page display lists built (not tile blits).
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

    /// [`render_tile`](Self::render_tile) with a wall-clock deadline.
    ///
    /// A pathological page (a huge image, a degenerate path) aborts with a
    /// cancellation error once `max_ms` elapses instead of blocking the
    /// worker; the JS side can then show a placeholder or retry at a lower
    /// dpi.  Fast pages finish well inside the budget and never see it.
    #[wasm_bindgen(js_name = renderTileWithDeadline)]
    pub fn render_tile_with_deadline(
        &mut self,
        page: u32,
        dpi: f32,
        tx: u32,
        ty: u32,
        tile: u32,
        max_ms: f64,
    ) -> Result<Vec<u8>, JsValue> {
        if !max_ms.is_finite() || max_ms <= 0.0 {
            return Err(js_error("max_ms must be a positive finite number"));
        }
        let deadline = Instant::now() + Duration::from_secs_f64(max_ms / 1000.0);
        with_render_deadline(Some(deadline), || {
            self.render_tile_impl(page, dpi, tx, ty, tile)
        })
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

    /// Drops a page's cached display list and bumps its damage token.
    fn invalidate_impl(&mut self, page: u32) -> Result<(), String> {
        let page_index = self.page_info(page)?.index;
        self.versions[(page_index - 1) as usize] =
            self.versions[(page_index - 1) as usize].wrapping_add(1);
        self.cache.retain(|cache| cache.page != page_index);
        if self
            .raster
            .as_ref()
            .is_some_and(|raster| raster.page == page_index)
        {
            self.raster = None;
        }
        torcular_render::prune_image_cache();
        Ok(())
    }

    fn forget_page_impl(&mut self, page: u32) -> Result<(), String> {
        let page_index = self.page_info(page)?.index;
        self.cache.retain(|cache| cache.page != page_index);
        if self
            .raster
            .as_ref()
            .is_some_and(|raster| raster.page == page_index)
        {
            self.raster = None;
        }
        self.text_cache.borrow_mut().forget(page_index);
        torcular_render::prune_image_cache();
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
        if tile > MAX_TILE {
            return Err(format!("tile size must be at most {MAX_TILE} pixels"));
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

        let display =
            if let Some(position) = self.cache.iter().position(|cache| cache.page == info.index) {
                // Touch the entry so eviction always drops the least recently
                // rendered page.
                let entry = self.cache.remove(position);
                let display = entry.display.clone();
                self.cache.push(entry);
                display
            } else {
                let display = Arc::new(self.page_display_list(&info)?);
                let bytes = display.estimated_bytes();
                let mut evicted = false;
                while !self.cache.is_empty()
                    && (self.cache.len() >= self.display_max_pages
                        || self
                            .cache
                            .iter()
                            .map(|entry| entry.bytes)
                            .sum::<usize>()
                            .saturating_add(bytes)
                            > self.display_max_bytes)
                {
                    self.cache.remove(0);
                    evicted = true;
                }
                if evicted {
                    // The evicted lists' images are now dead; do not wait for
                    // the decoded-image budget to reclaim them.
                    torcular_render::prune_image_cache();
                }
                self.cache.push(DisplayCache {
                    page: info.index,
                    display: display.clone(),
                    bytes,
                });
                self.renders += 1;
                let slot = (info.index - 1) as usize;
                self.versions[slot] = self.versions[slot].wrapping_add(1);
                display
            };

        let x0 = tx * tile;
        let y0 = ty * tile;
        let tw = (width - x0).min(tile);
        let th = (height - y0).min(tile);

        // Small pages keep a full-page raster: rendering it once is faster
        // than re-walking the display list for every tile (large text pages
        // are 3x slower when tiled).  Large pages rasterise only the tile, so
        // the allocation is bounded by the tile size, not the page size.
        let full_bytes = width as usize * height as usize * 4;
        if full_bytes <= FULL_RASTER_BUDGET {
            let fresh = !matches!(
                &self.raster,
                Some(raster) if raster.page == info.index && raster.dpi == dpi
            );
            if fresh {
                let pixmap = render(&display, &viewport).map_err(|error| error.message)?;
                self.raster = Some(RasterCache {
                    page: info.index,
                    dpi,
                    rgba: straight_alpha(pixmap.data()),
                });
            }
            let raster = self.raster.as_ref().expect("filled above");
            let mut out = vec![0u8; tw as usize * th as usize * 4];
            for row in 0..th as usize {
                let src = ((y0 as usize + row) * width as usize + x0 as usize) * 4;
                let dst = row * tw as usize * 4;
                out[dst..dst + tw as usize * 4]
                    .copy_from_slice(&raster.rgba[src..src + tw as usize * 4]);
            }
            return Ok(out);
        }

        let pixmap =
            render_tile(&display, &viewport, x0, y0, tw, th).map_err(|error| error.message)?;
        Ok(straight_alpha(pixmap.data()))
    }

    /// Whether the last render kept a full-page raster (test hook).
    #[cfg(test)]
    fn raster_cached(&self) -> bool {
        self.raster.is_some()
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

    /// Item-level text layer.  Unlike [`Self::page_text_runs`], each entry is
    /// one shaped text item with its full matrix: slanted/sheared text keeps
    /// its angle, and mixed horizontal/vertical runs are returned separately.
    /// Geometry is in display-space points with the origin at the top-left of
    /// the page; page `/Rotate` is applied.  Each item also carries its
    /// ordered bidi `spans` (text, origin, advance, line, spanStart) so the
    /// selection layer can render one DOM span per bidi span.
    pub fn page_text_items(&self, page: u32) -> Result<js_sys::Array, JsValue> {
        let info = self.page_info(page).map_err(js_error)?.clone();
        let search = self.fonts.clone();
        let layout = if let Some(lazy) = &self.lazy {
            let page_document = lazy.page_document(&self.document, &info).map_err(js_error)?;
            let mut interpreter = Interpreter::for_text_with_search(
                &page_document,
                info.object_id,
                info.index,
                info.page_box.clone(),
                &search,
            );
            interpreter
                .run_page(&page_document, info.object_id)
                .map_err(|error| error.message)
                .map_err(js_error)?;
            interpreter.finish()
        } else {
            let mut interpreter = Interpreter::for_text_with_search(
                &self.document,
                info.object_id,
                info.index,
                info.page_box.clone(),
                &search,
            );
            interpreter
                .run_page(&self.document, info.object_id)
                .map_err(|error| error.message)
                .map_err(js_error)?;
            interpreter.finish()
        };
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
        let items = layout.text_items();
        let lines = layout.text_item_lines_for(&items);
        let mut line_metadata: std::collections::HashMap<u32, (u32, u32, bool, Option<String>)> =
            std::collections::HashMap::new();
        for (line_index, line) in lines.iter().enumerate() {
            for (column, item_index) in line.items.iter().enumerate() {
                line_metadata.insert(
                    *item_index,
                    (
                        line_index as u32,
                        column as u32,
                        column + 1 == line.items.len(),
                        (column == 0).then(|| line.text.clone()),
                    ),
                );
            }
        }
        // The item order is paint order; the line's span order is the bidi
        // order.  Attach the ordered spans to their source item so the
        // selection layer can render one DOM span per bidi span.
        let mut spans_by_item: std::collections::HashMap<
            u32,
            Vec<(usize, &torcular_layout::TextItemLine, &torcular_layout::TextItemSpan)>,
        > = std::collections::HashMap::new();
        for (line_index, line) in lines.iter().enumerate() {
            for span in &line.spans {
                spans_by_item
                    .entry(span.item)
                    .or_default()
                    .push((line_index, line, span));
            }
        }
        let array = js_sys::Array::new();
        for (index, item) in items.iter().enumerate() {
            let (origin_x, origin_y) = map_point(item.origin[0], item.origin[1]);
            let (end_x, end_y) = map_point(
                item.origin[0] + item.advance[0],
                item.origin[1] + item.advance[1],
            );
            let advance_x = end_x - origin_x;
            let advance_y = end_y - origin_y;
            let angle = advance_y.atan2(advance_x).to_degrees();
            let object = js_sys::Object::new();
            set_property(&object, "text", &JsValue::from_str(&item.text));
            set_property(&object, "originX", &JsValue::from_f64(origin_x));
            set_property(&object, "originY", &JsValue::from_f64(origin_y));
            set_property(&object, "advanceX", &JsValue::from_f64(advance_x));
            set_property(&object, "advanceY", &JsValue::from_f64(advance_y));
            set_property(&object, "angle", &JsValue::from_f64(angle));
            set_property(&object, "fontSize", &JsValue::from_f64(item.font_size));
            set_property(&object, "fontName", &JsValue::from_str(&item.font));
            set_property(&object, "vertical", &JsValue::from_bool(item.vertical));
            set_property(&object, "rtl", &JsValue::from_bool(item.dir == torcular_layout::TextDirection::Rtl));
            set_property(&object, "textObject", &JsValue::from_f64(f64::from(item.text_object)));
            set_property(&object, "showObject", &JsValue::from_f64(f64::from(item.show_object)));
            set_property(&object, "glyphStart", &JsValue::from_f64(f64::from(item.glyph_start)));
            set_property(&object, "glyphLen", &JsValue::from_f64(f64::from(item.glyph_len)));
            let (line, column, eol, line_text) = line_metadata
                .get(&(index as u32))
                .cloned()
                .unwrap_or((0, 0, item.eol, None));
            set_property(&object, "line", &JsValue::from_f64(f64::from(line)));
            set_property(&object, "column", &JsValue::from_f64(f64::from(column)));
            set_property(&object, "eol", &JsValue::from_bool(eol));
            if let Some(text) = line_text {
                set_property(&object, "lineText", &JsValue::from_str(&text));
            }
            if let Some(entries) = spans_by_item.get(&(index as u32)) {
                let spans = js_sys::Array::new();
                for (line_index, line, span) in entries {
                    let span_text: String = line
                        .text
                        .chars()
                        .skip(span.start as usize)
                        .take((span.end - span.start) as usize)
                        .collect();
                    let (origin_x, origin_y) = map_point(span.origin[0], span.origin[1]);
                    let (end_x, end_y) = map_point(
                        span.origin[0] + span.advance[0],
                        span.origin[1] + span.advance[1],
                    );
                    let advance_x = end_x - origin_x;
                    let advance_y = end_y - origin_y;
                    let piece = js_sys::Object::new();
                    set_property(&piece, "text", &JsValue::from_str(&span_text));
                    set_property(&piece, "originX", &JsValue::from_f64(origin_x));
                    set_property(&piece, "originY", &JsValue::from_f64(origin_y));
                    set_property(&piece, "advanceX", &JsValue::from_f64(advance_x));
                    set_property(&piece, "advanceY", &JsValue::from_f64(advance_y));
                    set_property(
                        &piece,
                        "angle",
                        &JsValue::from_f64(advance_y.atan2(advance_x).to_degrees()),
                    );
                    set_property(&piece, "fontSize", &JsValue::from_f64(span.font_size));
                    set_property(&piece, "rtl", &JsValue::from_bool(span.rtl));
                    set_property(&piece, "vertical", &JsValue::from_bool(span.vertical));
                    set_property(&piece, "line", &JsValue::from_f64(*line_index as f64));
                    set_property(
                        &piece,
                        "spanStart",
                        &JsValue::from_f64(f64::from(span.start)),
                    );
                    set_property(&piece, "spanEnd", &JsValue::from_f64(f64::from(span.end)));
                    if span.start == 0 {
                        set_property(&piece, "lineText", &JsValue::from_str(&line.text));
                    }
                    if span.end as usize == line.text.chars().count() {
                        set_property(&piece, "eol", &JsValue::from_bool(true));
                    }
                    spans.push(&piece);
                }
                set_property(&object, "spans", &spans);
            }
            if let Some(mcid) = item.mcid {
                set_property(&object, "mcid", &JsValue::from_f64(f64::from(mcid)));
            }
            array.push(&object);
        }
        Ok(array)
    }

    fn page_text_lines_impl(&self, page: u32) -> Result<Vec<TextLine>, String> {
        if let Some(cached) = self.text_cache.borrow_mut().get(page) {
            return Ok(cached);
        }
        let info = self.page_info(page)?.clone();
        let search = self.fonts.clone();
        let layout = if let Some(lazy) = &self.lazy {
            let page_document = lazy.page_document(&self.document, &info)?;
            let mut interpreter = Interpreter::for_text_with_search(
                &page_document,
                info.object_id,
                info.index,
                info.page_box.clone(),
                &search,
            );
            interpreter
                .run_page(&page_document, info.object_id)
                .map_err(|error| error.message)?;
            interpreter.finish()
        } else {
            let mut interpreter = Interpreter::for_text_with_search(
                &self.document,
                info.object_id,
                info.index,
                info.page_box.clone(),
                &search,
            );
            interpreter
                .run_page(&self.document, info.object_id)
                .map_err(|error| error.message)?;
            interpreter.finish()
        };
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
        let map_rect = |bbox: torcular_layout::Rect| -> (f64, f64, f64, f64) {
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
            (left, top, right - left, bottom - top)
        };
        // Character ranges for exact search highlights.  A run's text and
        // glyph list normally line up one-to-one; when a synthetic space or a
        // reordered line breaks that mapping the caller falls back to the
        // proportional line box.
        let glyph_boxes = |run: &torcular_layout::TextRun| -> Vec<LineGlyph> {
            let mut cursor = 0usize;
            let mut boxes = Vec::with_capacity(run.glyph_count());
            for index in run.glyphs() {
                let Some(glyph) = layout.glyph(index) else {
                    return Vec::new();
                };
                let chars = layout.text_char_count(glyph.glyph.text);
                if chars == 0 {
                    continue;
                }
                let (left, top, width, height) = map_rect(glyph.bbox_tight);
                boxes.push(LineGlyph {
                    start: cursor,
                    end: cursor + chars,
                    left,
                    top,
                    width,
                    height,
                });
                cursor += chars;
            }
            // A trailing synthetic space (or similar tail) may have no
            // painted glyph; the painted prefix still maps one-to-one, which
            // is all the highlight needs.
            boxes
        };
        let mut line_id = 0usize;
        for block in &layout.blocks {
            for line in &block.lines {
                line_id += 1;
                let line_runs = layout.line_runs(line);
                let first = line_runs.first();
                let line_rtl = line_runs
                    .iter()
                    .any(|run| run.dir == torcular_layout::TextDirection::Rtl);
                // RTL lines keep the logical line text; otherwise each run is
                // its own span so table cells and newspaper columns do not
                // merge into one selectable block.  Line grouping in the
                // layout IR still keeps them on one baseline for text flow.
                let runs: Vec<(
                    String,
                    torcular_layout::Rect,
                    torcular_layout::Point,
                    f64,
                    Vec<LineGlyph>,
                )> = if line_runs.len() > 1 && !line_rtl {
                    line_runs
                        .iter()
                        .filter(|run| !run.text.trim().is_empty())
                        .map(|run| {
                            let mut bbox: Option<torcular_layout::Rect> = None;
                            for index in run.glyphs() {
                                if let Some(glyph) = layout.glyph(index) {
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
                                glyph_boxes(run),
                            )
                        })
                        .collect()
                } else {
                    let glyphs = if !line_rtl && line_runs.len() == 1 {
                        let run = &line_runs[0];
                        if run.text == line.text {
                            glyph_boxes(run)
                        } else {
                            Vec::new()
                        }
                    } else {
                        Vec::new()
                    };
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
                        glyphs,
                    )]
                };
                // Char offsets of each run's text inside the layout-line text,
                // then reattach them to the run tuples.
                let run_texts: Vec<&str> = runs.iter().map(|(text, ..)| text.as_str()).collect();
                let run_offsets = run_char_offsets(&line.text, &run_texts);
                let runs: Vec<_> = runs
                    .into_iter()
                    .zip(run_offsets)
                    .map(|((text, bbox, origin, font_size, glyphs), run_start)| {
                        (text, bbox, origin, font_size, glyphs, run_start)
                    })
                    .collect();
                for (text, bbox, origin, font_size, glyphs, run_start) in runs {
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
                        glyphs,
                        line_id,
                        line_text: line.text.clone(),
                        run_start,
                    });
                }
            }
        }
        self.text_cache.borrow_mut().put(page, lines.clone());
        Ok(lines)
    }

    fn page_info(&self, page: u32) -> Result<&PageInfo, String> {
        self.pages
            .iter()
            .find(|candidate| candidate.index == page)
            .ok_or_else(|| format!("page {page} not found (1..={})", self.pages.len()))
    }

    fn page_display_list(&mut self, info: &PageInfo) -> Result<DisplayList, String> {
        let search = self.fonts.clone();
        if let Some(lazy) = &self.lazy {
            let page_document = lazy.page_document(&self.document, info)?;
            let mut interpreter = Interpreter::for_page_with_search(
                &page_document,
                info.object_id,
                info.index,
                info.page_box.clone(),
                &search,
            );
            interpreter
                .run_page(&page_document, info.object_id)
                .map_err(|error| error.message)?;
            let _ = interpreter.run_annotations(&page_document, info.object_id, &search);
            let (_layout, display_list) = interpreter.finish_page();
            return Ok(display_list);
        }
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

/// Streaming sink for PDF bytes when the embedder fetches them itself.
///
/// A browser can read a `File` or an HTTP resource (including `Range`
/// requests) on the JS side and feed chunks here; `append` is the sequential
/// fast path, `append_at` accepts ranges fetched out of order.  Parsing still
/// happens once in `finish`, so this removes the app-level "read the whole
/// blob, then hand it over" step while the parser remains whole-buffer.  Use
/// [`TorcularDocument::open`] for the one-shot simplified interface.
#[wasm_bindgen]
pub struct PdfLoader {
    bytes: Vec<u8>,
    /// Received byte ranges, sorted, merged and non-overlapping.
    received: Vec<(usize, usize)>,
}

/// Refuse absurdly large assembly buffers up front instead of trapping when
/// wasm memory runs out.
const MAX_LOADER_BYTES: usize = 1 << 30;

#[wasm_bindgen]
impl PdfLoader {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            bytes: Vec::new(),
            received: Vec::new(),
        }
    }

    /// Appends the next sequential chunk; returns the new contiguous length.
    pub fn append(&mut self, chunk: &[u8]) -> Result<u32, JsValue> {
        let offset = self.contiguous_end();
        self.append_at(offset as u32, chunk)?;
        Ok(self.len())
    }

    /// Writes a chunk at an absolute file offset (out-of-order/Range fetch).
    pub fn append_at(&mut self, offset: u32, chunk: &[u8]) -> Result<(), JsValue> {
        let start = offset as usize;
        let end = start
            .checked_add(chunk.len())
            .filter(|end| *end <= MAX_LOADER_BYTES)
            .ok_or_else(|| js_error(format!("PDF larger than {MAX_LOADER_BYTES} bytes")))?;
        if chunk.is_empty() {
            return Ok(());
        }
        if self.bytes.len() < end {
            self.bytes.resize(end, 0);
        }
        self.bytes[start..end].copy_from_slice(chunk);
        self.record(start, end);
        Ok(())
    }

    /// Declares the final file size (JS `File.size` or HTTP `Content-Length`).
    /// Without it a prefix alone looks complete: the loader cannot know that
    /// trailing bytes exist.
    pub fn set_length(&mut self, length: u32) -> Result<(), JsValue> {
        let length = length as usize;
        if length > MAX_LOADER_BYTES {
            return Err(js_error(format!(
                "PDF larger than {MAX_LOADER_BYTES} bytes"
            )));
        }
        if length < self.bytes.len() {
            return Err(js_error(
                "declared length is smaller than the bytes already received",
            ));
        }
        self.bytes.resize(length, 0);
        Ok(())
    }

    /// Total assembled length (may include not-yet-received gaps).
    pub fn len(&self) -> u32 {
        self.bytes.len() as u32
    }

    /// Verifies the signatures over the bytes assembled so far.  Call after
    /// the reader reports complete; a partial buffer cannot verify.
    pub fn verify_signatures(&self) -> Result<js_sys::Array, JsValue> {
        verify_signatures(&self.bytes)
    }

    /// Verify with a host-provided signer SHA-256 pin list.
    pub fn verify_signatures_with_trust(
        &self,
        fingerprints: js_sys::Array,
    ) -> Result<js_sys::Array, JsValue> {
        verify_signatures_with_trust(&self.bytes, fingerprints)
    }

    /// Verify with a host-provided PEM root bundle.
    pub fn verify_signatures_with_trust_pem(&self, pem: &str) -> Result<js_sys::Array, JsValue> {
        verify_signatures_with_trust_pem(&self.bytes, pem)
    }

    /// Bytes actually received so far (progress).
    pub fn received_bytes(&self) -> u32 {
        self.received
            .iter()
            .map(|(start, end)| end - start)
            .sum::<usize>() as u32
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// True when every byte from 0 through `len` has been received.
    pub fn is_complete(&self) -> bool {
        self.missing_ranges_impl().is_empty()
    }

    /// Missing byte ranges as `[[start, length], ...]`, for diagnostics or a
    /// JS retry loop.
    pub fn missing_ranges(&self) -> js_sys::Array {
        let array = js_sys::Array::new();
        for (start, end) in self.missing_ranges_impl() {
            let pair = js_sys::Array::new();
            pair.push(&JsValue::from_f64(start as f64));
            pair.push(&JsValue::from_f64((end - start) as f64));
            array.push(&pair);
        }
        array
    }

    /// Ranges the viewer should fetch first; identical to `missingRanges`
    /// when the file carries no linearization hints.  Each entry is a
    /// `[start, end]` half-open pair, at most `count` of them.
    pub fn priority_ranges(&self, count: usize) -> js_sys::Array {
        let plan = self.range_plan(count);
        let array = js_sys::Array::new();
        for (start, end) in plan.priority {
            let pair = js_sys::Array::new();
            pair.push(&JsValue::from_f64(start as f64));
            pair.push(&JsValue::from_f64(end as f64));
            array.push(&pair);
        }
        array
    }

    /// True when the bytes received so far parse as a linearized PDF whose
    /// primary hint stream decodes to at least one first-page range.
    pub fn has_linearization_hints(&self) -> bool {
        self.range_plan(0).hinted
    }

    /// Parses the assembled document.  Fails when any byte range is missing.
    pub fn finish(self) -> Result<TorcularDocument, JsValue> {
        self.parse(None, false).map_err(js_error)
    }

    pub fn finish_with_password(self, password: &str) -> Result<TorcularDocument, JsValue> {
        self.parse(Some(password), false).map_err(js_error)
    }

    /// Parses a shell document; page objects load on demand while the bytes
    /// stay in the loader.  Encrypted documents must use `finish`.
    pub fn finish_lazy(mut self) -> Result<TorcularDocument, JsValue> {
        if let Some((start, end)) = self.missing_ranges_impl().into_iter().next() {
            return Err(js_error(format!(
                "PDF loader is missing bytes {start}..{end}; feed the remaining ranges before finish"
            )));
        }
        let bytes = std::mem::take(&mut self.bytes);
        TorcularDocument::open_lazy_owned(bytes)
    }

    /// Parses and keeps the source bytes so form values can be saved later.
    pub fn finish_for_editing(self) -> Result<TorcularDocument, JsValue> {
        self.parse(None, true).map_err(js_error)
    }

    pub fn finish_for_editing_with_password(
        self,
        password: &str,
    ) -> Result<TorcularDocument, JsValue> {
        self.parse(Some(password), true).map_err(js_error)
    }

    fn range_plan(&self, count: usize) -> range_plan::RangePlan {
        let received: Vec<(u64, u64)> = self
            .received
            .iter()
            .map(|&(start, end)| (start as u64, end as u64))
            .collect();
        range_plan::plan_ranges(&self.bytes, self.bytes.len() as u64, &received, count)
    }

    fn contiguous_end(&self) -> usize {
        self.received
            .first()
            .filter(|(start, _)| *start == 0)
            .map_or(0, |(_, end)| *end)
    }

    fn record(&mut self, start: usize, end: usize) {
        let mut ranges = std::mem::take(&mut self.received);
        ranges.push((start, end));
        ranges.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
        for (start, end) in ranges {
            match merged.last_mut() {
                Some((_, last_end)) if start <= *last_end => {
                    *last_end = (*last_end).max(end);
                }
                _ => merged.push((start, end)),
            }
        }
        self.received = merged;
    }

    fn missing_ranges_impl(&self) -> Vec<(usize, usize)> {
        let mut missing = Vec::new();
        let mut position = 0usize;
        for (start, end) in &self.received {
            if *start > position {
                missing.push((position, *start));
            }
            position = position.max(*end);
        }
        if position < self.bytes.len() {
            missing.push((position, self.bytes.len()));
        }
        missing
    }

    fn parse(mut self, password: Option<&str>, editing: bool) -> Result<TorcularDocument, String> {
        if let Some((start, end)) = self.missing_ranges_impl().into_iter().next() {
            return Err(format!(
                "PDF loader is missing bytes {start}..{end}; feed the remaining ranges before finish"
            ));
        }
        let file = PdfFile::from_bytes(std::mem::take(&mut self.bytes));
        let document = match password {
            Some(password) => file.document_with_password(Some(password)),
            None => file.document(),
        }
        .map_err(|error| error.to_string())?;
        TorcularDocument::from_document(document, editing.then_some(file))
    }
}

impl Default for PdfLoader {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use torcular_syntax::lopdf::{
        dictionary, Document as LopdfDocument, Object, Stream, StringFormat,
    };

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

    /// Three or more pages whose content streams read `Page <n>`.
    fn pages_pdf(pages: u32) -> Vec<u8> {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let mut kids = Vec::new();
        for number in 1..=pages {
            let content_id = document.add_object(Stream::new(
                dictionary! {},
                format!("BT 12 Tf 72 720 Td (Page {number}) Tj ET").into_bytes(),
            ));
            let page_id = document.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages_id),
                "Contents" => Object::Reference(content_id),
            });
            kids.push(Object::Reference(page_id));
        }
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => i64::from(pages),
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(pages_id),
        });
        document.trailer.set("Root", Object::Reference(catalog_id));
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    fn page_contents(bytes: &[u8]) -> Vec<Vec<u8>> {
        let document = LopdfDocument::load_mem(bytes).expect("parses");
        document
            .get_pages()
            .values()
            .map(|id| {
                let mut content = document.get_page_content(*id);
                while matches!(content.last().copied(), Some(b'\n' | b'\r' | b' ')) {
                    content.pop();
                }
                content
            })
            .collect()
    }

    fn page_rotate(bytes: &[u8], page: u32) -> Option<i64> {
        let document = LopdfDocument::load_mem(bytes).expect("parses");
        let id = *document.get_pages().get(&page).expect("page");
        document
            .get_dictionary(id)
            .expect("page dict")
            .get(b"Rotate")
            .ok()
            .and_then(|value| value.as_i64().ok())
    }

    #[test]
    fn page_operations_round_trip() {
        let source = pages_pdf(3);
        let document = TorcularDocument::open(&source).unwrap();

        let extracted = document.extract_pages("1,3").unwrap();
        let extracted_contents = page_contents(&extracted);
        assert_eq!(extracted_contents.len(), 2);
        assert!(extracted_contents[0].ends_with(b"(Page 1) Tj ET"));
        assert!(extracted_contents[1].ends_with(b"(Page 3) Tj ET"));

        let removed = document.remove_pages("2").unwrap();
        let removed_contents = page_contents(&removed);
        assert_eq!(removed_contents.len(), 2);
        assert!(removed_contents[0].ends_with(b"(Page 1) Tj ET"));
        assert!(removed_contents[1].ends_with(b"(Page 3) Tj ET"));

        let rotated = document.rotate_page(2, 90).unwrap();
        assert_eq!(page_contents(&rotated).len(), 3);
        assert_eq!(page_rotate(&rotated, 2), Some(90));
        assert_eq!(page_rotate(&rotated, 1), None);

        let moved = document.move_page(3, 1).unwrap();
        let moved_contents = page_contents(&moved);
        assert_eq!(moved_contents.len(), 3);
        assert!(moved_contents[0].ends_with(b"(Page 3) Tj ET"));
        assert!(moved_contents[1].ends_with(b"(Page 1) Tj ET"));
        assert!(moved_contents[2].ends_with(b"(Page 2) Tj ET"));

        let merged = document.merge_with(&pages_pdf(1)).unwrap();
        let merged_contents = page_contents(&merged);
        assert_eq!(merged_contents.len(), 4);
        assert!(merged_contents[0].ends_with(b"(Page 1) Tj ET"));
        assert!(merged_contents[3].ends_with(b"(Page 1) Tj ET"));
    }

    /// One page showing two Helvetica runs on one baseline.
    fn text_pdf_runs(first: &str, gap: f64, second: &str) -> Vec<u8> {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let font_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            format!("BT /F1 12 Tf 20 100 Td ({first}) Tj {gap} 0 Td ({second}) Tj ET").into_bytes(),
        ));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => Object::Reference(content_id),
            "Resources" => dictionary! {
                "Font" => dictionary! { "F1" => Object::Reference(font_id) },
            },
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
            "Pages" => Object::Reference(pages_id),
        });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    /// One page showing `text` in Helvetica.
    fn text_pdf(text: &str) -> Vec<u8> {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let font_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            format!("BT /F1 12 Tf 20 100 Td ({text}) Tj ET").into_bytes(),
        ));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => Object::Reference(content_id),
            "Resources" => dictionary! {
                "Font" => dictionary! { "F1" => Object::Reference(font_id) },
            },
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
            "Pages" => Object::Reference(pages_id),
        });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    /// One page with a single text AcroForm field named `name`.
    fn form_pdf() -> Vec<u8> {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let page_id = document.new_object_id();
        let font_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let dr_id = document.add_object(dictionary! {
            "Font" => dictionary! { "Helv" => Object::Reference(font_id) },
        });
        let field_id = document.new_object_id();
        let content_id =
            document.add_object(Stream::new(dictionary! {}, b"0 0 400 300 re S".to_vec()));
        document.objects.insert(
            field_id,
            Object::Dictionary(dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "FT" => "Tx",
                "T" => Object::String(b"name".to_vec().into(), StringFormat::Literal),
                "Rect" => vec![
                    Object::Integer(50),
                    Object::Integer(200),
                    Object::Integer(250),
                    Object::Integer(230),
                ],
                "P" => Object::Reference(page_id),
            }),
        );
        let acroform_id = document.add_object(dictionary! {
            "Fields" => vec![Object::Reference(field_id)],
            "DA" => Object::String(b"/Helv 10 Tf 0 g".to_vec().into(), StringFormat::Literal),
            "DR" => Object::Reference(dr_id),
        });
        document.objects.insert(
            page_id,
            Object::Dictionary(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages_id),
                "Contents" => Object::Reference(content_id),
                "Annots" => vec![Object::Reference(field_id)],
                "Resources" => dictionary! {
                    "Font" => dictionary! { "Helv" => Object::Reference(font_id) },
                },
            }),
        );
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
            "Pages" => Object::Reference(pages_id),
            "AcroForm" => Object::Reference(acroform_id),
        });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    /// A one-page form with two text fields carrying stored values.
    fn two_field_form_pdf() -> Vec<u8> {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let page_id = document.new_object_id();
        let font_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let dr_id = document.add_object(dictionary! {
            "Font" => dictionary! { "Helv" => Object::Reference(font_id) },
        });
        let content_id =
            document.add_object(Stream::new(dictionary! {}, b"0 0 400 300 re S".to_vec()));
        let mut fields = Vec::new();
        let mut field_ids = Vec::new();
        for (index, (name, value)) in [("first", "alpha"), ("second", "beta")]
            .iter()
            .enumerate()
        {
            let field_id = document.new_object_id();
            document.objects.insert(
                field_id,
                Object::Dictionary(dictionary! {
                    "Type" => "Annot",
                    "Subtype" => "Widget",
                    "FT" => "Tx",
                    "T" => Object::String(name.as_bytes().to_vec().into(), StringFormat::Literal),
                    "V" => Object::String(value.as_bytes().to_vec().into(), StringFormat::Literal),
                    "Rect" => vec![
                        Object::Integer(50),
                        Object::Integer(200 - 40 * index as i64),
                        Object::Integer(250),
                        Object::Integer(230 - 40 * index as i64),
                    ],
                    "P" => Object::Reference(page_id),
                }),
            );
            fields.push(Object::Reference(field_id));
            field_ids.push(Object::Reference(field_id));
        }
        let acroform_id = document.add_object(dictionary! {
            "Fields" => fields,
            "DA" => Object::String(b"/Helv 10 Tf 0 g".to_vec().into(), StringFormat::Literal),
            "DR" => Object::Reference(dr_id),
        });
        document.objects.insert(
            page_id,
            Object::Dictionary(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages_id),
                "Contents" => Object::Reference(content_id),
                "Annots" => field_ids,
                "Resources" => dictionary! {
                    "Font" => dictionary! { "Helv" => Object::Reference(font_id) },
                },
            }),
        );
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
            "Pages" => Object::Reference(pages_id),
            "AcroForm" => Object::Reference(acroform_id),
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
    fn form_values_round_trip_through_save() {
        let bytes = form_pdf();
        let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
        let saved = editing
            .save_with_values_impl(
                &[FieldValue {
                    name: "name".to_string(),
                    value: "hello".to_string(),
                }],
                false,
                false,
            )
            .expect("fills and saves");
        let reloaded = TorcularDocument::open(&saved).unwrap();
        let fields = torcular_content::document_form_fields(&reloaded.document);
        let field = fields.iter().find(|field| field.name == "name").unwrap();
        assert_eq!(field.value.as_deref(), Some("hello"));
        assert_eq!(field.page, Some(1));
        assert!(field.rect.is_some());
        assert_eq!(field.widgets.len(), 1);
    }

    #[test]
    fn export_xfdf_lists_both_fields_and_current_values() {
        let bytes = two_field_form_pdf();
        let document = TorcularDocument::open(&bytes).unwrap();
        let xml = document.export_xfdf().unwrap();
        assert!(xml.contains("<fields>"), "{xml}");
        assert!(xml.contains("name=\"first\""), "{xml}");
        assert!(xml.contains("name=\"second\""), "{xml}");
        assert!(xml.contains("<value>alpha</value>"), "{xml}");
        assert!(xml.contains("<value>beta</value>"), "{xml}");
    }

    #[test]
    fn import_xfdf_round_trips_a_changed_value() {
        let bytes = two_field_form_pdf();
        let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
        let xml = editing.export_xfdf().unwrap();
        let changed = xml.replace("<value>alpha</value>", "<value>gamma</value>");
        assert_ne!(changed, xml);
        let saved = editing.import_xfdf(&changed).unwrap();
        let reloaded = TorcularDocument::open(&saved).unwrap();
        let fields = torcular_content::document_form_fields(&reloaded.document);
        let first = fields.iter().find(|field| field.name == "first").unwrap();
        assert_eq!(first.value.as_deref(), Some("gamma"));
        let second = fields.iter().find(|field| field.name == "second").unwrap();
        assert_eq!(second.value.as_deref(), Some("beta"));
    }

    #[test]
    fn import_xfdf_ignores_unknown_fields() {
        let bytes = two_field_form_pdf();
        let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
        let xml = r#"<?xml version="1.0"?>
            <xfdf xmlns="http://ns.adobe.com/xfdf/">
              <fields>
                <field name="first"><value>known</value></field>
                <field name="absent"><value>ignored</value></field>
              </fields>
            </xfdf>"#;
        let saved = editing.import_xfdf(xml).unwrap();
        let reloaded = TorcularDocument::open(&saved).unwrap();
        let fields = torcular_content::document_form_fields(&reloaded.document);
        let first = fields.iter().find(|field| field.name == "first").unwrap();
        assert_eq!(first.value.as_deref(), Some("known"));
        let second = fields.iter().find(|field| field.name == "second").unwrap();
        assert_eq!(second.value.as_deref(), Some("beta"));
    }

    #[test]
    fn import_xfdf_rejects_malformed_xml_without_panicking() {
        let bytes = two_field_form_pdf();
        let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
        let error = editing
            .import_xfdf_impl(
                "<xfdf><fields><field name=\"first\"><value>x</value></wrong></fields></xfdf>",
            )
            .unwrap_err();
        assert!(error.contains("XFDF parse error"), "{error}");
    }

    #[test]
    fn import_xfdf_requires_editing_like_save() {
        let bytes = two_field_form_pdf();
        let document = TorcularDocument::open(&bytes).unwrap();
        let xml = document.export_xfdf().unwrap();
        let xfdf_error = document.import_xfdf_impl(&xml).unwrap_err();
        let save_error = document
            .save_with_values_impl(&[], false, true)
            .unwrap_err();
        assert_eq!(xfdf_error, save_error);
        assert!(xfdf_error.contains("reopen for editing") || xfdf_error.contains("open_for_editing"));
        assert!(xfdf_error.contains("use open_for_editing"), "{xfdf_error}");
    }

    #[test]
    fn search_highlights_the_exact_glyph_span() {
        let document = TorcularDocument::open(&text_pdf("iiii WWWW")).unwrap();
        let lines = document.page_text_lines_impl(1).unwrap();
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        assert!(!line.glyphs.is_empty(), "line has no glyph boxes");
        let hits = document.search_hits_impl("WWWW", Some(1));
        assert_eq!(hits.len(), 1);
        let hit = &hits[0];
        // Helvetica: WWWW is about 73% of `iiii WWWW` and starts near 27%.
        // The old proportional highlight would be 44% wide at 44%.
        assert!(
            hit.left > line.left + line.width * 0.2,
            "left {} line {} width {}",
            hit.left,
            line.left,
            line.width
        );
        assert!(
            hit.width > line.width * 0.6 && hit.width < line.width * 0.9,
            "width {} line width {}",
            hit.width,
            line.width
        );
    }

    #[test]
    fn search_matches_and_highlights_across_runs() {
        // 14 pt Td offset → ~0.28 em gap (inside pdfium's [0.102, 0.6]
        // synthetic-space window); 20 pt was 0.78 em which is a column gap.
        let document = TorcularDocument::open(&text_pdf_runs("iiii", 14.0, "WWWW")).unwrap();
        let lines = document.page_text_lines_impl(1).unwrap();
        // Same baseline: the runs share one layout line even though the
        // selectable layer splits them.
        let line_id = lines[0].line_id;
        assert!(lines.iter().all(|line| line.line_id == line_id));
        let line_width: f64 = lines.iter().map(|line| line.width).sum();
        let hits = document.search_hits_impl("iiii WW", Some(1));
        assert_eq!(hits.len(), 1, "{:?}", lines.iter().map(|l| &l.text));
        let hit = &hits[0];
        assert_eq!(hit.match_start, 0.0);
        // The exact union covers both runs.  W is much wider than i, so
        // 4i+gap+2W is ~65% of the sum-of-widths, not the 78% a proportional
        // slice would give (7 of 9 chars).
        assert!(
            hit.width > line_width * 0.5 && hit.width < line_width * 0.95,
            "{} vs {line_width}",
            hit.width
        );
    }

    #[test]
    fn search_finds_line_text_per_page() {
        let document = TorcularDocument::open(&sample_pdf()).unwrap();
        // JS arrays are not usable in native tests; exercise the matching
        // rule through the same text lines the wasm method walks.
        let lines = document.page_text_lines_impl(1).unwrap();
        assert!(lines
            .iter()
            .any(|line| line.text.to_lowercase().contains("hell")));
        assert!(!lines
            .iter()
            .any(|line| line.text.to_lowercase().contains("absent")));
    }

    #[test]
    fn lazy_open_renders_and_extracts_like_eager() {
        let bytes = sample_pdf();
        let mut eager = TorcularDocument::open(&bytes).unwrap();
        let mut lazy = TorcularDocument::open_lazy(&bytes).unwrap();
        assert_eq!(lazy.page_count(), eager.page_count());
        let eager_tile = eager.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
        let lazy_tile = lazy.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
        assert_eq!(eager_tile, lazy_tile);

        let eager_lines = eager.page_text_lines_impl(1).unwrap();
        let lazy_lines = lazy.page_text_lines_impl(1).unwrap();
        let texts = |lines: &[TextLine]| {
            lines
                .iter()
                .map(|line| line.text.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(texts(&eager_lines), texts(&lazy_lines));
        // The shell holds page dictionaries but not the content stream.
        assert!(lazy.document.objects.len() < eager.document.objects.len());
    }

    #[test]
    fn lazy_open_can_fill_and_save() {
        let bytes = form_pdf();
        let lazy = TorcularDocument::open_lazy(&bytes).unwrap();
        let saved = lazy
            .save_with_values_impl(
                &[FieldValue {
                    name: "name".to_string(),
                    value: "lazy".to_string(),
                }],
                false,
                false,
            )
            .expect("lazy save");
        let reloaded = TorcularDocument::open(&saved).unwrap();
        let fields = torcular_content::document_form_fields(&reloaded.document);
        let field = fields.iter().find(|field| field.name == "name").unwrap();
        assert_eq!(field.value.as_deref(), Some("lazy"));
    }

    /// Outlines resolve named destinations through /Names /Dests; the lazy
    /// closure must fetch that name tree and the page ids, but not the page
    /// dictionaries (and therefore not their content streams).
    /// Name trees nest through /Kids; the accessor must fetch those nodes
    /// while still skipping the embedded file streams themselves.
    #[test]
    fn lazy_attachments_walk_nested_name_trees_without_file_bytes() {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
        });
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let file_stream_id = document.add_object(Stream::new(
            dictionary! { "Type" => "EmbeddedFile" },
            b"hello".to_vec(),
        ));
        let spec_id = document.add_object(dictionary! {
            "Type" => "Filespec",
            "F" => Object::string_literal("a.txt"),
            "UF" => Object::string_literal("a.txt"),
            "EF" => dictionary! { "F" => Object::Reference(file_stream_id) },
        });
        let leaf_id = document.add_object(dictionary! {
            "Names" => vec![Object::string_literal("a.txt"), Object::Reference(spec_id)],
        });
        let tree_id = document.add_object(dictionary! {
            "Kids" => vec![Object::Reference(leaf_id)],
        });
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(pages_id),
            "Names" => dictionary! { "EmbeddedFiles" => Object::Reference(tree_id) },
        });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();

        let lazy = TorcularDocument::open_lazy(&bytes).unwrap();
        let lazy_reader = lazy.lazy.as_ref().unwrap();
        let document = lazy_reader
            .catalog_document(&lazy.document, b"Names", &[b"EF", b"P"])
            .unwrap();
        let attachments = torcular_content::document_attachments(&document);
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].name, "a.txt");
        assert!(!document.objects.contains_key(&file_stream_id));
    }

    #[test]
    fn lazy_outline_resolves_named_destinations_without_page_content() {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf 10 10 Td (body) Tj ET".to_vec(),
        ));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => Object::Reference(content_id),
        });
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let outlines_id = document.new_object_id();
        let item_id = document.new_object_id();
        let dests_id = document.new_object_id();
        document.objects.insert(
            outlines_id,
            Object::Dictionary(dictionary! {
                "Type" => "Outlines",
                "First" => Object::Reference(item_id),
                "Last" => Object::Reference(item_id),
            }),
        );
        document.objects.insert(
            item_id,
            Object::Dictionary(dictionary! {
                "Title" => Object::string_literal("Chapter"),
                "Parent" => Object::Reference(outlines_id),
                "Dest" => Object::string_literal("D1"),
            }),
        );
        document.objects.insert(
            dests_id,
            Object::Dictionary(dictionary! {
                "Names" => vec![
                    Object::string_literal("D1"),
                    Object::Array(vec![
                        Object::Reference(page_id),
                        Object::Name(b"Fit".to_vec().into()),
                    ]),
                ],
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(pages_id),
            "Outlines" => Object::Reference(outlines_id),
            "Names" => dictionary! { "Dests" => Object::Reference(dests_id) },
        });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();

        let lazy = TorcularDocument::open_lazy(&bytes).unwrap();
        let lazy_reader = lazy.lazy.as_ref().unwrap();
        let document = lazy_reader
            .catalog_document(&lazy.document, b"Outlines", &[b"P", b"EF"])
            .unwrap();
        let items = torcular_content::document_outlines(&document).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Chapter");
        assert_eq!(items[0].page, Some(1));
        assert!(!document.objects.contains_key(&content_id));
    }

    #[test]
    fn ranged_shell_renders_like_eager_and_refuses_saving_holes() {
        use torcular_syntax::lopdf::{LoadOptions, RangeSource, Reader};

        #[derive(Debug)]
        struct MemoryRange {
            bytes: Vec<u8>,
        }

        impl RangeSource for MemoryRange {
            fn len(&self) -> usize {
                self.bytes.len()
            }

            fn read(&self, offset: usize, len: usize) -> Result<Vec<u8>, String> {
                self.bytes
                    .get(offset..offset + len)
                    .map(<[u8]>::to_vec)
                    .ok_or_else(|| format!("read {offset}+{len} past end"))
            }
        }

        let bytes = sample_pdf();
        let eager = TorcularDocument::open(&bytes).unwrap();
        let reader = Reader::with_range_source(
            Box::new(MemoryRange {
                bytes: bytes.clone(),
            }),
            LoadOptions::default(),
        )
        .read_shell()
        .unwrap();
        assert!(reader.is_sparse());
        let ranged = TorcularDocument::from_shell_reader(reader).unwrap();
        assert_eq!(ranged.page_count(), eager.page_count());
        let line_texts = |lines: &[TextLine]| {
            lines
                .iter()
                .map(|line| line.text.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            line_texts(&ranged.page_text_lines_impl(1).unwrap()),
            line_texts(&eager.page_text_lines_impl(1).unwrap())
        );
        let error = ranged
            .save_with_values_impl(&[], false, false)
            .expect_err("a sparse buffer must not be serialised");
        assert!(error.contains("range source"), "{error}");
        let annotation_error = ranged
            .add_highlight_impl(1, &[[10.0, 10.0, 20.0, 20.0]], None, false)
            .expect_err("a sparse buffer must not accept annotation edits");
        assert_eq!(annotation_error, error);
    }

    #[test]
    fn lazy_open_resolves_forms_on_demand() {
        let bytes = form_pdf();
        let lazy = TorcularDocument::open_lazy(&bytes).unwrap();
        let form_document = lazy
            .lazy
            .as_ref()
            .unwrap()
            .catalog_document(&lazy.document, b"AcroForm", &[b"P"])
            .unwrap();
        let fields = torcular_content::document_form_fields(&form_document);
        let field = fields.iter().find(|field| field.name == "name").unwrap();
        assert_eq!(field.page, Some(1));
    }

    #[test]
    fn streaming_loader_assembles_sequential_and_range_chunks() {
        let bytes = sample_pdf();
        let half = bytes.len() / 2;

        let mut sequential = PdfLoader::new();
        sequential.set_length(bytes.len() as u32).unwrap();
        sequential.append(&bytes[..half]).unwrap();
        sequential.append(&bytes[half..]).unwrap();
        assert!(sequential.is_complete());
        assert_eq!(sequential.received_bytes() as usize, bytes.len());
        let document = sequential.parse(None, false).unwrap();
        assert_eq!(document.page_count(), 1);

        // Out-of-order ranges, as a JS Range fetcher would deliver them.
        let mut ranged = PdfLoader::new();
        ranged.set_length(bytes.len() as u32).unwrap();
        ranged.append_at(half as u32, &bytes[half..]).unwrap();
        assert!(!ranged.is_complete());
        assert_eq!(ranged.missing_ranges_impl().len(), 1);
        ranged.append_at(0, &bytes[..half]).unwrap();
        assert!(ranged.is_complete());
        let document = ranged.parse(None, false).unwrap();
        assert_eq!(document.page_count(), 1);
    }

    #[test]
    fn streaming_loader_rejects_missing_bytes() {
        let bytes = sample_pdf();
        let half = bytes.len() / 2;
        let mut loader = PdfLoader::new();
        loader.set_length(bytes.len() as u32).unwrap();
        loader.append(&bytes[..half]).unwrap();
        assert!(loader.parse(None, false).is_err());
    }

    #[test]
    fn editing_open_saves_and_read_only_open_refuses() {
        let bytes = sample_pdf();
        let read_only = TorcularDocument::open(&bytes).unwrap();
        assert!(read_only.save_with_values_impl(&[], false, false).is_err());

        let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
        let saved = editing
            .save_with_values_impl(&[], false, false)
            .expect("saves");
        assert!(!saved.is_empty());
        let reloaded = TorcularDocument::open(&saved).unwrap();
        assert_eq!(reloaded.page_count(), 1);
    }

    #[test]
    fn cache_limits_are_configurable_and_respected() {
        let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
        // Defaults
        assert_eq!(document.display_max_pages, 4);
        assert_eq!(document.display_max_bytes, 48 * 1024 * 1024);
        assert_eq!(document.text_cache.borrow().max_pages, 8);
        assert_eq!(document.text_cache.borrow().max_bytes, 8 * 1024 * 1024);
        assert_eq!(torcular_render::image_cache_budget(), 64 * 1024 * 1024);

        // Apply tighter limits directly (setCacheLimits's impl does the same
        // through JsValue on wasm; the fields are the mechanism).
        document.display_max_pages = 1;
        document.text_cache.borrow_mut().max_pages = 1;
        torcular_render::set_image_cache_budget(1024);

        // Render two pages; only the most recent stays cached.
        document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
        document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
        assert!(document.cache.len() <= 1);

        // Text extraction respects the 1-page limit.
        let _ = document.page_text_lines_impl(1).unwrap();
        assert!(document.text_cache.borrow().entries.len() <= 1);

        // Restore defaults.
        document.display_max_pages = 4;
        document.text_cache.borrow_mut().max_pages = 8;
        torcular_render::set_image_cache_budget(64 * 1024 * 1024);
    }

    #[test]
    fn text_cache_speeds_up_repeat_extraction_and_clears_on_evict() {
        let mut document = TorcularDocument::open(&text_pdf("hello cache")).unwrap();
        let first = document.page_text_lines_impl(1).unwrap();
        // Second call comes from the cache; the result is identical.
        let second = document.page_text_lines_impl(1).unwrap();
        assert_eq!(first, second);

        // forget_page clears the text entry together with the others.
        document.forget_page(1).unwrap();
        let lines = document.page_text_lines_impl(1).unwrap();
        assert_eq!(lines, first);

        // clearCache("text") clears only the text cache.
        document.text_cache.borrow_mut().put(1, lines.clone());
        document.clear_cache("text").unwrap();
        assert!(document.text_cache.borrow().entries.is_empty());
        // Other caches are unaffected (there is nothing to check for a
        // one-page doc, but the call must not panic).
        document.clear_cache("display").unwrap();
        document.clear_cache("raster").unwrap();
        document.clear_cache("images").unwrap();
        document.clear_cache("all").unwrap();
        // Unknown kinds are rejected.
        assert!(document.clear_cache_impl("bogus").is_err());
    }

    #[test]
    fn thumbnails_do_not_populate_the_page_render_caches() {
        let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
        let (width, height, pixels) = document.thumbnail_impl(1, 120).unwrap();
        assert!(width > 0 && height > 0);
        assert_eq!(pixels.len(), width as usize * height as usize * 4);
        assert!(document.cache.is_empty());
        assert!(!document.raster_cached());
        // A following page render still builds its own cache.
        document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
        assert!(document.raster_cached());
    }

    #[test]
    fn forgetting_a_page_releases_its_caches_and_rebuilds() {
        let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
        document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
        assert!(document.raster_cached());
        assert!(!document.cache.is_empty());
        document.forget_page(1).unwrap();
        assert!(!document.raster_cached());
        assert!(document.cache.is_empty());
        // Re-rendering after a release rebuilds the display list and bumps
        // the damage token exactly once, like any other cache miss.
        let version = document.page_version_impl(1).unwrap();
        document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
        assert_eq!(document.page_version_impl(1).unwrap(), version + 1);
        assert!(document.raster_cached());
    }

    #[test]
    fn large_pages_bypass_the_full_page_raster() {
        let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
        document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
        assert!(document.raster_cached());

        let mut builder = LopdfDocument::new();
        let pages_id = builder.new_object_id();
        let content_id =
            builder.add_object(Stream::new(dictionary! {}, b"0 0 10 10 re f".to_vec()));
        let page_id = builder.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 4000.into(), 4000.into()],
            "Contents" => content_id,
        });
        builder.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let catalog_id = builder.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        builder.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        builder.save_to(&mut bytes).unwrap();
        let mut large = TorcularDocument::open(&bytes).unwrap();
        let tile = large.render_tile_impl(1, 72.0, 0, 0, 64).unwrap();
        assert_eq!(tile.len(), 64 * 64 * 4);
        assert!(!large.raster_cached());
    }

    #[test]
    fn cache_reuses_the_display_list_and_invalidate_bumps_the_version() {
        let mut document = TorcularDocument::open(&two_page_pdf()).unwrap();
        assert_eq!(document.page_version_impl(1).unwrap(), 0);
        document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
        let renders_after_first = document.render_count();
        assert_eq!(renders_after_first, 1);
        document.render_tile_impl(1, 72.0, 1, 0, 256).unwrap();
        assert_eq!(document.render_count(), renders_after_first);

        // Tiles at another dpi and another page reuse their display lists.
        document.render_tile_impl(1, 144.0, 0, 0, 256).unwrap();
        assert_eq!(document.render_count(), renders_after_first);
        document.render_tile_impl(2, 144.0, 0, 0, 256).unwrap();
        assert_eq!(document.render_count(), renders_after_first + 1);
        document.render_tile_impl(1, 144.0, 0, 0, 256).unwrap();
        assert_eq!(document.render_count(), renders_after_first + 1);

        // Damage: invalidate bumps only that page's version and forces a
        // re-render.
        let before = document.page_version_impl(1).unwrap();
        let other = document.page_version_impl(2).unwrap();
        document.invalidate_impl(1).unwrap();
        assert_eq!(document.page_version_impl(1).unwrap(), before + 1);
        assert_eq!(document.page_version_impl(2).unwrap(), other);
        document.render_tile_impl(1, 144.0, 0, 0, 256).unwrap();
        assert_eq!(document.render_count(), renders_after_first + 2);
    }

    #[test]
    fn thumbnails_keep_the_page_aspect_ratio() {
        let bytes = sample_pdf();
        let mut document = TorcularDocument::open(&bytes).unwrap();
        let (width, height, pixels) = document.thumbnail_impl(1, 120).unwrap();
        assert!((100..=120).contains(&width), "{width}");
        // US Letter is 8.5x11: the height follows the aspect ratio.
        assert!((height as f64 / width as f64 - 792.0 / 612.0).abs() < 0.02);
        assert_eq!(pixels.len(), width as usize * height as usize * 4);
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

    #[test]
    fn user_rect_round_trips_display_rect_for_all_rotations() {
        use torcular_layout::{PageBox, Rect};

        let crop = Rect::new(10_000_000, 20_000_000, 610_000_000, 820_000_000);
        let to_micro = |value: f64| (value * 1_000_000.0).round() as i64;
        let display_input = (37.5, 12.25, 120.0, 18.5);
        let user_input = [52.0, 71.0, 211.0, 133.0];
        for rotate in [0, 90, 180, 270] {
            let info = PageInfo {
                index: 1,
                object_id: (1, 0),
                page_box: PageBox {
                    crop,
                    rotate,
                    ..PageBox::default()
                },
            };
            // display -> user -> display
            let user = user_rect(
                &info,
                display_input.0,
                display_input.1,
                display_input.2,
                display_input.3,
            );
            let user_rect_micro = Rect::new(
                to_micro(user[0]),
                to_micro(user[1]),
                to_micro(user[2]),
                to_micro(user[3]),
            );
            let display = display_rect(&info, user_rect_micro);
            for (expected, actual) in [
                display_input.0,
                display_input.1,
                display_input.2,
                display_input.3,
            ]
            .into_iter()
            .zip([display.0, display.1, display.2, display.3])
            {
                assert!(
                    (expected - actual).abs() < 1e-4,
                    "rotate {rotate}: expected {expected}, got {actual}"
                );
            }
            // user -> display -> user
            let user_micro = Rect::new(
                to_micro(user_input[0]),
                to_micro(user_input[1]),
                to_micro(user_input[2]),
                to_micro(user_input[3]),
            );
            let display = display_rect(&info, user_micro);
            let recovered = user_rect(&info, display.0, display.1, display.2, display.3);
            for (expected, actual) in user_input.into_iter().zip(recovered) {
                assert!(
                    (expected - actual).abs() < 1e-4,
                    "rotate {rotate}: expected {expected}, got {actual}"
                );
            }
        }
    }

    #[test]
    fn annotation_helpers_add_highlight_ink_and_free_text_in_display_space() {
        let bytes = sample_pdf();
        let editing = TorcularDocument::open_for_editing(&bytes).unwrap();

        let highlight_quad = [50.0, 100.0, 200.0, 20.0];
        let saved = editing
            .add_highlight_impl(1, &[highlight_quad], Some("note"), false)
            .unwrap();
        let reloaded = TorcularDocument::open(&saved).unwrap();
        let annotations = reloaded.annotations_impl(Some(1));
        let highlight = annotations
            .iter()
            .find(|annotation| annotation.subtype == "Highlight")
            .expect("highlight annotation");
        assert_eq!(highlight.contents.as_deref(), Some("note"));
        let rect = highlight.rect.expect("highlight rect");
        assert!((rect.0 - 50.0).abs() < 1e-3, "{rect:?}");
        assert!((rect.1 - 100.0).abs() < 1e-3, "{rect:?}");
        assert!((rect.2 - 200.0).abs() < 1e-3, "{rect:?}");
        assert!((rect.3 - 20.0).abs() < 1e-3, "{rect:?}");

        let strokes = vec![vec![(50.0, 60.0), (150.0, 120.0)]];
        let saved = editing
            .add_ink_impl(1, &strokes, [1.0, 0.0, 0.0], 2.0, false)
            .unwrap();
        let reloaded = TorcularDocument::open(&saved).unwrap();
        let annotations = reloaded.annotations_impl(Some(1));
        let ink = annotations
            .iter()
            .find(|annotation| annotation.subtype == "Ink")
            .expect("ink annotation");
        let rect = ink.rect.expect("ink rect");
        assert!((rect.0 - 50.0).abs() < 1e-3, "{rect:?}");
        assert!((rect.1 - 60.0).abs() < 1e-3, "{rect:?}");
        assert!((rect.2 - 100.0).abs() < 1e-3, "{rect:?}");
        assert!((rect.3 - 60.0).abs() < 1e-3, "{rect:?}");

        let saved = editing
            .add_free_text_impl(1, [72.0, 80.0, 200.0, 40.0], "hello", 12.0, false)
            .unwrap();
        let reloaded = TorcularDocument::open(&saved).unwrap();
        let annotations = reloaded.annotations_impl(Some(1));
        let free_text = annotations
            .iter()
            .find(|annotation| annotation.subtype == "FreeText")
            .expect("freetext annotation");
        let rect = free_text.rect.expect("freetext rect");
        assert!((rect.0 - 72.0).abs() < 1e-3, "{rect:?}");
        assert!((rect.1 - 80.0).abs() < 1e-3, "{rect:?}");
        assert!((rect.2 - 200.0).abs() < 1e-3, "{rect:?}");
        assert!((rect.3 - 40.0).abs() < 1e-3, "{rect:?}");
    }

    #[test]
    fn annotation_incremental_save_keeps_original_prefix() {
        let bytes = sample_pdf();
        let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
        let quad = [50.0, 100.0, 200.0, 20.0];
        let incremental = editing.add_highlight_impl(1, &[quad], None, true).unwrap();
        assert!(incremental.starts_with(&bytes));
        assert!(incremental.len() > bytes.len());
        let full = editing.add_highlight_impl(1, &[quad], None, false).unwrap();
        assert!(!full.starts_with(&bytes));
        let reloaded = TorcularDocument::open(&incremental).unwrap();
        assert!(reloaded
            .annotations_impl(Some(1))
            .iter()
            .any(|annotation| annotation.subtype == "Highlight"));
    }

    #[test]
    fn annotation_saves_require_editing_like_form_save() {
        let bytes = sample_pdf();
        let read_only = TorcularDocument::open(&bytes).unwrap();
        let form_error = read_only
            .save_with_values_impl(&[], false, false)
            .unwrap_err();
        let highlight_error = read_only
            .add_highlight_impl(1, &[[50.0, 100.0, 200.0, 20.0]], None, false)
            .unwrap_err();
        let ink_error = read_only
            .add_ink_impl(
                1,
                &[vec![(10.0, 10.0), (20.0, 20.0)]],
                [0.0, 0.0, 0.0],
                1.0,
                false,
            )
            .unwrap_err();
        let free_text_error = read_only
            .add_free_text_impl(1, [72.0, 80.0, 200.0, 40.0], "hello", 12.0, false)
            .unwrap_err();
        assert_eq!(highlight_error, form_error);
        assert_eq!(ink_error, form_error);
        assert_eq!(free_text_error, form_error);
    }
    #[test]
    fn set_metadata_writes_only_the_given_keys_and_keeps_the_prefix() {
        let bytes = sample_pdf();
        let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
        let saved = editing
            .set_metadata_impl(&[("title".to_string(), "Hello".to_string())], true, true)
            .expect("saves");
        assert!(saved.starts_with(&bytes), "incremental keeps the prefix");

        let reloaded = TorcularDocument::open(&saved).unwrap();
        let metadata = torcular_content::document_metadata(&reloaded.document);
        assert_eq!(metadata.title.as_deref(), Some("Hello"));
        // Untouched keys stay absent.
        assert_eq!(metadata.author, None);
    }

    #[test]
    fn set_metadata_ignores_unknown_keys() {
        let bytes = sample_pdf();
        let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
        let saved = editing
            .set_metadata_impl(&[("nonsense".to_string(), "x".to_string())], false, false)
            .expect("saves");
        let reloaded = TorcularDocument::open(&saved).unwrap();
        let metadata = torcular_content::document_metadata(&reloaded.document);
        assert_eq!(metadata.title, None);
    }

    #[test]
    fn apply_redactions_removes_the_text_and_reports_work() {
        let bytes = text_pdf("SECRET");
        let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
        // The fixture paints on a 612x792 page; one full-page region.
        let (saved, report) = editing
            .apply_redactions_impl(&[[1.0, 0.0, 0.0, 612.0, 792.0]], false, false)
            .expect("redacts");
        assert_eq!(report.pages_touched, 1);
        assert!(report.operations_removed > 0, "{report:?}");
        assert!(!report.saved_incrementally, "object removal forces a rewrite");
        assert!(saved.len() > 0);

        let reloaded = TorcularDocument::open(&saved).unwrap();
        let lines = reloaded.page_text_lines_impl(1).unwrap();
        assert!(
            lines.iter().all(|line| !line.text.contains("SECRET")),
            "redacted text must be gone: {lines:?}"
        );
    }

    #[test]
    fn apply_redactions_refuses_a_read_only_handle() {
        let bytes = text_pdf("SECRET");
        let read_only = TorcularDocument::open(&bytes).unwrap();
        let error = read_only
            .apply_redactions_impl(&[[1.0, 0.0, 0.0, 612.0, 792.0]], false, false)
            .unwrap_err();
        let form_error = read_only.save_with_values_impl(&[], false, false).unwrap_err();
        assert_eq!(error, form_error);
    }
    #[test]
    fn add_markup_creates_an_underline_and_keeps_the_prefix() {
        let bytes = text_pdf("under me");
        let editing = TorcularDocument::open_for_editing(&bytes).unwrap();
        let saved = editing
            .add_markup_impl(
                1,
                AnnotSubtype::Underline,
                &[[72.0, 100.0, 80.0, 12.0]],
                [1.0, 0.0, 0.0],
                1.0,
                None,
                true,
            )
            .expect("saves");
        assert!(saved.starts_with(&bytes), "incremental keeps the prefix");

        let reloaded = TorcularDocument::open(&saved).unwrap();
        let annotations = reloaded.annotations_impl(Some(1));
        assert!(
            annotations.iter().any(|annotation| annotation.subtype == "Underline"),
            "expected an underline, got {:?}",
            annotations.iter().map(|a| a.subtype.clone()).collect::<Vec<_>>()
        );
    }
    #[test]
    fn manifest_covers_the_file_and_every_page() {
        let bytes = text_pdf("manifest me");
        let document = TorcularDocument::open_for_editing(&bytes).unwrap();
        let manifest = document.manifest_impl().expect("manifest");
        assert_eq!(manifest.bytes, bytes.len());
        assert_eq!(manifest.pages.len(), 1);
        assert_eq!(manifest.file_sha256.len(), 64);
        assert_eq!(manifest.root_sha256.len(), 64);
    }
}
