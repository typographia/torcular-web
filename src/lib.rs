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

use wasm_bindgen::prelude::*;
use wasm_bindgen::Clamped;

use torcular_content::{document_info, FontSearch, Interpreter, PageInfo};
use torcular_render::{render, DisplayList, Viewport};
use torcular_syntax::{lopdf::Document, PdfFile};

fn js_error(error: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&error.to_string())
}

/// Converts premultiplied RGBA (the CPU raster's format) to the straight
/// alpha that `ImageData` expects.  Opaque and fully transparent pixels pass
/// through untouched.
fn straight_alpha(premultiplied: &[u8]) -> Vec<u8> {
    let mut rgba = premultiplied.to_vec();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha != 255 && alpha != 0 {
            for channel in &mut pixel[..3] {
                // Un-premultiply with rounding; the input satisfies c <= a.
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    rgba
}

/// One cached page raster: the straight-alpha RGBA bytes that tile blits
/// and `ImageData` consume, sized width*height*4 of the page raster.
struct PageCache {
    page: u32,
    dpi: f32,
    rgba: Vec<u8>,
}

/// A parsed document held across calls so workers can render tiles without
/// re-parsing the file and without re-rasterising an unchanged page.
#[wasm_bindgen]
pub struct TorcularDocument {
    document: Document,
    pages: Vec<PageInfo>,
    cache: Option<PageCache>,
    /// Per-page damage counters; bumped on fill and by `invalidate`.
    versions: Vec<u32>,
    /// Number of page rasters the cache produced (renders, not tile blits).
    renders: u32,
}

#[wasm_bindgen]
impl TorcularDocument {
    /// Parses the PDF once and keeps it for later tile renders.
    #[wasm_bindgen(constructor)]
    pub fn open(bytes: &[u8]) -> Result<TorcularDocument, JsValue> {
        let file = PdfFile::from_bytes(bytes.to_vec());
        let document = file.document().map_err(js_error)?;
        let info = document_info(&document).map_err(js_error)?;
        let count = info.pages.len();
        Ok(Self {
            document,
            pages: info.pages,
            cache: None,
            versions: vec![0; count],
            renders: 0,
        })
    }

    /// Number of pages in the document.
    pub fn page_count(&self) -> u32 {
        self.pages.len() as u32
    }

    /// Raster size of a page (1-based) at `dpi` as `[width, height]`, using
    /// the same rounding as the CPU renderer.
    pub fn page_size(&self, page: u32, dpi: f32) -> Result<Box<[u32]>, JsValue> {
        self.page_size_impl(page, dpi)
            .map(|size| Box::new(size) as Box<[u32]>)
            .map_err(js_error)
    }

    /// Tile grid covering a page at `dpi` as `[columns, rows]`.
    pub fn tile_grid(&self, page: u32, dpi: f32, tile: u32) -> Result<Box<[u32]>, JsValue> {
        self.tile_grid_impl(page, dpi, tile)
            .map(|grid| Box::new(grid) as Box<[u32]>)
            .map_err(js_error)
    }

    /// Damage token for a page: it changes when the page's cached raster is
    /// filled or dropped, so callers can keep their own tile copies.
    pub fn page_version(&self, page: u32) -> Result<u32, JsValue> {
        self.page_version_impl(page).map_err(js_error)
    }

    /// Drops the cached raster of a page and bumps its damage token.
    pub fn invalidate(&mut self, page: u32) -> Result<(), JsValue> {
        self.invalidate_impl(page).map_err(js_error)
    }

    /// Number of page rasters the cache has produced so far.  Diagnostics
    /// for callers that want to observe reuse; not a damage token.
    pub fn render_count(&self) -> u32 {
        self.renders
    }

    /// Rasterises the tile at column `tx`, row `ty` (tile size `tile`
    /// device pixels) and returns straight-alpha RGBA bytes sized
    /// `tw*th*4` for the (possibly clipped) edge tiles.
    ///
    /// The page raster comes from the cache when the page and dpi match;
    /// otherwise the page renders once and the cache is replaced.
    pub fn render_tile(
        &mut self,
        page: u32,
        dpi: f32,
        tx: u32,
        ty: u32,
        tile: u32,
    ) -> Result<Vec<u8>, JsValue> {
        self.render_tile_impl(page, dpi, tx, ty, tile)
            .map_err(js_error)
    }

    /// Raster size of a page at `dpi`; shared by the wasm surface and tests.
    fn page_size_impl(&self, page: u32, dpi: f32) -> Result<[u32; 2], String> {
        if !dpi.is_finite() || dpi <= 0.0 {
            return Err("dpi must be a positive finite number".to_string());
        }
        let info = self.page_info(page)?;
        let viewport = Viewport::from_page_box(&info.page_box, dpi);
        Ok([viewport.pixel_width(), viewport.pixel_height()])
    }

    /// Tile grid covering a page at `dpi`; shared by the wasm surface and tests.
    fn tile_grid_impl(&self, page: u32, dpi: f32, tile: u32) -> Result<[u32; 2], String> {
        if tile == 0 {
            return Err("tile size must be positive".to_string());
        }
        let [width, height] = self.page_size_impl(page, dpi)?;
        Ok([width.div_ceil(tile), height.div_ceil(tile)])
    }

    /// Damage token for a page; see `page_version`.
    fn page_version_impl(&self, page: u32) -> Result<u32, String> {
        let slot = (self.page_info(page)?.index - 1) as usize;
        Ok(self.versions[slot])
    }

    /// Drops a page's cached raster and bumps its damage token.
    fn invalidate_impl(&mut self, page: u32) -> Result<(), String> {
        let page_index = self.page_info(page)?.index;
        self.versions[(page_index - 1) as usize] =
            self.versions[(page_index - 1) as usize].wrapping_add(1);
        if let Some(cache) = &self.cache {
            if cache.page == page_index {
                self.cache = None;
            }
        }
        Ok(())
    }

    /// Rasterises one tile; shared by the wasm surface and tests.
    fn render_tile_impl(
        &mut self,
        page: u32,
        dpi: f32,
        tx: u32,
        ty: u32,
        tile: u32,
    ) -> Result<Vec<u8>, String> {
        if !dpi.is_finite() || dpi <= 0.0 {
            return Err("dpi must be a positive finite number".to_string());
        }
        if tile == 0 {
            return Err("tile size must be positive".to_string());
        }
        let info = self.page_info(page)?.clone();
        let viewport = Viewport::from_page_box(&info.page_box, dpi);
        let width = viewport.pixel_width();
        let height = viewport.pixel_height();
        let cols = width.div_ceil(tile);
        let rows = height.div_ceil(tile);
        if tx >= cols || ty >= rows {
            return Err(format!("tile ({tx},{ty}) outside the {cols}x{rows} grid"));
        }

        let fresh =
            !matches!(&self.cache, Some(cache) if cache.page == info.index && cache.dpi == dpi);
        if fresh {
            let display_list = self.page_display_list(&info)?;
            let pixmap = render(&display_list, &viewport).map_err(|error| error.message)?;
            let rgba = straight_alpha(pixmap.data());
            self.cache = Some(PageCache {
                page: info.index,
                dpi,
                rgba,
            });
            self.renders += 1;
            let slot = (info.index - 1) as usize;
            self.versions[slot] = self.versions[slot].wrapping_add(1);
        }
        let cache = self.cache.as_ref().expect("filled above");

        let x0 = (tx * tile) as usize;
        let y0 = (ty * tile) as usize;
        let tw = (width as usize - x0).min(tile as usize);
        let th = (height as usize - y0).min(tile as usize);
        let mut out = vec![0u8; tw * th * 4];
        for row in 0..th {
            let src = ((y0 + row) * width as usize + x0) * 4;
            let dst = row * tw * 4;
            out[dst..dst + tw * 4].copy_from_slice(&cache.rgba[src..src + tw * 4]);
        }
        Ok(out)
    }

    fn page_info(&self, page: u32) -> Result<&PageInfo, String> {
        self.pages
            .iter()
            .find(|candidate| candidate.index == page)
            .ok_or_else(|| format!("page {page} not found (1..={})", self.pages.len()))
    }

    fn page_display_list(&mut self, info: &PageInfo) -> Result<DisplayList, String> {
        let search = FontSearch::default();
        let mut interpreter = Interpreter::for_page_with_search(
            &self.document,
            info.object_id,
            info.index,
            info.page_box.clone(),
            &search,
        );
        interpreter
            .run_page(&self.document, info.object_id)
            .map_err(|error| error.message)?;
        // Annotation appearances are page ink; a failure is not fatal for the
        // page content itself.
        let _ = interpreter.run_annotations(&self.document, info.object_id, &search);
        let (_layout, display_list) = interpreter.finish_page();
        Ok(display_list)
    }
}

/// Number of pages in a PDF byte slice.
#[wasm_bindgen]
pub fn page_count(bytes: &[u8]) -> Result<u32, JsValue> {
    let file = PdfFile::from_bytes(bytes.to_vec());
    let document = file.document().map_err(js_error)?;
    let info = document_info(&document).map_err(js_error)?;
    Ok(info.pages.len() as u32)
}

/// Rasterises one page (1-based) at `dpi` and draws it into a 2D canvas.
///
/// The canvas is resized to the raster dimensions.  The browser canvas is
/// only a presentation surface: glyphs, paths and images are rasterised by the
/// same CPU backend as the native CLI, never by Canvas2D `fillText`.
#[wasm_bindgen]
pub fn render_page_to_canvas(
    bytes: &[u8],
    page: u32,
    dpi: f32,
    canvas: web_sys::HtmlCanvasElement,
) -> Result<(), JsValue> {
    if !dpi.is_finite() || dpi <= 0.0 {
        return Err(js_error("dpi must be a positive finite number"));
    }
    let mut document = TorcularDocument::open(bytes)?;
    let info = document.page_info(page)?.clone();
    let display_list = document.page_display_list(&info)?;
    let viewport = Viewport::from_page_box(&info.page_box, dpi);
    let pixmap = render(&display_list, &viewport).map_err(js_error)?;
    let width = pixmap.width();
    let height = pixmap.height();

    canvas.set_width(width);
    canvas.set_height(height);
    let context = canvas
        .get_context("2d")?
        .ok_or_else(|| js_error("canvas has no 2d context"))?
        .dyn_into::<web_sys::CanvasRenderingContext2d>()
        .map_err(|_| js_error("canvas context is not 2d"))?;
    let image = web_sys::ImageData::new_with_u8_clamped_array_and_sh(
        Clamped(straight_alpha(pixmap.data()).as_slice()),
        width,
        height,
    )?;
    context.put_image_data(&image, 0.0, 0.0)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use torcular_syntax::lopdf::{dictionary, Document as LopdfDocument, Object, Stream};

    fn sample_pdf() -> Vec<u8> {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf 10 10 Td (hello) Tj ET".to_vec(),
        ));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
        });
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    /// A two-page sample for cache and damage tests.
    fn two_page_pdf() -> Vec<u8> {
        let mut document = LopdfDocument::new();
        let pages_id = document.new_object_id();
        let mut kids = Vec::new();
        for text in [b"first".as_slice(), b"second".as_slice()] {
            let content_id = document.add_object(Stream::new(
                dictionary! {},
                format!(
                    "BT /F1 12 Tf 10 10 Td ({}) Tj ET",
                    String::from_utf8_lossy(text)
                )
                .into_bytes(),
            ));
            let page_id = document.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => content_id,
            });
            kids.push(Object::Reference(page_id));
        }
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => 2,
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn reports_the_page_count_without_a_browser() {
        assert_eq!(page_count(&sample_pdf()).unwrap(), 1);
    }

    #[test]
    fn page_size_matches_the_rendered_pixmap() {
        let document = TorcularDocument::open(&sample_pdf()).unwrap();
        let size = document.page_size_impl(1, 72.0).unwrap();
        assert_eq!(size, [612, 792]);
    }

    #[test]
    fn tiles_reassemble_the_full_raster() {
        let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
        let tile = 128u32;
        let [cols, rows] = document.tile_grid_impl(1, 72.0, tile).unwrap();
        let [width, height] = document.page_size_impl(1, 72.0).unwrap();
        let mut stitched = vec![0u8; width as usize * height as usize * 4];
        for ty in 0..rows {
            for tx in 0..cols {
                let tile_bytes = document.render_tile_impl(1, 72.0, tx, ty, tile).unwrap();
                let tw = (width - tx * tile).min(tile) as usize;
                let th = (height - ty * tile).min(tile) as usize;
                assert_eq!(tile_bytes.len(), tw * th * 4);
                for row in 0..th {
                    let dst = (ty as usize * tile as usize + row) * width as usize * 4
                        + tx as usize * tile as usize * 4;
                    let src = row * tw * 4;
                    stitched[dst..dst + tw * 4].copy_from_slice(&tile_bytes[src..src + tw * 4]);
                }
            }
        }
        // The stitched tiles must equal a straight full-page raster.
        let mut full = TorcularDocument::open(&sample_pdf()).unwrap();
        let info = full.page_info(1).unwrap().clone();
        let display_list = full.page_display_list(&info).unwrap();
        let viewport = Viewport::from_page_box(&info.page_box, 72.0);
        let pixmap = render(&display_list, &viewport).unwrap();
        assert_eq!(stitched, straight_alpha(pixmap.data()));
    }

    #[test]
    fn cache_reuses_one_raster_and_invalidate_bumps_the_version() {
        let mut document = TorcularDocument::open(&two_page_pdf()).unwrap();
        assert_eq!(document.page_version_impl(1).unwrap(), 0);
        document.render_tile_impl(1, 72.0, 0, 0, 256).unwrap();
        let renders_after_first = document.render_count();
        assert_eq!(renders_after_first, 1);
        document.render_tile_impl(1, 72.0, 1, 0, 256).unwrap();
        assert_eq!(document.render_count(), renders_after_first);

        // A different dpi is a cache miss; a different page evicts.
        document.render_tile_impl(1, 144.0, 0, 0, 256).unwrap();
        assert_eq!(document.render_count(), renders_after_first + 1);
        document.render_tile_impl(2, 144.0, 0, 0, 256).unwrap();
        assert_eq!(document.render_count(), renders_after_first + 2);

        // Damage: invalidate bumps only that page's version and forces a
        // re-render.
        let before = document.page_version_impl(1).unwrap();
        let other = document.page_version_impl(2).unwrap();
        document.invalidate_impl(1).unwrap();
        assert_eq!(document.page_version_impl(1).unwrap(), before + 1);
        assert_eq!(document.page_version_impl(2).unwrap(), other);
        document.render_tile_impl(1, 144.0, 0, 0, 256).unwrap();
        assert_eq!(document.render_count(), renders_after_first + 3);
    }

    #[test]
    fn out_of_range_tiles_and_pages_are_errors_not_panics() {
        let mut document = TorcularDocument::open(&sample_pdf()).unwrap();
        assert!(document.render_tile_impl(9, 72.0, 0, 0, 256).is_err());
        assert!(document.render_tile_impl(1, 72.0, 99, 0, 256).is_err());
        assert!(document.render_tile_impl(1, 72.0, 0, 0, 0).is_err());
        assert!(document.render_tile_impl(1, -1.0, 0, 0, 256).is_err());
        assert!(document.tile_grid_impl(1, 72.0, 0).is_err());
    }

    #[test]
    fn straight_alpha_recovers_partial_alpha_colours() {
        // Premultiplied channels satisfy c <= a, so with a = 51 the straight
        // colour is c * 255 / 51.
        let premultiplied = [51u8, 34, 17, 51];
        let straight = straight_alpha(&premultiplied);
        assert_eq!(straight[3], 51);
        assert_eq!(straight[0], 255);
        assert_eq!(straight[1], (34 * 255 / 51) as u8);
        assert_eq!(straight[2], (17 * 255 / 51) as u8);
        // Opaque and fully transparent pixels stay untouched.
        let edges = [10u8, 20, 30, 255, 0, 0, 0, 0];
        assert_eq!(straight_alpha(&edges), edges.to_vec());
    }
}
