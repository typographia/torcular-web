// Tile-rendering worker for Torcular's wasm core.
//
// The worker owns the `TorcularDocument` handle: the PDF is parsed once and
// each page raster is cached, so scrolling/zooming only rasterises new tiles.
// The main thread transfers an `OffscreenCanvas` once; this worker fills it
// tile by tile with `putImageData`, which replaces pixels (no compositing) —
// the straight-alpha bytes from `render_tile` are exactly what ImageData
// wants.
//
// Messages in:
//   {type: 'open',   id, bytes}                      ArrayBuffer, transferred
//   {type: 'open-file', id, file[, password, editing]}         File/Blob
//   {type: 'open-url',  id, url[, password, editing]}          fetched here
//   {type: 'render', id, page, dpi[, canvas]}        canvas only on first render
//   {type: 'text',   id, page}                        selectable line geometry
//   {type: 'invalidate', id, page}
// Messages out:
//   {type: 'ready',      id, pages}
//   {type: 'read',       id, loaded, total}          data ingest progress
//   {type: 'progress',   id, done, total}
//   {type: 'done',       id, page, version, width, height}
//   {type: 'text',       id, page, width, height, lines}
//   {type: 'error',      id, message}

import init, { TorcularDocument } from './pkg/torcular_web.js';
import { PdfStreamLoader } from './loader.js';

let ready = null;
const documents = new Map();
// The demo shows one page at a time, so one transferred canvas serves every
// document handle opened in this worker.
let transferred_canvas = null;

async function core() {
  if (!ready) {
    // wasm-bindgen `--target web` output; resolves once per worker.
    ready = init();
  }
  await ready;
}

async function renderTiles(id, document, message) {
  let context;
  if (message.canvas) {
    transferred_canvas = message.canvas;
  }
  if (!transferred_canvas) {
    throw new Error(`no canvas for document ${id}`);
  }
  const canvas = transferred_canvas;
  context = canvas.getContext('2d');
  const [width, height] = document.page_size(message.page, message.dpi);
  canvas.width = width;
  canvas.height = height;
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
        self.postMessage({ type: 'progress', id, done, total });
        // Yield so progress messages and cancellation can interleave.
        await new Promise((resolve) => setTimeout(resolve, 0));
      }
    }
  }
  self.postMessage({
    type: 'done',
    id,
    page: message.page,
    version: document.page_version(message.page),
    width,
    height,
  });
}

self.onmessage = async (event) => {
  const message = event.data;
  try {
    await core();
    switch (message.type) {
      case 'open': {
        // wasm-bindgen slices take a Uint8Array view, not the ArrayBuffer.
        const document = new TorcularDocument(new Uint8Array(message.bytes));
        documents.set(message.id, document);
        self.postMessage({
          type: 'ready',
          id: message.id,
          pages: document.page_count(),
        });
        break;
      }
      case 'open-file': {
        const loader = new PdfStreamLoader();
        await loader.readFile(message.file, {
          onProgress: (loaded, total) =>
            self.postMessage({ type: 'read', id: message.id, loaded, total }),
        });
        const document = loader.finish({
          password: message.password,
          editing: message.editing,
        });
        documents.set(message.id, document);
        self.postMessage({
          type: 'ready',
          id: message.id,
          pages: document.page_count(),
        });
        break;
      }
      case 'open-url': {
        const loader = new PdfStreamLoader();
        await loader.readUrl(message.url, {
          onProgress: (loaded, total) =>
            self.postMessage({ type: 'read', id: message.id, loaded, total }),
        });
        const document = loader.finish({
          password: message.password,
          editing: message.editing,
        });
        documents.set(message.id, document);
        self.postMessage({
          type: 'ready',
          id: message.id,
          pages: document.page_count(),
        });
        break;
      }
      case 'render': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        await renderTiles(message.id, document, message);
        break;
      }
      case 'text': {
        const document = documents.get(message.id);
        if (!document) throw new Error(`unknown document ${message.id}`);
        // Points, not device pixels: the main thread scales the DOM text
        // layer to the canvas' CSS box.
        const [width, height] = document.page_size(message.page, 72);
        self.postMessage({
          type: 'text',
          id: message.id,
          page: message.page,
          width,
          height,
          lines: document.page_text_runs(message.page),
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
