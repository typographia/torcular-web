# torcular-web

Torcular's wasm/browser adapter and JavaScript SDK.  The Rust crate is the
`wasm-bindgen` boundary; `sdk/` carries the TypeScript declarations and package
metadata, and `examples/` holds the minimal demo, the continuous-scroll viewer,
the loader, the worker and `pdfjs-compat.js` (a pdfjs-dist-shaped JS API; see
`docs/notes/pdfjs-compat.md` in the umbrella repo and
`tools/test-pdfjs-compat.sh`).

## Renderer chain: where "the Vulkan branch" goes

Inside a wasm sandbox a host cannot reach Vulkan directly: the browser owns the
GPU, and the only portable way in is **WebGPU**, which is itself implemented on
Vulkan (Linux/Android Chrome and Firefox), D3D12 (Windows), or Metal (macOS).
So the native `--ep vulkan` question becomes this chain in the worker:

```
renderer=auto (default) → WebGPU → WebGL2
renderer=webgpu          → WebGPU → WebGL2
renderer=webgl           → WebGL2
renderer=canvas2d        → Canvas2D   (debug/tests only, not a fallback)
```

WebGL2 is the floor, not a fallback tier: if neither WebGPU nor WebGL2 can be
created the worker reports an error instead of silently compositing on the CPU.
Every target we ship to has WebGL2, including Firefox on Linux.  Torcular's
own native targets are Linux and Windows only; **macOS is explicitly
unsupported** (the macOS mentions below describe browser WebGPU availability,
not a supported Torcular host).

The worker reports the path it actually used in the `done` message
(`renderer: 'webgpu' | 'webgl' | 'canvas2d'`) and the viewer mirrors it on
`document.documentElement.dataset.renderer`, so a test can assert which one ran
instead of assuming.

### Availability (checked 2026-12-15)

| engine | WebGPU | notes |
| --- | --- | --- |
| Chrome/Edge | shipped since 113 (2023) on Windows, macOS, ChromeOS; Linux from 129 | Linux uses Vulkan underneath |
| Firefox | shipped 141 (2025-07) on **Windows only**; Linux/macOS still behind `dom.webgpu.enabled` | caniuse marks 141+ "partial" for that reason; **Linux Firefox therefore runs the WebGL2 path** |
| Safari | shipped 26 (2025) | Metal |

Consequences for this crate:

- WebGPU is the fast path where it exists, but it is not universal: Firefox on
  Linux (the exact platform where Vulkan would matter most) still needs a flag,
  so **WebGL2 stays the baseline GPU path** and Canvas2D stays the fallback.
- WebGL2 surface attributes are tuned for a reader: `antialias: false`, `depth/stencil: false`, `desynchronized: true`, `powerPreference: 'high-performance'`; on Linux Firefox this is WebRender's GL path, which is also where Mesa/llvmpipe falls back to software when there is no GPU (still correct, just slower).
- The WebGPU compositor uploads each tile into one page-sized `rgba8unorm`
  texture and draws it as straight-alpha content
  (`vec4f(rgb * a, a)`), matching the WebGL2 path's `premultipliedAlpha: false`.
  Tiles are placed with `setViewport`, so the per-tile transform is the same as
  the WebGL2 path and the composited image is pixel-identical apart from the
  sampler's linear filtering at non-integer scales.
- Value ranges and byte order are unchanged: `render_tile` still returns RGBA8
  and still starts at the tile's top-left corner.

### Loading order (linearised files)

`PdfLoader.priority_ranges()` returns the ranges the viewer should fetch first,
derived from the `/Linearized` hint tables (`torcular-syntax`), and falls back
to the plain missing ranges when the file carries no hints or they do not
parse.  `has_linearization_hints()` tells a host which case it is in.
The workspace builds this crate for `wasm32-unknown-unknown` with `+simd128`
(see the root `.cargo/config.toml`): tiny-skia's blend pipeline and the image
decoders only instantiate their vector kernels when the target feature is on.
Raster output can differ by one 8-bit step on antialiased edges; layout and
text extraction are unchanged.

## Host signing identity (edit feature)

`TorcularDocument.sign(keyPem, certPem, ..., options)` remains the PEM entry
point; `options.chainPem` (string or list) appends chain certificates to the
CMS `SignedData`.  For browser signing flows the host can let wasm parse the
bundle and ask a JavaScript callback to choose the identity:

- `signWithPkcs12(pkcs12, password, reason, location, field, options)`
  parses a PKCS#12/PFX bundle (`PubSecRecipient::from_pkcs12`, RSA/P-256/P-384),
  signs with its selected key/certificate and embeds the remaining bundle
  certificates as the chain.
- `signWithIdentityProvider(provider, reason, location, field, options)` calls
  `provider({reason, location, field})` and signs with the returned
  `{pkcs12, password?}` or `{keyPem, certPem, chainPem?}` object.  The worker's
  `sign` message accepts either the PEM fields (with `options.chainPem`) or
  `pkcs12`/`password` to route through `signWithPkcs12`.  The wasm core still
  owns no certificate-store or file-dialog access.

