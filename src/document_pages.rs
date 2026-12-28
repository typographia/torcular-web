//! Structural page operations, host fonts, the JS provider and form field actions.

use super::*;

#[wasm_bindgen]
impl TorcularDocument {
    /// Returns a full document for a structural page edit.  Lazy documents
    /// are materialised from their held bytes; a sparse range load cannot be
    /// saved and is rejected, like `save_with_form_values`.
    pub(crate) fn structural_document(&self) -> Result<Document, String> {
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
    #[cfg(feature = "edit")]
    pub fn extract_pages(&self, spec: &str) -> Result<Vec<u8>, JsValue> {
        let pages = parse_page_spec(spec).map_err(js_error)?;
        let document = self.structural_document().map_err(js_error)?;
        torcular_write::pages::extract_pages(&document, &pages)
            .map_err(|error| js_error(error.to_string()))
    }

    /// Merges `other` after this document into a new PDF and returns its
    /// bytes.  The other document is parsed with an empty password.
    #[wasm_bindgen(js_name = mergeWith)]
    #[cfg(feature = "edit")]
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
    #[cfg(feature = "edit")]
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
    #[cfg(feature = "edit")]
    pub fn rotate_page(&self, page: u32, deg: i32) -> Result<Vec<u8>, JsValue> {
        let mut document = self.structural_document().map_err(js_error)?;
        torcular_write::pages::rotate_page(&mut document, page, deg)
            .map_err(|error| js_error(error.to_string()))?;
        save_document_bytes(document).map_err(js_error)
    }

    /// Moves the 1-based `from` page so it starts at `to` and returns the
    /// edited PDF bytes.  The handle itself is unchanged.
    #[wasm_bindgen(js_name = movePage)]
    #[cfg(feature = "edit")]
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

    /// Inserts a blank page before the 1-based `before` page (omitted
    /// appends) and returns the edited PDF bytes.  The handle is unchanged.
    #[wasm_bindgen(js_name = insertBlankPage)]
    #[cfg(feature = "edit")]
    pub fn insert_blank_page(
        &self,
        before: Option<u32>,
        width: Option<f64>,
        height: Option<f64>,
    ) -> Result<Vec<u8>, JsValue> {
        let before = match before {
            Some(page) if page >= 1 => page as i32 - 1,
            Some(_) => return Err(js_error("before must be a 1-based page number")),
            None => -1,
        };
        let width = width.unwrap_or(612.0);
        let height = height.unwrap_or(792.0);
        if !width.is_finite() || width <= 0.0 || !height.is_finite() || height <= 0.0 {
            return Err(js_error("page width and height must be positive"));
        }
        let mut document = self.structural_document().map_err(js_error)?;
        torcular_write::pages::insert_blank_page(&mut document, before, width, height)
            .map_err(|error| js_error(error.to_string()))?;
        save_document_bytes(document).map_err(js_error)
    }

    /// Appends pages from `other` (all pages, or the 1-based `spec` range)
    /// and returns the edited PDF bytes.  The handle is unchanged.
    #[wasm_bindgen(js_name = importPages)]
    #[cfg(feature = "edit")]
    pub fn import_pages(
        &self,
        other: &[u8],
        spec: Option<String>,
    ) -> Result<Vec<u8>, JsValue> {
        let selection = match spec {
            Some(spec) => {
                let pages = parse_page_spec(&spec).map_err(js_error)?;
                if pages.is_empty() {
                    return Err(js_error("page spec is empty"));
                }
                if !pages
                    .iter()
                    .enumerate()
                    .all(|(position, page)| *page == pages[0] + position as u32)
                {
                    return Err(js_error("importPages needs a contiguous page range"));
                }
                torcular_write::pages::PageSelection::Indices(pages)
            }
            None => torcular_write::pages::PageSelection::All,
        };
        let other_file = PdfFile::from_bytes(other.to_vec());
        let other = other_file.document().map_err(js_error)?;
        let mut document = self.structural_document().map_err(js_error)?;
        torcular_write::pages::import_pages(&mut document, &other, selection)
            .map_err(|error| js_error(error.to_string()))?;
        save_document_bytes(document).map_err(js_error)
    }

    #[cfg(feature = "edit")]
    pub(crate) fn set_page_labels_impl(&self, values: &[String]) -> Result<Vec<u8>, String> {
        let mut document = self.structural_document()?;
        torcular_write::pages::set_page_labels(&mut document, values)
            .map_err(|error| error.to_string())?;
        save_document_bytes(document)
    }

    /// Replaces `/PageLabels` with explicit labels (one per page; an empty
    /// array removes the tree) and returns the edited PDF bytes.
    #[wasm_bindgen(js_name = setPageLabels)]
    #[cfg(feature = "edit")]
    pub fn set_page_labels(&self, labels: js_sys::Array) -> Result<Vec<u8>, JsValue> {
        let mut values = Vec::with_capacity(labels.length() as usize);
        for value in labels.iter() {
            let Some(label) = value.as_string() else {
                return Err(js_error("page labels must be strings"));
            };
            values.push(label);
        }
        self.set_page_labels_impl(&values).map_err(js_error)
    }

    /// Sets a page's `/Tabs` order (`R`, `C`, `S` or long names).
    #[wasm_bindgen(js_name = setPageTabOrder)]
    #[cfg(feature = "edit")]
    pub fn set_page_tab_order(&self, page: u32, order: &str) -> Result<Vec<u8>, JsValue> {
        let mut document = self.structural_document().map_err(js_error)?;
        torcular_write::pages::set_page_tab_order(&mut document, page, order)
            .map_err(|error| js_error(error.to_string()))?;
        save_document_bytes(document).map_err(js_error)
    }

    /// Sets a page `/AA` JavaScript action (`open`/`close`); pass `None` for
    /// `script` to remove the action.
    #[wasm_bindgen(js_name = setPageAction)]
    #[cfg(feature = "edit")]
    pub fn set_page_action(
        &self,
        page: u32,
        trigger: &str,
        script: Option<String>,
    ) -> Result<Vec<u8>, JsValue> {
        let index = page
            .checked_sub(1)
            .ok_or_else(|| js_error("page must be 1-based"))?;
        let remove = script.as_deref().map(str::is_empty).unwrap_or(true);
        let script = script.unwrap_or_default();
        let mut document = self.structural_document().map_err(js_error)?;
        torcular_write::pages::set_page_action(&mut document, index, trigger, &script, remove)
            .map_err(|error| js_error(error.to_string()))?;
        save_document_bytes(document).map_err(js_error)
    }

    /// Sets or removes `/Trans`/`/Dur` over a contiguous 1-based page range
    /// (omitted spec = all pages).
    #[wasm_bindgen(js_name = setPageTransitions)]
    #[cfg(feature = "edit")]
    pub fn set_page_transitions(
        &self,
        spec: Option<String>,
        transition: Option<String>,
        duration: Option<f64>,
        trans_duration: Option<f64>,
    ) -> Result<Vec<u8>, JsValue> {
        let document = self.structural_document().map_err(js_error)?;
        let (start, end) = match spec {
            Some(spec) => {
                let pages = parse_page_spec(&spec).map_err(js_error)?;
                if pages.is_empty() {
                    return Err(js_error("page spec is empty"));
                }
                if !pages
                    .iter()
                    .enumerate()
                    .all(|(position, page)| *page == pages[0] + position as u32)
                {
                    return Err(js_error(
                        "setPageTransitions needs a contiguous page range",
                    ));
                }
                (pages[0] - 1, pages[pages.len() - 1] - 1)
            }
            None => (
                0,
                document
                    .get_pages()
                    .len()
                    .saturating_sub(1) as u32,
            ),
        };
        let transition = transition.unwrap_or_else(|| "none".to_string());
        let remove = matches!(transition.as_str(), "none" | "Replace");
        let duration = duration.unwrap_or(3.0);
        let trans_duration = trans_duration.unwrap_or(1.0);
        if !duration.is_finite()
            || !trans_duration.is_finite()
            || trans_duration < 0.0
        {
            return Err(js_error(
                "duration must be finite and transDuration non-negative",
            ));
        }
        let mut document = document;
        torcular_write::pages::set_page_transitions(
            &mut document,
            start,
            end,
            remove,
            if remove { -1.0 } else { duration },
            &transition,
            trans_duration,
        )
        .map_err(|error| js_error(error.to_string()))?;
        save_document_bytes(document).map_err(js_error)
    }

    pub(crate) fn from_document(
        document: Document,
        source: Option<PdfFile>,
        source_size: usize,
    ) -> Result<Self, String> {
        crate::ps_jit::ensure_registered();
        let info = document_info(&document).map_err(|error| error.to_string())?;
        let count = info.pages.len();
        Ok(Self {
            document,
            source,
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
            lazy: None,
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
            || cfg!(all(feature = "js-browser", target_arch = "wasm32"))
            || cfg!(feature = "js-qjs")
    }

    /// Registers explicit host bytes for an Acrobat host-file path.
    ///
    /// Scripts such as `button.buttonImportIcon("/icons/logo.png", 1)` resolve
    /// only paths registered here; the wasm core performs no filesystem or
    /// network access.  `format` is an optional image hint (`png`/`jpeg` or
    /// MIME); omitted formats are sniffed from PNG/JPEG signatures by the
    /// writer.  Registering an existing path replaces its bytes.
    #[wasm_bindgen(js_name = registerJsFile)]
    pub fn register_js_file(
        &mut self,
        path: &str,
        data: &[u8],
        format: Option<String>,
    ) -> Result<(), JsValue> {
        self.register_js_file_impl(path, data, format)
            .map_err(js_error)
    }

    pub(crate) fn register_js_file_impl(
        &mut self,
        path: &str,
        data: &[u8],
        format: Option<String>,
    ) -> Result<(), String> {
        const MAX_HOST_PATH_LEN: usize = 4096;
        const MAX_HOST_FILE_BYTES: usize = 16 * 1024 * 1024;
        const MAX_HOST_FILES: usize = 128;
        if path.is_empty() || path.len() > MAX_HOST_PATH_LEN {
            return Err("host file path must be 1..=4096 bytes".to_string());
        }
        if data.is_empty() || data.len() > MAX_HOST_FILE_BYTES {
            return Err("host file data must be 1..=16 MiB".to_string());
        }
        if !self.host_js_files.contains_key(path) && self.host_js_files.len() >= MAX_HOST_FILES {
            return Err("at most 128 host files may be registered".to_string());
        }
        let mut file = js::HostFile::new(path, data.to_vec());
        if let Some(format) = format.filter(|value| !value.trim().is_empty()) {
            file = file.with_format(format.trim().to_string());
        }
        self.host_js_files.insert(path.to_string(), file);
        Ok(())
    }

    /// Clears every host file registered with [`Self::register_js_file`].
    #[wasm_bindgen(js_name = clearJsFiles)]
    pub fn clear_js_files(&mut self) {
        self.host_js_files.clear();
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
    /// `event.rc` decision as a boolean for `validate`/`keystroke`.  An
    /// accepted `validate` rewritten value (and any field-object writes) is
    /// also kept in the handle's pending form state, so `form_fields()`,
    /// `export_xfdf()` and `save_with_form_values()` see it.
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

    /// Runs one field action and returns the full result as
    /// `{accepted, rc, value, updates: [{name, value}], alerts}`.
    pub fn run_field_action_result(
        &mut self,
        field_name: &str,
        action: &str,
    ) -> Result<JsValue, JsValue> {
        let result = self
            .run_field_action_impl(field_name, action, None)
            .map_err(js_error)?;
        Ok(action_result_to_js(&result))
    }

    /// Validates a field and returns `{accepted, rc, value, updates, alerts}`.
    /// When accepted, `value` is the rewritten value that was also queued for
    /// the next save.
    pub fn run_field_validate(&mut self, field_name: &str) -> Result<JsValue, JsValue> {
        let result = self
            .run_field_action_impl(field_name, "validate", None)
            .map_err(js_error)?;
        Ok(action_result_to_js(&result))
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

    /// JavaScript actions exposed by the catalog and pages as
    /// `{open, events, pages}`; `events` keeps the raw `/AA` keys (`WC`,
    /// `WS`, `DS`, `WP`) and `pages` is keyed by the 1-based page number.
    /// Merely listing actions never executes them.
    #[wasm_bindgen(js_name = documentActions)]
    pub fn document_actions(&self) -> js_sys::Object {
        let actions = self.document_actions_impl();
        let object = js_sys::Object::new();
        set_optional_string(&object, "open", actions.open.as_deref());
        let events = js_sys::Object::new();
        for (event, script) in &actions.events {
            set_property(&events, event, &JsValue::from_str(script));
        }
        set_property(&object, "events", &events);
        let pages = js_sys::Object::new();
        for (number, page) in &actions.pages {
            let item = js_sys::Object::new();
            set_optional_string(&item, "open", page.open.as_deref());
            set_optional_string(&item, "close", page.close.as_deref());
            let value: JsValue = item.into();
            set_property(&pages, &number.to_string(), &value);
        }
        set_property(&object, "pages", &pages);
        object
    }

    /// Explicitly runs the catalog `/OpenAction` JavaScript (if present) and
    /// returns `{accepted, rc, value, updates, alerts}`.  Opening a document
    /// never runs scripts implicitly.
    #[wasm_bindgen(js_name = runOpenAction)]
    pub fn run_open_action(&mut self) -> Result<JsValue, JsValue> {
        let result = self
            .run_document_script_from_event("open")
            .map_err(js_error)?;
        Ok(action_result_to_js(&result))
    }

    /// Explicitly runs a catalog `/AA` document event.  Accepts `WillClose`,
    /// `WillSave`, `DidSave`, `WillPrint`, `DidPrint`, their raw PDF keys
    /// (`WC`, `WS`, `DS`, `WP`, `DP`) or `open`/`OpenAction`.
    #[wasm_bindgen(js_name = runDocumentAction)]
    pub fn run_document_action(&mut self, event: &str) -> Result<JsValue, JsValue> {
        let result = self
            .run_document_script_from_event(event)
            .map_err(js_error)?;
        Ok(action_result_to_js(&result))
    }

    /// `runDocumentEvent` alias for [`Self::run_document_action`].
    pub fn run_document_event(&mut self, event: &str) -> Result<JsValue, JsValue> {
        self.run_document_action(event)
    }

    /// Explicitly runs a page `/AA` action (`open` / `PageOpen` or `close` /
    /// `PageClose`) for the 1-based `page`, returning the action result object.
    #[wasm_bindgen(js_name = runPageAction)]
    pub fn run_page_action(&mut self, page: u32, action: &str) -> Result<JsValue, JsValue> {
        let (kind, name, page_index, script) =
            self.page_action_script(page, action).map_err(js_error)?;
        let result = self
            .run_document_script(kind, name, Some(page_index), &script)
            .map_err(js_error)?;
        Ok(action_result_to_js(&result))
    }

    /// `actionScripts` alias for [`Self::document_actions`].
    pub fn action_scripts(&self) -> js_sys::Object {
        self.document_actions()
    }

    /// Convenience wrapper for the page-open `/AA /O` action.
    pub fn run_page_open_action(&mut self, page: u32) -> Result<JsValue, JsValue> {
        self.run_page_action(page, "open")
    }

    /// Convenience wrapper for the page-close `/AA /C` action.
    pub fn run_page_close_action(&mut self, page: u32) -> Result<JsValue, JsValue> {
        self.run_page_action(page, "close")
    }

    /// Runs the document's `/CO` calculation chain explicitly (also triggered
    /// after an accepted field validate and by `doc.calculateNow()`).  Returns
    /// one `{name, accepted, value, formatted, updates, alerts}` entry per
    /// calculated field in order.  Merely listing actions never runs scripts.
    #[wasm_bindgen(js_name = runCalculateNow)]
    pub fn run_calculate_now(&mut self) -> Result<JsValue, JsValue> {
        let outcomes = self
            .run_calculation_chain_impl("", false)
            .map_err(js_error)?;
        Ok(calculation_outcomes_to_js(&outcomes))
    }

    fn calculation_plan(&self) -> (Vec<FormField>, Vec<String>, js::DocumentMeta, u32) {
        self.with_action_document(|document| {
            let fields = self.apply_pending_form_fields(document);
            let info = torcular_content::forms::document_form_info(document);
            let mut order = Vec::new();
            for id in &info.calculation_order {
                if let Some(field) = fields.iter().find(|field| field.object_id == Some(*id)) {
                    order.push(field.name.clone());
                }
            }
            if order.is_empty() {
                for field in &fields {
                    if field.actions.calculate.is_some() {
                        order.push(field.name.clone());
                    }
                }
            }
            let meta = self.document_meta(document);
            (fields, order, meta, self.pages.len() as u32)
        })
    }

    fn run_calculation_chain_impl(
        &mut self,
        trigger: &str,
        selection_changed: bool,
    ) -> Result<Vec<FieldCalculation>, String> {
        if self.calculation_plan().1.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(host) = self.js_provider.take() {
            let result = {
                let mut provider = DocumentHostProvider {
                    callback: &host.callback,
                };
                self.run_calculation_chain_with_provider(trigger, selection_changed, &mut provider)
            };
            self.js_provider = Some(host);
            return result;
        }
        #[cfg(all(feature = "js-browser", target_arch = "wasm32"))]
        {
            let mut provider = BrowserJsProvider;
            return self.run_calculation_chain_with_provider(
                trigger,
                selection_changed,
                &mut provider,
            );
        }
        #[cfg(all(
            feature = "js-qjs",
            not(all(feature = "js-browser", target_arch = "wasm32"))
        ))]
        {
            if self.qjs.is_none() {
                self.qjs = Some(js::qjs::QjsProvider::new().map_err(|error| error.to_string())?);
            }
            let mut qjs = self.qjs.take().expect("initialised above");
            let result =
                self.run_calculation_chain_with_provider(trigger, selection_changed, &mut qjs);
            self.qjs = Some(qjs);
            return result;
        }
        #[cfg(not(any(
            feature = "js-qjs",
            all(feature = "js-browser", target_arch = "wasm32")
        )))]
        {
            let _ = (trigger, selection_changed);
            Err(js::JsError::Unavailable.to_string())
        }
    }

    fn field_calculation_event(
        &self,
        field: &FormField,
        value: &str,
        page_count: u32,
        meta: &js::DocumentMeta,
    ) -> js::FieldEvent {
        let mut event =
            js::FieldEvent::new(field.name.clone(), js::JsValue::String(value.to_string()))
                .with_target(field.name.clone())
                .with_page(field.page.map(|page| page.saturating_sub(1)))
                .with_page_count(page_count)
                .with_document(meta.clone());
        event.field_type = field_type_name(field).to_string();
        if let Some(markup) = &field.rich_text {
            event = event.with_rich_value(vec![markup.clone()]);
        }
        event
    }

    pub(crate) fn run_calculation_chain_with_provider(
        &mut self,
        trigger: &str,
        selection_changed: bool,
        provider: &mut dyn js::JsProvider,
    ) -> Result<Vec<FieldCalculation>, String> {
        let (initial_fields, order, meta, page_count) = self.calculation_plan();
        let mut outcomes = Vec::new();
        for name in order {
            let fields_now = if outcomes.is_empty() {
                initial_fields.clone()
            } else {
                self.current_form_fields()
            };
            let Some(field) = fields_now.iter().find(|field| field.name == name).cloned() else {
                continue;
            };
            let is_text = field.field_type == torcular_content::FieldType::Text;
            let is_combo =
                field.field_type == torcular_content::FieldType::Choice && field.choice_is_combo;
            let is_list =
                field.field_type == torcular_content::FieldType::Choice && !field.choice_is_combo;
            let list_selection = selection_changed && (trigger.is_empty() || trigger == field.name);
            if !(is_text || is_combo || (is_list && list_selection)) {
                continue;
            }
            let Some(script) = field.actions.calculate.clone() else {
                continue;
            };
            let saved_pending = self.pending_form_values.get(&field.name).cloned();
            let saved_mutation = self.pending_form_mutations.get(&field.name).cloned();
            let base_value = saved_pending
                .clone()
                .or_else(|| field.value.clone())
                .unwrap_or_default();
            let event = self.with_script_context(
                self.field_calculation_event(&field, &base_value, page_count, &meta),
                &script,
            );
            let entries = self.action_entries_for(&fields_now);
            let calculated = js::run_action(
                provider,
                js::ActionKind::Calculate,
                &event,
                &script,
                &entries,
            )
            .map_err(|error| error.to_string())?;
            let mut alerts = calculated.alerts.clone();
            let mut updates = calculated.updates.clone();
            if !calculated.accepted {
                outcomes.push(FieldCalculation {
                    name: field.name.clone(),
                    accepted: false,
                    value: self
                        .pending_form_values
                        .get(&field.name)
                        .cloned()
                        .or_else(|| field.value.clone()),
                    formatted: None,
                    updates,
                    alerts,
                });
                continue;
            }
            self.record_action_result(js::ActionKind::Calculate, &field.name, &calculated);
            let mut value = self
                .pending_form_values
                .get(&field.name)
                .cloned()
                .unwrap_or_else(|| base_value.clone());
            let mut accepted = true;
            if let Some(validate_script) = field.actions.validate.clone() {
                let validate_event = self.with_script_context(
                    self.field_calculation_event(&field, &value, page_count, &meta),
                    &validate_script,
                );
                let validation_fields = self.current_form_fields();
                let validate_entries = self.action_entries_for(&validation_fields);
                let validation = js::run_action(
                    provider,
                    js::ActionKind::Validate,
                    &validate_event,
                    &validate_script,
                    &validate_entries,
                )
                .map_err(|error| error.to_string())?;
                alerts.extend(validation.alerts.clone());
                if !validation.accepted {
                    accepted = false;
                    match &saved_pending {
                        Some(previous) => {
                            self.pending_form_values
                                .insert(field.name.clone(), previous.clone());
                        }
                        None => {
                            self.pending_form_values.remove(&field.name);
                        }
                    }
                    match &saved_mutation {
                        Some(previous) => {
                            self.pending_form_mutations
                                .insert(field.name.clone(), previous.clone());
                        }
                        None => {
                            self.pending_form_mutations.remove(&field.name);
                        }
                    }
                    outcomes.push(FieldCalculation {
                        name: field.name.clone(),
                        accepted: false,
                        value: saved_pending.or_else(|| field.value.clone()),
                        formatted: None,
                        updates,
                        alerts,
                    });
                    continue;
                }
                self.record_action_result(js::ActionKind::Validate, &field.name, &validation);
                updates.extend(validation.updates.clone());
                value = self
                    .pending_form_values
                    .get(&field.name)
                    .cloned()
                    .unwrap_or(value);
            }
            let mut formatted = None;
            if let Some(format_script) = field.actions.format.clone() {
                let format_event = self.with_script_context(
                    self.field_calculation_event(&field, &value, page_count, &meta),
                    &format_script,
                );
                let format_fields = self.current_form_fields();
                let format_entries = self.action_entries_for(&format_fields);
                let format = js::run_action(
                    provider,
                    js::ActionKind::Format,
                    &format_event,
                    &format_script,
                    &format_entries,
                )
                .map_err(|error| error.to_string())?;
                alerts.extend(format.alerts.clone());
                updates.extend(format.updates.clone());
                self.record_action_result(js::ActionKind::Format, &field.name, &format);
                if let Some(display) = format.value_string() {
                    formatted = Some(display);
                }
            }
            outcomes.push(FieldCalculation {
                name: field.name.clone(),
                accepted,
                value: self
                    .pending_form_values
                    .get(&field.name)
                    .cloned()
                    .or_else(|| Some(value)),
                formatted,
                updates,
                alerts,
            });
        }
        Ok(outcomes)
    }

    /// Resolves the named field's `/A` `/SubmitForm` action (or the
    /// document-level AcroForm submit action when `field_name` is None)
    /// and builds the submit request payload.
    pub(crate) fn build_submit_form_request_impl(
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
        let action_object = action_object
            .ok_or_else(|| "no submit-form action on the field or the AcroForm".to_string())?;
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

    fn field_action_context(
        &self,
        field_name: &str,
        action: &str,
        keystroke: Option<(&str, i64, i64)>,
    ) -> Result<(js::ActionKind, js::FieldEvent, String, Vec<js::FieldEntry>), String> {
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
        let fields = self.apply_pending_form_fields(form_document);
        let field = fields
            .iter()
            .find(|field| field.name == field_name)
            .ok_or_else(|| format!("no field named {field_name:?}"))?;
        let script = match kind {
            js::ActionKind::Calculate => field.actions.calculate.as_deref(),
            js::ActionKind::Format => field.actions.format.as_deref(),
            js::ActionKind::Validate => field.actions.validate.as_deref(),
            js::ActionKind::Keystroke => field.actions.keystroke.as_deref(),
            _ => None,
        }
        .ok_or_else(|| format!("field {field_name:?} has no {} action", kind.as_str()))?
        .to_string();

        let current_value = self
            .pending_form_values
            .get(&field.name)
            .cloned()
            .or_else(|| field.value.clone())
            .unwrap_or_default();
        let mut event = js::FieldEvent::new(field.name.clone(), js::JsValue::String(current_value))
            .with_target(field.name.clone())
            .with_page(field.page.map(|page| page.saturating_sub(1)))
            .with_page_count(self.pages.len() as u32)
            .with_document(self.document_meta(form_document));
        event.field_type = field_type_name(field).to_string();
        if let Some(markup) = &field.rich_text {
            event = event.with_rich_value(vec![markup.clone()]);
        }
        if let Some((change, start, end)) = keystroke {
            event = event.with_change(change).with_selection(start, end);
            if field.rich_text.is_some() {
                event = event
                    .with_rich_change(vec![change.to_string()])
                    .with_rich_change_ex(vec![change.to_string()]);
            }
        }
        let event = self.with_script_context(event, &script);
        let entries = field_entries(
            form_document,
            &fields,
            &self.pending_form_values,
            &self.pending_form_mutations,
        );
        Ok((kind, event, script, entries))
    }

    fn record_action_result(
        &mut self,
        kind: js::ActionKind,
        field_name: &str,
        result: &js::ActionResult,
    ) {
        if matches!(
            kind,
            js::ActionKind::Calculate | js::ActionKind::Validate | js::ActionKind::Keystroke
        ) && !result.accepted
        {
            return;
        }
        let mut updated_names = Vec::new();
        for update in &result.updates {
            let value = update.value.as_field_string().unwrap_or_default();
            self.pending_form_values.insert(update.name.clone(), value);
            updated_names.push(update.name.clone());
        }
        let commits_value = matches!(kind, js::ActionKind::Calculate)
            || (kind == js::ActionKind::Validate && result.accepted);
        if commits_value {
            if let Some(value) = result.value_string() {
                self.pending_form_values
                    .insert(field_name.to_string(), value);
                updated_names.push(field_name.to_string());
            }
        }
        for mutation in &result.mutations {
            if let Some(existing) = self.pending_form_mutations.get_mut(&mutation.name) {
                existing.merge(mutation);
            } else {
                self.pending_form_mutations
                    .insert(mutation.name.clone(), mutation.clone());
            }
            if mutation.remove_field {
                self.pending_form_values.remove(&mutation.name);
                continue;
            }
            if !updated_names.iter().any(|name| name == &mutation.name) {
                if let Some(derived) = self.derived_value_for_mutation(mutation) {
                    if derived.is_empty() {
                        self.pending_form_values.remove(&mutation.name);
                    } else {
                        self.pending_form_values
                            .insert(mutation.name.clone(), derived);
                    }
                }
            }
        }
        for mutation in &result.ocg_mutations {
            self.pending_ocg_states
                .insert(mutation.name.clone(), mutation.state);
        }
        for (key, value) in &result.info_edits {
            self.pending_document_info
                .insert(key.clone(), value.clone());
        }
        self.pending_page_boxes
            .extend(result.page_box_edits.iter().cloned());
        self.pending_page_edits
            .extend(result.page_edits.iter().cloned());
        self.pending_annotation_edits
            .extend(result.annotation_edits.iter().cloned());
        self.pending_document_actions
            .extend(result.document_actions.iter().cloned());
        self.pending_document_scripts
            .extend(result.document_scripts.iter().cloned());
        if let Some(order) = &result.ocg_order {
            self.pending_ocg_order = Some(order.clone());
        }
        self.pending_watermarks
            .extend(result.watermarks.iter().cloned());
        self.pending_image_watermarks
            .extend(result.image_watermarks.iter().cloned());
        self.pending_icon_edits
            .extend(result.icon_edits.iter().cloned());
    }

    fn run_js_action(
        &mut self,
        kind: js::ActionKind,
        event: &js::FieldEvent,
        script: &str,
        entries: &[js::FieldEntry],
    ) -> Result<js::ActionResult, String> {
        if let Some(host) = self.js_provider.as_mut() {
            let mut provider = DocumentHostProvider {
                callback: &host.callback,
            };
            return js::run_action(&mut provider, kind, event, script, entries)
                .map_err(|error| error.to_string());
        }
        #[cfg(all(feature = "js-browser", target_arch = "wasm32"))]
        {
            let mut provider = BrowserJsProvider;
            return js::run_action(&mut provider, kind, event, script, entries)
                .map_err(|error| error.to_string());
        }
        #[cfg(all(
            feature = "js-qjs",
            not(all(feature = "js-browser", target_arch = "wasm32"))
        ))]
        {
            if self.qjs.is_none() {
                self.qjs = Some(js::qjs::QjsProvider::new().map_err(|error| error.to_string())?);
            }
            let provider = self.qjs.as_mut().expect("initialised above");
            js::run_action(provider, kind, event, script, entries)
                .map_err(|error| error.to_string())
        }
        #[cfg(not(any(
            feature = "js-qjs",
            all(feature = "js-browser", target_arch = "wasm32")
        )))]
        {
            Err(js::JsError::Unavailable.to_string())
        }
    }

    pub(crate) fn run_field_action_impl(
        &mut self,
        field_name: &str,
        action: &str,
        keystroke: Option<(&str, i64, i64)>,
    ) -> Result<js::ActionResult, String> {
        let (kind, event, script, entries) =
            self.field_action_context(field_name, action, keystroke)?;
        let result = self.run_js_action(kind, &event, &script, &entries)?;
        self.record_action_result(kind, field_name, &result);
        if (kind == js::ActionKind::Validate && result.accepted) || result.calculate_now {
            let selection_changed = kind == js::ActionKind::Validate;
            let _ = self.run_calculation_chain_impl(field_name, selection_changed)?;
        }
        Ok(result)
    }

    pub(crate) fn with_action_document<T>(&self, f: impl FnOnce(&Document) -> T) -> T {
        if let Some(lazy) = &self.lazy {
            if !lazy.reader.borrow().is_sparse() {
                if let Ok(document) = self.structural_document() {
                    return f(&document);
                }
            }
        }
        f(&self.document)
    }

    pub(crate) fn document_actions_impl(&self) -> torcular_content::DocumentActions {
        self.with_action_document(|document| {
            let mut actions = torcular_content::document_actions(document);
            if !actions.events.contains_key("DP") {
                if let Some(script) = catalog_event_script(document, b"DP") {
                    actions.events.insert("DP".to_string(), script);
                }
            }
            actions
        })
    }

    fn document_meta(&self, document: &Document) -> js::DocumentMeta {
        let metadata = document_metadata(document);
        let file_size = self
            .source
            .as_ref()
            .map(|source| source.bytes.len() as f64)
            .or_else(|| {
                self.lazy
                    .as_ref()
                    .map(|lazy| lazy.reader.borrow().buffer.len() as f64)
            })
            .unwrap_or(0.0);
        let mut meta = js::DocumentMeta {
            title: metadata.title.unwrap_or_default(),
            author: metadata.author.unwrap_or_default(),
            subject: metadata.subject.unwrap_or_default(),
            keywords: metadata.keywords.unwrap_or_default(),
            creator: metadata.creator.unwrap_or_default(),
            producer: metadata.producer.unwrap_or_default(),
            creation_date: metadata.creation_date.unwrap_or_default(),
            modification_date: metadata.modification_date.unwrap_or_default(),
            file_name: String::new(),
            file_size,
            url: String::new(),
            path: String::new(),
            dirty: !self.pending_form_values.is_empty()
                || !self.pending_form_mutations.is_empty()
                || !self.pending_ocg_states.is_empty()
                || !self.pending_document_info.is_empty()
                || !self.pending_page_boxes.is_empty()
                || !self.pending_page_edits.is_empty()
                || !self.pending_annotation_edits.is_empty()
                || !self.pending_document_actions.is_empty()
                || !self.pending_document_scripts.is_empty()
                || self.pending_ocg_order.is_some()
                || !self.pending_icon_edits.is_empty(),
            page_labels: torcular_content::document_page_labels(document)
                .into_iter()
                .map(|label| label.label)
                .collect(),
            page_rotations: self
                .pages
                .iter()
                .map(|info| info.page_box.rotate.rem_euclid(360))
                .collect(),
            page_media_boxes: self
                .pages
                .iter()
                .map(|info| page_rect_top_bottom(&info.page_box.media))
                .collect(),
            page_crop_boxes: self
                .pages
                .iter()
                .map(|info| page_rect_top_bottom(&info.page_box.crop))
                .collect(),
            page_transitions: torcular_content::document_page_transitions(document)
                .into_iter()
                .map(|transition| {
                    (
                        transition.duration,
                        transition.transition,
                        transition.trans_duration,
                    )
                })
                .collect(),
            icons: document_icons_with_pending(document, &self.pending_icon_edits),
        };
        for (key, value) in &self.pending_document_info {
            match key.as_str() {
                "title" => meta.title = value.clone(),
                "author" => meta.author = value.clone(),
                "subject" => meta.subject = value.clone(),
                "keywords" => meta.keywords = value.clone(),
                "creator" => meta.creator = value.clone(),
                "producer" => meta.producer = value.clone(),
                "creationDate" => meta.creation_date = value.clone(),
                "modDate" => meta.modification_date = value.clone(),
                _ => {}
            }
        }
        for edit in &self.pending_page_boxes {
            let target = match edit.box_name.as_str() {
                "Media" | "MediaBox" => &mut meta.page_media_boxes,
                "Crop" | "CropBox" => &mut meta.page_crop_boxes,
                _ => continue,
            };
            let Some(last) = target.len().checked_sub(1) else {
                continue;
            };
            let start = edit.start as usize;
            let end = (edit.end as usize).min(last);
            if start > end || start > last {
                continue;
            }
            let box_top = [edit.rect[0], edit.rect[3], edit.rect[2], edit.rect[1]];
            for entry in &mut target[start..=end] {
                *entry = box_top;
            }
        }
        meta
    }

    fn action_document_meta(&self) -> js::DocumentMeta {
        self.with_action_document(|document| self.document_meta(document))
    }

    fn action_entries(&self) -> Vec<js::FieldEntry> {
        self.with_action_document(|document| {
            let fields = self.apply_pending_form_fields(document);
            field_entries(
                document,
                &fields,
                &self.pending_form_values,
                &self.pending_form_mutations,
            )
        })
    }

    fn action_entries_for(&self, fields: &[FormField]) -> Vec<js::FieldEntry> {
        self.with_action_document(|document| {
            field_entries(
                document,
                fields,
                &self.pending_form_values,
                &self.pending_form_mutations,
            )
        })
    }

    pub(crate) fn document_action_event(
        &self,
        event: &str,
    ) -> Result<(js::ActionKind, &'static str, String), String> {
        let normalized = event.trim().to_ascii_lowercase();
        let actions = self.document_actions_impl();
        if matches!(normalized.as_str(), "open" | "openaction" | "open_action") {
            let script = actions
                .open
                .ok_or_else(|| "document has no /OpenAction JavaScript".to_string())?;
            return Ok((js::ActionKind::OpenAction, "OpenAction", script));
        }
        let (key, name) = match normalized.as_str() {
            "wc" | "willclose" | "will_close" => ("WC", "WillClose"),
            "ws" | "willsave" | "will_save" => ("WS", "WillSave"),
            "ds" | "didsave" | "did_save" => ("DS", "DidSave"),
            "wp" | "willprint" | "will_print" => ("WP", "WillPrint"),
            "dp" | "didprint" | "did_print" => ("DP", "DidPrint"),
            _ => return Err(format!("unknown document action {event:?}")),
        };
        let script = actions
            .events
            .get(key)
            .cloned()
            .ok_or_else(|| format!("document has no {name} JavaScript"))?;
        Ok((js::ActionKind::DocumentEvent, name, script))
    }

    pub(crate) fn page_action_script(
        &self,
        page: u32,
        action: &str,
    ) -> Result<(js::ActionKind, &'static str, u32, String), String> {
        if page == 0 {
            return Err("page must be 1-based".to_string());
        }
        let normalized = action.trim().to_ascii_lowercase();
        let (kind, name, want_open) = match normalized.as_str() {
            "open" | "o" | "pageopen" | "page_open" => (js::ActionKind::PageOpen, "PageOpen", true),
            "close" | "c" | "pageclose" | "page_close" => {
                (js::ActionKind::PageClose, "PageClose", false)
            }
            _ => return Err(format!("unknown page action {action:?}")),
        };
        let actions = self.document_actions_impl();
        let page_actions = actions
            .pages
            .get(&page)
            .ok_or_else(|| format!("page {page} has no /AA JavaScript"))?;
        let script = if want_open {
            page_actions.open.clone()
        } else {
            page_actions.close.clone()
        }
        .ok_or_else(|| format!("page {page} has no {name} JavaScript"))?;
        Ok((kind, name, page - 1, script))
    }

    fn run_document_script(
        &mut self,
        kind: js::ActionKind,
        event_name: &str,
        page: Option<u32>,
        script: &str,
    ) -> Result<js::ActionResult, String> {
        let entries = self.action_entries();
        let event = self.with_script_context(
            js::FieldEvent::new("", js::JsValue::Null)
                .with_event_name(event_name)
                .with_page(page)
                .with_page_count(self.pages.len() as u32)
                .with_document(self.action_document_meta()),
            script,
        );
        let result = self.run_js_action(kind, &event, script, &entries)?;
        self.record_action_result(kind, "", &result);
        if result.calculate_now {
            let _ = self.run_calculation_chain_impl("", false)?;
        }
        Ok(result)
    }

    fn run_document_script_from_event(&mut self, event: &str) -> Result<js::ActionResult, String> {
        let (kind, name, script) = self.document_action_event(event)?;
        self.run_document_script(kind, name, None, &script)
    }

    #[cfg(test)]
    pub(crate) fn run_document_action_with_provider(
        &mut self,
        event: &str,
        provider: &mut dyn js::JsProvider,
    ) -> Result<js::ActionResult, String> {
        let (kind, name, script) = self.document_action_event(event)?;
        let entries = self.action_entries();
        let event = self.with_script_context(
            js::FieldEvent::new("", js::JsValue::Null)
                .with_event_name(name)
                .with_page_count(self.pages.len() as u32)
                .with_document(self.action_document_meta()),
            &script,
        );
        let result = js::run_action(provider, kind, &event, &script, &entries)
            .map_err(|error| error.to_string())?;
        self.record_action_result(kind, "", &result);
        if result.calculate_now {
            let _ = self.run_calculation_chain_with_provider("", false, provider)?;
        }
        Ok(result)
    }

    #[cfg(test)]
    pub(crate) fn run_page_action_with_provider(
        &mut self,
        page: u32,
        action: &str,
        provider: &mut dyn js::JsProvider,
    ) -> Result<js::ActionResult, String> {
        let (kind, name, page_index, script) = self.page_action_script(page, action)?;
        let entries = self.action_entries();
        let event = self.with_script_context(
            js::FieldEvent::new("", js::JsValue::Null)
                .with_event_name(name)
                .with_page(Some(page_index))
                .with_page_count(self.pages.len() as u32)
                .with_document(self.action_document_meta()),
            &script,
        );
        let result = js::run_action(provider, kind, &event, &script, &entries)
            .map_err(|error| error.to_string())?;
        self.record_action_result(kind, "", &result);
        if result.calculate_now {
            let _ = self.run_calculation_chain_with_provider("", false, provider)?;
        }
        Ok(result)
    }

    #[cfg(test)]
    pub(crate) fn run_field_keystroke_with_provider(
        &mut self,
        field_name: &str,
        change: &str,
        selection_start: i64,
        selection_end: i64,
        provider: &mut dyn js::JsProvider,
    ) -> Result<js::ActionResult, String> {
        let (kind, event, script, entries) = self.field_action_context(
            field_name,
            "keystroke",
            Some((change, selection_start, selection_end)),
        )?;
        let result = js::run_action(provider, kind, &event, &script, &entries)
            .map_err(|error| error.to_string())?;
        self.record_action_result(kind, field_name, &result);
        Ok(result)
    }

    #[cfg(test)]
    pub(crate) fn run_field_action_with_provider(
        &mut self,
        field_name: &str,
        action: &str,
        provider: &mut dyn js::JsProvider,
    ) -> Result<js::ActionResult, String> {
        let (kind, event, script, entries) = self.field_action_context(field_name, action, None)?;
        let result = js::run_action(provider, kind, &event, &script, &entries)
            .map_err(|error| error.to_string())?;
        self.record_action_result(kind, field_name, &result);
        if (kind == js::ActionKind::Validate && result.accepted) || result.calculate_now {
            let selection_changed = kind == js::ActionKind::Validate;
            let _ =
                self.run_calculation_chain_with_provider(field_name, selection_changed, provider)?;
        }
        Ok(result)
    }
}

