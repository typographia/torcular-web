//! Text run/line/hit types and their micro-rect helpers.

use super::*;

/// One selectable text line in PDF points (origin bottom-left).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TextLine {
    pub(crate) text: String,
    /// Display-space bbox in points, top-down (the canvas' coordinate system).
    pub(crate) left: f64,
    pub(crate) top: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
    /// Baseline start of the first run, display space, top-down.
    pub(crate) origin_x: f64,
    pub(crate) origin_y: f64,
    /// Text axis in display space; 0 = left-to-right, 90 = top-to-bottom.
    pub(crate) orientation: i32,
    pub(crate) font_size: f64,
    pub(crate) rtl: bool,
    /// Character ranges and display-space boxes for exact search highlights.
    /// Empty for reordered (RTL) or otherwise unmappable text.
    pub(crate) glyphs: Vec<LineGlyph>,
    /// Layout-line identity: the runs of one layout line share it even when
    /// the selectable layer splits them into separate spans.
    pub(crate) line_id: usize,
    /// Full layout-line text.  A query may span runs; searching this text and
    /// mapping through `run_start` finds cross-run matches.
    pub(crate) line_text: String,
    /// Char offset of this span's text inside `line_text`, when the mapping
    /// is exact.
    pub(crate) run_start: Option<usize>,
}

#[derive(Clone, Debug)]
pub(crate) struct SearchHit {
    pub(crate) page: u32,
    pub(crate) text: String,
    pub(crate) left: f64,
    pub(crate) top: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
    pub(crate) match_start: f64,
    pub(crate) match_length: f64,
    pub(crate) char_indices: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LineGlyph {
    /// Character offsets into `TextLine::text`.
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) left: f64,
    pub(crate) top: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

/// Char offset of each run text inside the layout-line text, found by a
/// sequential scan.  `None` breaks the mapping and the search falls back to
/// proportional placement for that run.
pub(crate) fn run_char_offsets(line_text: &str, run_texts: &[&str]) -> Vec<Option<usize>> {
    let mut search_from = 0usize;
    let mut offsets = Vec::with_capacity(run_texts.len());
    for run in run_texts {
        if run.is_empty() {
            offsets.push(None);
            continue;
        }
        match line_text[search_from..].find(run) {
            Some(position) => {
                let absolute = search_from + position;
                offsets.push(Some(line_text[..absolute].chars().count()));
                search_from = absolute + run.len();
            }
            None => offsets.push(None),
        }
    }
    offsets
}

/// Quantise a display-space rectangle (top-down points) into the micro-point
/// `Rect` the shared search engine uses.  The adapter converts back.
pub(crate) fn rect_to_micro(left: f64, top: f64, width: f64, height: f64) -> torcular_layout::Rect {
    let micro = |value: f64| (value * 1_000_000.0).round() as i64;
    torcular_layout::Rect::new(
        micro(left),
        micro(top),
        micro(left + width),
        micro(top + height),
    )
}

pub(crate) fn set_property(object: &js_sys::Object, key: &str, value: &JsValue) {
    let _ = js_sys::Reflect::set(object, &JsValue::from_str(key), value);
}
