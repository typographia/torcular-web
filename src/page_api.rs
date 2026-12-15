//! Free functions: page count and direct canvas rendering.

use super::*;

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