struct DocumentHostProvider<'a> {
    callback: &'a js_sys::Function,
}

impl js::JsProvider for DocumentHostProvider<'_> {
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
                let (name, message) = thrown_details(&thrown);
                classify_host_js_error(name.as_deref(), message)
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

fn thrown_details(thrown: &JsValue) -> (Option<String>, String) {
    if let Some(text) = thrown.as_string() {
        return (None, text);
    }
    let name = js_sys::Reflect::get(thrown, &JsValue::from_str("name"))
        .ok()
        .and_then(|value| value.as_string());
    let message = js_sys::Reflect::get(thrown, &JsValue::from_str("message"))
        .ok()
        .and_then(|value| value.as_string());
    match (name, message) {
        (Some(name), Some(message)) if !message.is_empty() => {
            (Some(name.clone()), format!("{name}: {message}"))
        }
        (Some(name), _) => (Some(name.clone()), name),
        (None, Some(message)) => (None, message),
        (None, None) => (None, format!("host JavaScript threw {thrown:?}")),
    }
}

pub(crate) fn classify_host_js_error(name: Option<&str>, message: String) -> js::JsError {
    let lower_name = name.unwrap_or("").to_ascii_lowercase();
    let lower_message = message.to_ascii_lowercase();
    if lower_name == "timeouterror"
        || lower_message.contains("timed out")
        || lower_message.contains("timeout")
        || lower_message.contains("interrupted")
    {
        js::JsError::Timeout
    } else if lower_name == "quotaexceedederror"
        || lower_message.contains("out of memory")
        || lower_message.contains("memory limit")
    {
        js::JsError::MemoryLimit
    } else if lower_name == "syntaxerror" || lower_message.starts_with("syntaxerror") {
        js::JsError::Compile(message)
    } else {
        js::JsError::Runtime(message)
    }
}

