//! Document context (page words, OCGs, annotation flags) supplied to PDF
//! JavaScript actions.

use super::*;
use torcular_syntax::lopdf::Dictionary;

fn resolve_object<'a>(document: &'a Document, object: &'a LopdfObject) -> Option<&'a LopdfObject> {
    let mut current = object;
    for _ in 0..16 {
        match current {
            LopdfObject::Reference(id) => current = document.get_object(*id).ok()?,
            other => return Some(other),
        }
    }
    None
}

fn script_uses_page_text(script: &str) -> bool {
    script.contains("getPageNumWords")
        || script.contains("getPageNthWord")
        || script.contains("addWeblinks")
}

fn script_uses_annotations(script: &str) -> bool {
    script.contains("getAnnots")
        || script.contains("getAnnot")
        || script.contains("addWeblinks")
        || script.contains("removeWeblinks")
        || script.contains("getLinks")
        || script.contains("removeLinks")
        || script.contains("addAnnot")
        || script.contains("addLink")
}

pub(crate) fn field_annotation_flags(document: &Document, field: &FormField) -> Option<u32> {
    let id = field.object_id?;
    let dict = document.get_dictionary(id).ok()?;
    let flags = dict.get_opt(b"F")?.as_i64().ok()?;
    u32::try_from(flags.max(0)).ok()
}

fn has_view_intent(document: &Document, dict: &Dictionary) -> bool {
    match dict.get_deref(b"Intent", document).ok() {
        None => true,
        Some(LopdfObject::Array(items)) => items.iter().any(|item| {
            item.as_name()
                .is_ok_and(|name| name == b"View" || name == b"All")
        }),
        Some(object) => object
            .as_name()
            .is_ok_and(|name| name == b"View" || name == b"All"),
    }
}

fn select_view_config<'a>(
    document: &'a Document,
    properties: &'a Dictionary,
) -> Option<&'a Dictionary> {
    if let Some(configs) = properties
        .get_deref(b"Configs", document)
        .ok()
        .and_then(|object| object.as_array().ok())
    {
        for entry in configs {
            let Some(dict) =
                resolve_object(document, entry).and_then(|object| object.as_dict().ok())
            else {
                continue;
            };
            if has_view_intent(document, dict) {
                return Some(dict);
            }
        }
    }
    properties
        .get_deref(b"D", document)
        .ok()
        .and_then(|object| object.as_dict().ok())
}

fn apply_state_refs(
    document: &Document,
    config: &Dictionary,
    key: &[u8],
    state: bool,
    entries: &mut [(Option<torcular_syntax::ObjectId>, String, bool)],
    by_id: &std::collections::BTreeMap<torcular_syntax::ObjectId, usize>,
) {
    let Some(array) = config
        .get_deref(key, document)
        .ok()
        .and_then(|object| object.as_array().ok())
    else {
        return;
    };
    for item in array {
        if let Ok(id) = item.as_reference() {
            if let Some(index) = by_id.get(&id) {
                entries[*index].2 = state;
            }
        }
    }
}

