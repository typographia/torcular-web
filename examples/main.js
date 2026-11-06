// Minimal page: pick a PDF, render it through the worker onto a canvas.
// Serve this directory over HTTP (wasm needs it):
//   tools/check-wasm.sh --bundle
//   cp -r target/wasm-bindgen-check crates/torcular-web/examples/
//   python3 -m http.server -d crates/torcular-web/examples 8000

const worker = new Worker('worker.js', { type: 'module' });
const canvas = document.getElementById('page');
const status = document.getElementById('status');
let next_id = 0;
let current = null;

document.getElementById('file').addEventListener('change', (event) => {
  const file = event.target.files[0];
  if (!file) return;
  file.arrayBuffer().then((buffer) => {
    current = next_id++;
    worker.postMessage({ type: 'open', id: current, bytes: buffer }, [buffer]);
  });
});

document.getElementById('dpi').addEventListener('change', render);
function render() {
  if (!current || !current_page) return;
  worker.postMessage(
    { type: 'render', id: current, page: current_page, dpi: Number(document.getElementById('dpi').value), canvas },
    [canvas.transferControlToOffscreen()],
  );
}

let current_page = 0;
worker.onmessage = (event) => {
  const message = event.data;
  switch (message.type) {
    case 'ready':
      current_page = 1;
      status.textContent = `${message.pages} pages`;
      render();
      break;
    case 'progress':
      status.textContent = `tile ${message.done}/${message.total}`;
      break;
    case 'done':
      status.textContent = `page ${message.page} at ${message.width}x${message.height} (v${message.version})`;
      break;
    case 'error':
      status.textContent = `error: ${message.message}`;
      break;
  }
};