## Cross-thread render cancellation

A worker render is synchronous wasm, so a queued `cancel` message alone cannot
interrupt it.  The viewer creates a 4-byte `SharedArrayBuffer` per render,
sends it with the request, and the worker passes it to
`renderTileWithCancel` / `renderRegionWithCancel` as an `Int32Array` view.
`CancelHandle`/deadline checks in `torcular-render` also poll that flag through
`with_cancel_probe`, so writing `1` from the main thread aborts the active
raster within the next cancellation check (`render cancelled`).  When
`SharedArrayBuffer` is unavailable (no cross-origin isolation), the viewer
falls back to the deadline path; the same `renderTileWithDeadline` API keeps
working unchanged.

```js
const sab = new SharedArrayBuffer(4);
const view = new Int32Array(sab);
const pixels = doc.renderTileWithCancel(page, dpi, tx, ty, tile, 30000, view);
// main thread: Atomics.store(view, 0, 1);
```

## Viewer cache policy (browser host)

The reference viewer keeps page bitmaps until the document is closed by
default.  An embedder can manage the cache from the page JavaScript:

```js
// Available on the reference viewer page after it loads a document.
window.torcularViewer.setCachePolicy({ mode: 'persistent' }); // default
window.torcularViewer.setCachePolicy({ mode: 'window', maxPages: 8 });
window.torcularViewer.releasePage(12);       // free one page bitmap + text/links
window.torcularViewer.releaseAllPages();     // free all rendered page bitmaps
window.torcularViewer.clearCache('display'); // wasm display/raster/text caches
window.torcularViewer.stats();               // { renderedPages, canvasBytes, gpu, ... }
```

`stats().gpu` reports the reusable GPU surface pool: `contexts`, `acquires`,
`releases`, `renders` and the actual backend `kinds`.  One shared WebGL2
context is reused for every page and the finished raster is copied into the
page's 2D canvas, so persistent page bitmaps do not exhaust the browser's
active WebGL-context limit.

`setCacheLimits({ displayPages, displayBytes, textPages, textBytes, imageBytes })`
is forwarded to the wasm document.  `?cache=persistent` (default) and
`?cache=window` select the initial policy; `?cache=window` uses the viewer's
bounded 10-page window.  The compare page (`examples/compare.html`) loads the
same `examples/pkg` bundle and the pinned pdfjs-dist assets prepared by
`tools/serve-web-demo.sh`.

### Debug registers and resource counters

The full register contract is in
`docs/notes/viewer-debug-registers.md`.  `window.torcularViewer.debug` exposes the viewer's control registers and
read-only counters (also aliased as `window.torcularDebug`):

```js
window.torcularViewer.debug.registers();
// prefetch.pages, render.deadline_ms, thumbnail.kv, trace.render,
// trace.thumbnail, cache.mode, cache.max_pages, cache.provider,
// render.requested, render.done, render.cancelled, thumbnail.*,
// page_cache.released, preview.shown, preview.last_ms

window.torcularViewer.debug.read('prefetch.pages');       // current value
window.torcularViewer.debug.write('prefetch.pages', 8);   // 0..32
window.torcularViewer.debug.write('render.deadline_ms', 15000);
window.torcularViewer.debug.write('trace.render', 1);     // console traces
const snapshot = await window.torcularViewer.debug.snapshot();
// snapshot.worker contains document debugStats, gpu pool counters,
// worker counters and the priority CPU queue; snapshot.thumbnailCache
// contains the IndexedDB cache entry/byte counts.
```

The reference viewer uses a generic JS `CacheProvider` for its thumbnail K/V
cache (default backend: IndexedDB).  Thumbnail keys include the source identity
(file name/size/mtime or URL), page and width; a cache hit is drawn without
asking wasm to rasterise the page again.  The cache survives reloads and is
bounded only by the active backend's quota.  Hosts can replace the provider or
inspect/clear it:

```js
window.torcularViewer.setCacheProvider(myCacheProvider); // get/getMany/set/...
window.torcularViewer.cache.get(key);
await window.torcularViewer.cache.getMany([key1, key2]);
await window.torcularViewer.thumbnailCache.stats(); // { available, entries, bytes }
await window.torcularViewer.thumbnailCache.clear();
window.torcularViewer.thumbnailCache.setEnabled(false); // fall back to worker
```

Callers own prefixes such as `thumbnails|...`; the provider is a flat K/V store
with batch `getMany`.  See `docs/notes/viewer-cache-provider.md` for the
provider interface and a custom-backend example.

Performance baseline: `tools/bench-wasm.sh file.pdf [...]` builds the Node
bindings and times open/render/text/search/thumbnail against the real wasm
module (see `docs/notes/wasm-performance.md`).

Licensed under MIT OR Apache-2.0.
