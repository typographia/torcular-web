// Minimal page: pick a PDF, render it through the worker onto a canvas.
// Serve this directory over HTTP (wasm needs it):
//   tools/serve-web-demo.sh
//   open http://127.0.0.1:8000/
//
// If module workers are unavailable (some webviews), the page falls back to
// running the same tiles on the main thread so the demo always works.

import { installPsJitHost } from './ps-jit-host.mjs';
import { buildTextLayer as fillTextLayer, pageText } from './text-layer.js';

installPsJitHost();
const status = document.getElementById('status');
const canvas = document.getElementById('page');
const dpiInput = document.getElementById('dpi');
const textLayer = document.getElementById('text-layer');
const copyButton = document.getElementById('copy');

let next_id = 1;
let current = null;
let current_page = 0;
let canvas_transferred = false;
let worker = null;
let last_bytes = null;
let last_text = null;

function setStatus(text) {
  status.textContent = text;
}

// --- text layer ------------------------------------------------------------
//
// The canvas is pixels; this transparent DOM layer carries the page's text
// for selection and copy.  Coordinates come back in PDF points (bottom-left
// origin) and are scaled to the canvas' CSS box.  Invisible OCR text is
// included, so a scanned page with a text layer is selectable.

function clearTextLayer() {
  last_text = null;
  textLayer.replaceChildren();
}

function buildTextLayer(items, page_width, page_height) {
  fillTextLayer(textLayer, canvas, items, page_width, page_height);
  last_text = { items, page_width, page_height };
  selectionSelfTest();
}

// Headless-test hook: select the whole text layer and leave the selected
// string in the DOM.  `?selftest=1` keeps normal demos unchanged.
function selectionSelfTest() {
  if (!new URLSearchParams(location.search).has('selftest')) return;
  const range = document.createRange();
  range.selectNodeContents(textLayer);
  const selection = window.getSelection();
  selection.removeAllRanges();
  selection.addRange(range);
  const out = document.createElement('pre');
  out.id = 'selection-selftest';
  out.textContent = selection.toString();
  document.body.appendChild(out);
}

function rebuildTextLayer() {
  if (last_text) {
    buildTextLayer(last_text.items, last_text.page_width, last_text.page_height);
  }
}

window.addEventListener('resize', rebuildTextLayer);

// --- worker path -----------------------------------------------------------

function handleMessage(message) {
  switch (message.type) {
    case 'ready':
      current_page = 1;
      clearTextLayer();
      setStatus(`${message.pages} pages`);
      render();
      break;
    case 'read': {
      const mb = (value) => (value / 1048576).toFixed(1);
      setStatus(
        message.total > 0
          ? `reading ${mb(message.loaded)} / ${mb(message.total)} MB`
          : `reading ${mb(message.loaded)} MB`,
      );
      break;
    }
    case 'progress':
      setStatus(`tile ${message.done}/${message.total}`);
      break;
    case 'done':
      setStatus(`page ${message.page} at ${message.width}x${message.height} (v${message.version})`);
      if (message.id === current && message.page === current_page) {
        worker.postMessage({ type: 'text', id: message.id, page: message.page });
      }
      break;
    case 'text':
      if (message.id === current && message.page === current_page) {
        buildTextLayer(message.items, message.width, message.height);
        const count = message.items.length;
        setStatus(
          `page ${message.page} at ${message.width}x${message.height} — ${count} text line${count === 1 ? '' : 's'}`,
        );
      }
      break;
    case 'error':
      setStatus(`error: ${message.message}`);
      break;
  }
}

function startWorker() {
  worker = new Worker('worker.js', { type: 'module' });
  worker.onerror = (event) => {
    setStatus(
      `worker error: ${event.message || event.type} @ ${event.filename || '?'}:${event.lineno ?? '?'}`,
    );
  };
  worker.onmessage = (event) => {
    try {
      handleMessage(event.data);
    } catch (error) {
      setStatus(`error: ${error}`);
    }
  };
  return worker;
}

// --- main-thread fallback ---------------------------------------------------

