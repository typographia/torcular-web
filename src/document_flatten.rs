//! Public annotation flattening (`edit` feature).

use super::*;

#[cfg(feature = "edit")]
#[wasm_bindgen]
impl TorcularDocument {
    pub(crate) fn flatten_annotations_impl(
        &self,
        pages: Option<&[u32]>,
        incremental: bool,
    ) -> Result<(Vec<u8>, usize), String> {
        self.with_editable_source(|source| {
            let mut flattened = 0usize;
            let bytes =
                torcular_write::annotation::write_with_edit(source, incremental, |document| {
                    flattened = match pages {
                        Some(pages) => {
                            torcular_write::formfill::flatten_annotations_in_pages(document, pages)?
                        }
                        None => torcular_write::formfill::flatten_annotations(document)?,
                    };
                    Ok(())
                })
                .map_err(|error| error.to_string())?;
            Ok((bytes, flattened))
        })
    }

    /// Burns visible annotation appearances into page content and removes the
    /// annotations; flattened widgets also prune their `/AcroForm` fields.
    /// `spec` is a 1-based page spec (`1-3,7`); omitted flattens every page.
    /// Returns `{ bytes, flattened }`.  Requires an editing open.
    #[wasm_bindgen(js_name = flattenAnnotations)]
    pub fn flatten_annotations(
        &self,
        spec: Option<String>,
        incremental: Option<bool>,
    ) -> Result<js_sys::Object, JsValue> {
        let pages: Option<Vec<u32>> = match spec {
            Some(spec) => Some(
                parse_page_spec(&spec)
                    .map_err(js_error)?
                    .into_iter()
                    .map(|page| page - 1)
                    .collect(),
            ),
            None => None,
        };
        let (bytes, flattened) = self
            .flatten_annotations_impl(pages.as_deref(), incremental.unwrap_or(false))
            .map_err(js_error)?;
        let object = js_sys::Object::new();
        set_property(
            &object,
            "bytes",
            &js_sys::Uint8Array::from(bytes.as_slice()).into(),
        );
        set_property(&object, "flattened", &JsValue::from_f64(flattened as f64));
        Ok(object)
    }
}