pub(crate) struct FieldCalculation {
    pub(crate) name: String,
    pub(crate) accepted: bool,
    pub(crate) value: Option<String>,
    pub(crate) formatted: Option<String>,
    pub(crate) updates: Vec<js::FieldUpdate>,
    pub(crate) alerts: Vec<String>,
}

fn calculation_outcomes_to_js(outcomes: &[FieldCalculation]) -> JsValue {
    let array = js_sys::Array::new();
    for outcome in outcomes {
        let item = js_sys::Object::new();
        set_property(&item, "name", &JsValue::from_str(&outcome.name));
        set_property(&item, "accepted", &JsValue::from_bool(outcome.accepted));
        set_property(
            &item,
            "value",
            &outcome
                .value
                .as_deref()
                .map_or(JsValue::NULL, JsValue::from_str),
        );
        set_property(
            &item,
            "formatted",
            &outcome
                .formatted
                .as_deref()
                .map_or(JsValue::NULL, JsValue::from_str),
        );
        let updates = js_sys::Array::new();
        for update in &outcome.updates {
            let entry = js_sys::Object::new();
            set_property(&entry, "name", &JsValue::from_str(&update.name));
            set_property(
                &entry,
                "value",
                &update
                    .value
                    .as_field_string()
                    .map_or(JsValue::NULL, |value| JsValue::from_str(&value)),
            );
            updates.push(&entry);
        }
        set_property(&item, "updates", &updates);
        let alerts = js_sys::Array::new();
        for alert in &outcome.alerts {
            alerts.push(&JsValue::from_str(alert));
        }
        set_property(&item, "alerts", &alerts);
        array.push(&item);
    }
    array.into()
}

