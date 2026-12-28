//! The streaming PDF loader fed by JS byte ranges.

use super::*;

/// Streaming sink for PDF bytes when the embedder fetches them itself.
///
/// A browser can read a `File` or an HTTP resource (including `Range`
/// requests) on the JS side and feed chunks here; `append` is the sequential
/// fast path, `append_at` accepts ranges fetched out of order.  Parsing still
/// happens once in `finish`, so this removes the app-level "read the whole
/// blob, then hand it over" step while the parser remains whole-buffer.  Use
/// [`TorcularDocument::open`] for the one-shot simplified interface.
#[wasm_bindgen]
pub struct PdfLoader {
    pub(crate) bytes: Vec<u8>,
    /// Received byte ranges, sorted, merged and non-overlapping.
    pub(crate) received: Vec<(usize, usize)>,
}

/// Refuse absurdly large assembly buffers up front instead of trapping when
/// wasm memory runs out.
pub(crate) const MAX_LOADER_BYTES: usize = 1 << 30;

#[wasm_bindgen]
impl PdfLoader {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            bytes: Vec::new(),
            received: Vec::new(),
        }
    }

    /// Appends the next sequential chunk; returns the new contiguous length.
    pub fn append(&mut self, chunk: &[u8]) -> Result<u32, JsValue> {
        let offset = self.contiguous_end();
        self.append_at(offset as u32, chunk)?;
        Ok(self.len())
    }

    /// Writes a chunk at an absolute file offset (out-of-order/Range fetch).
    pub fn append_at(&mut self, offset: u32, chunk: &[u8]) -> Result<(), JsValue> {
        let start = offset as usize;
        let end = start
            .checked_add(chunk.len())
            .filter(|end| *end <= MAX_LOADER_BYTES)
            .ok_or_else(|| js_error(format!("PDF larger than {MAX_LOADER_BYTES} bytes")))?;
        if chunk.is_empty() {
            return Ok(());
        }
        if self.bytes.len() < end {
            self.bytes.resize(end, 0);
        }
        self.bytes[start..end].copy_from_slice(chunk);
        self.record(start, end);
        Ok(())
    }

    /// Declares the final file size (JS `File.size` or HTTP `Content-Length`).
    /// Without it a prefix alone looks complete: the loader cannot know that
    /// trailing bytes exist.
    pub fn set_length(&mut self, length: u32) -> Result<(), JsValue> {
        let length = length as usize;
        if length > MAX_LOADER_BYTES {
            return Err(js_error(format!(
                "PDF larger than {MAX_LOADER_BYTES} bytes"
            )));
        }
        if length < self.bytes.len() {
            return Err(js_error(
                "declared length is smaller than the bytes already received",
            ));
        }
        self.bytes.resize(length, 0);
        Ok(())
    }

    /// Total assembled length (may include not-yet-received gaps).
    pub fn len(&self) -> u32 {
        self.bytes.len() as u32
    }

    /// Verifies the signatures over the bytes assembled so far.  Call after
    /// the reader reports complete; a partial buffer cannot verify.
    pub fn verify_signatures(&self) -> Result<js_sys::Array, JsValue> {
        verify_signatures(&self.bytes)
    }

    /// Verify with a host-provided signer SHA-256 pin list.
    pub fn verify_signatures_with_trust(
        &self,
        fingerprints: js_sys::Array,
    ) -> Result<js_sys::Array, JsValue> {
        verify_signatures_with_trust(&self.bytes, fingerprints)
    }

    /// Verify with a host-provided PEM root bundle.
    pub fn verify_signatures_with_trust_pem(&self, pem: &str) -> Result<js_sys::Array, JsValue> {
        verify_signatures_with_trust_pem(&self.bytes, pem)
    }

    /// Bytes actually received so far (progress).
    pub fn received_bytes(&self) -> u32 {
        self.received
            .iter()
            .map(|(start, end)| end - start)
            .sum::<usize>() as u32
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// True when every byte from 0 through `len` has been received.
    pub fn is_complete(&self) -> bool {
        self.missing_ranges_impl().is_empty()
    }

    /// Missing byte ranges as `[[start, length], ...]`, for diagnostics or a
    /// JS retry loop.
    pub fn missing_ranges(&self) -> js_sys::Array {
        let array = js_sys::Array::new();
        for (start, end) in self.missing_ranges_impl() {
            let pair = js_sys::Array::new();
            pair.push(&JsValue::from_f64(start as f64));
            pair.push(&JsValue::from_f64((end - start) as f64));
            array.push(&pair);
        }
        array
    }

    /// Ranges the viewer should fetch first; identical to `missingRanges`
    /// when the file carries no linearization hints.  Each entry is a
    /// `[start, end]` half-open pair, at most `count` of them.
    pub fn priority_ranges(&self, count: usize) -> js_sys::Array {
        let plan = self.range_plan(count);
        let array = js_sys::Array::new();
        for (start, end) in plan.priority {
            let pair = js_sys::Array::new();
            pair.push(&JsValue::from_f64(start as f64));
            pair.push(&JsValue::from_f64(end as f64));
            array.push(&pair);
        }
        array
    }

    /// True when the bytes received so far parse as a linearized PDF whose
    /// primary hint stream decodes to at least one first-page range.
    pub fn has_linearization_hints(&self) -> bool {
        self.range_plan(0).hinted
    }

    /// Parses the assembled document.  Fails when any byte range is missing.
    pub fn finish(self) -> Result<TorcularDocument, JsValue> {
        self.parse(None, false).map_err(js_error)
    }

    pub fn finish_with_password(self, password: &str) -> Result<TorcularDocument, JsValue> {
        self.parse(Some(password), false).map_err(js_error)
    }

    /// Parses a shell document; page objects load on demand while the bytes
    /// stay in the loader.  Encrypted documents must use `finish`.
    pub fn finish_lazy(mut self) -> Result<TorcularDocument, JsValue> {
        if let Some((start, end)) = self.missing_ranges_impl().into_iter().next() {
            return Err(js_error(format!(
                "PDF loader is missing bytes {start}..{end}; feed the remaining ranges before finish"
            )));
        }
        let bytes = std::mem::take(&mut self.bytes);
        TorcularDocument::open_lazy_owned(bytes)
    }

    /// Parses and keeps the source bytes so form values can be saved later.
    #[cfg(feature = "edit")]
    pub fn finish_for_editing(self) -> Result<TorcularDocument, JsValue> {
        self.parse(None, true).map_err(js_error)
    }

    #[cfg(feature = "edit")]
    pub fn finish_for_editing_with_password(
        self,
        password: &str,
    ) -> Result<TorcularDocument, JsValue> {
        self.parse(Some(password), true).map_err(js_error)
    }

    pub(crate) fn range_plan(&self, count: usize) -> range_plan::RangePlan {
        let received: Vec<(u64, u64)> = self
            .received
            .iter()
            .map(|&(start, end)| (start as u64, end as u64))
            .collect();
        range_plan::plan_ranges(&self.bytes, self.bytes.len() as u64, &received, count)
    }

    pub(crate) fn contiguous_end(&self) -> usize {
        self.received
            .first()
            .filter(|(start, _)| *start == 0)
            .map_or(0, |(_, end)| *end)
    }

    pub(crate) fn record(&mut self, start: usize, end: usize) {
        let mut ranges = std::mem::take(&mut self.received);
        ranges.push((start, end));
        ranges.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
        for (start, end) in ranges {
            match merged.last_mut() {
                Some((_, last_end)) if start <= *last_end => {
                    *last_end = (*last_end).max(end);
                }
                _ => merged.push((start, end)),
            }
        }
        self.received = merged;
    }

    pub(crate) fn missing_ranges_impl(&self) -> Vec<(usize, usize)> {
        let mut missing = Vec::new();
        let mut position = 0usize;
        for (start, end) in &self.received {
            if *start > position {
                missing.push((position, *start));
            }
            position = position.max(*end);
        }
        if position < self.bytes.len() {
            missing.push((position, self.bytes.len()));
        }
        missing
    }

    pub(crate) fn parse(
        mut self,
        password: Option<&str>,
        editing: bool,
    ) -> Result<TorcularDocument, String> {
        if let Some((start, end)) = self.missing_ranges_impl().into_iter().next() {
            return Err(format!(
                "PDF loader is missing bytes {start}..{end}; feed the remaining ranges before finish"
            ));
        }
        let source_size = self.bytes.len();
        let file = PdfFile::from_bytes(std::mem::take(&mut self.bytes));
        let document = match password {
            Some(password) => file.document_with_password(Some(password)),
            None => file.document(),
        }
        .map_err(|error| error.to_string())?;
        TorcularDocument::from_document(document, editing.then_some(file), source_size)
    }
}
