//! Shared JSON AcroForm field edit spec (`fields` mutations + `values`).

use super::*;

#[wasm_bindgen]
impl TorcularDocument {
    #[cfg(feature = "edit")]
    pub(crate) fn edit_form_spec_impl(
        &self,
        value: &serde_json::Value,
        flatten: bool,
        incremental: bool,
    ) -> Result<(Vec<u8>, torcular_write::field_spec::FormEditReport), String> {
        self.with_editable_source(|source| {
            torcular_write::field_spec::write_with_form_spec(
                source,
                value,
                flatten,
                incremental,
            )
            .map_err(|error| error.to_string())
        })
    }

    /// Applies a JSON form edit spec (`fields` add/remove/update mutations and
    /// `values` assignments), bakes appearances in the same transaction, and
    /// returns `{ bytes, report }`.  `flatten` bakes fields into page content.
    /// Requires an editing open (`open_for_editing*`).
    #[wasm_bindgen(js_name = editFormSpec)]
    #[cfg(feature = "edit")]
    pub fn edit_form_spec(
        &self,
        spec: &str,
        flatten: bool,
        incremental: bool,
    ) -> Result<js_sys::Object, JsValue> {
        let value: serde_json::Value = serde_json::from_str(spec).map_err(js_error)?;
        let (bytes, report) = self
            .edit_form_spec_impl(&value, flatten, incremental)
            .map_err(js_error)?;
        let object = js_sys::Object::new();
        set_property(
            &object,
            "bytes",
            &js_sys::Uint8Array::from(bytes.as_slice()).into(),
        );
        let report_object = js_sys::Object::new();
        for (key, count) in [
            ("fields", report.fields),
            ("added", report.added),
            ("removed", report.removed),
            ("values", report.values),
        ] {
            set_property(&report_object, key, &JsValue::from_f64(count as f64));
        }
        let names = js_sys::Array::new();
        for name in &report.names {
            names.push(&JsValue::from_str(name));
        }
        set_property(&report_object, "names", &names);
        set_property(&object, "report", &report_object);
        Ok(object)
    }
}
