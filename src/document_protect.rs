//! Password encryption and viewer permissions (`edit` feature).
//!
//! Encryption is a full rewrite with the PDF 2.0 Standard handler (AES-256).
//! Credentials, permissions and any future signing identity choice are always
//! supplied by the host JavaScript caller: the wasm core never opens file
//! dialogs or reads a certificate store.

use super::*;

#[cfg(feature = "edit")]
fn js_optional_property(object: &js_sys::Object, key: &str) -> Option<JsValue> {
    let value = js_sys::Reflect::get(object, &JsValue::from_str(key)).ok()?;
    (!value.is_undefined() && !value.is_null()).then_some(value)
}

#[cfg(feature = "edit")]
fn parse_permissions(
    object: Option<&js_sys::Object>,
) -> Result<torcular_write::protect::ProtectPermissions, JsValue> {
    let mut permissions = torcular_write::protect::ProtectPermissions::default();
    let Some(object) = object else {
        return Ok(permissions);
    };
    let read = |key: &str| -> Result<Option<bool>, JsValue> {
        match js_optional_property(object, key) {
            None => Ok(None),
            Some(value) => value
                .as_bool()
                .map(Some)
                .ok_or_else(|| js_error(format!("protect permission {key} must be a boolean"))),
        }
    };
    if let Some(value) = read("allowPrinting")? {
        permissions.allow_printing = value;
    }
    if let Some(value) = read("allowHighQualityPrinting")? {
        permissions.allow_high_quality_printing = value;
    }
    if let Some(value) = read("allowCopying")? {
        permissions.allow_copying = value;
    }
    if let Some(value) = read("allowModifying")? {
        permissions.allow_modifying = value;
    }
    if let Some(value) = read("allowAnnotations")? {
        permissions.allow_annotations = value;
    }
    if let Some(value) = read("allowFormFilling")? {
        permissions.allow_form_filling = value;
    }
    if let Some(value) = read("allowDocumentAssembly")? {
        permissions.allow_document_assembly = value;
    }
    Ok(permissions)
}

#[cfg(feature = "edit")]
pub(crate) fn parse_protect_options(
    object: &js_sys::Object,
) -> Result<torcular_write::protect::ProtectOptions, JsValue> {
    let text = |key: &str| -> Result<Option<String>, JsValue> {
        match js_optional_property(object, key) {
            None => Ok(None),
            Some(value) => value
                .as_string()
                .map(Some)
                .ok_or_else(|| js_error(format!("protect option {key} must be a string"))),
        }
    };
    let encrypt_metadata = match js_optional_property(object, "encryptMetadata") {
        None => true,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| js_error("protect option encryptMetadata must be a boolean"))?,
    };
    let permissions = match js_optional_property(object, "permissions") {
        None => None,
        Some(value) => Some(
            value
                .dyn_into::<js_sys::Object>()
                .map_err(|_| js_error("protect option permissions must be an object"))?,
        ),
    };
    Ok(torcular_write::protect::ProtectOptions {
        user_password: text("userPassword")?.unwrap_or_default(),
        owner_password: text("ownerPassword")?,
        permissions: parse_permissions(permissions.as_ref())?,
        encrypt_metadata,
    })
}

#[cfg(feature = "edit")]
pub(crate) fn parse_crypto_options(
    object: Option<&js_sys::Object>,
    context: &str,
) -> Result<torcular_write::protect::CryptoOptions, JsValue> {
    let mut crypto = torcular_write::protect::CryptoOptions::default();
    let Some(object) = object else {
        return Ok(crypto);
    };
    if let Some(value) = js_optional_property(object, "inputPassword") {
        crypto.input_password =
            Some(value.as_string().ok_or_else(|| {
                js_error(format!("{context} option inputPassword must be a string"))
            })?);
    }
    if let Some(value) = js_optional_property(object, "protect") {
        let protect = value
            .dyn_into::<js_sys::Object>()
            .map_err(|_| js_error(format!("{context} option protect must be an object")))?;
        crypto.protect = Some(parse_protect_options(&protect)?);
    }
    Ok(crypto)
}

#[cfg(feature = "edit")]
#[wasm_bindgen]
impl TorcularDocument {
    pub(crate) fn protect_impl(
        &self,
        options: &torcular_write::protect::ProtectOptions,
    ) -> Result<(Vec<u8>, torcular_write::protect::ProtectReport), String> {
        self.with_editable_source(|source| {
            torcular_write::protect::protect(source, options).map_err(|error| error.to_string())
        })
    }

    /// Encrypts the document with the PDF 2.0 Standard handler (AES-256) and
    /// returns `{ bytes, report }`.  `options` carries `userPassword`,
    /// optional `ownerPassword`, `encryptMetadata` (default true) and
    /// optional `permissions` with the seven boolean allow-* flags.  Requires
    /// an editing open (`open_for_editing*`); the handle itself is unchanged.
    #[wasm_bindgen(js_name = protect)]
    pub fn protect(&self, options: js_sys::Object) -> Result<js_sys::Object, JsValue> {
        let options = parse_protect_options(&options)?;
        let (bytes, report) = self.protect_impl(&options).map_err(js_error)?;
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