fn field_entries(
    document: &Document,
    fields: &[FormField],
    pending: &std::collections::BTreeMap<String, String>,
    mutations: &std::collections::BTreeMap<String, js::FieldMutation>,
) -> Vec<js::FieldEntry> {
    let signatures = if fields
        .iter()
        .any(|field| field.field_type == torcular_content::FieldType::Signature)
    {
        torcular_content::document_signatures(document)
    } else {
        Vec::new()
    };
    fields
        .iter()
        .map(|field| {
            let pending_value = pending.get(&field.name).map(String::as_str);
            let signature = signatures
                .iter()
                .find(|signature| signature.name == field.name)
                .map(|signature| js::SignatureInfo {
                    signed: signature.signed,
                    filter: signature.filter.clone(),
                    sub_filter: signature.sub_filter.clone(),
                    signer_name: signature.signer_name.clone(),
                    signing_time: signature.signing_time.clone(),
                    reason: signature.reason.clone(),
                    location: signature.location.clone(),
                    contact_info: signature.contact_info.clone(),
                    byte_range: signature.byte_range.clone(),
                    contents_len: signature.contents_len,
                });
            form_field_entry(
                document,
                field,
                pending_value,
                mutations.get(&field.name),
                signature,
            )
        })
        .collect()
}

fn form_field_entry(
    document: &Document,
    field: &FormField,
    pending_value: Option<&str>,
    mutation: Option<&js::FieldMutation>,
    signature: Option<js::SignatureInfo>,
) -> js::FieldEntry {
    let value = pending_value
        .map(str::to_owned)
        .or_else(|| field.value.clone())
        .unwrap_or_default();
    let mut entry = js::FieldEntry::new(field.name.clone(), js::JsValue::String(value.clone()))
        .with_kind(field_kind(field))
        .with_page(field.page.map(|page| page.saturating_sub(1)))
        .with_read_only(field.read_only)
        .with_required(field.required)
        .with_flags(field.flags);
    if let Some(signature) = signature {
        entry = entry.with_signature(signature);
    }
    if let Some(max_len) = field.max_len {
        entry = entry.with_max_len(max_len);
    }
    if let Some(alignment) = field.alignment {
        entry = entry.with_alignment(alignment);
    }
    if let Some(appearance) = &field.default_appearance {
        entry = entry.with_default_appearance(appearance.clone());
    }
    if let Some(rect) = field.rect {
        entry = entry.with_rect([
            rect.left as f64 / 1_000_000.0,
            rect.bottom as f64 / 1_000_000.0,
            rect.right as f64 / 1_000_000.0,
            rect.top as f64 / 1_000_000.0,
        ]);
    }
    let user_name = mutation
        .and_then(|mutation| mutation.user_name.as_deref())
        .or(field.user_name.as_deref());
    if let Some(name) = user_name {
        entry = entry.with_user_name(name);
    }
    let submit_name = mutation
        .and_then(|mutation| mutation.submit_name.as_deref())
        .or(field.submit_name.as_deref());
    if let Some(name) = submit_name {
        entry = entry.with_submit_name(name);
    }
    let line_width = mutation
        .and_then(|mutation| mutation.line_width)
        .or(field.border_width);
    if let Some(width) = line_width {
        entry = entry.with_line_width(width);
    }
    let border_style = mutation
        .and_then(|mutation| mutation.border_style.as_deref())
        .or(field.border_style.as_deref());
    if let Some(style) = border_style {
        entry = entry.with_border_style(style);
    }
    let rgb = |components: &Vec<f64>| -> Option<[f32; 3]> {
        if components.len() < 3 {
            return None;
        }
        Some([
            components[0] as f32,
            components[1] as f32,
            components[2] as f32,
        ])
    };
    let text_color = mutation
        .and_then(|mutation| mutation.text_color.as_ref())
        .and_then(rgb)
        .or(field.text_color);
    if let Some(color) = text_color {
        entry = entry.with_text_color(color);
    }
    let fill_color = mutation
        .and_then(|mutation| mutation.fill_color.as_ref())
        .and_then(rgb)
        .or(field.fill_color);
    if let Some(color) = fill_color {
        entry = entry.with_fill_color(color);
    }
    let border_color = mutation
        .and_then(|mutation| {
            mutation
                .border_color
                .as_ref()
                .or(mutation.stroke_color.as_ref())
        })
        .and_then(rgb)
        .or(field.border_color);
    if let Some(color) = border_color {
        entry = entry.with_border_color(color);
    }
    let annotation_flags = mutation
        .and_then(|mutation| mutation.annotation_flags)
        .or_else(|| crate::js_context::field_annotation_flags(document, field));
    if let Some(flags) = annotation_flags {
        entry = entry.with_annotation_flags(flags);
    }
    if !field.widgets.is_empty() {
        let widgets = field
            .widgets
            .iter()
            .enumerate()
            .map(|(widget_index, widget)| {
                let mut item = js::FieldWidget::new()
                    .with_page(widget.page.map(|page| page.saturating_sub(1)));
                if let Some(rect) = widget.rect {
                    item = item.with_rect([
                        rect.left as f64 / 1_000_000.0,
                        rect.bottom as f64 / 1_000_000.0,
                        rect.right as f64 / 1_000_000.0,
                        rect.top as f64 / 1_000_000.0,
                    ]);
                }
                if let Some(state) = &widget.on_state {
                    item = item.with_export_value(state.clone());
                }
                let rotation = if field.read_only {
                    None
                } else {
                    mutation
                        .and_then(|mutation| {
                            mutation
                                .widgets
                                .iter()
                                .find(|widget| widget.index == widget_index)
                        })
                        .and_then(|widget| widget.rotation)
                }
                .or(widget.rotation);
                if let Some(rotation) = rotation {
                    item = item.with_rotation(rotation);
                }
                let widget_annotation_flags = mutation
                    .and_then(|mutation| {
                        mutation
                            .widgets
                            .iter()
                            .find(|widget| widget.index == widget_index)
                    })
                    .and_then(|widget| widget.annotation_flags)
                    .or(widget.annotation_flags);
                if let Some(flags) = widget_annotation_flags {
                    item = item.with_annotation_flags(flags);
                }
                let widget_mutation = mutation.and_then(|mutation| {
                    mutation
                        .widgets
                        .iter()
                        .find(|candidate| candidate.index == widget_index)
                });
                let text_color = widget_mutation
                    .and_then(|mutation| mutation.color.as_ref())
                    .and_then(rgb)
                    .or(widget.text_color);
                if let Some(color) = text_color {
                    item = item.with_text_color(color);
                }
                let fill_color = widget_mutation
                    .and_then(|mutation| mutation.background.as_ref())
                    .and_then(rgb)
                    .or(widget.fill_color);
                if let Some(color) = fill_color {
                    item = item.with_fill_color(color);
                }
                let border_color = widget_mutation
                    .and_then(|mutation| mutation.border_color.as_ref())
                    .and_then(rgb)
                    .or(widget.border_color);
                if let Some(color) = border_color {
                    item = item.with_border_color(color);
                }
                let border_width = widget_mutation
                    .and_then(|mutation| mutation.line_width)
                    .or(widget.border_width);
                if let Some(width) = border_width {
                    item = item.with_border_width(width);
                }
                let border_style = widget_mutation
                    .and_then(|mutation| mutation.border_style.as_deref())
                    .or(widget.border_style.as_deref());
                if let Some(style) = border_style {
                    item = item.with_border_style(style);
                }
                item.caption = widget.caption.clone();
                item.rollover_caption = widget.rollover_caption.clone();
                item.down_caption = widget.down_caption.clone();
                item.icon = widget.icon.clone();
                item.rollover_icon = widget.rollover_icon.clone();
                item.down_icon = widget.down_icon.clone();
                if let Some(widget_mutation) = widget_mutation {
                    if let Some(caption) = &widget_mutation.caption {
                        match widget_mutation.caption_face.unwrap_or(0).min(2) {
                            0 => item.caption = Some(caption.clone()),
                            1 => item.rollover_caption = Some(caption.clone()),
                            _ => item.down_caption = Some(caption.clone()),
                        }
                    }
                    if let Some(icon) = &widget_mutation.icon {
                        match widget_mutation.icon_face.unwrap_or(0).min(2) {
                            0 => item.icon = Some(icon.clone()),
                            1 => item.rollover_icon = Some(icon.clone()),
                            _ => item.down_icon = Some(icon.clone()),
                        }
                    }
                }
                item
            })
            .collect();
        entry = entry.with_widgets(widgets);
    }
    for (trigger, script) in [
        ("Keystroke", field.actions.keystroke.as_deref()),
        ("Format", field.actions.format.as_deref()),
        ("Validate", field.actions.validate.as_deref()),
        ("Calculate", field.actions.calculate.as_deref()),
    ] {
        if let Some(script) = script {
            entry = entry.with_action(trigger, script);
        }
    }
    if let Some(default_value) = &field.default_value {
        entry = entry.with_default_value(js::JsValue::String(default_value.clone()));
    }
    if let Some(rich_text) = &field.rich_text {
        entry = entry.with_rich_text(rich_text.clone());
    }
    if !field.options.is_empty() || !field.option_labels.is_empty() {
        entry = entry.with_items(field.options.clone(), field.option_labels.clone());
    }
    if !field.selected_indices.is_empty() {
        entry = entry.with_selected_indices(field.selected_indices.clone());
    }
    if field.field_type == torcular_content::FieldType::Button && !field.is_push_button() {
        let mut exports = field.options.clone();
        if exports.is_empty() {
            exports = field
                .widgets
                .iter()
                .filter_map(|widget| widget.on_state.clone())
                .filter(|state| state != "Off")
                .collect();
        }
        if exports.is_empty() && !value.is_empty() && value != "Off" {
            exports.push(value);
        }
        if !exports.is_empty() {
            entry = entry.with_export_values(exports);
        }
    }
    entry
}

