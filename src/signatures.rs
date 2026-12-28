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
    let archive_chain = torcular_content::archive_timestamp_chain(&document, bytes, trust);
    let dss = torcular_content::dss::document_dss(&document);
    let dss_present = !dss.is_empty();
    let archive_valid = !archive_chain.timestamps.is_empty() && archive_chain.valid;
    let array = js_sys::Array::new();
    for signature in signatures {
        let verification = signature.verify_with_trust(bytes, trust);
        let signature_end = if signature.byte_range.len() >= 4 {
            let offset = signature.byte_range[signature.byte_range.len() - 2];
            let length = signature.byte_range[signature.byte_range.len() - 1];
            u64::try_from(offset.saturating_add(length)).unwrap_or(0)
        } else {
            0
        };
        let archive_covers = signature_end > 0
            && archive_chain
                .timestamps
                .iter()
                .any(|entry| entry.verified && entry.coverage_end >= signature_end);
        let timestamped = signature.sub_filter.as_deref() == Some("ETSI.RFC3161")
            || verification.signature_timestamp_verified == Some(true);
        let level = if !verification.verified {
            "invalid"
        } else if timestamped && archive_valid && archive_covers {
            "B-LTA"
        } else if timestamped && dss_present {
            "B-LT"
        } else if timestamped {
            "B-T"
        } else {
            "B-B"
        };
        let ready = verification.verified
            && verification.certificate_trusted
            && matches!(level, "B-LTA" | "B-LT")
            && dss_present
            && (level != "B-LTA" || (archive_valid && archive_covers));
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
        set_property(
            &object,
            "timestampTime",
            &match verification.timestamp_time {
                Some(time) => JsValue::from_f64(time as f64),
                None => JsValue::NULL,
            },
        );
        set_property(&object, "ltvLevel", &JsValue::from_str(level));
        set_property(&object, "ltvReady", &JsValue::from_bool(ready));
        set_property(&object, "dssPresent", &JsValue::from_bool(dss_present));
        set_property(
            &object,
            "archiveChainValid",
            &JsValue::from_bool(archive_valid),
        );
        set_property(
            &object,
            "archiveCoversSignature",
            &JsValue::from_bool(archive_covers),
        );
        array.push(&object);
    }
    Ok(array)
}
