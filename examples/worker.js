// Tile-rendering worker for Torcular's wasm core.
//
// The worker owns the `TorcularDocument` handle: the PDF is parsed once and
// each page raster is cached, so scrolling/zooming only rasterises new tiles.
// The main thread transfers an `OffscreenCanvas`; this worker fills it tile
// by tile with `putImageData`, which replaces pixels (no compositing) — the
// straight-alpha bytes from `render_tile` are exactly what ImageData wants.
//
// Messages in:
//   {type: 'open',   id, bytes}                 ArrayBuffer, transferred
//   {type: 'render', id, page, dpi, canvas}     OffscreenCanvas, transferred
//   {type: 'invalidate', id, page}
// Messages out:
//   {type: 'ready',      id, pages}
//   {type: 'progress',   id, done, total}
//   {type: 'done',       id, page, version, width, height}
//   {type: 'error',      id, message}

import init, { TorcularDocument } from './torcular_web.js';

let ready = null;
const documents = new Map();

async function core() {
  if (!ready) {
    // wasm-bindgen `--target web` output; resolves once per worker.
    ready = init();
  }
  await ready;
}

self.onmessage = async (event) => {
  const message = event.data;
  try {
    await core();
    switch (message.type) {
      case 'open': {
        const document = new TorcularDocument(message.bytes);
        documents.set(message.id, document);
        self.postMessage({ type: 'ready', id: message.id, pages: document.page_count() });
        break;
      }
      case 'render': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        const context = message.canvas.getContext('2d');
        const [width, height] = document.page_size(message.page, message.dpi);
        message.canvas.width = width;
        message.canvas.height = height;
        const tile = 256;
        const [cols, rows] = document.tile_grid(message.page, message.dpi, tile);
        const total = cols * rows;
        let done = 0;
        for (let ty = 0; ty < rows; ty++) {
          for (let tx = 0; tx < cols; tx++) {
            const pixels = document.render_tile(message.page, message.dpi, tx, ty, tile);
            const tw = Math.min(tile, width - tx * tile);
            const th = Math.min(tile, height - ty * tile);
            const image = new ImageData(new Uint8ClampedArray(pixels), tw, th);
            context.putImageData(image, tx * tile, ty * tile);
            done += 1;
            if (done % 8 === 0 || done === total) {
              self.postMessage({ type: 'progress', id: message.id, done, total });
              // Yield so progress messages and cancellation can interleave.
              await new Promise((resolve) => setTimeout(resolve, 0));
            }
          }
        }
        self.postMessage({
          type: 'done',
          id: message.id,
          page: message.page,
          version: document.page_version(message.page),
          width,
          height,
        });
        break;
      }
      case 'invalidate': {
        documents.get(message.id)?.invalidate(message.page);
        break;
      }
      default:
        throw new Error(`unknown message ${message.type}`);
    }
  } catch (error) {
    self.postMessage({ type: 'error', id: message.id, message: String(error) });
  }
};