fn document_icons_with_pending(
    document: &Document,
    pending: &[js::DocumentIconEdit],
) -> Vec<js::IconInfo> {
    let mut icons: std::collections::BTreeMap<String, js::IconInfo> =
        torcular_content::document_icons(document)
            .into_iter()
            .map(|icon| {
                let info = js::IconInfo {
                    name: icon.name.clone(),
                    format: icon.format,
                    width: icon.width,
                    height: icon.height,
                    data: None,
                };
                (icon.name, info)
            })
            .collect();
    for edit in pending {
        if edit.remove {
            icons.remove(&edit.name);
            continue;
        }
        if let Some(artwork) = &edit.artwork {
            icons.insert(
                edit.name.clone(),
                js::IconInfo {
                    name: edit.name.clone(),
                    format: artwork.format.clone(),
                    width: artwork.width,
                    height: artwork.height,
                    data: artwork.data_uri(),
                },
            );
            continue;
        }
        if let Some(source) = &edit.source_icon {
            if let Some(mut info) = icons.get(source).cloned() {
                info.name = edit.name.clone();
                icons.insert(edit.name.clone(), info);
            }
        }
    }
    icons.into_values().collect()
}

fn page_rect_top_bottom(rect: &torcular_layout::Rect) -> [f64; 4] {
    [
        rect.left as f64 / 1_000_000.0,
        rect.top as f64 / 1_000_000.0,
        rect.right as f64 / 1_000_000.0,
        rect.bottom as f64 / 1_000_000.0,
    ]
}

