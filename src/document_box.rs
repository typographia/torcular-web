//! Direct page-box editing (`/MediaBox`, `/CropBox`, `/TrimBox`, `/BleedBox`,
//! `/ArtBox`).

use super::*;

#[wasm_bindgen]
impl TorcularDocument {
    #[cfg(feature = "edit")]
    pub(crate) fn set_page_box_impl(
        &self,
        box_name: &str,
        spec: Option<&str>,
        rect: [f64; 4],
    ) -> Result<Vec<u8>, String> {
        let document = self.structural_document()?;
        let page_count = document.get_pages().len() as u32;
        let (start, end) = match spec.map(str::trim).filter(|spec| !spec.is_empty()) {
            Some(spec) => {
                let pages = parse_page_spec(spec)?;
                if pages.is_empty() {
                    return Err("page spec is empty".to_string());
                }
                if !pages
                    .iter()
                    .enumerate()
                    .all(|(position, page)| *page == pages[0] + position as u32)
                {
                    return Err("setPageBox needs a contiguous page range".to_string());
                }
                (pages[0] - 1, pages[pages.len() - 1] - 1)
            }
            None => (0, page_count.saturating_sub(1)),
        };
        let mut document = document;
        torcular_write::pages::set_page_box(&mut document, box_name, start, end, rect)
            .map_err(|error| error.to_string())?;
        save_document_bytes(document)
    }

    /// Sets one page box (`media`, `crop`, `trim`, `bleed`, `art` or the long
    /// `*Box` name) over a contiguous 1-based page `spec` (omitted = all
    /// pages) and returns the edited PDF bytes.  `rect` is
    /// `[left, bottom, right, top]` in PDF user space.  The handle is unchanged.
    #[wasm_bindgen(js_name = setPageBox)]
    #[cfg(feature = "edit")]
    pub fn set_page_box(
        &self,
        box_name: &str,
        spec: Option<String>,
        rect: js_sys::Array,
    ) -> Result<Vec<u8>, JsValue> {
        let values = parse_js_numbers(&rect, 4, "rect")?;
        let rect = [values[0], values[1], values[2], values[3]];
        self.set_page_box_impl(box_name, spec.as_deref(), rect)
            .map_err(js_error)
    }
}
