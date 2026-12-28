//! Signature verification entry points and trust policies.

use super::*;

#[wasm_bindgen]
pub fn verify_signatures(bytes: &[u8]) -> Result<js_sys::Array, JsValue> {
    verify_signatures_with_policy(bytes, &torcular_content::NoTrust)
}

/// Like verify_signatures, with a host-provided pin list of signer SHA-256
/// fingerprints.  The browser policy is independent of the native CLI
/// --trust-sha256/trust-store configuration.
#[wasm_bindgen]
pub fn verify_signatures_with_trust(
    bytes: &[u8],
    fingerprints: js_sys::Array,
) -> Result<js_sys::Array, JsValue> {
    let mut pins = Vec::new();
    for value in fingerprints.iter() {
        if let Some(value) = value.as_string() {
            pins.push(value);
        }
    }
    verify_signatures_with_policy(bytes, &torcular_content::FingerprintTrust::new(pins))
}

/// Verify with a host-supplied PEM root bundle (one or more CERTIFICATE
/// blocks).  The browser can pass its own trust anchors without sharing the
/// native CLI policy.
#[wasm_bindgen]
pub fn verify_signatures_with_trust_pem(bytes: &[u8], pem: &str) -> Result<js_sys::Array, JsValue> {
    let trust = torcular_content::ChainTrust::from_pem(pem).map_err(js_error)?;
    verify_signatures_with_policy(bytes, &trust)
}

pub(crate) fn verify_signatures_with_policy(
    bytes: &[u8],
    trust: &dyn torcular_content::SignatureTrustProvider,
) -> Result<js_sys::Array, JsValue> {
    let file = PdfFile::from_bytes(bytes.to_vec());
    let document = file.document().map_err(js_error)?;
    let signatures = torcular_content::document_signatures(&document);
    let array = js_sys::Array::new();
    for signature in signatures {
        let verification = signature.verify_with_trust(bytes, trust);
        let object = js_sys::Object::new();
        let range = js_sys::Array::new();
        for value in &signature.byte_range {
            range.push(&JsValue::from_f64(*value as f64));
        }
        set_property(&object, "name", &JsValue::from_str(&signature.name));
        set_property(&object, "signed", &JsValue::from_bool(signature.signed));
        set_property(
            &object,
            "coversDocument",
            &JsValue::from_bool(torcular_content::byte_range_covers_document(
                &signature.byte_range,
                bytes.len() as u64,
            )),
        );
        set_property(&object, "byteRange", &range);
        set_optional_string(&object, "subFilter", signature.sub_filter.as_deref());
        set_optional_string(&object, "filter", signature.filter.as_deref());
        set_optional_string(&object, "signerName", signature.signer_name.as_deref());
        set_optional_string(&object, "signingTime", signature.signing_time.as_deref());
        set_optional_string(&object, "reason", signature.reason.as_deref());
        set_optional_string(&object, "location", signature.location.as_deref());
        set_optional_string(&object, "contactInfo", signature.contact_info.as_deref());
        set_property(
            &object,
            "contentsLength",
            &JsValue::from_f64(signature.contents_len as f64),
        );
        set_property(
            &object,
            "verified",
            &JsValue::from_bool(verification.verified),
        );
        set_property(&object, "status", &JsValue::from_str(&verification.status));
        set_optional_string(&object, "error", verification.error.as_deref());
        set_optional_string(
            &object,
            "signerSubject",
            verification.signer_subject.as_deref(),
        );
        set_optional_string(
            &object,
            "signerIssuer",
            verification.signer_issuer.as_deref(),
        );
        set_optional_string(
            &object,
            "digestAlgorithm",
            verification.digest_algorithm.as_deref(),
        );
        set_property(
            &object,
            "signedAttributes",
            &JsValue::from_bool(verification.signed_attributes),
        );
        set_property(
            &object,
            "trusted",
            &JsValue::from_bool(verification.certificate_trusted),
        );
        set_optional_string(&object, "trustError", verification.trust_error.as_deref());
        set_optional_string(
            &object,
            "signerSha256",
            verification.signer_sha256.as_deref(),
        );
        set_property(
            &object,
            "signatureTimestampVerified",
            &match verification.signature_timestamp_verified {
                Some(value) => JsValue::from_bool(value),
                None => JsValue::NULL,
            },
        );
        set_optional_string(
            &object,
            "signatureTimestampError",
            verification.signature_timestamp_error.as_deref(),
        );
        set_optional_string(
            &object,
            "signatureTimestampSignerSha256",
            verification.signature_timestamp_signer_sha256.as_deref(),
        );
        array.push(&object);
    }
    Ok(array)
}
