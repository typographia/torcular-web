# torcular-web

The wasm/browser adapter for Torcular.  The engine crates stay DOM-free; this
crate owns `wasm-bindgen`, canvas access and the worker/tile layer.

Current surface:

```ts
page_count(bytes: Uint8Array): number
render_page_to_canvas(
  bytes: Uint8Array,
  page: number,       // 1-based
  dpi: number,
  canvas: HTMLCanvasElement,
): void

// Persistent handle: parse once, render tiles from a cached page raster.
class TorcularDocument {
  constructor(bytes: Uint8Array)                       // parses the document
  page_count(): number
  page_size(page: number, dpi: number): Uint32Array    // [width, height]
  tile_grid(page: number, dpi: number, tile: number): Uint32Array // [cols, rows]
  render_tile(page: number, dpi: number,
              tx: number, ty: number,
              tile: number): Uint8Array                // straight-alpha RGBA
  page_version(page: number): number                   // damage token
  invalidate(page: number): void                       // drop the cached raster
  render_count(): number                               // cache diagnostics
}
```

`render_page_to_canvas` rasterises with the same CPU backend as the native CLI
and blits the resulting RGBA `ImageData` to a 2D canvas.  It never calls
Canvas2D `fillText`, so browser font fallback cannot change PDF geometry.
`TorcularDocument::render_tile` returns tiles cut from one cached page raster;
`page_version`/`invalidate` are the damage API the worker uses to decide when
its own tile copies are stale.  Both blit paths convert the CPU raster's
premultiplied pixels to the straight alpha `ImageData` expects.

## Build

`wasm-bindgen` on `PATH` must match the `wasm-bindgen` version in
`Cargo.lock`.  Release builds are recommended: debug wasm can exceed the
binary-format locals limit in wasm-bindgen.

```sh
cargo build -p torcular-web --target wasm32-unknown-unknown --release
wasm-bindgen --target web --out-dir pkg \
  target/wasm32-unknown-unknown/release/torcular_web.wasm
```

`tools/check-wasm.sh --bundle` runs the same two steps into
`target/wasm-bindgen-check/` as a smoke check.  `tools/serve-web-demo.sh
[port]` bundles and serves the demo at
`http://127.0.0.1:<port>/` — pick a PDF and the worker renders it tile by
tile.

## Use

```js
import init, { page_count, render_page_to_canvas, TorcularDocument }
  from './pkg/torcular_web.js';

await init();
const bytes = new Uint8Array(await (await fetch('/sample.pdf')).arrayBuffer());
console.log(page_count(bytes));
render_page_to_canvas(bytes, 1, 144, document.querySelector('canvas'));

// Tiled rendering off the main thread:
const document = new TorcularDocument(bytes);
const tile = 256;
const [cols, rows] = document.tile_grid(1, 96, tile);
for (let ty = 0; ty < rows; ty++) {
  for (let tx = 0; tx < cols; tx++) {
    const pixels = document.render_tile(1, 96, tx, ty, tile);
    // putImageData(pixels, tx * tile, ty * tile) on the canvas context.
  }
}
```

`examples/worker.js` is a complete worker that owns a `TorcularDocument`, draws
tiles into a transferred `OffscreenCanvas`, and reports progress and damage
versions; `examples/index.html` + `examples/main.js` are the demo page.

## Next

- WebGL2 tile compositor (pan/zoom over the cached page texture)
- WebGPU/vector backend
- JS (`js-qjs`) and XFA (`xfa`) are separate optional crates, never pulled in
  by this adapter unless explicitly enabled.
