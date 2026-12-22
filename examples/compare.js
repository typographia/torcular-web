// Side-by-side Torcular / pdf.js comparison page.
//
// The same PDF bytes are opened by Torcular's pdf.js-compatible API
// (`pdfjs-compat.js`) and by the pinned pdfjs-dist ESM build.  The left pane
// renders one page with Torcular; the right pane renders the same page and
// viewport with pdf.js.  Page navigation, zoom and pixel-diff readout make the
// page usable both for manual comparison and quick regression checks.
//
// Serve with `tools/serve-web-demo.sh 8000`, then open:
//   http://127.0.0.1:8000/compare.html
//   http://127.0.0.1:8000/compare.html?file=/sample.pdf

import * as torcular from './pdfjs-compat.js';

const fileInput = document.getElementById('file');
const prevButton = document.getElementById('prev');
const nextButton = document.getElementById('next');
const pageInput = document.getElementById('page-input');
const pageTotal = document.getElementById('page-total');
const zoomSlider = document.getElementById('zoom-slider');
const zoomLabel = document.getElementById('zoom-label');
const fitButton = document.getElementById('fit-width');
const statusEl = document.getElementById('status');
const diffEl = document.getElementById('diff');

const panes = {
  torcular: {
    canvas: document.getElementById('canvas-torcular'),
    wrap: document.getElementById('wrap-torcular'),
    error: document.getElementById('error-torcular'),
    viewport: document.getElementById('viewport-torcular'),
    info: document.getElementById('info-torcular'),
  },
  pdfjs: {
    canvas: document.getElementById('canvas-pdfjs'),
    wrap: document.getElementById('wrap-pdfjs'),
    error: document.getElementById('error-pdfjs'),
    viewport: document.getElementById('viewport-pdfjs'),
    info: document.getElementById('info-pdfjs'),
  },
};

const state = {
  bytes: null,
  filename: '',
  torcularTask: null,
  pdfjsTask: null,
  torcularDoc: null,
  pdfjsDoc: null,
  pageCount: 0,
  page: 1,
  zoom: 1,
  openVersion: 0,
  renderVersion: 0,
};

let pdfjsLibPromise = null;

function loadPdfjs() {
  if (!pdfjsLibPromise) {
    pdfjsLibPromise = import('./pdfjs/build/pdf.mjs').then((pdfjsLib) => {
      pdfjsLib.GlobalWorkerOptions.workerSrc = new URL(
        './pdfjs/build/pdf.worker.mjs',
        window.location.href,
      ).href;
      return pdfjsLib;
    });
  }
  return pdfjsLibPromise;
}

function pdfjsOptions() {
  const base = new URL('./pdfjs/', window.location.href).href;
  return {
    cMapUrl: new URL('cmaps/', base).href,
    cMapPacked: true,
    standardFontDataUrl: new URL('standard_fonts/', base).href,
    wasmUrl: new URL('wasm/', base).href,
    iccUrl: new URL('iccs/', base).href,
    useSystemFonts: true,
    isEvalSupported: false,
  };
}

function setStatus(text) {
  statusEl.textContent = text;
}

function setDiff(text) {
  diffEl.textContent = text;
}

function setError(which, message) {
  const pane = panes[which];
  pane.error.hidden = !message;
  pane.error.textContent = message || '';
  pane.canvas.hidden = Boolean(message);
  pane.wrap.hidden = Boolean(message);
}

function clearErrors() {
  setError('torcular', '');
  setError('pdfjs', '');
}

function updateControls() {
  pageTotal.textContent = String(state.pageCount);
  pageInput.max = String(Math.max(1, state.pageCount));
  pageInput.value = String(Math.min(Math.max(1, state.page), Math.max(1, state.pageCount)));
  prevButton.disabled = state.page <= 1;
  nextButton.disabled = state.page >= state.pageCount;
  zoomLabel.textContent = `${Math.round(state.zoom * 100)}%`;
  zoomSlider.value = String(state.zoom);
}

