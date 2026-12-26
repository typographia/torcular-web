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
    XfaForm, XfaKind, XfaScriptActivity, XfaScriptError, XfaScriptHost, XfaScriptOutcome,
    XfaScriptRequest,
};

struct ProviderHost<'a> {
    provider: &'a mut dyn js::JsProvider,
}

struct NoJsHost;

impl XfaScriptHost for NoJsHost {
    fn eval(&mut self, _request: &XfaScriptRequest<'_>) -> Result<String, XfaScriptError> {
        Err(XfaScriptError::Host(
            "JavaScript host unavailable".to_string(),
        ))
    }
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

    pub(crate) fn run_xfa_trigger_with_provider(
        &mut self,
        activity: XfaScriptActivity,
        field_path: &str,
        provider: &mut dyn js::JsProvider,
    ) -> Result<XfaScriptOutcome, String> {
        let form = self
            .xfa_form_impl()?
            .ok_or_else(|| "document has no /XFA".to_string())?;
        let mut host = ProviderHost { provider };
        form.run_trigger_scripts(activity, field_path, &mut host)
            .map_err(|error| error.to_string())
    }

    fn xfa_run_configured(
        &mut self,
        run: impl FnOnce(
            &XfaForm,
            &mut dyn XfaScriptHost,
        ) -> Result<XfaScriptOutcome, XfaScriptError>,
    ) -> Result<XfaScriptOutcome, String> {
        let form = self
            .xfa_form_impl()?
            .ok_or_else(|| "document has no /XFA".to_string())?;
        if let Some(host) = self.js_provider.as_mut() {
            let mut provider = ProviderHost { provider: host };
            run(&form, &mut provider).map_err(|error| error.to_string())
        } else {
            #[cfg(feature = "js-qjs")]
            {
                if self.qjs.is_none() {
                    self.qjs = Some(
                        js::qjs::QjsProvider::new().map_err(|error| error.to_string())?,
                    );
                }
                let provider = self.qjs.as_mut().expect("initialised above");
                let mut host = ProviderHost { provider };
                run(&form, &mut host).map_err(|error| error.to_string())
            }
            #[cfg(not(feature = "js-qjs"))]
            {
                let mut host = NoJsHost;
                run(&form, &mut host).map_err(|error| error.to_string())
            }
        }
    }

    pub(crate) fn run_xfa_load_scripts_configured(&mut self) -> Result<XfaScriptOutcome, String> {
        self.xfa_run_configured(|form, host| form.run_load_scripts(host))
    }

    pub(crate) fn run_xfa_trigger_configured(
        &mut self,
        activity: XfaScriptActivity,
        field_path: &str,
    ) -> Result<XfaScriptOutcome, String> {
        self.xfa_run_configured(|form, host| {
            form.run_trigger_scripts(activity, field_path, host)
        })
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
        let outcome = self.run_xfa_load_scripts_configured().map_err(js_error)?;
        Ok(xfa_outcome_to_js(&outcome))
    }

    /// Runs explicit `validate` scripts for `field_path` (SOM path, suffix or
    /// unique leaf name).  FormCalc runs in the bounded Rust interpreter; JS
    /// uses the host provider or optional `js-qjs` engine.  Never called by
    /// render.
    pub fn xfa_run_validate(&mut self, field_path: &str) -> Result<JsValue, JsValue> {
        self.xfa_run_trigger_js(XfaScriptActivity::Validate, field_path)
    }

    /// Runs explicit `click` scripts for `field_path`.
    pub fn xfa_run_click(&mut self, field_path: &str) -> Result<JsValue, JsValue> {
        self.xfa_run_trigger_js(XfaScriptActivity::Click, field_path)
    }

    /// Runs explicit `mouseEnter` scripts for `field_path`.
    pub fn xfa_run_mouse_enter(&mut self, field_path: &str) -> Result<JsValue, JsValue> {
        self.xfa_run_trigger_js(XfaScriptActivity::MouseEnter, field_path)
    }

    /// Runs explicit `mouseExit` scripts for `field_path`.
    pub fn xfa_run_mouse_exit(&mut self, field_path: &str) -> Result<JsValue, JsValue> {
        self.xfa_run_trigger_js(XfaScriptActivity::MouseExit, field_path)
    }

