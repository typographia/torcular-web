//! Structure-tree Alt text editing (`edit` feature).

use super::*;

#[cfg(feature = "edit")]
fn parse_alt_edits(spec: &str) -> Result<Vec<torcular_write::tagging::AltTextEdit>, String> {
    let value: serde_json::Value = serde_json::from_str(spec).map_err(|error| error.to_string())?;
    let entries = value
        .as_array()
        .ok_or("alt text spec must be an array of {page, mcid, alt} entries")?;
    let mut edits = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let object = entry
            .as_object()
            .ok_or_else(|| format!("alt edit {index} must be an object"))?;
        let page = object
            .get("page")
            .and_then(|value| value.as_u64())
            .filter(|page| *page >= 1 && *page <= u64::from(u32::MAX))
            .ok_or_else(|| format!("alt edit {index} needs a 1-based page"))?
            as u32;
        let mcid = object
            .get("mcid")
            .and_then(|value| value.as_u64())
            .filter(|mcid| *mcid <= u64::from(u32::MAX))
            .ok_or_else(|| format!("alt edit {index} needs an mcid"))? as u32;
        let alt = match object.get("alt") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(text)) => Some(text.clone()),
            Some(_) => return Err(format!("alt edit {index} alt must be a string or null")),
        };
        edits.push(torcular_write::tagging::AltTextEdit { page, mcid, alt });
    }
    if edits.is_empty() {
        return Err("alt text spec needs at least one edit".to_string());
    }
    Ok(edits)
}

#[wasm_bindgen]
impl TorcularDocument {
    #[cfg(feature = "edit")]
    pub(crate) fn set_structure_alt_text_impl(
        &self,
        spec: &str,
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        let edits = parse_alt_edits(spec)?;
        self.with_editable_source(|source| {
            let (bytes, _) =
                torcular_write::tagging::write_with_alt_texts(source, &edits, incremental)
                    .map_err(|error| error.to_string())?;
            Ok(bytes)
        })
    }

    /// Sets or removes `/Alt` on tagged-PDF structure elements.  `spec` is a
    /// JSON array of `{page, mcid, alt}` (1-based page; `alt: null` removes).
    /// Returns the saved bytes.  Requires an editing open.
    #[wasm_bindgen(js_name = setStructureAltText)]
    #[cfg(feature = "edit")]
    pub fn set_structure_alt_text(
        &self,
        spec: &str,
        incremental: bool,
    ) -> Result<Vec<u8>, JsValue> {
        self.set_structure_alt_text_impl(spec, incremental)
            .map_err(js_error)
    }
}

#[wasm_bindgen]
impl TorcularDocument {
    #[cfg(feature = "edit")]
    pub(crate) fn auto_tag_impl(&self, incremental: bool) -> Result<Vec<u8>, String> {
        self.with_editable_source(|source| {
            let (bytes, _) = torcular_write::tagging::write_with_auto_tag(source, incremental)
                .map_err(|error| error.to_string())?;
            Ok(bytes)
        })
    }

    /// Adds a coarse structure tree to an untagged document (one Document
    /// element containing one P per page around the page content).  Documents
    /// that are already tagged are returned unchanged.  Requires an editing
    /// open.
    #[wasm_bindgen(js_name = autoTag)]
    #[cfg(feature = "edit")]
    pub fn auto_tag(&self, incremental: bool) -> Result<Vec<u8>, JsValue> {
        self.auto_tag_impl(incremental).map_err(js_error)
    }
}
