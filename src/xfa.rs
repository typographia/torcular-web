//! XFA packets and dataset values (optional `xfa` feature).
//!
//! Reading side only: the packets and static dataset leaves are enough for a
//! viewer to show the form model, and the engine's existing XFA paint path
//! already renders the pages.  Dynamic XFA *scripts* are not executed here;
//! the host can run them in its own realm through `set_js_provider` (the
//! browser's JavaScript engine), which keeps QuickJS out of the wasm bundle.

use super::*;
use torcular_content::torcular_xfa::{XfaForm, XfaKind};

impl TorcularDocument {
    fn xfa_form(&self) -> Result<Option<XfaForm>, JsValue> {
        // A ranged/lazy document only holds the shell; load the catalog's
        // /AcroForm closure (the packets live there) before parsing.
        let view = match &self.lazy {
            Some(lazy) => Some(
                lazy.catalog_document(&self.document, b"AcroForm", &[])
                    .map_err(js_error)?,
            ),
            None => None,
        };
        let document = view.as_ref().unwrap_or(&self.document);
        XfaForm::from_document(document).map_err(|error| js_error(error.to_string()))
    }
}

#[wasm_bindgen]
impl TorcularDocument {
    /// `"static"`, `"dynamic"` or `"unknown"`; `null` when the document has no
    /// `/XFA` packet.
    pub fn xfa_kind(&self) -> Result<Option<String>, JsValue> {
        let Some(form) = self.xfa_form()? else {
            return Ok(None);
        };
        let kind = match form.kind() {
            XfaKind::Static => "static",
            XfaKind::Dynamic => "dynamic",
            XfaKind::Unknown => "unknown",
        };
        Ok(Some(kind.to_string()))
    }

    /// Packet names in packet order (`template`, `datasets`, `config`, …).
    pub fn xfa_packet_names(&self) -> Result<js_sys::Array, JsValue> {
        let array = js_sys::Array::new();
        let Some(form) = self.xfa_form()? else {
            return Ok(array);
        };
        for name in form.packet_names() {
            array.push(&JsValue::from_str(name));
        }
        Ok(array)
    }

    /// Packets as `[{name, bytes}]`; `bytes` is the XML length, not the text.
    pub fn xfa_packets(&self) -> Result<js_sys::Array, JsValue> {
        let array = js_sys::Array::new();
        let Some(form) = self.xfa_form()? else {
            return Ok(array);
        };
        for packet in form.packets() {
            let object = js_sys::Object::new();
            set_property(&object, "name", &JsValue::from_str(&packet.name));
            set_property(
                &object,
                "bytes",
                &JsValue::from_f64(packet.data.len() as f64),
            );
            array.push(&object);
        }
        Ok(array)
    }

    /// One packet's XML text by name (case-insensitive), or `null`.
    pub fn xfa_packet(&self, name: &str) -> Result<Option<String>, JsValue> {
        let Some(form) = self.xfa_form()? else {
            return Ok(None);
        };
        Ok(form
            .packets()
            .iter()
            .find(|packet| packet.name.eq_ignore_ascii_case(name))
            .map(|packet| packet.data.clone()))
    }

    /// Static dataset leaves as `[{path, value}]`.
    pub fn xfa_values(&self) -> Result<js_sys::Array, JsValue> {
        let array = js_sys::Array::new();
        let Some(form) = self.xfa_form()? else {
            return Ok(array);
        };
        for value in form.field_values() {
            let object = js_sys::Object::new();
            set_property(&object, "path", &JsValue::from_str(&value.path));
            set_property(&object, "value", &JsValue::from_str(&value.value));
            array.push(&object);
        }
        Ok(array)
    }

    /// Logical page count of a dynamic template; `null` for non-XFA or static
    /// documents.  The pages render through the placeholder PDF page.
    pub fn xfa_page_count(&self) -> Result<Option<u32>, JsValue> {
        let Some(form) = self.xfa_form()? else {
            return Ok(None);
        };
        torcular_content::torcular_xfa::layout::page_count(&form)
            .map(Some)
            .map_err(|error| js_error(error.to_string()))
    }
}