async function destroyDocuments() {
  const tasks = [state.torcularTask, state.pdfjsTask];
  state.torcularTask = null;
  state.pdfjsTask = null;
  state.torcularDoc = null;
  state.pdfjsDoc = null;
  state.bytes = null;
  state.pageCount = 0;
  state.page = 1;
  for (const task of tasks) {
    if (!task) continue;
    try {
      await task.destroy();
    } catch {
      // The previous task may already be rejected or destroyed.
    }
  }
}

async function openBytes(buffer, filename) {
  const version = ++state.openVersion;
  ++state.renderVersion;
  await destroyDocuments();
  if (version !== state.openVersion) return;
  state.bytes = new Uint8Array(buffer);
  state.filename = filename || 'document.pdf';
  setDiff('');
  setStatus(`opening ${state.filename}...`);
  clearErrors();
  for (const pane of Object.values(panes)) pane.info.textContent = '';

  try {
    const pdfjs = await loadPdfjs();
    if (version !== state.openVersion) return;
    const sourceBytes = state.bytes;
    const torcularTask = torcular.getDocument({ data: sourceBytes.slice() });
    const pdfjsTask = pdfjs.getDocument({
      ...pdfjsOptions(),
      data: sourceBytes.slice(),
    });
    state.torcularTask = torcularTask;
    state.pdfjsTask = pdfjsTask;
    const [torcularDoc, pdfjsDoc] = await Promise.all([
      torcularTask.promise,
      pdfjsTask.promise,
    ]);
    if (version !== state.openVersion) {
      await Promise.allSettled([torcularTask.destroy(), pdfjsTask.destroy()]);
      return;
    }
    state.torcularDoc = torcularDoc;
    state.pdfjsDoc = pdfjsDoc;
    state.pageCount = torcularDoc.numPages;
    const mismatched = torcularDoc.numPages !== pdfjsDoc.numPages;
    const requestedPage = Math.max(1, Number(new URLSearchParams(location.search).get('page')) || 1);
    state.page = Math.min(Math.max(1, requestedPage), state.pageCount);
    updateControls();
    setStatus(
      mismatched
        ? `page count mismatch: Torcular ${torcularDoc.numPages}, pdf.js ${pdfjsDoc.numPages}`
        : `${state.filename} · ${state.pageCount} page(s)`,
    );
    await renderCurrent();
  } catch (error) {
    if (version !== state.openVersion) return;
    const message = error instanceof Error ? error.message : String(error);
    setStatus(`open failed: ${message}`);
    setError('torcular', message);
    setError('pdfjs', message);
  }
}

function configureCanvas(which, viewport, pixelRatio) {
  const canvas = panes[which].canvas;
  const width = Math.max(1, Math.ceil(viewport.width));
  const height = Math.max(1, Math.ceil(viewport.height));
  canvas.width = width;
  canvas.height = height;
  canvas.style.width = `${Math.ceil(viewport.width / pixelRatio)}px`;
  canvas.style.height = `${Math.ceil(viewport.height / pixelRatio)}px`;
  panes[which].canvas.hidden = false;
  panes[which].wrap.hidden = false;
  return { width, height };
}

function mathDifference(left, right) {
  const width = Math.min(left.width, right.width);
  const height = Math.min(left.height, right.height);
  if (width <= 0 || height <= 0) {
    return null;
  }
  const leftCanvas = left.canvas;
  const rightCanvas = right.canvas;
  const leftData = leftCanvas
    .getContext('2d')
    .getImageData(0, 0, width, height).data;
  const rightData = rightCanvas
    .getContext('2d')
    .getImageData(0, 0, width, height).data;
  let sum = 0;
  let maximum = 0;
  let over8 = 0;
  for (let index = 0; index < width * height * 4; index += 4) {
    let pixelMax = 0;
    for (let channel = 0; channel < 3; channel += 1) {
      const delta = Math.abs(leftData[index + channel] - rightData[index + channel]);
      sum += delta;
      if (delta > pixelMax) pixelMax = delta;
    }
    if (pixelMax > maximum) maximum = pixelMax;
    if (pixelMax > 8) over8 += 1;
  }
  return {
    width,
    height,
    mae: sum / (width * height * 3 * 255),
    mean: sum / (width * height * 3),
    max: maximum,
    ratio8: over8 / (width * height),
  };
}

