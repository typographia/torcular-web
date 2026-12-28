//! Read API: page size, metadata, outline, links, search, labels, attachments, annotations, structure, fields.

use super::*;

impl TorcularDocument {
    pub(crate) fn audit_redactions_impl(
        &self,
    ) -> Result<Vec<torcular_content::audit::RedactionFinding>, String> {
        torcular_content::audit::audit_redactions(&self.document)
            .map_err(|error| error.to_string())
    }

    pub(crate) fn page_content_impl(&self, page: u32) -> Result<Vec<u8>, String> {
        let info = self.page_info(page)?;
        let mut context = torcular_content::ps_vm::ContextRegisters::default();
        context.write(
            torcular_content::ps_vm::ContextRegister::PageIndex,
            f32::from(page.saturating_sub(1) as u16),
        );
        let crop = &info.page_box.crop;
        let box_x = crop.left as f32 / 1_000_000.0;
        let box_y = crop.bottom as f32 / 1_000_000.0;
        let box_width = (crop.right - crop.left) as f32 / 1_000_000.0;
        let box_height = (crop.top - crop.bottom) as f32 / 1_000_000.0;
        context.write(
            torcular_content::ps_vm::ContextRegister::PageWidth,
            box_width,
        );
        context.write(
            torcular_content::ps_vm::ContextRegister::PageHeight,
            box_height,
        );
        context.write(torcular_content::ps_vm::ContextRegister::OriginX, box_x);
        context.write(torcular_content::ps_vm::ContextRegister::OriginY, box_y);
        let lazy_document = if let Some(lazy) = &self.lazy {
            Some(lazy.page_document(&self.document, info)?)
        } else {
            None
        };
        let document = lazy_document.as_ref().unwrap_or(&self.document);
        let content = torcular_content::ps_vm::pdf_page_content_with_rasterizer(
            document,
            info.object_id,
            context,
            torcular_content::ps_vm::VmMode::PostScript,
            &torcular_render::CpuImageRasterizer,
        )?;
        content.encode().map_err(|error| error.0)
    }
}

#[wasm_bindgen]
impl TorcularDocument {
    /// Number of pages in the document.
    pub fn page_count(&self) -> u32 {
        self.pages.len() as u32
    }

    /// Faux-redaction audit: opaque covers over still-extractable text and
    /// unapplied `/Redact` annotations.  Read-only; returns an array of
    /// `{ page, kind, rect, coveredText }` where page is 1-based and rect is
    /// `[left, bottom, right, top]` in PDF user-space points.
    #[wasm_bindgen(js_name = auditRedactions)]
    pub fn audit_redactions(&self) -> Result<js_sys::Array, JsValue> {
        let findings = self.audit_redactions_impl().map_err(js_error)?;
        let array = js_sys::Array::new();
        for finding in findings {
            let item = js_sys::Object::new();
            set_property(&item, "page", &JsValue::from_f64(f64::from(finding.page)));
            set_property(&item, "kind", &JsValue::from_str(finding.kind.id()));
            let rect = js_sys::Array::new();
            for value in finding.rect {
                rect.push(&JsValue::from_f64(value));
            }
            set_property(&item, "rect", &rect);
            set_property(
                &item,
                "coveredText",
                &JsValue::from_str(&finding.covered_text),
            );
            array.push(&item);
        }
        Ok(array)
    }