fn collect_ocg_infos(document: &Document) -> Vec<js::OcgInfo> {
    let Some(catalog) = document.catalog().ok() else {
        return Vec::new();
    };
    let Some(properties) = catalog
        .get_deref(b"OCProperties", document)
        .ok()
        .and_then(|object| object.as_dict().ok())
    else {
        return Vec::new();
    };
    let Some(all) = properties
        .get_deref(b"OCGs", document)
        .ok()
        .and_then(|object| object.as_array().ok())
    else {
        return Vec::new();
    };
    let mut entries: Vec<(Option<torcular_syntax::ObjectId>, String, bool)> = Vec::new();
    let mut by_id = std::collections::BTreeMap::new();
    for item in all {
        let id = item.as_reference().ok();
        let Some(dict) = resolve_object(document, item).and_then(|object| object.as_dict().ok())
        else {
            continue;
        };
        let name = dict
            .get_deref(b"Name", document)
            .ok()
            .and_then(|object| object.as_str().ok())
            .map(torcular_content::metadata::decode_pdf_string)
            .unwrap_or_default();
        if let Some(id) = id {
            by_id.insert(id, entries.len());
        }
        entries.push((id, name, true));
    }
    if entries.is_empty() {
        return Vec::new();
    }
    if let Some(config) = select_view_config(document, properties) {
        if config
            .get_opt(b"BaseState")
            .and_then(|object| object.as_name().ok())
            .is_some_and(|state| state == b"OFF")
        {
            for entry in &mut entries {
                entry.2 = false;
            }
        }
        apply_state_refs(document, config, b"ON", true, &mut entries, &by_id);
        apply_state_refs(document, config, b"OFF", false, &mut entries, &by_id);
        if let Some(pairs) = config
            .get_deref(b"AS", document)
            .ok()
            .and_then(|object| object.as_array().ok())
        {
            let mut index = 0;
            while index < pairs.len() {
                let entry = &pairs[index];
                let Some(dict) =
                    resolve_object(document, entry).and_then(|object| object.as_dict().ok())
                else {
                    if let Ok(id) = entry.as_reference() {
                        if let Some(state) =
                            pairs.get(index + 1).and_then(|item| item.as_name().ok())
                        {
                            if let Some(position) = by_id.get(&id) {
                                if state == b"ON" {
                                    entries[*position].2 = true;
                                } else if state == b"OFF" {
                                    entries[*position].2 = false;
                                }
                            }
                        }
                        index += 2;
                        continue;
                    }
                    index += 1;
                    continue;
                };
                index += 1;
                let event = dict
                    .get_opt(b"Event")
                    .and_then(|object| object.as_name().ok())
                    .unwrap_or(b"View");
                if event != b"View" {
                    continue;
                }
                let Some(ocgs) = dict
                    .get_deref(b"OCGs", document)
                    .ok()
                    .and_then(|object| object.as_array().ok())
                else {
                    continue;
                };
                let Some(view) = dict
                    .get_deref(b"View", document)
                    .ok()
                    .and_then(|object| object.as_dict().ok())
                else {
                    continue;
                };
                let on = view
                    .get_deref(b"ViewState", document)
                    .ok()
                    .and_then(|object| object.as_name().ok().map(|state| state != b"OFF"))
                    .unwrap_or(true);
                for ocg in ocgs {
                    if let Ok(id) = ocg.as_reference() {
                        if let Some(position) = by_id.get(&id) {
                            entries[*position].2 = on;
                        }
                    }
                }
            }
        }
    }
    for (id, _, state) in &mut entries {
        let Some(id) = id else {
            continue;
        };
        let Ok(dict) = document.get_dictionary(*id) else {
            continue;
        };
        if !has_view_intent(document, dict) {
            *state = true;
            continue;
        }
        let view_state = dict
            .get_deref(b"Usage", document)
            .ok()
            .and_then(|object| object.as_dict().ok())
            .and_then(|usage| usage.get_deref(b"View", document).ok())
            .and_then(|object| object.as_dict().ok())
            .and_then(|view| view.get_deref(b"ViewState", document).ok())
            .and_then(|object| object.as_name().ok());
        if let Some(view_state) = view_state {
            *state = view_state != b"OFF";
        }
    }
    entries
        .into_iter()
        .map(|(_, name, state)| js::OcgInfo { name, state })
        .collect()
}

fn ocg_order_name(
    document: &Document,
    object: &LopdfObject,
    by_id: &std::collections::BTreeMap<torcular_syntax::ObjectId, String>,
) -> Option<String> {
    if let Ok(id) = object.as_reference() {
        if let Some(name) = by_id.get(&id) {
            return Some(name.clone());
        }
    }
    resolve_object(document, object)
        .and_then(|resolved| resolved.as_dict().ok())
        .and_then(|dict| dict.get_deref(b"Name", document).ok())
        .and_then(|name| name.as_str().ok())
        .map(torcular_content::metadata::decode_pdf_string)
}

