//! Display list cache: tile grid, versions, thumbnails and tile rendering.

use super::*;

#[wasm_bindgen]
impl TorcularDocument {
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

    /// Releases the display list and full-page raster of a page without
    /// changing its damage token.  The viewer calls this for pages that
    /// scrolled out of its bounded render window; rendering it again rebuilds
    /// the same display list from the document.
    pub fn forget_page(&mut self, page: u32) -> Result<(), JsValue> {
        self.forget_page_impl(page).map_err(js_error)
    }

    /// Small page preview for a thumbnail sidebar or page picker:
    /// `{width, height, data: Uint8Array}` with straight-alpha RGBA.
    /// `max_width` is clamped to 16..=1024 device pixels; the page keeps its
    /// aspect ratio and `/Rotate` is applied.
    pub fn page_thumbnail(&mut self, page: u32, max_width: u32) -> Result<JsValue, JsValue> {
        let (width, height, pixels) = self.thumbnail_impl(page, max_width).map_err(js_error)?;
        let object = js_sys::Object::new();
        set_property(&object, "width", &JsValue::from_f64(f64::from(width)));
        set_property(&object, "height", &JsValue::from_f64(f64::from(height)));
        set_property(
            &object,
            "data",
            &js_sys::Uint8Array::from(pixels.as_slice()),
        );
        Ok(object.into())
    }

    pub(crate) fn thumbnail_impl(
        &mut self,
        page: u32,
        max_width: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let max_width = max_width.clamp(16, 1024);
        let info = self.page_info(page)?.clone();
        let base = Viewport::from_page_box(&info.page_box, 72.0);
        let base_width = base.pixel_width().max(1);
        let dpi = 72.0 * max_width as f32 / base_width as f32;
        let [width, height] = self.page_size_impl(page, dpi)?;
        // Thumbnails must not populate the active page display-list/raster
        // caches: the next real page render would evict them.  They do keep a
        // separate bounded preview display-list cache, because the parse has
        // already happened and a later full-page render can reuse it.
        let display = Arc::new(self.page_display_list(&info)?);
        self.cache_preview_display(info.index, display.clone(), display.estimated_bytes());
        let viewport = Viewport::from_page_box(&info.page_box, dpi);
        // Bypass the decoded-image cache: a sidebar sweep of 500 thumbnails
        // would otherwise evict the page-render working set with
        // full-resolution pixmaps nobody looks at twice.
        //
        // Also cap the decoded images at twice the thumbnail width: a page
        // with a 4000x3000 photograph decodes to 48 MB only to be drawn
        // into a 100-pixel sidebar tile.  Twice the width keeps a device
        // pixel of headroom; page renders never set the cap, so their
        // pixels are unchanged.
        let decode_cap = (max_width * 2).clamp(256, 1024);
        let pixels = torcular_render::with_image_cache_disabled(|| {
            torcular_render::with_image_decode_cap(Some(decode_cap), || {
                render(&display, &viewport)
                    .map(opaque_rgba_owned)
                    .map_err(|error| error.message)
            })
        })?;
        torcular_render::prune_image_cache();
        Ok((width, height, pixels))
    }

    /// Rasterises a whole page with a viewport rotation override (multiples
    /// of 90).  Used by the pdf.js-compatible viewport API when a caller asks
    /// for a rotation other than the page's intrinsic `/Rotate`; the normal
    /// render path keeps using `render_tile` and its raster cache.
    #[wasm_bindgen(js_name = renderPageRotated)]
    pub fn render_page_rotated(
        &mut self,
        page: u32,
        dpi: f32,
        rotation: i32,
    ) -> Result<JsValue, JsValue> {
        if !dpi.is_finite() || dpi <= 0.0 {
            return Err(js_error("dpi must be a positive finite number"));
        }
        let rotation = rotation.rem_euclid(360);
        if rotation % 90 != 0 {
            return Err(js_error("rotation must be a multiple of 90 degrees"));
        }
        let info = self.page_info(page)?.clone();
        let (display, _) = self.display_for_page(&info).map_err(js_error)?;
        let mut viewport = Viewport::from_page_box(&info.page_box, dpi);
        viewport.rotate = rotation;
        let width = viewport.pixel_width();
        let height = viewport.pixel_height();
        let pixmap = render(&display, &viewport).map_err(|error| js_error(error.message))?;
        let pixels = opaque_rgba_owned(pixmap);
        let object = js_sys::Object::new();
        set_property(&object, "width", &JsValue::from_f64(f64::from(width)));
        set_property(&object, "height", &JsValue::from_f64(f64::from(height)));
        set_property(
            &object,
            "data",
            &js_sys::Uint8Array::from(pixels.as_slice()),
        );
        Ok(object.into())
    }

