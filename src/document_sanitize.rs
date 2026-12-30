//! Sanitization bindings (`edit` feature): remove metadata and hidden data.

use super::*;

#[cfg(feature = "edit")]
fn js_optional_property(object: &js_sys::Object, key: &str) -> Option<JsValue> {
    let value = js_sys::Reflect::get(object, &JsValue::from_str(key)).ok()?;
    (!value.is_undefined() && !value.is_null()).then_some(value)
}

#[cfg(feature = "edit")]
fn parse_sanitize_options(
    object: Option<&js_sys::Object>,
) -> Result<torcular_write::sanitize::SanitizeOptions, JsValue> {
    let mut options = torcular_write::sanitize::SanitizeOptions::default();
    let Some(object) = object else {
        return Ok(options);
    };
    let read = |key: &str| -> Result<Option<bool>, JsValue> {
        match js_optional_property(object, key) {
            None => Ok(None),
            Some(value) => value
                .as_bool()
                .map(Some)
                .ok_or_else(|| js_error(format!("sanitize option {key} must be a boolean"))),
        }
    };
    if let Some(value) = read("metadata")? {
        options.metadata = value;
    }
    if let Some(value) = read("embeddedFiles")? {
        options.embedded_files = value;
    }
    if let Some(value) = read("xfa")? {
        options.xfa = value;
    }
    if let Some(value) = read("javascript")? {
        options.javascript = value;
    }
    if let Some(value) = read("annotations")? {
        options.annotations = value;
    }
    if let Some(value) = read("thumbnails")? {
        options.thumbnails = value;
    }
    Ok(options)
}

#[cfg(feature = "edit")]
#[wasm_bindgen]
impl TorcularDocument {
    pub(crate) fn sanitize_impl(
        &self,
        options: &torcular_write::sanitize::SanitizeOptions,
    ) -> Result<(Vec<u8>, torcular_write::sanitize::SanitizeReport), String> {
        self.sanitize_with_impl(options, &torcular_write::protect::CryptoOptions::default())
    }

    pub(crate) fn sanitize_with_impl(
        &self,
        options: &torcular_write::sanitize::SanitizeOptions,
        crypto: &torcular_write::protect::CryptoOptions,
    ) -> Result<(Vec<u8>, torcular_write::sanitize::SanitizeReport), String> {
        self.with_editable_source(|source| {
            torcular_write::sanitize::sanitize_with(source, options, crypto)
                .map_err(|error| error.to_string())
        })
    }

    /// Removes metadata and optional hidden data and returns `{ bytes, report }`.
    /// Options: `metadata`, `embeddedFiles`, `xfa`, `javascript` (all default
    /// true), `annotations` (default false), `thumbnails` (default true),
    /// `inputPassword` (for encrypted inputs) and `protect` (Standard AES-256
    /// re-encryption settings).
    /// Requires an editing open
    /// (`open_for_editing*`); the handle itself is unchanged.
    #[wasm_bindgen(js_name = sanitize)]
    pub fn sanitize(&self, options: Option<js_sys::Object>) -> Result<js_sys::Object, JsValue> {
        let crypto = super::document_protect::parse_crypto_options(options.as_ref(), "sanitize")?;
        let options = parse_sanitize_options(options.as_ref())?;
        let (bytes, report) = self
            .sanitize_with_impl(&options, &crypto)
            .map_err(js_error)?;
        let object = js_sys::Object::new();
        set_property(
            &object,
            "bytes",
            &js_sys::Uint8Array::from(bytes.as_slice()).into(),
        );
        let report_text = serde_json::to_string(&report).map_err(js_error)?;
        let report_value = js_sys::JSON::parse(&report_text)
            .map_err(|error| js_error(format!("JSON conversion failed: {error:?}")))?;
        set_property(&object, "report", &report_value);
        Ok(object)
    }
}