fn parse_ocg_order(
    document: &Document,
    object: &LopdfObject,
    by_id: &std::collections::BTreeMap<torcular_syntax::ObjectId, String>,
    depth: u8,
) -> Option<js::OcgOrderNode> {
    if depth > 16 {
        return None;
    }
    let resolved = resolve_object(document, object)?;
    match resolved {
        LopdfObject::Array(items) => {
            let mut children = Vec::new();
            for item in items {
                if let Some(child) = parse_ocg_order(document, item, by_id, depth + 1) {
                    children.push(child);
                }
            }
            Some(js::OcgOrderNode::Group(children))
        }
        LopdfObject::String(bytes, _) => Some(js::OcgOrderNode::Label(
            torcular_content::metadata::decode_pdf_string(bytes.as_slice()),
        )),
        LopdfObject::Dictionary(_) | LopdfObject::Reference(_) => {
            ocg_order_name(document, object, by_id).map(js::OcgOrderNode::Object)
        }
        _ => None,
    }
}

fn collect_document_ocg_order(document: &Document) -> Option<Vec<js::OcgOrderNode>> {
    let catalog = document.catalog().ok()?;
    let properties = catalog
        .get_deref(b"OCProperties", document)
        .ok()?
        .as_dict()
        .ok()?;
    let infos = collect_ocg_infos(document);
    if infos.is_empty() {
        return None;
    }
    let mut by_id = std::collections::BTreeMap::new();
    if let Some(all) = properties
        .get_deref(b"OCGs", document)
        .ok()
        .and_then(|object| object.as_array().ok())
    {
        for item in all {
            if let Ok(id) = item.as_reference() {
                if let Some(name) = ocg_order_name(document, item, &std::collections::BTreeMap::new()) {
                    by_id.insert(id, name);
                }
            }
        }
    }
    if let Some(config) = select_view_config(document, properties) {
        if let Some(order) = config
            .get_deref(b"Order", document)
            .ok()
            .and_then(|object| object.as_array().ok())
        {
            let nodes: Vec<js::OcgOrderNode> = order
                .iter()
                .filter_map(|item| parse_ocg_order(document, item, &by_id, 0))
                .collect();
            if !nodes.is_empty() {
                return Some(nodes);
            }
        }
    }
    Some(
        infos
            .into_iter()
            .map(|info| js::OcgOrderNode::Object(info.name))
            .collect(),
    )
}

impl TorcularDocument {
    pub(crate) fn action_ocg_order(&self) -> Option<Vec<js::OcgOrderNode>> {
        if let Some(order) = &self.pending_ocg_order {
            return Some(order.clone());
        }
        let lazy_document = self.lazy.as_ref().and_then(|lazy| {
            lazy.catalog_document(&self.document, b"OCProperties", &[b"D", b"Order"])
                .ok()
        });
        let document = lazy_document.as_ref().unwrap_or(&self.document);
        collect_document_ocg_order(document)
    }

    pub(crate) fn action_ocgs(&self) -> Vec<js::OcgInfo> {
        let lazy_document = self.lazy.as_ref().and_then(|lazy| {
            lazy.catalog_document(&self.document, b"OCProperties", &[b"P"])
                .ok()
        });
        let document = lazy_document.as_ref().unwrap_or(&self.document);
        let mut ocgs = collect_ocg_infos(document);
        for ocg in &mut ocgs {
            if let Some(state) = self.pending_ocg_states.get(&ocg.name) {
                ocg.state = *state;
            }
        }
        ocgs
    }