async function renderCurrent() {
  if (!state.torcularDoc || !state.pdfjsDoc || !state.pageCount) return;
  const version = ++state.renderVersion;
  const pageNumber = state.page;
  const zoom = state.zoom;
  clearErrors();
  setDiff('');
  updateControls();
  panes.torcular.info.textContent = 'rendering...';
  panes.pdfjs.info.textContent = 'rendering...';
  setStatus(`${state.filename} · page ${pageNumber}/${state.pageCount} · ${Math.round(zoom * 100)}%`);

  try {
    const pdfjs = await loadPdfjs();
    const pixelRatio = Math.max(1, Math.min(window.devicePixelRatio || 1, 2));
    const scale = zoom * pixelRatio;

    const renderTorcular = async () => {
      const page = await state.torcularDoc.getPage(pageNumber);
      const viewport = page.getViewport({ scale });
      const size = configureCanvas('torcular', viewport, pixelRatio);
      const started = performance.now();
      await page.render({
        canvasContext: panes.torcular.canvas.getContext('2d'),
        viewport,
      }).promise;
      return {
        side: 'torcular',
        canvas: panes.torcular.canvas,
        size,
        ms: performance.now() - started,
      };
    };

    const renderPdfjs = async () => {
      const page = await state.pdfjsDoc.getPage(pageNumber);
      const viewport = page.getViewport({ scale });
      const size = configureCanvas('pdfjs', viewport, pixelRatio);
      const started = performance.now();
      await page.render({
        canvasContext: panes.pdfjs.canvas.getContext('2d'),
        viewport,
        annotationMode: pdfjs.AnnotationMode?.ENABLE,
      }).promise;
      return {
        side: 'pdfjs',
        canvas: panes.pdfjs.canvas,
        size,
        ms: performance.now() - started,
      };
    };

    const [torcularResult, pdfjsResult] = await Promise.allSettled([
      renderTorcular(),
      renderPdfjs(),
    ]);
    if (version !== state.renderVersion) return;

    let left = null;
    let right = null;
    if (torcularResult.status === 'fulfilled') {
      left = torcularResult.value;
      panes.torcular.info.textContent = `${left.size.width}×${left.size.height} px · ${left.ms.toFixed(0)} ms`;
    } else {
      const message =
        torcularResult.reason instanceof Error
          ? torcularResult.reason.message
          : String(torcularResult.reason);
      setError('torcular', message);
      panes.torcular.info.textContent = 'error';
    }
    if (pdfjsResult.status === 'fulfilled') {
      right = pdfjsResult.value;
      panes.pdfjs.info.textContent = `${right.size.width}×${right.size.height} px · ${right.ms.toFixed(0)} ms`;
    } else {
      const message =
        pdfjsResult.reason instanceof Error
          ? pdfjsResult.reason.message
          : String(pdfjsResult.reason);
      setError('pdfjs', message);
      panes.pdfjs.info.textContent = 'error';
    }

    if (left && right) {
      const metrics = mathDifference(
        { canvas: left.canvas, width: left.size.width, height: left.size.height },
        { canvas: right.canvas, width: right.size.width, height: right.size.height },
      );
      if (metrics) {
        const sizeNote =
          left.size.width === right.size.width && left.size.height === right.size.height
            ? `${metrics.width}×${metrics.height}`
            : `${left.size.width}×${left.size.height} vs ${right.size.width}×${right.size.height}`;
        setDiff(
          `diff MAE=${metrics.mae.toFixed(5)} (${metrics.mean.toFixed(3)}/255) · >8=${(metrics.ratio8 * 100).toFixed(2)}% · max=${metrics.max} · ${sizeNote}`,
        );
        document.documentElement.dataset.compatMae = metrics.mae.toFixed(6);
        document.documentElement.dataset.compatMax = String(metrics.max);
      }
    }
  } catch (error) {
    if (version !== state.renderVersion) return;
    const message = error instanceof Error ? error.message : String(error);
    setStatus(`render failed: ${message}`);
    setError('torcular', message);
    setError('pdfjs', message);
  }
}