async function renderOnMainThread(bytes, page, dpi) {
  setStatus('parsing on the main thread...');
  // Grab the 2d context lazily: touching it before
  // transferControlToOffscreen would make the worker path's transfer throw.
  const context2d = canvas.getContext('2d');
  const { TorcularDocument } = await import('./pkg/torcular_web.js');
  const document = new TorcularDocument(new Uint8Array(bytes));
  setStatus(`${document.page_count()} pages`);
  const [width, height] = document.page_size(page, dpi);
  canvas.width = width;
  canvas.height = height;
  const tile = 256;
  const [cols, rows] = document.tile_grid(page, dpi, tile);
  const total = cols * rows;
  let done = 0;
  for (let ty = 0; ty < rows; ty++) {
    for (let tx = 0; tx < cols; tx++) {
      const pixels = document.render_tile(page, dpi, tx, ty, tile);
      const tw = Math.min(tile, width - tx * tile);
      const th = Math.min(tile, height - ty * tile);
      const image = new ImageData(new Uint8ClampedArray(pixels), tw, th);
      context2d.putImageData(image, tx * tile, ty * tile);
      done += 1;
      if (done % 8 === 0) setStatus(`tile ${done}/${total}`);
    }
  }
  const items = document.page_text_items(page);
  const [page_width, page_height] = document.page_size(page, 72);
  buildTextLayer(items, page_width, page_height);
  setStatus(`page ${page} at ${width}x${height} (main thread)`);
}

// --- shared flow ------------------------------------------------------------

function render() {
  if (current === null) return;
  clearTextLayer();
  if (worker) {
    const message = {
      type: 'render',
      id: current,
      page: current_page,
      dpi: Number(dpiInput.value),
    };
    // transferControlToOffscreen may only be called once per element.
    if (!canvas_transferred) {
      message.canvas = canvas.transferControlToOffscreen();
      canvas_transferred = true;
    }
    worker.postMessage(message, message.canvas ? [message.canvas] : []);
  } else {
    renderOnMainThread(last_bytes, current_page, Number(dpiInput.value)).catch((error) => {
      setStatus(`error: ${error}`);
    });
  }
}

function openFile(file) {
  current = next_id++;
  current_page = 0;
  last_bytes = null;
  setStatus(`opening ${file.name}...`);
  worker.postMessage({ type: 'open-file', id: current, file });
}

function openUrl(url) {
  current = next_id++;
  current_page = 0;
  last_bytes = null;
  setStatus(`opening ${url}...`);
  worker.postMessage({ type: 'open-url', id: current, url });
}

async function openBuffer(buffer, name, transfer = false) {
  last_bytes = buffer;
  current = next_id++;
  current_page = 0;
  if (worker) {
    setStatus(`parsing ${name}...`);
    worker.postMessage(
      { type: 'open', id: current, bytes: buffer },
      transfer ? [buffer] : [],
    );
  } else {
    current_page = 1;
    await renderOnMainThread(buffer, current_page, Number(dpiInput.value));
  }
}

document.getElementById('file').addEventListener('change', (event) => {
  const file = event.target.files[0];
  if (!file) return;
  clearTextLayer();
  if (worker) {
    openFile(file);
    return;
  }
  setStatus(`reading ${file.name}...`);
  file
    .arrayBuffer()
    .then((buffer) => openBuffer(buffer, file.name, true))
    .catch((error) => {
      setStatus(`read error: ${error}`);
    });
});

// `?file=/sample.pdf` opens a served PDF, so automated screenshots and demos
// can skip the file picker.
const autoFile = new URLSearchParams(location.search).get('file');
if (autoFile) {
  if (worker) {
    openUrl(autoFile);
  } else {
  setStatus(`loading ${autoFile}...`);
  fetch(autoFile)
    .then((response) => {
      if (!response.ok) {
        throw new Error(`${response.status} ${response.statusText}`);
      }
      return response.arrayBuffer();
    })
    .then((buffer) => openBuffer(buffer, autoFile, true))
    .catch((error) => {
      setStatus(`load error: ${error}`);
    });
  }
}

dpiInput.addEventListener('change', render);

copyButton.addEventListener('click', async () => {
  if (!last_text || last_text.items.length === 0) {
    setStatus('no text on this page (a scanned PDF needs an OCR layer)');
    return;
  }
  const text = pageText(last_text.items);
  try {
    await navigator.clipboard.writeText(text);
    setStatus(`copied ${text.length} characters`);
  } catch (error) {
    setStatus(`copy failed: ${error}`);
  }
});

try {
  startWorker();
  setStatus('ready (worker)');
} catch (error) {
  // Module workers unsupported: fall back to the main thread.
  worker = null;
  setStatus(`worker unavailable (${error}); using the main thread — choose a PDF`);
}
