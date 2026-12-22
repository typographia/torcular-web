//! Text extraction for the reader's text layer and search index.

use super::*;

#[wasm_bindgen]
impl TorcularDocument {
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
        let cached = {
            let cache = self.text_items_cache.borrow();
            cache
                .iter()
                .position(|(cached_page, _)| *cached_page == page)
        };
        if let Some(position) = cached {
            let mut cache = self.text_items_cache.borrow_mut();
            let entry = cache.remove(position);
            let items = entry.1.clone();
            cache.push(entry);
            return Ok(items);
        }
        let info = self.page_info(page).map_err(js_error)?.clone();
        let search = self.fonts.clone();
        let layout = if let Some(lazy) = &self.lazy {
            let page_document = lazy
                .page_document(&self.document, &info)
                .map_err(js_error)?;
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
            Vec<(
                usize,
                &torcular_layout::TextItemLine,
                &torcular_layout::TextItemSpan,
            )>,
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
            let matrix = js_sys::Array::new();
            for value in item.matrix {
                matrix.push(&JsValue::from_f64(value));
            }
            set_property(&object, "matrix", &matrix);
            set_property(&object, "vertical", &JsValue::from_bool(item.vertical));
            set_property(
                &object,
                "rtl",
                &JsValue::from_bool(item.dir == torcular_layout::TextDirection::Rtl),
            );
            set_property(
                &object,
                "textObject",
                &JsValue::from_f64(f64::from(item.text_object)),
            );
            set_property(
                &object,
                "showObject",
                &JsValue::from_f64(f64::from(item.show_object)),
            );
            set_property(
                &object,
                "glyphStart",
                &JsValue::from_f64(f64::from(item.glyph_start)),
            );
            set_property(
                &object,
                "glyphLen",
                &JsValue::from_f64(f64::from(item.glyph_len)),
            );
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
        {
            let mut cache = self.text_items_cache.borrow_mut();
            cache.retain(|(cached_page, _)| *cached_page != page);
            while cache.len() >= TEXT_ITEMS_CACHE_PAGES {
                cache.remove(0);
            }
            cache.push((page, array.clone()));
        }
        Ok(array)
    }

    pub(crate) fn page_text_lines_impl(&self, page: u32) -> Result<Vec<TextLine>, String> {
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
}
