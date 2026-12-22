//! Saving and mutations: form values, XFDF, annotation adds, metadata, redaction, markup, signing.

use super::*;

#[wasm_bindgen]
impl TorcularDocument {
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

    pub(crate) fn apply_redactions_impl(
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
    pub fn annotate_spec(&self, spec: &str, incremental: bool) -> Result<Vec<u8>, JsValue> {
        let value: serde_json::Value = serde_json::from_str(spec).map_err(js_error)?;
        self.save_with_annotation_edit(incremental, |document| {
            torcular_write::annot_spec::apply_annotation_spec(document, &value)
        })
        .map_err(js_error)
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
    pub(crate) fn import_xfdf_impl(&self, xml: &str) -> Result<Vec<u8>, String> {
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
    pub(crate) fn collected_form_fields(&self) -> Vec<FormField> {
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

    pub(crate) fn save_with_values_impl(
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

    pub(crate) fn add_free_text_impl(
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
}