    /// Runs explicit `change` scripts for `field_path`.
    pub fn xfa_run_change(&mut self, field_path: &str) -> Result<JsValue, JsValue> {
        self.xfa_run_trigger_js(XfaScriptActivity::Change, field_path)
    }

    /// Runs an explicit trigger by activity name (`validate`, `click`,
    /// `mouseEnter`, `mouseExit`, `change`, …) for `field_path`.
    pub fn xfa_run_trigger(&mut self, activity: &str, field_path: &str) -> Result<JsValue, JsValue> {
        let activity = XfaScriptActivity::from_name(activity)
            .ok_or_else(|| js_error(format!("unknown XFA script activity {activity:?}")))?;
        self.xfa_run_trigger_js(activity, field_path)
    }

    /// Convenience hover entry point: `entering=true` runs `mouseEnter`,
    /// `false` runs `mouseExit`.
    pub fn xfa_run_hover(&mut self, field_path: &str, entering: bool) -> Result<JsValue, JsValue> {
        let activity = if entering {
            XfaScriptActivity::MouseEnter
        } else {
            XfaScriptActivity::MouseExit
        };
        self.xfa_run_trigger_js(activity, field_path)
    }

    fn xfa_run_trigger_js(
        &mut self,
        activity: XfaScriptActivity,
        field_path: &str,
    ) -> Result<JsValue, JsValue> {
        let outcome = self
            .run_xfa_trigger_configured(activity, field_path)
            .map_err(js_error)?;
        Ok(xfa_outcome_to_js(&outcome))
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use torcular_syntax::lopdf::{dictionary, Document as LopdfDocument, Object, Stream};

    fn xfa_pdf(template: &str) -> Vec<u8> {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 24 Tf 72 720 Td (Please wait...) Tj ET".to_vec(),
        ));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Contents" => Object::Reference(content_id),
            "Resources" => dictionary! {},
        });
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let template_stream =
            document.add_object(Stream::new(dictionary! {}, template.as_bytes().to_vec()));
        let acroform_id = document.add_object(dictionary! {
            "Fields" => Vec::<Object>::new(),
            "XFA" => Object::Array(vec![
                Object::string_literal(b"template".to_vec()),
                Object::Reference(template_stream),
            ]),
        });
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(pages_id),
            "NeedsRendering" => true,
            "AcroForm" => Object::Reference(acroform_id),
        });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    const FORMCALC_TEMPLATE: &str = r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
      <subform name="form1" layout="tb">
        <pageSet>
          <pageArea name="Page1">
            <contentArea x="0" y="0" w="400pt" h="400pt"/>
            <medium short="400pt" long="400pt"/>
          </pageArea>
        </pageSet>
        <subform name="body" x="0" y="0" w="400pt" h="400pt">
          <field name="A" x="10pt" y="10pt" w="200pt" h="20pt">
            <ui><textEdit/></ui><font typeface="Helvetica"/>
            <value><text>old</text></value>
            <event activity="validate">
              <script contentType="application/x-formcalc">B.rawValue = "validated"</script>
            </event>
          </field>
          <field name="B" x="10pt" y="40pt" w="200pt" h="20pt">
            <ui><textEdit/></ui><font typeface="Helvetica"/>
            <value><text>2</text></value>
          </field>
          <field name="C" x="10pt" y="70pt" w="200pt" h="20pt">
            <ui><textEdit/></ui><font typeface="Helvetica"/>
            <value><text>0</text></value>
            <calculate>
              <script contentType="application/x-formcalc">if (A.rawValue = "old") then this.rawValue = 1 + B.rawValue else this.rawValue = 0 endif</script>
            </calculate>
          </field>
          <field name="Trigger" x="10pt" y="100pt" w="200pt" h="20pt">
            <ui><textEdit/></ui><font typeface="Helvetica"/>
            <value><text>idle</text></value>
            <event activity="click">
              <script contentType="application/x-formcalc">this.rawValue = "clicked"</script>
            </event>
            <event activity="mouseEnter">
              <script contentType="application/x-formcalc">this.rawValue = "hover"</script>
            </event>
          </field>
          <field name="Reset" x="10pt" y="130pt" w="200pt" h="20pt">
            <ui><textEdit/></ui><font typeface="Helvetica"/>
            <value><text>reset</text></value>
            <event activity="click">
              <script contentType="application/x-formcalc">xfa.host.resetData()</script>
            </event>
          </field>
        </subform>
      </subform>
    </template>"#;

    const JS_TRIGGER_TEMPLATE: &str = r#"<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
      <subform name="form1" layout="tb">
        <pageSet>
          <pageArea name="Page1">
            <contentArea x="0" y="0" w="400pt" h="400pt"/>
            <medium short="400pt" long="400pt"/>
          </pageArea>
        </pageSet>
        <subform name="body" x="0" y="0" w="400pt" h="400pt">
          <field name="A" x="10pt" y="10pt" w="200pt" h="20pt">
            <ui><textEdit/></ui><font typeface="Helvetica"/>
            <value><text>old</text></value>
            <validate>
              <script contentType="application/x-javascript">this.rawValue = "validated";</script>
            </validate>
            <event activity="click">
              <script contentType="application/x-javascript">this.rawValue = "clicked";</script>
            </event>
          </field>
        </subform>
      </subform>
    </template>"#;

    #[test]
    fn formcalc_load_and_explicit_triggers_run_without_a_js_provider() {
        let bytes = xfa_pdf(FORMCALC_TEMPLATE);
        let mut document = TorcularDocument::open(&bytes).unwrap();
        let outcome = document.run_xfa_load_scripts_configured().unwrap();
        assert_eq!(outcome.value_for("C"), Some("3"));
        assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);

        let triggered = document
            .run_xfa_trigger_configured(XfaScriptActivity::Click, "form1.body.Trigger")
            .unwrap();
        assert_eq!(triggered.value_for("Trigger"), Some("clicked"));
        assert_eq!(triggered.value_for("A"), None);

        let hover = document
            .run_xfa_trigger_configured(XfaScriptActivity::MouseEnter, "Trigger")
            .unwrap();
        assert_eq!(hover.value_for("Trigger"), Some("hover"));

        let validated = document
            .run_xfa_trigger_configured(XfaScriptActivity::Validate, "form1.body.A")
            .unwrap();
        assert_eq!(validated.value_for("B"), Some("validated"));

        let reset = document
            .run_xfa_trigger_configured(XfaScriptActivity::Click, "form1.body.Reset")
            .unwrap();
        assert!(reset.reset_data);
        assert_eq!(reset.value_for("A"), Some("old"));
        assert_eq!(reset.value_for("B"), Some("2"));
    }

    #[test]
    fn provider_host_receives_the_requested_trigger_activity_and_path() {
        let bytes = xfa_pdf(JS_TRIGGER_TEMPLATE);
        let mut document = TorcularDocument::open(&bytes).unwrap();
        let mut seen = Vec::new();
        let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
            assert_eq!(request.action, js::ActionKind::Xfa);
            seen.push((request.action, request.field_name.to_string()));
            Ok(js::JsValue::String(
                "TJSX1\nreset=0\nu=form1.body.A=from%20host\n".to_string(),
            ))
        });
        let outcome = document
            .run_xfa_trigger_with_provider(
                XfaScriptActivity::Validate,
                "form1.body.A",
                &mut provider,
            )
            .unwrap();
        assert_eq!(seen, vec![(js::ActionKind::Xfa, "form1.body.A".to_string())]);
        assert_eq!(outcome.value_for("A"), Some("from host"));
        assert_eq!(outcome.executed.len(), 1);
        assert_eq!(outcome.executed[0].activity, "validate");

        let mut provider = js::CallbackProvider::new(|request: &js::JsRequest<'_>| {
            seen.push((request.action, request.field_name.to_string()));
            Ok(js::JsValue::String("TJSX1\nreset=0\n".to_string()))
        });
        let outcome = document
            .run_xfa_trigger_with_provider(
                XfaScriptActivity::Click,
                "form1.body.A",
                &mut provider,
            )
            .unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(outcome.executed[0].activity, "click");
    }
}
