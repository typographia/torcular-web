//! Web adapter for Torcular.
//!
//! This crate is the only place that knows about `wasm-bindgen`, `web-sys`
//! and browser canvases.  The engine crates stay DOM-free; they produce the
//! display list and the CPU raster, and this adapter blits the RGBA pixels to
//! a 2D canvas.
//!
//! [`TorcularDocument`] keeps the parsed document and a page cache so a worker
//! can draw a page tile by tile without re-parsing the file per tile;
//! `page_version`/`invalidate` are the damage API.  Worker and
//! `OffscreenCanvas` glue builds on the same core entry points without
//! changing this API's contract (`examples/worker.js`).

use std::collections::HashSet;
use std::sync::Arc;

use wasm_bindgen::prelude::*;
use wasm_bindgen::Clamped;

use torcular_content::forms::FormField;
use torcular_content::structure::{document_structure, StructureElement, StructureKid};
use torcular_content::{
    build_submit_request, document_annotations, document_attachments, document_form_fields,
    document_info, document_links, document_metadata, document_outlines, document_page_labels,
    FontCache, FontSearch, HostFont, ImageCache, Interpreter, LinkTarget, OutlineItem, PageInfo,
};
use torcular_js as js;
use torcular_render::{
    render, render_tile, with_cancel_probe, with_render_deadline, DisplayList, Viewport,
};
use torcular_syntax::{
    lopdf::{Document, LoadOptions, Object as LopdfObject, Reader},
    PdfFile, DEFAULT_MAX_DECOMPRESSED_SIZE,
};
#[cfg(feature = "edit")]
use torcular_write::annot_model::{
    create_annotation, update_annotation, AnnotEdit, AnnotSubtype, NewAnnotation,
};
#[cfg(feature = "edit")]
use torcular_write::annotation::{
    create_caret_annotation, create_free_text_annotation, create_highlight_annotation,
    create_ink_annotation, create_text_stamp_annotation, update_free_text_annotation_with_style,
    CaretAnnotation, FreeTextAnnotation, HighlightAnnotation, InkAnnotation, TextStampAnnotation,
};
#[cfg(feature = "edit")]
use torcular_write::form_mutate::write_with_document_state_info_and_annotations;
#[cfg(feature = "edit")]
use torcular_write::formfill::FieldValue;
#[cfg(feature = "edit")]
use torcular_write::metadata::InfoEdits;
#[cfg(feature = "edit")]
use torcular_write::redact::{RedactionPlan, RedactionRegion, RedactionReport};
#[cfg(feature = "edit")]
use torcular_write::sign::{
    sign as sign_document, sign_with_timestamp, SignOptions, SigningKey,
};
use web_time::{Duration, Instant};

pub mod range_plan;

