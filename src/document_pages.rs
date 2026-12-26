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

    pub(crate) fn from_document(
        document: Document,
        source: Option<PdfFile>,
    ) -> Result<Self, String> {
        crate::ps_jit::ensure_registered();
        let info = document_info(&document).map_err(|error| error.to_string())?;
        let count = info.pages.len();
        Ok(Self {
            document,
            source,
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
            #[cfg(feature = "js-qjs")]
            qjs: None,
            pending_form_values: std::collections::BTreeMap::new(),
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
            js::ActionKind::Xfa => None,
        }
        .ok_or_else(|| format!("field {field_name:?} has no {} action", kind.as_str()))?
        .to_string();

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
        event.field_type = field_type_name(field).to_string();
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
                .with_kind(field_kind(candidate))
                .with_page(candidate.page.map(|page| page.saturating_sub(1)))
                .with_read_only(candidate.read_only)
                .with_required(candidate.required)
            })
            .collect::<Vec<_>>();
        Ok((kind, event, script, entries))
    }

    fn record_action_result(
        &mut self,
        kind: js::ActionKind,
        field_name: &str,
        result: &js::ActionResult,
    ) {
        if kind == js::ActionKind::Validate && !result.accepted {
            return;
        }
        for update in &result.updates {
            let value = update.value.as_field_string().unwrap_or_default();
            self.pending_form_values.insert(update.name.clone(), value);
        }
        let commits_value = matches!(kind, js::ActionKind::Calculate)
            || (kind == js::ActionKind::Validate && result.accepted);
        if commits_value {
            if let Some(value) = result.value_string() {
                self.pending_form_values
                    .insert(field_name.to_string(), value);
            }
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
        let result = if let Some(host) = self.js_provider.as_mut() {
            js::run_action(host, kind, &event, &script, &entries)
                .map_err(|error| error.to_string())?
        } else {
            #[cfg(feature = "js-qjs")]
            {
                if self.qjs.is_none() {
                    self.qjs =
                        Some(js::qjs::QjsProvider::new().map_err(|error| error.to_string())?);
                }
                let provider = self.qjs.as_mut().expect("initialised above");
                js::run_action(provider, kind, &event, &script, &entries)
                    .map_err(|error| error.to_string())?
            }
            #[cfg(not(feature = "js-qjs"))]
            {
                return Err(js::JsError::Unavailable.to_string());
            }
        };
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
        Ok(result)
    }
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
    object.into()
}
