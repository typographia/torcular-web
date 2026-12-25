//! Display, raster and text caches plus the lazy range reader.

use super::*;


/// Aggregate timing for the raster path, exposed to hosts as `renderProfile`.
/// Times are milliseconds; `last*` describes the most recent call while the
/// cumulative fields include every call since the last reset.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RenderProfile {
    pub(crate) calls: u64,
    pub(crate) display_ms: f64,
    pub(crate) display_build_ms: f64,
    pub(crate) raster_ms: f64,
    pub(crate) copy_ms: f64,
    pub(crate) total_ms: f64,
    pub(crate) pixels: u64,
    pub(crate) bytes: u64,
    pub(crate) last_display_ms: f64,
    pub(crate) last_display_build_ms: f64,
    pub(crate) last_raster_ms: f64,
    pub(crate) last_copy_ms: f64,
    pub(crate) last_total_ms: f64,
    pub(crate) last_pixels: u64,
    pub(crate) last_bytes: u64,
}

impl RenderProfile {
    pub(crate) fn record(
        &mut self,
        display_ms: f64,
        raster_ms: f64,
        copy_ms: f64,
        total_ms: f64,
        pixels: u64,
        bytes: usize,
    ) {
        self.calls = self.calls.saturating_add(1);
        self.display_ms += display_ms;
        self.raster_ms += raster_ms;
        self.copy_ms += copy_ms;
        self.total_ms += total_ms;
        self.pixels = self.pixels.saturating_add(pixels);
        self.bytes = self.bytes.saturating_add(bytes as u64);
        self.last_display_ms = display_ms;
        self.last_raster_ms = raster_ms;
        self.last_copy_ms = copy_ms;
        self.last_total_ms = total_ms;
        self.last_pixels = pixels;
        self.last_bytes = bytes as u64;
    }

    pub(crate) fn record_display_build(&mut self, build_ms: f64) {
        self.display_build_ms += build_ms;
        self.last_display_build_ms = build_ms;
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

/// The parsed display list of one page, reused by every tile/zoom render.
pub(crate) struct DisplayCache {
    pub(crate) page: u32,
    pub(crate) display: Arc<DisplayList>,
    pub(crate) bytes: usize,
}

/// How many page display lists stay parsed.  A viewer scrolls across a few
/// pages at a time; keeping a handful avoids re-interpreting on every page
/// turn without letting a 1000-page document pin memory.
pub(crate) const DISPLAY_CACHE_PAGES: usize = 4;

/// Byte budget for the parsed page display lists.  `DISPLAY_CACHE_PAGES`
/// alone lets four image-heavy pages pin hundreds of megabytes; this keeps
/// the cache at a bounded working set even when individual pages are large.
pub(crate) const DISPLAY_CACHE_BUDGET: usize = 48 * 1024 * 1024;

/// Thumbnail parsing already builds a page display list.  Keep a bounded
/// secondary cache for those lists so a later full-page render can reuse the
/// parse instead of rebuilding it.  This cache is separate from the four-page
/// render cache, so a thumbnail sweep cannot evict the current reading window.
pub(crate) const PREVIEW_DISPLAY_CACHE_PAGES: usize = 256;
pub(crate) const PREVIEW_DISPLAY_CACHE_BUDGET: usize = 64 * 1024 * 1024;

/// A full-page raster kept for pages small enough to afford one.  Large
/// pages (high dpi, poster sizes) bypass it and rasterise tile by tile, so
/// the working set stays bounded.
pub(crate) struct RasterCache {
    pub(crate) page: u32,
    pub(crate) dpi: f32,
    pub(crate) rgba: Vec<u8>,
}

/// Upper bound for a cached full-page raster (RGBA bytes).  Above it the
/// tile path is used even though it re-walks the display list per tile.
pub(crate) const FULL_RASTER_BUDGET: usize = 48 * 1024 * 1024;

/// A cached page's extracted text lines (search index / text layer source).
/// Unlike the display list this is cheap to rebuild but expensive to parse
/// on a range reader, so caching it avoids repeated object-fetches when the
/// viewer re-queries text (search, zoom, selection rebuild).
pub(crate) struct TextCacheEntry {
    pub(crate) page: u32,
    pub(crate) lines: Vec<TextLine>,
    pub(crate) bytes: usize,
}

/// LRU text-line cache, bounded by page count and bytes.  JS controls
/// eviction via `clearCache("text")` and `forgetPage` (which clears the
/// entry together with the display/raster caches).
pub(crate) struct TextCache {
    pub(crate) entries: Vec<TextCacheEntry>,
    pub(crate) bytes: usize,
    pub(crate) max_pages: usize,
    pub(crate) max_bytes: usize,
}

/// How many pages of extracted text stay cached (search, text layer).
pub(crate) const TEXT_CACHE_PAGES: usize = 8;
/// How many pages of built item-level text-layer objects stay cached.  A zoom
/// or rotate rebuild asks for the same page's items again; rebuilding the
/// layout and thousands of JS objects for every page is pure work.
pub(crate) const TEXT_ITEMS_CACHE_PAGES: usize = 4;
pub(crate) const TEXT_CACHE_BUDGET: usize = 8 * 1024 * 1024;

impl TextCache {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
            bytes: 0,
            max_pages: TEXT_CACHE_PAGES,
            max_bytes: TEXT_CACHE_BUDGET,
        }
    }