    fn page_words(&self, page: u32) -> Result<Vec<js::PageWord>, String> {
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
        let text_page = layout.build_pdfium_text_page();
        let mut words = Vec::new();
        for line in text_page.lines {
            let line_bbox = line.bbox;
            let mut current = String::new();
            let mut char_rects: Vec<Option<torcular_layout::Rect>> = Vec::new();
            let mut bounds: Option<torcular_layout::Rect> = None;
            for (index, ch) in line.text.chars().enumerate() {
                let glyph_box = line
                    .char_boxes
                    .get(index)
                    .copied()
                    .unwrap_or(torcular_layout::Rect::ZERO);
                if ch.is_whitespace() {
                    if !current.is_empty() {
                        push_page_word(
                            &mut words,
                            &current,
                            &char_rects,
                            bounds.unwrap_or(line_bbox),
                        );
                        current.clear();
                        char_rects.clear();
                        bounds = None;
                    }
                    continue;
                }
                current.push(ch);
                if glyph_box.width() > 0 || glyph_box.height() > 0 {
                    char_rects.push(Some(glyph_box));
                    bounds = Some(match bounds {
                        Some(existing) => existing.union(glyph_box),
                        None => glyph_box,
                    });
                } else {
                    char_rects.push(None);
                }
            }
            if !current.is_empty() {
                push_page_word(
                    &mut words,
                    &current,
                    &char_rects,
                    bounds.unwrap_or(line_bbox),
                );
            }
        }
        Ok(words)
    }

    pub(crate) fn action_page_text(&self) -> Vec<js::PageText> {
        let mut pages = Vec::with_capacity(self.pages.len());
        for info in &self.pages {
            let words = self.page_words(info.index).unwrap_or_default();
            pages.push(js::PageText { words });
        }
        pages
    }

    pub(crate) fn action_annotations(&self) -> Vec<js::AnnotInfo> {
        self.with_action_document(|document| {
            document_annotations(document)
                .into_iter()
                .map(|annotation| js::AnnotInfo {
                    page: annotation.page.saturating_sub(1),
                    id: annotation.id,
                    subtype: annotation.subtype,
                    rect: annotation.rect.map(|rect| {
                        [
                            rect.left as f64 / 1_000_000.0,
                            rect.bottom as f64 / 1_000_000.0,
                            rect.right as f64 / 1_000_000.0,
                            rect.top as f64 / 1_000_000.0,
                        ]
                    }),
                    contents: annotation.contents,
                    author: annotation.author,
                    subject: annotation.subject,
                    name: annotation.name,
                    opacity: annotation.opacity,
                    flags: annotation.flags,
                    has_appearance: annotation.has_appearance,
                    color: annotation.color,
                    fill_color: annotation.fill_color,
                    uri: annotation.uri,
                    border_width: annotation.border_width,
                    border_style: annotation.border_style,
                    border_dash: annotation.border_dash,
                    border_radii: annotation.border_radii,
                    modification_date: annotation.modification_date,
                    quad_points: annotation
                        .quad_points
                        .into_iter()
                        .map(|[x, y]| [x as f64 / 1_000_000.0, y as f64 / 1_000_000.0])
                        .collect(),
                })
                .collect()
        })
    }

    pub(crate) fn with_script_context(
        &self,
        event: js::FieldEvent,
        script: &str,
    ) -> js::FieldEvent {
        let mut event = event.with_ocgs(self.action_ocgs());
        if let Some(order) = self.action_ocg_order() {
            event = event.with_ocg_order(order);
        }
        if script_uses_page_text(script) {
            event = event.with_page_text(self.action_page_text());
        }
        if script_uses_annotations(script) {
            event = event.with_annotations(self.action_annotations());
        }
        if !self.host_js_files.is_empty() {
            event = event.with_host_files(self.host_js_files.values().cloned().collect());
        }
        event
    }
}

fn push_page_word(
    words: &mut Vec<js::PageWord>,
    text: &str,
    char_rects: &[Option<torcular_layout::Rect>],
    fallback: torcular_layout::Rect,
) {
    let mut quads = Vec::with_capacity(char_rects.len().max(1));
    for rect in char_rects {
        quads.push(rect_quad(rect.unwrap_or(fallback)));
    }
    if quads.is_empty() {
        quads.push(rect_quad(fallback));
    }
    words.push(js::PageWord {
        text: text.to_string(),
        quads,
    });
}

fn rect_quad(bounds: torcular_layout::Rect) -> [f64; 8] {
    let left = bounds.left as f64 / 1_000_000.0;
    let bottom = bounds.bottom as f64 / 1_000_000.0;
    let right = bounds.right as f64 / 1_000_000.0;
    let top = bounds.top as f64 / 1_000_000.0;
    [left, top, right, top, left, bottom, right, bottom]
}