/// A parsed document held across calls so workers can render tiles without
/// re-parsing the file and without re-rasterising an unchanged page.
#[wasm_bindgen]
pub struct TorcularDocument {
    pub(crate) document: Document,
    /// Original bytes, kept only by `open_for_editing` (form fill/save needs
    /// the source revision for an incremental update).
    pub(crate) source: Option<PdfFile>,
    /// Original byte length even when read-only handles drop the source bytes.
    pub(crate) source_size: usize,
    pub(crate) pages: Vec<PageInfo>,
    /// Parsed pages, least-recently-used first.
    pub(crate) cache: Vec<DisplayCache>,
    /// Display lists first built by thumbnail rendering, retained for a later
    /// full-page render.  Separate from `cache` so a thumbnail sweep cannot
    /// evict the active reading window.
    pub(crate) preview_cache: Vec<DisplayCache>,
    /// JS-configurable display cache limits (defaults: 4 pages, 48 MB).
    pub(crate) display_max_pages: usize,
    pub(crate) display_max_bytes: usize,
    pub(crate) raster: Option<RasterCache>,
    /// Bundled faces plus embedder-supplied fonts (wasm has no filesystem).
    pub(crate) fonts: FontSearch,
    /// Bounded cross-page cache of parsed image XObjects (4 MB, FIFO).
    pub(crate) image_cache: ImageCache,
    /// Cross-page cache of parsed font dictionaries (256 entries).
    pub(crate) font_cache: FontCache,
    /// Present for `open_lazy`; on-demand object resolver.
    pub(crate) lazy: Option<LazyReader>,
    /// Per-page damage counters; bumped on fill and by `invalidate`.
    pub(crate) versions: Vec<u32>,
    /// Number of page display lists built (not tile blits).
    pub(crate) renders: u32,
    /// Render timing counters exposed to the worker through `renderProfile`.
    pub(crate) render_profile: RenderProfile,
    /// Cached page text lines (search index); JS evicts via `forgetPage`
    /// and `clearCache("text")`.
    pub(crate) text_cache: std::cell::RefCell<TextCache>,
    /// Item-level text layers for the pages the viewer is showing, most
    /// recently used last.  Holds JS array handles, so it is small and
    /// bounded; cleared with the text cache.
    pub(crate) text_items_cache: std::cell::RefCell<Vec<(u32, js_sys::Array)>>,
    /// Host-supplied JavaScript realm.  When absent, the `js-browser` build
    /// feature (wasm32) or the `js-qjs` feature may provide a runtime;
    /// otherwise scripts are reported as unavailable and stored field values
    /// are kept.
    pub(crate) js_provider: Option<HostJsProvider>,
    /// Host-registered virtual files for Acrobat file-path APIs such as
    /// `buttonImportIcon`.  Scripts only resolve these explicit entries; the
    /// wasm core never touches a filesystem or network.
    pub(crate) host_js_files: std::collections::BTreeMap<String, js::HostFile>,
    #[cfg(feature = "js-qjs")]
    pub(crate) qjs: Option<js::qjs::QjsProvider>,
    /// Accepted field-action values not yet written to disk.  `form_fields`,
    /// XFDF export and `save_with_form_values` merge them so a validated
    /// rewrite survives to the next save.
    pub(crate) pending_form_values: std::collections::BTreeMap<String, String>,
    /// Field/widget property mutations queued by JavaScript actions but not
    /// yet written to disk.
    pub(crate) pending_form_mutations: std::collections::BTreeMap<String, js::FieldMutation>,
    /// Incremental OCG visibility changes queued by JavaScript actions.
    pub(crate) pending_ocg_states: std::collections::BTreeMap<String, bool>,
    /// Document `/Info` edits queued by JavaScript `doc.info` setters.
    pub(crate) pending_document_info: std::collections::BTreeMap<String, String>,
    /// Page box edits queued by JavaScript `doc.setPageBoxes`.
    pub(crate) pending_page_boxes: Vec<js::PageBoxEdit>,
    /// Structural page edits queued by JavaScript `doc.deletePages`/`movePage`.
    pub(crate) pending_page_edits: Vec<js::PageEdit>,
    /// Annotation property edits queued by JavaScript `Annot.setProps`.
    pub(crate) pending_annotation_edits: Vec<js::AnnotationEdit>,
    pub(crate) pending_document_actions: Vec<js::DocumentActionEdit>,
    pub(crate) pending_document_scripts: Vec<js::DocumentScriptEdit>,
    pub(crate) pending_ocg_order: Option<Vec<js::OcgOrderNode>>,
    /// Text watermarks queued by Acrobat `doc.addWatermarkFromText`.
    pub(crate) pending_watermarks: Vec<js::TextWatermarkEdit>,
    /// Image watermarks queued by Acrobat `doc.addWatermarkFromFile`.
    pub(crate) pending_image_watermarks: Vec<js::ImageWatermarkEdit>,
    /// Document-level named-icon edits queued by `doc.importIcon`/`addIcon`/
    /// `removeIcon`.
    pub(crate) pending_icon_edits: Vec<js::DocumentIconEdit>,
    /// Diagnostics collected while building each page's display list (e.g.
    /// image decode limits, malformed resources).  Exposed as pageDiagnostics.
    pub(crate) page_diagnostics: Vec<Vec<String>>,
}

/// Annotation data in display space, before JS marshalling.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AnnotationInfo {
    /// Object id; editing and deleting address the annotation by it.
    pub(crate) id: Option<(u32, u16)>,
    pub(crate) page: u32,
    pub(crate) subtype: String,
    pub(crate) rect: Option<(f64, f64, f64, f64)>,
    pub(crate) quad_points: Vec<(f64, f64)>,
    pub(crate) contents: Option<String>,
    pub(crate) author: Option<String>,
    pub(crate) subject: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) opacity: Option<f32>,
    pub(crate) uri: Option<String>,
    pub(crate) border_width: Option<f32>,
    pub(crate) border_style: Option<String>,
    pub(crate) border_dash: Vec<f32>,
    pub(crate) border_radii: Option<[f32; 2]>,
    pub(crate) modification_date: Option<String>,
    pub(crate) flags: u32,
    pub(crate) has_appearance: bool,
    pub(crate) color: Option<[f32; 3]>,
    pub(crate) fill_color: Option<[f32; 3]>,
}

mod cache;
mod convert;
mod document_edit;
mod document_flatten;
mod document_misc;
mod document_open;
mod document_pages;
mod document_protect;
mod document_sanitize;
mod document_box;
mod document_form_spec;
mod document_js_edit;
mod document_tagging;
mod document_read;
mod document_render;
mod document_text;
#[path = "../../torcular-gpu/src/windfoil_scene.rs"]
pub mod windfoil_scene;
mod document_windfoil;
mod geometry;
mod js_context;
mod loader;
mod page_api;
mod ps_jit;
mod ps_vm_debug;
mod signatures;
mod text_types;
mod util;
#[cfg(feature = "xfa")]
mod xfa;

pub use cache::*;
pub use convert::*;
pub use document_edit::*;
pub use document_misc::*;
pub use document_open::*;
pub use document_pages::*;
pub use document_read::*;
pub use document_render::*;
pub use document_text::*;
pub use geometry::*;
pub use loader::*;
pub use page_api::*;
pub use ps_vm_debug::TorcularPsVm;
pub use signatures::*;
pub use text_types::*;
pub use util::*;

#[cfg(test)]
mod tests;
