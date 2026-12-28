//! Opening: eager, editable, password, lazy/ranged shells, cache limits and clearing.

use super::*;

#[wasm_bindgen]
impl TorcularDocument {
    /// Parses the PDF once and keeps it for later tile renders.
    #[wasm_bindgen(constructor)]
    pub fn open(bytes: &[u8]) -> Result<TorcularDocument, JsValue> {
        let file = PdfFile::from_bytes(bytes.to_vec());
        let document = file.document().map_err(js_error)?;
        Self::from_document(document, None, bytes.len()).map_err(js_error)
    }

    /// Like `open`, but keeps the original bytes so form values can be
    /// written back with `save_with_form_values`.  Costs one copy of the
    /// file in wasm memory; use plain `open` for read-only viewing.
    #[cfg(feature = "edit")]
    pub fn open_for_editing(bytes: &[u8]) -> Result<TorcularDocument, JsValue> {
        let file = PdfFile::from_bytes(bytes.to_vec());
        let document = file.document().map_err(js_error)?;
        Self::from_document(document, Some(file), bytes.len()).map_err(js_error)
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
        Self::from_document(document, None, bytes.len()).map_err(js_error)
    }

    /// `open_for_editing` for a password-protected document.
    #[cfg(feature = "edit")]
    pub fn open_for_editing_with_password(
        bytes: &[u8],
        password: &str,
    ) -> Result<TorcularDocument, JsValue> {
        let file = PdfFile::from_bytes(bytes.to_vec());
        let document = file
            .document_with_password(Some(password))
            .map_err(js_error)?;
        Self::from_document(document, Some(file), bytes.len()).map_err(js_error)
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
    pub(crate) fn open_lazy_owned(bytes: Vec<u8>) -> Result<TorcularDocument, JsValue> {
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
            "previewDisplayPages",
            &JsValue::from_f64(self.preview_cache.len() as f64),
        );
        set_property(
            &object,
            "previewDisplayBytes",
            &JsValue::from_f64(
                self.preview_cache
                    .iter()
                    .map(|entry| entry.bytes)
                    .sum::<usize>() as f64,
            ),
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
        set_property(
            &object,
            "fontEntries",
            &JsValue::from_f64(self.font_cache.entries() as f64),
        );
        set_property(
            &object,
            "fontBytes",
            &JsValue::from_f64(self.font_cache.bytes() as f64),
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

    pub(crate) fn set_cache_limits_impl(&mut self, limits: &JsValue) -> Result<(), String> {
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

    pub(crate) fn clear_cache_impl(&mut self, kind: &str) -> Result<(), String> {
        match kind {
            "display" => {
                self.cache.clear();
                self.preview_cache.clear();
            }
            "raster" => self.raster = None,
            "images" => {
                self.image_cache.clear();
                torcular_render::clear_image_cache();
            }
            "text" => {
                self.text_cache.borrow_mut().clear();
                self.text_items_cache.borrow_mut().clear();
            }
            "all" => {
                self.cache.clear();
                self.preview_cache.clear();
                self.raster = None;
                self.image_cache.clear();
                self.font_cache = FontCache::new();
                torcular_content::clear_legacy_font_cache();
                torcular_render::clear_image_cache();
                self.text_cache.borrow_mut().clear();
                self.text_items_cache.borrow_mut().clear();
            }
            other => {
                return Err(format!(
                    "unknown cache kind {other:?}; expected display/raster/images/text/all"
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn from_shell_reader(reader: Reader<'static>) -> Result<TorcularDocument, JsValue> {
        crate::ps_jit::ensure_registered();
        let document = reader.document.clone();
        let source_size = reader.buffer.len();
        let info = document_info(&document).map_err(|error| js_error(error.to_string()))?;
        let count = info.pages.len();
        Ok(Self {
            document,
            source: None,
            source_size,
            pages: info.pages,
            cache: Vec::new(),
            preview_cache: Vec::new(),
            display_max_pages: DISPLAY_CACHE_PAGES,
            display_max_bytes: DISPLAY_CACHE_BUDGET,
            raster: None,
            fonts: FontSearch::default(),
            image_cache: ImageCache::new(),
            font_cache: FontCache::new(),
            lazy: Some(LazyReader {
                reader: std::cell::RefCell::new(reader),
            }),
            versions: vec![0; count],
            renders: 0,
            render_profile: RenderProfile::default(),
            text_cache: std::cell::RefCell::new(TextCache::new()),
            text_items_cache: std::cell::RefCell::new(Vec::new()),
            js_provider: None,
            host_js_files: std::collections::BTreeMap::new(),
            #[cfg(feature = "js-qjs")]
            qjs: None,
            pending_form_values: std::collections::BTreeMap::new(),
            pending_form_mutations: std::collections::BTreeMap::new(),
            pending_ocg_states: std::collections::BTreeMap::new(),
            pending_document_info: std::collections::BTreeMap::new(),
            pending_page_boxes: Vec::new(),
            pending_page_edits: Vec::new(),
            pending_annotation_edits: Vec::new(),
            pending_document_actions: Vec::new(),
            pending_document_scripts: Vec::new(),
            pending_ocg_order: None,
            pending_watermarks: Vec::new(),
            pending_image_watermarks: Vec::new(),
            pending_icon_edits: Vec::new(),
            page_diagnostics: vec![Vec::new(); count],
        })
    }
}