fn field_type_name(field: &FormField) -> &'static str {
    match field.field_type {
        torcular_content::FieldType::Text => "text",
        torcular_content::FieldType::Button => "button",
        torcular_content::FieldType::Choice if field.choice_is_combo => "combobox",
        torcular_content::FieldType::Choice => "listbox",
        torcular_content::FieldType::Signature => "signature",
        torcular_content::FieldType::Unknown => "unknown",
    }
}

fn field_kind(field: &FormField) -> js::FieldKind {
    match field.field_type {
        torcular_content::FieldType::Text => js::FieldKind::Text,
        torcular_content::FieldType::Button if field.is_push_button() => js::FieldKind::PushButton,
        torcular_content::FieldType::Button => js::FieldKind::Button,
        torcular_content::FieldType::Choice if field.choice_is_combo => js::FieldKind::ComboBox,
        torcular_content::FieldType::Choice => js::FieldKind::ListBox,
        torcular_content::FieldType::Signature => js::FieldKind::Signature,
        torcular_content::FieldType::Unknown => js::FieldKind::Unknown,
    }
}

fn js_string_array(values: &[String]) -> js_sys::Array {
    let array = js_sys::Array::new();
    for value in values {
        array.push(&JsValue::from_str(value));
    }
    array
}

pub(crate) fn js_color_array(values: &[f64]) -> js_sys::Array {
    let array = js_sys::Array::new();
    for value in values {
        array.push(&JsValue::from_f64(*value));
    }
    array
}