    pub(crate) fn get(&mut self, page: u32) -> Option<Vec<TextLine>> {
        let position = self.entries.iter().position(|entry| entry.page == page)?;
        let entry = self.entries.remove(position);
        self.entries.push(entry);
        self.entries.last().map(|entry| entry.lines.clone())
    }

    pub(crate) fn put(&mut self, page: u32, lines: Vec<TextLine>) {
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

    pub(crate) fn forget(&mut self, page: u32) {
        if let Some(position) = self.entries.iter().position(|entry| entry.page == page) {
            let removed = self.entries.remove(position);
            self.bytes = self.bytes.saturating_sub(removed.bytes);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    pub(crate) fn estimated_bytes(lines: &[TextLine]) -> usize {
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
pub(crate) const MAX_TILE: u32 = 4096;

/// A browser callback `(offset, length) -> Uint8Array` used as the engine's
/// random-access source.  The callback is synchronous by design: the parser
/// asks for bytes in the middle of a parse, so a worker hands it sync-XHR or
/// FileReaderSync results.
#[cfg(target_arch = "wasm32")]
pub(crate) struct JsRangeSource {
    pub(crate) length: usize,
    pub(crate) read: js_sys::Function,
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
pub(crate) fn js_value_message(value: &JsValue) -> String {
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
pub(crate) struct LazyReader {
    pub(crate) reader: std::cell::RefCell<Reader<'static>>,
}

impl LazyReader {
    /// Builds the closure but never fetches the page dictionaries in
    /// `skip_pages`.  A catalog accessor only needs page object *ids* (to map
    /// a destination), and following a page dictionary would pull in its
    /// content stream, fonts and images - the whole document for an outline.
    pub(crate) fn closure_with_pages(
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
    pub(crate) fn page_document(
        &self,
        shell: &Document,
        page: &PageInfo,
    ) -> Result<Document, String> {
        let skip_pages: HashSet<_> = shell
            .get_pages()
            .values()
            .copied()
            .filter(|id| *id != page.object_id)
            .collect();
        self.closure_with_pages(shell, &[page.object_id], &[], &skip_pages)
    }

    pub(crate) fn catalog_document(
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

pub(crate) fn collect_dict_refs(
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
pub(crate) fn collect_refs(
    object: &LopdfObject,
    skip: &[&[u8]],
    out: &mut Vec<torcular_syntax::ObjectId>,
) {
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
