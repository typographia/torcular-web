//! Page info and raw display list access.

use super::*;

#[wasm_bindgen]
impl TorcularDocument {
    pub(crate) fn page_info(&self, page: u32) -> Result<&PageInfo, String> {
        self.pages
            .iter()
            .find(|candidate| candidate.index == page)
            .ok_or_else(|| format!("page {page} not found (1..={})", self.pages.len()))
    }

    pub(crate) fn page_display_list(&mut self, info: &PageInfo) -> Result<DisplayList, String> {
        let build_start = Instant::now();
        let search = self.fonts.clone();
        if let Some(lazy) = &self.lazy {
            let page_document = lazy.page_document(&self.document, info)?;
            let mut interpreter = Interpreter::for_page_with_search_and_caches(
                &page_document,
                info.object_id,
                info.index,
                info.page_box.clone(),
                &search,
                &mut self.font_cache,
                &mut self.image_cache,
            );
            interpreter.set_paint_glyphs(false);
            interpreter
                .run_page(&page_document, info.object_id)
                .map_err(|error| error.message)?;
            let _ = interpreter.run_annotations(&page_document, info.object_id, &search);
            let display = interpreter.finish_display_list();
            self.render_profile
                .record_display_build(build_start.elapsed().as_secs_f64() * 1000.0);
            return Ok(display);
        }
        let mut interpreter = Interpreter::for_page_with_search_and_caches(
            &self.document,
            info.object_id,
            info.index,
            info.page_box.clone(),
            &search,
            &mut self.font_cache,
            &mut self.image_cache,
        );
        interpreter.set_paint_glyphs(false);
        interpreter
            .run_page(&self.document, info.object_id)
            .map_err(|error| error.message)?;
        // Annotation appearances are page ink; a failure is not fatal for the
        // page content itself.
        let _ = interpreter.run_annotations(&self.document, info.object_id, &search);
        let display = interpreter.finish_display_list();
        self.render_profile
            .record_display_build(build_start.elapsed().as_secs_f64() * 1000.0);
        Ok(display)
    }
}