fn js_icon_artwork(artwork: &js::IconArtwork) -> js_sys::Object {
    let item = js_sys::Object::new();
    set_property(&item, "face", &JsValue::from_f64(f64::from(artwork.face)));
    set_optional_string(&item, "name", artwork.name.as_deref());
    set_property(&item, "format", &JsValue::from_str(&artwork.format));
    set_property(
        &item,
        "width",
        &artwork
            .width
            .map_or(JsValue::NULL, |value| JsValue::from_f64(f64::from(value))),
    );
    set_property(
        &item,
        "height",
        &artwork
            .height
            .map_or(JsValue::NULL, |value| JsValue::from_f64(f64::from(value))),
    );
    set_property(
        &item,
        "bytes",
        &js_sys::Uint8Array::from(artwork.bytes.as_slice()).into(),
    );
    item
}

fn js_mutation_faces(faces: &[js::FaceText]) -> js_sys::Array {
    let array = js_sys::Array::new();
    for face in faces {
        let item = js_sys::Object::new();
        set_property(&item, "face", &JsValue::from_f64(f64::from(face.face)));
        set_property(&item, "value", &JsValue::from_str(&face.value));
        array.push(&item);
    }
    array
}

fn field_mutations_to_js(mutations: &[js::FieldMutation]) -> js_sys::Array {
    let array = js_sys::Array::new();
    for mutation in mutations {
        let item = js_sys::Object::new();
        set_property(&item, "name", &JsValue::from_str(&mutation.name));
        if let Some(flags) = mutation.flags {
            set_property(&item, "flags", &JsValue::from_f64(f64::from(flags)));
        }
        if let Some(flags) = mutation.annotation_flags {
            set_property(
                &item,
                "annotation_flags",
                &JsValue::from_f64(f64::from(flags)),
            );
        }
        if let Some(line_width) = mutation.line_width {
            set_property(
                &item,
                "line_width",
                &JsValue::from_f64(f64::from(line_width)),
            );
        }
        set_optional_string(&item, "border_style", mutation.border_style.as_deref());
        if let Some(max_len) = mutation.max_len {
            set_property(&item, "max_len", &JsValue::from_f64(max_len as f64));
        }
        if let Some(alignment) = mutation.alignment {
            set_property(&item, "alignment", &JsValue::from_f64(alignment as f64));
        }
        set_optional_string(&item, "default_value", mutation.default_value.as_deref());
        set_optional_string(
            &item,
            "default_appearance",
            mutation.default_appearance.as_deref(),
        );
        set_optional_string(&item, "text_font", mutation.text_font.as_deref());
        if let Some(size) = mutation.text_size {
            set_property(&item, "text_size", &JsValue::from_f64(size));
        }
        if let Some(color) = &mutation.text_color {
            set_property(&item, "text_color", &js_color_array(color));
        }
        if let Some(color) = &mutation.fill_color {
            set_property(&item, "fill_color", &js_color_array(color));
        }
        if let Some(color) = &mutation.stroke_color {
            set_property(&item, "stroke_color", &js_color_array(color));
        }
        if let Some(color) = &mutation.border_color {
            set_property(&item, "border_color", &js_color_array(color));
        }
        if let Some(rich_value) = &mutation.rich_value {
            set_property(&item, "rich_value", &js_string_array(rich_value));
        }
        if mutation.clear_rich_text {
            set_property(&item, "clear_rich_text", &JsValue::from_bool(true));
        }
        if let Some(items) = &mutation.items {
            let list = js_sys::Array::new();
            for choice in items {
                let entry = js_sys::Object::new();
                set_property(&entry, "export", &JsValue::from_str(&choice.export));
                set_property(&entry, "display", &JsValue::from_str(&choice.display));
                list.push(&entry);
            }
            set_property(&item, "items", &list);
        }
        if let Some(indices) = &mutation.selected_indices {
            let list = js_sys::Array::new();
            for index in indices {
                list.push(&JsValue::from_f64(*index as f64));
            }
            set_property(&item, "selected_indices", &list);
        }
        if let Some(exports) = &mutation.export_values {
            set_property(&item, "export_values", &js_string_array(exports));
        }
        if !mutation.captions.is_empty() {
            set_property(&item, "captions", &js_mutation_faces(&mutation.captions));
        }
        if !mutation.icons.is_empty() {
            set_property(&item, "icons", &js_mutation_faces(&mutation.icons));
        }
        if !mutation.icon_artworks.is_empty() {
            let artworks = js_sys::Array::new();
            for artwork in &mutation.icon_artworks {
                artworks.push(&js_icon_artwork(artwork));
            }
            set_property(&item, "icon_artworks", &artworks);
        }
        if !mutation.actions.is_empty() {
            let actions = js_sys::Array::new();
            for action in &mutation.actions {
                let entry = js_sys::Object::new();
                set_property(&entry, "trigger", &JsValue::from_str(&action.trigger));
                set_property(&entry, "script", &JsValue::from_str(&action.script));
                actions.push(&entry);
            }
            set_property(&item, "actions", &actions);
        }
        if !mutation.widgets.is_empty() {
            let widgets = js_sys::Array::new();
            for widget in &mutation.widgets {
                let entry = js_sys::Object::new();
                set_property(&entry, "index", &JsValue::from_f64(widget.index as f64));
                set_optional_string(&entry, "caption", widget.caption.as_deref());
                if let Some(face) = widget.caption_face {
                    set_property(&entry, "caption_face", &JsValue::from_f64(f64::from(face)));
                }
                set_optional_string(&entry, "icon", widget.icon.as_deref());
                if let Some(face) = widget.icon_face {
                    set_property(&entry, "icon_face", &JsValue::from_f64(f64::from(face)));
                }
                if let Some(color) = &widget.color {
                    set_property(&entry, "color", &js_color_array(color));
                }
                if let Some(background) = &widget.background {
                    set_property(&entry, "background", &js_color_array(background));
                }
                if let Some(border) = &widget.border_color {
                    set_property(&entry, "border_color", &js_color_array(border));
                }
                set_optional_string(&entry, "current_state", widget.current_state.as_deref());
                set_optional_string(&entry, "export_value", widget.export_value.as_deref());
                if let Some(rect) = widget.rect {
                    let array = js_sys::Array::new();
                    for component in rect {
                        array.push(&JsValue::from_f64(component));
                    }
                    set_property(&entry, "rect", &array);
                }
                if let Some(rotation) = widget.rotation {
                    set_property(&entry, "rotation", &JsValue::from_f64(rotation as f64));
                }
                if let Some(artwork) = &widget.icon_artwork {
                    set_property(&entry, "icon_artwork", &js_icon_artwork(artwork));
                }
                widgets.push(&entry);
            }
            set_property(&item, "widgets", &widgets);
        }
        array.push(&item);
    }
    array
}

