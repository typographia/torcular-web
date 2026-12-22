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
Every target we ship to has WebGL2, including Firefox on Linux.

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

Performance baseline: `tools/bench-wasm.sh file.pdf [...]` builds the Node
bindings and times open/render/text/search/thumbnail against the real wasm
module (see `docs/notes/wasm-performance.md`).

Licensed under MIT OR Apache-2.0.
