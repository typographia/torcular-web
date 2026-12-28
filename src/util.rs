//! Page spec parsing and document serialisation.

use super::*;

/// Expands a 1-based page spec (`1-3,7`) preserving first-seen order.
#[cfg(feature = "edit")]
pub(crate) fn parse_page_spec(value: &str) -> Result<Vec<u32>, String> {
    let mut pages = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for part in value.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err("empty range".to_string());
        }
        let (start, end) = match part.split_once('-') {
            Some((start, end)) => (
                start
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| format!("invalid page {start:?}"))?,
                end.trim()
                    .parse::<u32>()
                    .map_err(|_| format!("invalid page {end:?}"))?,
            ),
            None => {
                let page = part
                    .parse::<u32>()
                    .map_err(|_| format!("invalid page {part:?}"))?;
                (page, page)
            }
        };
        if start == 0 || end < start {
            return Err(format!("invalid range {part:?}"));
        }
        for page in start..=end {
            if seen.insert(page) {
                pages.push(page);
            }
        }
    }
    if pages.is_empty() {
        return Err("empty range".to_string());
    }
    Ok(pages)
}

#[cfg(feature = "edit")]
pub(crate) fn save_document_bytes(mut document: Document) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    document
        .save_to(&mut bytes)
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}