    fn cache_preview_display(&mut self, page: u32, display: Arc<DisplayList>, bytes: usize) {
        if bytes > PREVIEW_DISPLAY_CACHE_BUDGET {
            return;
        }
        self.preview_cache.retain(|entry| entry.page != page);
        while !self.preview_cache.is_empty()
            && (self.preview_cache.len() >= PREVIEW_DISPLAY_CACHE_PAGES
                || self
                    .preview_cache
                    .iter()
                    .map(|entry| entry.bytes)
                    .sum::<usize>()
                    .saturating_add(bytes)
                    > PREVIEW_DISPLAY_CACHE_BUDGET)
        {
            self.preview_cache.remove(0);
        }
        self.preview_cache.push(DisplayCache {
            page,
            display,
            bytes,
        });
    }

    /// Number of page display lists built (not tile blits).
    pub fn render_count(&self) -> u32 {
        self.renders
    }

    /// Timing breakdown for the most recent raster calls and their
    /// cumulative totals since the last reset.  The worker includes this in
    /// its `done` message so a host can find slow display-list builds,
    /// rasterisation and pixel copies without a native profiler.
    #[wasm_bindgen(js_name = renderProfile)]
    pub fn render_profile(&self) -> JsValue {
        let profile = self.render_profile;
        let object = js_sys::Object::new();
        for (name, value) in [
            ("calls", profile.calls as f64),
            ("displayMs", profile.display_ms),
            ("displayBuildMs", profile.display_build_ms),
            ("rasterMs", profile.raster_ms),
            ("copyMs", profile.copy_ms),
            ("totalMs", profile.total_ms),
            ("pixels", profile.pixels as f64),
            ("bytes", profile.bytes as f64),
            ("lastDisplayMs", profile.last_display_ms),
            ("lastDisplayBuildMs", profile.last_display_build_ms),
            ("lastRasterMs", profile.last_raster_ms),
            ("lastCopyMs", profile.last_copy_ms),
            ("lastTotalMs", profile.last_total_ms),
            ("lastPixels", profile.last_pixels as f64),
            ("lastBytes", profile.last_bytes as f64),
        ] {
            set_property(&object, name, &JsValue::from_f64(value));
        }
        object.into()
    }

    /// Clears the `renderProfile` counters.
    #[wasm_bindgen(js_name = resetRenderProfile)]
    pub fn reset_render_profile(&mut self) {
        self.render_profile.reset();
    }

    /// Builds and caches a page's display list without rasterising it.
    ///
    /// Returns the list's estimated byte size.  A viewer can call this once to
    /// pay the parse cost up front (and to decide whether a page is heavy
    /// enough to preview or tile) while leaving the pixels for the moment they
    /// are needed.
    #[wasm_bindgen(js_name = preparePage)]
    pub fn prepare_page(&mut self, page: u32) -> Result<u32, JsValue> {
        self.prepare_page_impl(page).map_err(js_error)
    }

