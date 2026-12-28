//! Windfoil table export for the WebGL2 worker bridge.
//!
//! `windfoilScene` converts a page's cached display list into the curve/row/
//! instance tables consumed by `examples/windfoil-webgl2.js`.  Unsupported
//! ops are reported in `warnings`; the worker treats any warning as a fallback
//! signal and renders the page/tile with the canonical CPU path instead.

use super::*;
use crate::windfoil_scene::{scene_from_display_list, WindfoilScene};

#[wasm_bindgen]
impl TorcularDocument {
    /// Rust-side conversion hook shared by the wasm export and tests.
    pub(crate) fn windfoil_scene_impl(
        &mut self,
        page: u32,
        dpi: f32,
    ) -> Result<(u32, u32, WindfoilScene), String> {
        if !dpi.is_finite() || dpi <= 0.0 {
            return Err("dpi must be a positive finite number".to_string());
        }
        let info = self.page_info(page)?.clone();
        let viewport = Viewport::from_page_box(&info.page_box, dpi);
        let width = viewport.pixel_width();
        let height = viewport.pixel_height();
        let (display, _) = self.display_for_page(&info)?;
        let scene = scene_from_display_list(&display, viewport.transform());
        Ok((width, height, scene))
    }

    /// Windfoil scene tables for `page` rendered at `dpi`:
    /// `{width, height, curves, rows, instances, warnings, supported}`.
    /// The arrays use the layout expected by `windfoil-webgl2.js`.
    #[wasm_bindgen(js_name = windfoilScene)]
    pub fn windfoil_scene(&mut self, page: u32, dpi: f32) -> Result<JsValue, JsValue> {
        let (width, height, scene) = self.windfoil_scene_impl(page, dpi).map_err(js_error)?;
        let object = js_sys::Object::new();
        set_property(&object, "width", &JsValue::from_f64(f64::from(width)));
        set_property(&object, "height", &JsValue::from_f64(f64::from(height)));
        set_property(
            &object,
            "curves",
            &js_sys::Float32Array::from(scene.curves.as_slice()),
        );
        set_property(
            &object,
            "rows",
            &js_sys::Uint32Array::from(scene.rows.as_slice()),
        );
        set_property(
            &object,
            "instances",
            &js_sys::Float32Array::from(scene.instances.as_slice()),
        );
        let warnings = js_sys::Array::new();
        for warning in &scene.warnings {
            warnings.push(&JsValue::from_str(warning));
        }
        set_property(&object, "warnings", &warnings);
        set_property(
            &object,
            "supported",
            &JsValue::from_bool(scene.warnings.is_empty()),
        );
        Ok(object.into())
    }
}
