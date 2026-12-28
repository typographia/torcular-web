//! Direct document-level JavaScript action and named-script editing.

use super::*;

#[cfg(feature = "edit")]
fn parse_document_js_spec(
    spec: &str,
) -> Result<
    (
        Vec<torcular_write::document_edit::DocumentActionEdit>,
        Vec<torcular_write::document_edit::DocumentScriptEdit>,
    ),
    String,
> {
    let value: serde_json::Value = serde_json::from_str(spec).map_err(|error| error.to_string())?;
    let object = value
        .as_object()
        .ok_or("document JavaScript spec must be an object")?;
    let mut actions = Vec::new();
    if let Some(entries) = object.get("actions") {
        let entries = entries
            .as_array()
            .ok_or("actions must be an array".to_string())?;
        for (index, entry) in entries.iter().enumerate() {
            let entry = entry
                .as_object()
                .ok_or_else(|| format!("actions[{index}] must be an object"))?;
            let trigger = entry
                .get("trigger")
                .and_then(|value| value.as_str())
                .filter(|trigger| !trigger.is_empty())
                .ok_or_else(|| format!("actions[{index}] needs a trigger"))?;
            let script = entry
                .get("script")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let remove = entry
                .get("remove")
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            actions.push(torcular_write::document_edit::DocumentActionEdit {
                trigger: trigger.to_string(),
                script: script.to_string(),
                remove,
            });
        }
    }
    let mut scripts = Vec::new();
    if let Some(entries) = object.get("scripts") {
        let entries = entries
            .as_array()
            .ok_or("scripts must be an array".to_string())?;
        for (index, entry) in entries.iter().enumerate() {
            let entry = entry
                .as_object()
                .ok_or_else(|| format!("scripts[{index}] must be an object"))?;
            let name = entry
                .get("name")
                .and_then(|value| value.as_str())
                .filter(|name| !name.is_empty())
                .ok_or_else(|| format!("scripts[{index}] needs a name"))?;
            let script = entry
                .get("script")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let remove = entry
                .get("remove")
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            scripts.push(torcular_write::document_edit::DocumentScriptEdit {
                name: name.to_string(),
                script: script.to_string(),
                remove,
            });
        }
    }
    if actions.is_empty() && scripts.is_empty() {
        return Err("document JavaScript spec needs actions or scripts".to_string());
    }
    Ok((actions, scripts))
}

#[wasm_bindgen]
impl TorcularDocument {
    #[cfg(feature = "edit")]
    pub(crate) fn edit_document_javascript_impl(
        &self,
        spec: &str,
        incremental: bool,
    ) -> Result<Vec<u8>, String> {
        let (actions, scripts) = parse_document_js_spec(spec)?;
        self.with_editable_source(|source| {
            torcular_write::annotation::write_with_edit(source, incremental, |document| {
                if !actions.is_empty() {
                    torcular_write::document_edit::apply_document_actions(document, &actions)?;
                }
                if !scripts.is_empty() {
                    torcular_write::document_edit::apply_document_scripts(document, &scripts)?;
                }
                Ok(())
            })
            .map_err(|error| error.to_string())
        })
    }

    /// Applies document-level catalog `/AA` actions and `/Names /JavaScript`
    /// scripts from a JSON spec:
    /// `{ "actions": [{"trigger": "WillSave", "script": "...", "remove": false}],
    ///    "scripts": [{"name": "init", "script": "...", "remove": false}] }`.
    /// Returns the saved PDF bytes.  Requires an editing open.
    #[wasm_bindgen(js_name = editDocumentJavaScript)]
    #[cfg(feature = "edit")]
    pub fn edit_document_javascript(
        &self,
        spec: &str,
        incremental: bool,
    ) -> Result<Vec<u8>, JsValue> {
        self.edit_document_javascript_impl(spec, incremental)
            .map_err(js_error)
    }
}
