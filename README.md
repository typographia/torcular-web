# torcular-web

The wasm/browser adapter for Torcular.  The engine crates stay DOM-free; this
crate owns `wasm-bindgen`, canvas access and the future worker/tile layer.

Current surface:

```ts
page_count(bytes: Uint8Array): number
render_page_to_canvas(
  bytes: Uint8Array,
  page: number,       // 1-based
  dpi: number,
  canvas: HTMLCanvasElement,
): void
```

`render_page_to_canvas` rasterises with the same CPU backend as the native CLI
and blits the resulting RGBA `ImageData` to a 2D canvas.  It never calls
Canvas2D `fillText`, so browser font fallback cannot change PDF geometry.

## Build

`wasm-bindgen` on `PATH` must match the `wasm-bindgen` version in
`Cargo.lock`.  Release builds are recommended: debug wasm can exceed the
binary-format locals limit in wasm-bindgen.

```sh
cargo build -p torcular-web --target wasm32-unknown-unknown --release
wasm-bindgen --target web --out-dir pkg \
  target/wasm32-unknown-unknown/release/torcular_web.wasm
```

## Use

```js
import init, { page_count, render_page_to_canvas } from './pkg/torcular_web.js';

await init();
const bytes = new Uint8Array(await (await fetch('/sample.pdf')).arrayBuffer());
console.log(await page_count(bytes));
render_page_to_canvas(bytes, 1, 144, document.querySelector('canvas'));
```

## Next

- `OffscreenCanvas` + worker rendering
- tile/damage rectangles and a page cache
- WebGL2 tile compositor
- WebGPU/vector backend
- JS (`js-qjs`) and XFA (`xfa`) are separate optional crates, never pulled in
  by this adapter unless explicitly enabled.