fn action_result_to_js(result: &js::ActionResult) -> JsValue {
    let object = js_sys::Object::new();
    set_property(&object, "accepted", &JsValue::from_bool(result.accepted));
    set_property(&object, "rc", &JsValue::from_bool(result.accepted));
    set_property(
        &object,
        "value",
        &result
            .value_string()
            .map_or(JsValue::NULL, |value| JsValue::from_str(&value)),
    );
    let updates = js_sys::Array::new();
    for update in &result.updates {
        let item = js_sys::Object::new();
        set_property(&item, "name", &JsValue::from_str(&update.name));
        set_property(
            &item,
            "value",
            &update
                .value
                .as_field_string()
                .map_or(JsValue::NULL, |value| JsValue::from_str(&value)),
        );
        updates.push(&item);
    }
    set_property(&object, "updates", &updates);
    let alerts = js_sys::Array::new();
    for alert in &result.alerts {
        alerts.push(&JsValue::from_str(alert));
    }
    set_property(&object, "alerts", &alerts);
    let effects = js_sys::Array::new();
    for effect in &result.effects {
        let item = js_sys::Object::new();
        set_property(&item, "kind", &JsValue::from_str(&effect.kind));
        set_property(
            &item,
            "target",
            &effect
                .target
                .as_deref()
                .map_or(JsValue::NULL, JsValue::from_str),
        );
        set_property(
            &item,
            "detail",
            &effect
                .detail
                .as_deref()
                .map_or(JsValue::NULL, JsValue::from_str),
        );
        effects.push(&item);
    }
    set_property(&object, "effects", &effects);
    set_property(
        &object,
        "calculateNow",
        &JsValue::from_bool(result.calculate_now),
    );
    set_property(
        &object,
        "mutations",
        &field_mutations_to_js(&result.mutations),
    );
    let ocg_mutations = js_sys::Array::new();
    for mutation in &result.ocg_mutations {
        let item = js_sys::Object::new();
        set_property(&item, "name", &JsValue::from_str(&mutation.name));
        set_property(&item, "state", &JsValue::from_bool(mutation.state));
        ocg_mutations.push(&item);
    }
    set_property(&object, "ocgMutations", &ocg_mutations);
    object.into()
}

fn resolve_action_object<'a>(
    document: &'a Document,
    object: &'a LopdfObject,
) -> Option<&'a LopdfObject> {
    let mut current = object;
    for _ in 0..8 {
        match current {
            LopdfObject::Reference(id) => current = document.get_object(*id).ok()?,
            other => return Some(other),
        }
    }
    None
}

fn action_javascript(document: &Document, entry: &LopdfObject) -> Option<String> {
    let action = resolve_action_object(document, entry)?;
    let dict = action.as_dict().ok()?;
    if let Some(subtype) = dict.get_opt(b"S").and_then(|object| object.as_name().ok()) {
        if subtype != b"JavaScript" {
            return None;
        }
    }
    let script = dict.get_opt(b"JS")?;
    match resolve_action_object(document, script)? {
        LopdfObject::String(bytes, _) => Some(torcular_content::metadata::decode_pdf_string(bytes)),
        LopdfObject::Stream(stream) => {
            let data = stream.decompressed_content_with_limit(1 << 20).ok()?;
            Some(torcular_content::metadata::decode_pdf_string(&data))
        }
        _ => None,
    }
}

fn catalog_event_script(document: &Document, key: &[u8]) -> Option<String> {
    let catalog = document.catalog().ok()?;
    let aa = catalog
        .get_deref(b"AA", document)
        .ok()
        .and_then(|object| object.as_dict().ok())?;
    let entry = aa.get_opt(key)?;
    action_javascript(document, entry)
}