    fn prepare_page_impl(&mut self, page: u32) -> Result<u32, String> {
        let info = self.page_info(page)?.clone();
        let (_, bytes) = self.display_for_page(&info)?;
        Ok(bytes.min(u32::MAX as usize) as u32)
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

    /// Rasterises an arbitrary device-pixel region of the page and returns
    /// straight-alpha RGBA bytes sized `width*height*4`.
    ///
    /// Unlike [`render_tile`](Self::render_tile) this always rasterises just
    /// the requested region instead of populating the full-page raster cache,
    /// so a viewer can stream a heavy page in horizontal bands: the first band
    /// paints as soon as the display list exists while later bands follow.
    #[wasm_bindgen(js_name = renderRegion)]
    pub fn render_region(
        &mut self,
        page: u32,
        dpi: f32,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, JsValue> {
        self.render_region_impl(page, dpi, x, y, width, height)
            .map_err(js_error)
    }

    /// [`render_region`](Self::render_region) with a wall-clock deadline.
    ///
    /// The worker uses this for progressive bands and previews so a
    /// pathological page cannot pin the single worker thread forever; the
    /// call returns a cancellation error once `max_ms` elapses.
    #[wasm_bindgen(js_name = renderRegionWithDeadline)]
    pub fn render_region_with_deadline(
        &mut self,
        page: u32,
        dpi: f32,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        max_ms: f64,
    ) -> Result<Vec<u8>, JsValue> {
        if !max_ms.is_finite() || max_ms <= 0.0 {
            return Err(js_error("max_ms must be a positive finite number"));
        }
        let deadline = Instant::now() + Duration::from_secs_f64(max_ms / 1000.0);
        with_render_deadline(Some(deadline), || {
            torcular_content::with_content_deadline(Some(deadline), || {
                self.render_region_impl(page, dpi, x, y, width, height)
            })
        })
        .map_err(js_error)
    }

    /// [`render_tile`](Self::render_tile) with a wall-clock deadline.
    ///
    /// A pathological page (a huge image, a degenerate path) aborts with a
    /// cancellation error once `max_ms` elapses instead of blocking the
    /// worker; the JS side can then show a placeholder or retry at a lower
    /// dpi.  Fast pages finish well inside the budget and never see it.
    #[wasm_bindgen(js_name = renderTileWithDeadline)]
    pub fn render_tile_with_deadline(
        &mut self,
        page: u32,
        dpi: f32,
        tx: u32,
        ty: u32,
        tile: u32,
        max_ms: f64,
    ) -> Result<Vec<u8>, JsValue> {
        if !max_ms.is_finite() || max_ms <= 0.0 {
            return Err(js_error("max_ms must be a positive finite number"));
        }
        let deadline = Instant::now() + Duration::from_secs_f64(max_ms / 1000.0);
        with_render_deadline(Some(deadline), || {
            torcular_content::with_content_deadline(Some(deadline), || {
                self.render_tile_impl(page, dpi, tx, ty, tile)
            })
        })
        .map_err(js_error)
    }

    /// [`render_region`](Self::render_region) with a wall-clock deadline and
    /// a cross-thread cancellation flag.
    ///
    /// `cancel` is an `Int32Array` view over a `SharedArrayBuffer` (length at
    /// least one).  A non-zero slot aborts the raster with the same
    /// `render cancelled` error as the deadline, so the main thread can stop
    /// a synchronous worker render without waiting for its message queue.
    #[wasm_bindgen(js_name = renderRegionWithCancel)]
    pub fn render_region_with_cancel(
        &mut self,
        page: u32,
        dpi: f32,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        max_ms: f64,
        cancel: js_sys::Int32Array,
    ) -> Result<Vec<u8>, JsValue> {
        if !max_ms.is_finite() || max_ms <= 0.0 {
            return Err(js_error("max_ms must be a positive finite number"));
        }
        if cancel.length() == 0 {
            return Err(js_error("cancel flag must have at least one element"));
        }
        let deadline = Instant::now() + Duration::from_secs_f64(max_ms / 1000.0);
        with_render_deadline(Some(deadline), || {
            torcular_content::with_content_deadline(Some(deadline), || {
                with_cancel_probe(
                    move || js_sys::Atomics::load(&cancel, 0).is_ok_and(|value| value != 0),
                    || self.render_region_impl(page, dpi, x, y, width, height),
                )
            })
        })
        .map_err(js_error)
    }

    /// [`render_tile`](Self::render_tile) with a wall-clock deadline and a
    /// cross-thread cancellation flag; see [`Self::render_region_with_cancel`].
    #[wasm_bindgen(js_name = renderTileWithCancel)]
    pub fn render_tile_with_cancel(
        &mut self,
        page: u32,
        dpi: f32,
        tx: u32,
        ty: u32,
        tile: u32,
        max_ms: f64,
        cancel: js_sys::Int32Array,
    ) -> Result<Vec<u8>, JsValue> {
        if !max_ms.is_finite() || max_ms <= 0.0 {
            return Err(js_error("max_ms must be a positive finite number"));
        }
        if cancel.length() == 0 {
            return Err(js_error("cancel flag must have at least one element"));
        }
        let deadline = Instant::now() + Duration::from_secs_f64(max_ms / 1000.0);
        with_render_deadline(Some(deadline), || {
            torcular_content::with_content_deadline(Some(deadline), || {
                with_cancel_probe(
                    move || js_sys::Atomics::load(&cancel, 0).is_ok_and(|value| value != 0),
                    || self.render_tile_impl(page, dpi, tx, ty, tile),
                )
            })
        })
        .map_err(js_error)
    }

    /// Rasterises a device-pixel region without touching the full-page cache.
    pub(crate) fn render_region_impl(
        &mut self,
        page: u32,
        dpi: f32,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, String> {
        if !dpi.is_finite() || dpi <= 0.0 {
            return Err("dpi must be a positive finite number".to_string());
        }
        if width == 0 || height == 0 {
            return Err("region width and height must be positive".to_string());
        }
        if width > MAX_TILE || height > MAX_TILE {
            return Err(format!("region size must be at most {MAX_TILE} pixels"));
        }
        let profile_start = Instant::now();
        let info = self.page_info(page)?.clone();
        let viewport = Viewport::from_page_box(&info.page_box, dpi);
        let page_width = viewport.pixel_width();
        let page_height = viewport.pixel_height();
        if x.checked_add(width).is_none_or(|end| end > page_width)
            || y.checked_add(height).is_none_or(|end| end > page_height)
        {
            return Err(format!(
                "region ({x},{y},{width},{height}) outside the {page_width}x{page_height} page"
            ));
        }
        let display_start = Instant::now();
        let (display, _) = self.display_for_page(&info)?;
        let display_ms = display_start.elapsed().as_secs_f64() * 1000.0;
        let raster_start = Instant::now();
        let pixmap =
            render_tile(&display, &viewport, x, y, width, height).map_err(|error| error.message)?;
        let raster_ms = raster_start.elapsed().as_secs_f64() * 1000.0;
        let copy_start = Instant::now();
        let pixels = opaque_rgba_owned(pixmap);
        let copy_ms = copy_start.elapsed().as_secs_f64() * 1000.0;
        self.record_render_profile(
            profile_start,
            display_ms,
            raster_ms,
            copy_ms,
            u64::from(width) * u64::from(height),
            pixels.len(),
        );
        Ok(pixels)
    }

    /// Raster size of a page at `dpi`; shared by the wasm surface and tests.
    pub(crate) fn page_size_impl(&self, page: u32, dpi: f32) -> Result<[u32; 2], String> {
        if !dpi.is_finite() || dpi <= 0.0 {
            return Err("dpi must be a positive finite number".to_string());
        }
        let info = self.page_info(page)?;
        let viewport = Viewport::from_page_box(&info.page_box, dpi);
        Ok([viewport.pixel_width(), viewport.pixel_height()])
    }

    /// Tile grid covering a page at `dpi`; shared by the wasm surface and tests.
    pub(crate) fn tile_grid_impl(
        &self,
        page: u32,
        dpi: f32,
        tile: u32,
    ) -> Result<[u32; 2], String> {
        if tile == 0 {
            return Err("tile size must be positive".to_string());
        }
        let [width, height] = self.page_size_impl(page, dpi)?;
        Ok([width.div_ceil(tile), height.div_ceil(tile)])
    }

    /// Damage token for a page; see `page_version`.
    pub(crate) fn page_version_impl(&self, page: u32) -> Result<u32, String> {
        let slot = (self.page_info(page)?.index - 1) as usize;
        Ok(self.versions[slot])
    }

    /// Drops a page's cached display list and bumps its damage token.
    pub(crate) fn invalidate_impl(&mut self, page: u32) -> Result<(), String> {
        let page_index = self.page_info(page)?.index;
        self.versions[(page_index - 1) as usize] =
            self.versions[(page_index - 1) as usize].wrapping_add(1);
        self.cache.retain(|cache| cache.page != page_index);
        self.preview_cache.retain(|cache| cache.page != page_index);
        if self
            .raster
            .as_ref()
            .is_some_and(|raster| raster.page == page_index)
        {
            self.raster = None;
        }
        self.text_items_cache
            .borrow_mut()
            .retain(|(cached_page, _)| *cached_page != page_index);
        torcular_render::prune_image_cache();
        Ok(())
    }

    pub(crate) fn forget_page_impl(&mut self, page: u32) -> Result<(), String> {
        let page_index = self.page_info(page)?.index;
        self.cache.retain(|cache| cache.page != page_index);
        self.preview_cache.retain(|cache| cache.page != page_index);
        if self
            .raster
            .as_ref()
            .is_some_and(|raster| raster.page == page_index)
        {
            self.raster = None;
        }
        self.text_cache.borrow_mut().forget(page_index);
        self.text_items_cache
            .borrow_mut()
            .retain(|(cached_page, _)| *cached_page != page_index);
        torcular_render::prune_image_cache();
        Ok(())
    }

    /// The parsed display list for `info`, from the cache or freshly built.
    /// Evicts whole pages (and their decoded images) to respect the display
    /// budget.
    pub(crate) fn display_for_page(&mut self, info: &PageInfo) -> Result<(Arc<DisplayList>, usize), String> {
        if let Some(position) = self.cache.iter().position(|cache| cache.page == info.index) {
            // Touch the entry so eviction always drops the least recently
            // rendered page.
            let entry = self.cache.remove(position);
            let display = entry.display.clone();
            let bytes = entry.bytes;
            self.cache.push(entry);
            return Ok((display, bytes));
        }
        if let Some(position) = self
            .preview_cache
            .iter()
            .position(|cache| cache.page == info.index)
        {
            let entry = self.preview_cache.remove(position);
            let display = entry.display.clone();
            let bytes = entry.bytes;
            while !self.cache.is_empty()
                && (self.cache.len() >= self.display_max_pages
                    || self.cache.iter().map(|entry| entry.bytes).sum::<usize>() + bytes
                        > self.display_max_bytes)
            {
                self.cache.remove(0);
            }
            self.cache.push(DisplayCache {
                page: info.index,
                display: display.clone(),
                bytes,
            });
            self.renders += 1;
            let slot = (info.index - 1) as usize;
            self.versions[slot] = self.versions[slot].wrapping_add(1);
            return Ok((display, bytes));
        }
        let display = Arc::new(self.page_display_list(info)?);
        let bytes = display.estimated_bytes();
        let mut evicted = false;
        while !self.cache.is_empty()
            && (self.cache.len() >= self.display_max_pages
                || self
                    .cache
                    .iter()
                    .map(|entry| entry.bytes)
                    .sum::<usize>()
                    .saturating_add(bytes)
                    > self.display_max_bytes)
        {
            self.cache.remove(0);
            evicted = true;
        }
        if evicted {
            // The evicted lists' images are now dead; do not wait for the
            // decoded-image budget to reclaim them.
            torcular_render::prune_image_cache();
        }
        self.cache.push(DisplayCache {
            page: info.index,
            display: display.clone(),
            bytes,
        });
        self.renders += 1;
        let slot = (info.index - 1) as usize;
        self.versions[slot] = self.versions[slot].wrapping_add(1);
        Ok((display, bytes))
    }

    fn record_render_profile(
        &mut self,
        start: Instant,
        display_ms: f64,
        raster_ms: f64,
        copy_ms: f64,
        pixels: u64,
        bytes: usize,
    ) {
        let total_ms = start.elapsed().as_secs_f64() * 1000.0;
        self.render_profile
            .record(display_ms, raster_ms, copy_ms, total_ms, pixels, bytes);
    }

    /// Rasterises one tile; shared by the wasm surface and tests.
    pub(crate) fn render_tile_impl(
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
        if tile > MAX_TILE {
            return Err(format!("tile size must be at most {MAX_TILE} pixels"));
        }
        let profile_start = Instant::now();
        let info = self.page_info(page)?.clone();
        let viewport = Viewport::from_page_box(&info.page_box, dpi);
        let width = viewport.pixel_width();
        let height = viewport.pixel_height();
        let cols = width.div_ceil(tile);
        let rows = height.div_ceil(tile);
        if tx >= cols || ty >= rows {
            return Err(format!("tile ({tx},{ty}) outside the {cols}x{rows} grid"));
        }

        let display_start = Instant::now();
        let (display, _) = self.display_for_page(&info)?;
        let display_ms = display_start.elapsed().as_secs_f64() * 1000.0;

        let x0 = tx * tile;
        let y0 = ty * tile;
        let tw = (width - x0).min(tile);
        let th = (height - y0).min(tile);

        // Small pages keep a full-page raster: rendering it once is faster
        // than re-walking the display list for every tile (large text pages
        // are 3x slower when tiled).  Large pages rasterise only the tile, so
        // the allocation is bounded by the tile size, not the page size.
        let full_bytes = width as usize * height as usize * 4;
        let full_tile = x0 == 0 && y0 == 0 && tw == width && th == height;
        if full_bytes <= FULL_RASTER_BUDGET {
            // A single whole-page tile does not need a retained copy: a reader
            // paints the canvas from the returned buffer and keeps the parsed
            // display list for its next zoom.  Keep the full-page raster only
            // for the tiled path, where re-walking the page per tile is the
            // expensive part.
            if full_tile {
                let raster_start = Instant::now();
                let pixmap = render(&display, &viewport).map_err(|error| error.message)?;
                let raster_ms = raster_start.elapsed().as_secs_f64() * 1000.0;
                let copy_start = Instant::now();
                let pixels = opaque_rgba_owned(pixmap);
                let copy_ms = copy_start.elapsed().as_secs_f64() * 1000.0;
                self.record_render_profile(
                    profile_start,
                    display_ms,
                    raster_ms,
                    copy_ms,
                    u64::from(width) * u64::from(height),
                    pixels.len(),
                );
                return Ok(pixels);
            }
            let fresh = !matches!(
                &self.raster,
                Some(raster) if raster.page == info.index && raster.dpi == dpi
            );
            let mut raster_ms = 0.0;
            let copy_start = Instant::now();
            if fresh {
                // Release the stale page-sized raster before allocating the
                // new one instead of holding both during the render.
                self.raster = None;
                let raster_start = Instant::now();
                let pixmap = render(&display, &viewport).map_err(|error| error.message)?;
                raster_ms = raster_start.elapsed().as_secs_f64() * 1000.0;
                self.raster = Some(RasterCache {
                    page: info.index,
                    dpi,
                    rgba: opaque_rgba_owned(pixmap),
                });
            }
            let raster = self.raster.as_ref().expect("filled above");
            let mut out = vec![0u8; tw as usize * th as usize * 4];
            for row in 0..th as usize {
                let src = ((y0 as usize + row) * width as usize + x0 as usize) * 4;
                let dst = row * tw as usize * 4;
                out[dst..dst + tw as usize * 4]
                    .copy_from_slice(&raster.rgba[src..src + tw as usize * 4]);
            }
            let copy_ms = copy_start.elapsed().as_secs_f64() * 1000.0;
            self.record_render_profile(
                profile_start,
                display_ms,
                raster_ms,
                copy_ms,
                u64::from(tw) * u64::from(th),
                out.len(),
            );
            return Ok(out);
        }

        let raster_start = Instant::now();
        let pixmap =
            render_tile(&display, &viewport, x0, y0, tw, th).map_err(|error| error.message)?;
        let raster_ms = raster_start.elapsed().as_secs_f64() * 1000.0;
        let copy_start = Instant::now();
        let pixels = opaque_rgba_owned(pixmap);
        let copy_ms = copy_start.elapsed().as_secs_f64() * 1000.0;
        self.record_render_profile(
            profile_start,
            display_ms,
            raster_ms,
            copy_ms,
            u64::from(tw) * u64::from(th),
            pixels.len(),
        );
        Ok(pixels)
    }

    /// Whether the last render kept a full-page raster (test hook).
    #[cfg(test)]
    pub(crate) fn raster_cached(&self) -> bool {
        self.raster.is_some()
    }
}
