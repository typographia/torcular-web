//! XFA packets and dataset values (optional `xfa` feature).
//!
//! XFA packets and dataset values (optional `xfa` feature).
//!
//! Reading side plus an explicit, bounded XFA script entry point.  Static
//! packets and dataset leaves are enough for a viewer to show the form model,
//! and the existing XFA paint path renders the pages.  Dynamic XFA scripts
//! run only when the caller invokes `xfa_run_load_scripts`: the host provider
//! installed through `set_js_provider` (or the optional `js-qjs` engine) runs
//! the generated JavaScript program in its sandbox, and the returned updates
//! can be overlaid on layout.  Rendering does not execute scripts implicitly.

use super::*;
use torcular_content::torcular_xfa::{
    XfaForm, XfaKind, XfaScriptError, XfaScriptHost, XfaScriptOutcome, XfaScriptRequest,
};

struct ProviderHost<'a> {
    provider: &'a mut dyn js::JsProvider,
}

impl XfaScriptHost for ProviderHost<'_> {
    fn eval(&mut self, request: &XfaScriptRequest<'_>) -> Result<String, XfaScriptError> {
        let value = self
            .provider
            .eval(&js::JsRequest {
                code: request.program,
                action: js::ActionKind::Xfa,
                field_name: request.field_path,
            })
            .map_err(|error| XfaScriptError::Host(error.to_string()))?;
        match value {
            js::JsValue::String(text) => Ok(text),
            js::JsValue::Undefined | js::JsValue::Null => Err(XfaScriptError::Host(
                "script returned no result".to_string(),
            )),
            other => Err(XfaScriptError::Host(format!(
                "script returned a non-string result: {other:?}"
            ))),
        }
    }
}

fn xfa_outcome_to_js(outcome: &XfaScriptOutcome) -> JsValue {
    let object = js_sys::Object::new();
    let updates = js_sys::Array::new();
    for update in &outcome.updates {
        let item = js_sys::Object::new();
        set_property(&item, "path", &JsValue::from_str(&update.path));
        set_property(&item, "value", &JsValue::from_str(&update.value));
        updates.push(&item);
    }
    set_property(&object, "updates", &updates);
    let executed = js_sys::Array::new();
    for run in &outcome.executed {
        let item = js_sys::Object::new();
        set_property(&item, "activity", &JsValue::from_str(&run.activity));
        set_property(&item, "fieldPath", &JsValue::from_str(&run.field_path));
        set_property(&item, "fieldName", &JsValue::from_str(&run.field_name));
        set_property(
            &item,
            "scriptBytes",
            &JsValue::from_f64(run.script_bytes as f64),
        );
        executed.push(&item);
    }
    set_property(&object, "executed", &executed);
    let skipped = js_sys::Array::new();
    for skip in &outcome.skipped {
        let item = js_sys::Object::new();
        set_property(&item, "activity", &JsValue::from_str(&skip.activity));
        set_property(&item, "fieldPath", &JsValue::from_str(&skip.field_path));
        set_property(&item, "reason", &JsValue::from_str(&skip.reason));
        skipped.push(&item);
    }
    set_property(&object, "skipped", &skipped);
    set_property(
        &object,
        "resetData",
        &JsValue::from_bool(outcome.reset_data),
    );
    object.into()
}

impl TorcularDocument {
    fn xfa_form_impl(&self) -> Result<Option<XfaForm>, String> {
        // A ranged/lazy document only holds the shell; load the catalog's
        // /AcroForm closure (the packets live there) before parsing.
        let view = match &self.lazy {
            Some(lazy) => Some(
                lazy.catalog_document(&self.document, b"AcroForm", &[])
                    .map_err(|error| error.to_string())?,
            ),
            None => None,
        };
        let document = view.as_ref().unwrap_or(&self.document);
        XfaForm::from_document(document).map_err(|error| error.to_string())
    }

    fn xfa_form(&self) -> Result<Option<XfaForm>, JsValue> {
        self.xfa_form_impl().map_err(js_error)
    }

    pub(crate) fn run_xfa_load_scripts_with_provider(
        &mut self,
        provider: &mut dyn js::JsProvider,
    ) -> Result<XfaScriptOutcome, String> {
        let form = self
            .xfa_form_impl()?
            .ok_or_else(|| "document has no /XFA".to_string())?;
        let mut host = ProviderHost { provider };
        form.run_load_scripts(&mut host)
            .map_err(|error| error.to_string())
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

    /// Runs the XFA load lifecycle (`initialize`, `formReady`, `calculate`)
    /// through the host JS provider or the optional `js-qjs` engine.
    ///
    /// Returns `{updates: [{path, value}], executed, skipped, resetData}`.
    /// `updates` can be overlaid on XFA layout; FormCalc scripts are reported
    /// in `skipped`.
    pub fn xfa_run_load_scripts(&mut self) -> Result<JsValue, JsValue> {
        let form = self
            .xfa_form_impl()
            .map_err(js_error)?
            .ok_or_else(|| js_error("document has no /XFA"))?;
        let outcome = if let Some(host) = self.js_provider.as_mut() {
            let mut provider = ProviderHost { provider: host };
            form.run_load_scripts(&mut provider)
                .map_err(|error| js_error(error.to_string()))?
        } else {
            #[cfg(feature = "js-qjs")]
            {
                if self.qjs.is_none() {
                    self.qjs = Some(
                        js::qjs::QjsProvider::new().map_err(|error| js_error(error.to_string()))?,
                    );
                }
                let provider = self.qjs.as_mut().expect("initialised above");
                let mut host = ProviderHost { provider };
                form.run_load_scripts(&mut host)
                    .map_err(|error| js_error(error.to_string()))?
            }
            #[cfg(not(feature = "js-qjs"))]
            {
                return Err(js_error(js::JsError::Unavailable.to_string()));
            }
        };
        Ok(xfa_outcome_to_js(&outcome))
    }
}
