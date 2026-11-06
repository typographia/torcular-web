// Minimal page: pick a PDF, render it through the worker onto a canvas.
// Serve this directory over HTTP (wasm needs it):
//   tools/serve-web-demo.sh
//   open http://127.0.0.1:8000/
//
// If module workers are unavailable (some webviews), the page falls back to
// running the same tiles on the main thread so the demo always works.

const status = document.getElementById('status');
const canvas = document.getElementById('page');
const dpiInput = document.getElementById('dpi');

let next_id = 1;
let current = null;
let current_page = 0;
let canvas_transferred = false;
let worker = null;
let last_bytes = null;

function setStatus(text) {
  status.textContent = text;
}

// --- worker path -----------------------------------------------------------

function handleMessage(message) {
  switch (message.type) {
    case 'ready':
      current_page = 1;
      setStatus(`${message.pages} pages`);
      render();
      break;
    case 'progress':
      setStatus(`tile ${message.done}/${message.total}`);
      break;
    case 'done':
      setStatus(`page ${message.page} at ${message.width}x${message.height} (v${message.version})`);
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
  setStatus(`page ${page} at ${width}x${height} (main thread)`);
}

// --- shared flow ------------------------------------------------------------

function render() {
  if (current === null || !last_bytes) return;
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

document.getElementById('file').addEventListener('change', (event) => {
  const file = event.target.files[0];
  if (!file) return;
  setStatus(`reading ${file.name}...`);
  file
    .arrayBuffer()
    .then(async (buffer) => {
      last_bytes = buffer;
      current = next_id++;
      current_page = 0;
      if (worker) {
        setStatus(`parsing ${file.name}...`);
        worker.postMessage({ type: 'open', id: current, bytes: buffer }, [buffer]);
      } else {
        current_page = 1;
        await renderOnMainThread(buffer, current_page, Number(dpiInput.value));
      }
    })
    .catch((error) => {
      setStatus(`read error: ${error}`);
    });
});

dpiInput.addEventListener('change', render);

try {
  startWorker();
  setStatus('ready (worker)');
} catch (error) {
  // Module workers unsupported: fall back to the main thread.
  worker = null;
  setStatus(`worker unavailable (${error}); using the main thread — choose a PDF`);
}