function setZoom(value) {
  const zoom = Math.min(3, Math.max(0.25, Number(value) || 1));
  if (Math.abs(zoom - state.zoom) < 1e-6) {
    updateControls();
    return;
  }
  state.zoom = zoom;
  updateControls();
  renderCurrent().catch((error) => console.error(error));
}

function goToPage(page) {
  const target = Math.min(Math.max(1, Number(page) || 1), Math.max(1, state.pageCount));
  if (target === state.page) {
    updateControls();
    return;
  }
  state.page = target;
  updateControls();
  renderCurrent().catch((error) => console.error(error));
}

async function fitWidth() {
  if (!state.torcularDoc || !state.pdfjsDoc || !state.page) return;
  try {
    const page = await state.torcularDoc.getPage(state.page);
    const pdfPage = await state.pdfjsDoc.getPage(state.page);
    const baseTor = page.getViewport({ scale: 1 });
    const basePdf = pdfPage.getViewport({ scale: 1 });
    const available = Math.min(
      panes.torcular.viewport.clientWidth,
      panes.pdfjs.viewport.clientWidth,
    ) - 28;
    const baseWidth = Math.max(baseTor.width, basePdf.width, 1);
    setZoom(available / baseWidth);
  } catch (error) {
    setStatus(`fit failed: ${error instanceof Error ? error.message : String(error)}`);
  }
}

function syncScroll(left, right) {
  let syncing = false;
  const copy = (from, to) => {
    from.addEventListener(
      'scroll',
      () => {
        if (syncing) return;
        syncing = true;
        to.scrollTop = from.scrollTop;
        to.scrollLeft = from.scrollLeft;
        requestAnimationFrame(() => {
          syncing = false;
        });
      },
      { passive: true },
    );
  };
  copy(left, right);
  copy(right, left);
}

fileInput.addEventListener('change', async () => {
  const file = fileInput.files?.[0];
  if (!file) return;
  try {
    const buffer = await file.arrayBuffer();
    await openBytes(buffer, file.name);
  } catch (error) {
    setStatus(`read failed: ${error instanceof Error ? error.message : String(error)}`);
  }
});

prevButton.addEventListener('click', () => goToPage(state.page - 1));
nextButton.addEventListener('click', () => goToPage(state.page + 1));
pageInput.addEventListener('change', () => goToPage(pageInput.value));
zoomSlider.addEventListener('input', () => setZoom(zoomSlider.value));
fitButton.addEventListener('click', () => {
  fitWidth().catch((error) => console.error(error));
});

for (const pane of Object.values(panes)) {
  pane.viewport.addEventListener('dragover', (event) => event.preventDefault());
  pane.viewport.addEventListener('drop', async (event) => {
    event.preventDefault();
    const file = event.dataTransfer?.files?.[0];
    if (!file) return;
    try {
      await openBytes(await file.arrayBuffer(), file.name);
    } catch (error) {
      setStatus(`drop failed: ${error instanceof Error ? error.message : String(error)}`);
    }
  });
}

syncScroll(panes.torcular.viewport, panes.pdfjs.viewport);

const query = new URLSearchParams(window.location.search);
const requestedZoom = Number(query.get('zoom'));
if (Number.isFinite(requestedZoom) && requestedZoom > 0) {
  state.zoom = Math.min(3, Math.max(0.25, requestedZoom));
}
updateControls();

const autoFile = query.get('file');
if (autoFile) {
  (async () => {
    try {
      const response = await fetch(autoFile);
      if (!response.ok) {
        throw new Error(`HTTP ${response.status} ${response.statusText}`);
      }
      const name = decodeURIComponent(autoFile.split('/').pop() || 'document.pdf');
      await openBytes(await response.arrayBuffer(), name);
    } catch (error) {
      setStatus(`load failed: ${error instanceof Error ? error.message : String(error)}`);
    }
  })();
}

window.comparePage = {
  openBytes,
  renderCurrent,
  goToPage,
  setZoom,
  state,
};