    /// Serialized minimal PSPC page content for a 1-based page: PDF content
    /// lowered to the PostScript VM, with resolved page fonts.  Unsupported
    /// resource/image pages return an error so the caller can keep the legacy
    /// renderer.
    #[wasm_bindgen(js_name = pageContent)]
    pub fn page_content(&self, page: u32) -> Result<Vec<u8>, JsValue> {
        self.page_content_impl(page).map_err(js_error)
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

    pub(crate) fn search_hits_impl(&self, query: &str, page: Option<u32>) -> Vec<SearchHit> {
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
                let line_rect = rect_to_micro(
                    box_left,
                    box_top,
                    box_right - box_left,
                    box_bottom - box_top,
                );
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
                            let rect =
                                rect_to_micro(glyph.left, glyph.top, glyph.width, glyph.height);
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

    /// Whether the catalog carries an explicit `/PageLabels` number tree.
    /// `page_labels()` always returns effective labels (default numeric
    /// labels included); pdf.js's `getPageLabels()` returns null when the
    /// document has no label tree.
    #[wasm_bindgen(js_name = hasPageLabels)]
    pub fn has_page_labels(&self) -> bool {
        let lazy_document = self.lazy.as_ref().and_then(|lazy| {
            lazy.catalog_document(&self.document, b"PageLabels", &[b"P"])
                .ok()
        });
        let document = lazy_document.as_ref().unwrap_or(&self.document);
        document
            .catalog()
            .ok()
            .and_then(|catalog| catalog.get(b"PageLabels").ok())
            .is_some()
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
            match annotation.id {
                Some((object_id, generation)) => {
                    let id = js_sys::Array::new();
                    id.push(&JsValue::from_f64(f64::from(object_id)));
                    id.push(&JsValue::from_f64(f64::from(generation)));
                    set_property(&object, "id", &id);
                }
                None => set_property(&object, "id", &JsValue::NULL),
            }
            set_property(&object, "subtype", &JsValue::from_str(&annotation.subtype));
            set_optional_string(&object, "contents", annotation.contents.as_deref());
            set_optional_string(&object, "author", annotation.author.as_deref());
            set_optional_string(&object, "subject", annotation.subject.as_deref());
            set_optional_string(&object, "name", annotation.name.as_deref());
            set_property(
                &object,
                "opacity",
                &annotation
                    .opacity
                    .map_or(JsValue::NULL, |opacity| JsValue::from_f64(f64::from(opacity))),
            );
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
            set_property(
                &object,
                "hasAppearance",
                &JsValue::from_bool(annotation.has_appearance),
            );
            set_property(
                &object,
                "borderWidth",
                &annotation
                    .border_width
                    .map_or(JsValue::NULL, |width| JsValue::from_f64(f64::from(width))),
            );
            set_optional_string(&object, "borderStyle", annotation.border_style.as_deref());
            let dash = js_sys::Array::new();
            for entry in &annotation.border_dash {
                dash.push(&JsValue::from_f64(f64::from(*entry)));
            }
            set_property(&object, "borderDash", &dash);
            match annotation.border_radii {
                Some([horizontal, vertical]) => {
                    let radii = js_sys::Array::new();
                    radii.push(&JsValue::from_f64(f64::from(horizontal)));
                    radii.push(&JsValue::from_f64(f64::from(vertical)));
                    set_property(&object, "borderRadii", &radii);
                }
                None => set_property(&object, "borderRadii", &JsValue::NULL),
            }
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
            match annotation.fill_color {
                Some([r, g, b]) => {
                    let color = js_sys::Array::new();
                    color.push(&JsValue::from_f64(f64::from(r)));
                    color.push(&JsValue::from_f64(f64::from(g)));
                    color.push(&JsValue::from_f64(f64::from(b)));
                    set_property(&object, "fillColor", &color);
                }
                None => set_property(&object, "fillColor", &JsValue::NULL),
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
    pub(crate) fn annotations_impl(&self, page: Option<u32>) -> Vec<AnnotationInfo> {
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
            let mut user_rect = annotation.rect;
            let mut contents = annotation.contents;
            let mut author = annotation.author;
            let mut subject = annotation.subject;
            let mut name = annotation.name;
            let mut opacity = annotation.opacity;
            let mut color = annotation.color;
            let mut fill_color = annotation.fill_color;
            let mut flags = annotation.flags;
            let mut border_width = annotation.border_width;
            let mut border_style = annotation.border_style;
            if annotation.id.is_some_and(|id| {
                self.pending_annotation_edits
                    .iter()
                    .any(|edit| edit.remove && edit.id == Some(id))
            }) {
                continue;
            }
            if annotation.id.is_some() {
                for edit in &self.pending_annotation_edits {
                    if edit.id != annotation.id {
                        continue;
                    }
                    if let Some(next) = &edit.contents {
                        contents = Some(next.clone());
                    }
                    if let Some(next) = &edit.author {
                        author = Some(next.clone());
                    }
                    if let Some(next) = &edit.name {
                        name = Some(next.clone());
                    }
                    if let Some(next) = &edit.subject {
                        subject = Some(next.clone());
                    }
                    if let Some(next) = edit.opacity {
                        opacity = Some(next);
                    }
                    if let Some(next) = edit.color {
                        color = Some([next[0] as f32, next[1] as f32, next[2] as f32]);
                    }
                    if let Some(next) = edit.fill_color {
                        fill_color = Some([next[0] as f32, next[1] as f32, next[2] as f32]);
                    }
                    if let Some(next) = edit.flags {
                        flags = next;
                    }
                    if let Some(next) = edit.border_width {
                        border_width = Some(next);
                    }
                    if let Some(next) = &edit.border_style {
                        border_style = Some(next.clone());
                    }
                    if let Some(next) = edit.rect {
                        let to_micro = |value: f64| (value * 1_000_000.0).round() as i64;
                        user_rect = Some(torcular_layout::Rect {
                            left: to_micro(next[0]),
                            bottom: to_micro(next[1]),
                            right: to_micro(next[2]),
                            top: to_micro(next[3]),
                        });
                    }
                }
            }
            let rect = user_rect.map(|rect| display_rect(info, rect));
            let quad_points = annotation
                .quad_points
                .iter()
                .map(|[x, y]| display_point(info, *x, *y))
                .collect();
            out.push(AnnotationInfo {
                id: annotation.id,
                page: annotation.page,
                subtype: annotation.subtype,
                rect,
                quad_points,
                contents,
                author,
                subject,
                name,
                opacity,
                uri: annotation.uri,
                border_width,
                border_style,
                border_dash: annotation.border_dash,
                border_radii: annotation.border_radii,
                modification_date: annotation.modification_date,
                flags,
                has_appearance: annotation.has_appearance,
                color,
                fill_color,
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
    /// required, flags, maxLen, alignment, actions, rect, userName,
    /// submitName, lineWidth, borderStyle, textColor, fillColor,
    /// borderColor}`.  `rect` is in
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
            let pending = self.pending_form_mutations.get(&field.name);
            let user_name = pending.and_then(|mutation| mutation.user_name.as_deref());
            let submit_name = pending.and_then(|mutation| mutation.submit_name.as_deref());
            set_optional_string(
                &object,
                "userName",
                user_name.or(field.user_name.as_deref()),
            );
            set_optional_string(
                &object,
                "submitName",
                submit_name.or(field.submit_name.as_deref()),
            );
            let line_width = pending
                .and_then(|mutation| mutation.line_width)
                .or(field.border_width);
            set_property(
                &object,
                "lineWidth",
                &line_width.map_or(JsValue::NULL, |width| JsValue::from_f64(f64::from(width))),
            );
            let border_style = pending
                .and_then(|mutation| mutation.border_style.as_deref())
                .or(field.border_style.as_deref());
            set_optional_string(&object, "borderStyle", border_style);
            let text_color = mutation_color(
                pending.and_then(|mutation| mutation.text_color.as_ref()),
                field.text_color,
            );
            let fill_color = mutation_color(
                pending.and_then(|mutation| mutation.fill_color.as_ref()),
                field.fill_color,
            );
            let border_color = mutation_color(
                pending.and_then(|mutation| {
                    mutation
                        .border_color
                        .as_ref()
                        .or(mutation.stroke_color.as_ref())
                }),
                field.border_color,
            );
            set_rgb_property(&object, "textColor", text_color);
            set_rgb_property(&object, "fillColor", fill_color);
            set_rgb_property(&object, "borderColor", border_color);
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
            let pending_rotation = |index: usize| {
                if field.read_only {
                    return None;
                }
                self.pending_form_mutations
                    .get(&field.name)
                    .and_then(|mutation| {
                        mutation.widgets.iter().find(|widget| widget.index == index)
                    })
                    .and_then(|widget| widget.rotation)
            };
            let pending_annotation_flags = |index: usize| {
                let pending = self.pending_form_mutations.get(&field.name);
                pending
                    .and_then(|mutation| {
                        mutation.widgets.iter().find(|widget| widget.index == index)
                    })
                    .and_then(|widget| widget.annotation_flags)
                    .or_else(|| pending.and_then(|mutation| mutation.annotation_flags))
                    .or_else(|| {
                        field
                            .widgets
                            .get(index)
                            .and_then(|widget| widget.annotation_flags)
                    })
            };
            for (widget_index, widget) in field.widgets.iter().enumerate() {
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
                if let Some(rotation) = pending_rotation(widget_index)
                    .or_else(|| widget.rotation)
                {
                    set_property(&item, "rotation", &JsValue::from_f64(rotation as f64));
                }
                if let Some(flags) = pending_annotation_flags(widget_index) {
                    set_property(&item, "annotationFlags", &JsValue::from_f64(f64::from(flags)));
                }
                let pending_widget = self
                    .pending_form_mutations
                    .get(&field.name)
                    .and_then(|mutation| {
                        mutation
                            .widgets
                            .iter()
                            .find(|candidate| candidate.index == widget_index)
                    });
                set_rgb_property(
                    &item,
                    "textColor",
                    mutation_color(
                        pending_widget.and_then(|mutation| mutation.color.as_ref()),
                        widget.text_color,
                    ),
                );
                set_rgb_property(
                    &item,
                    "backgroundColor",
                    mutation_color(
                        pending_widget.and_then(|mutation| mutation.background.as_ref()),
                        widget.fill_color,
                    ),
                );
                set_rgb_property(
                    &item,
                    "borderColor",
                    mutation_color(
                        pending_widget.and_then(|mutation| mutation.border_color.as_ref()),
                        widget.border_color,
                    ),
                );
                let line_width = pending_widget
                    .and_then(|mutation| mutation.line_width)
                    .or(widget.border_width);
                set_property(
                    &item,
                    "lineWidth",
                    &line_width
                        .map_or(JsValue::NULL, |width| JsValue::from_f64(f64::from(width))),
                );
                let border_style = pending_widget
                    .and_then(|mutation| mutation.border_style.as_deref())
                    .or(widget.border_style.as_deref());
                set_optional_string(&item, "borderStyle", border_style);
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
}

fn set_rgb_property(object: &js_sys::Object, key: &str, color: Option<[f32; 3]>) {
    match color {
        Some([r, g, b]) => {
            let array = js_sys::Array::new();
            array.push(&JsValue::from_f64(f64::from(r)));
            array.push(&JsValue::from_f64(f64::from(g)));
            array.push(&JsValue::from_f64(f64::from(b)));
            set_property(object, key, &array);
        }
        None => set_property(object, key, &JsValue::NULL),
    }
}

fn mutation_color(components: Option<&Vec<f64>>, fallback: Option<[f32; 3]>) -> Option<[f32; 3]> {
    if let Some(components) = components {
        if components.len() >= 3 {
            return Some([
                components[0] as f32,
                components[1] as f32,
                components[2] as f32,
            ]);
        }
    }
    fallback
}
