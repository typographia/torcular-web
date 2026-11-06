//! Web adapter for Torcular.
//!
//! This crate is the only place that knows about `wasm-bindgen`, `web-sys`
//! and browser canvases.  The engine crates stay DOM-free; they produce the
//! display list and the CPU raster, and this adapter blits the RGBA pixels to a
//! 2D canvas.
//!
//! The first target is intentionally simple: render a complete page into a
//! `HtmlCanvasElement` through `ImageData`.  Tile/damage caching, workers,
//! `OffscreenCanvas` and WebGL2/WebGPU compositors build on the same core
//! entry points without changing this API's contract.

use wasm_bindgen::prelude::*;
use wasm_bindgen::Clamped;

use torcular_content::{document_info, FontSearch, Interpreter};
use torcular_render::{render, Viewport};
use torcular_syntax::PdfFile;

fn js_error(error: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&error.to_string())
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
    let file = PdfFile::from_bytes(bytes.to_vec());
    let document = file.document().map_err(js_error)?;
    let info = document_info(&document).map_err(js_error)?;
    let page_info = info
        .pages
        .iter()
        .find(|candidate| candidate.index == page)
        .ok_or_else(|| js_error(format!("page {page} not found (1..={})", info.pages.len())))?;

    let search = FontSearch::default();
    let mut interpreter = Interpreter::for_page_with_search(
        &document,
        page_info.object_id,
        page_info.index,
        page_info.page_box.clone(),
        &search,
    );
    interpreter
        .run_page(&document, page_info.object_id)
        .map_err(js_error)?;
    // Annotation appearances are page ink; a failure is not fatal for the
    // page content itself.
    let _ = interpreter.run_annotations(&document, page_info.object_id, &search);
    let (_layout, display_list) = interpreter.finish_page();

    let viewport = Viewport::from_page_box(&page_info.page_box, dpi);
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
        Clamped(pixmap.data()),
        width,
        height,
    )?;
    context.put_image_data(&image, 0.0, 0.0)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use torcular_syntax::lopdf::{dictionary, Document, Object, Stream};

    fn sample_pdf() -> Vec<u8> {
        let mut document = Document::new();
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

    #[test]
    fn reports_the_page_count_without_a_browser() {
        assert_eq!(page_count(&sample_pdf()).unwrap(), 1);
    }
}
