// Continuous-scroll viewer built on the Torcular worker.
//
// The worker owns the wasm document; this page owns layout, lazy page
// rendering, the DOM text layer, links, thumbnails, outline and search.
// Only the pages near the viewport keep a bitmap, display list and text layer
// (RENDER_WINDOW); thumbnails have their own bounded cache (THUMB_RETENTION).
// A released page gets a fresh placeholder canvas and is re-rendered on
// return.

import { buildTextLayer } from './text-layer.js';

const ZOOM_STEP = 1.25;
const MIN_ZOOM = 0.25;
const MAX_ZOOM = 6;
const BASE_DPI = 96;
const DPR = Math.max(1, window.devicePixelRatio || 1);
// Pages kept rendered around the viewport.  Each page holds a full-page
// OffscreenCanvas bitmap, a display list and a DOM text layer, so the working
// set must not grow with the document.  Outline data is small and stored once;
// thumbnails have their own bounded cache below.
const RENDER_WINDOW = 10;
const THUMB_RETENTION = 64;

const statusEl = document.getElementById('status');
const pagesEl = document.getElementById('pages');
const scroller = document.getElementById('scroller');
const thumbsEl = document.getElementById('thumbs');
const outlineEl = document.getElementById('outline');
const resultsEl = document.getElementById('results');
const searchEl = document.getElementById('search');
const zoomEl = document.getElementById('zoom');
const fieldsHeadingEl = document.getElementById('fields-heading');
const fieldListEl = document.getElementById('field-list');
const submitBtn = document.getElementById('submit-form');
const signaturesHeadingEl = document.getElementById('signatures-heading');
const signatureListEl = document.getElementById('signature-list');

const state = {
  worker: null,
  docId: 0,
  pages: 0,
  zoom: 1,
  dpi: BASE_DPI,
  sizes: [],
  rendered: new Set(),
  pending: new Set(),
  visiblePages: new Set(),
  drawnThumbs: [],
  printing: false,
  trimScheduled: false,
  statsResolve: null,
  pageEls: [],
  thumbEls: [],
  labels: [],
  renderGeneration: 0,
  waiters: new Map(),
  formFields: [],
  signatures: [],
  assignments: new Map(),
  focusedField: null,
  rotation: 0,
  source: null,
  restarts: 0,
  watchdog: null,
  watchdogMs: Math.max(1, Number(new URLSearchParams(location.search).get('watchdog')) || 20000),
  // `webgpu` / `auto` ask for the GPU path (WebGPU, then WebGL2, then
  // Canvas2D); the worker reports what it actually used.
  renderer: (() => {
    const value = new URLSearchParams(location.search).get('renderer');
    return value === 'webgl' || value === 'canvas2d' ? value : 'auto';
  })(),
};

function setStatus(text) {
  statusEl.textContent = text;
}

function post(message) {
  state.worker.postMessage(message);
}

function startWorker() {
  const worker = new Worker('worker.js', { type: 'module' });
  worker.onerror = (event) => {
    setStatus(`worker error: ${event.message || event.type}`);
  };
  worker.onmessage = (event) => handleMessage(event.data);
  state.worker = worker;
}

function fmtMB(value) {
  return `${(value / 1048576).toFixed(1)} MB`;
}

function handleMessage(message) {
  if (message.id !== undefined && message.id !== state.docId) return;
  if (message.type !== 'error' && message.type !== 'ready') {
    armWatchdog();
  }
  switch (message.type) {
    case 'read':
      setStatus(
        message.total > 0
          ? `reading ${fmtMB(message.loaded)} / ${fmtMB(message.total)}`
          : `reading ${fmtMB(message.loaded)}`,
      );
      break;
    case 'ready':
      onReady(message);
      break;
    case 'sizes':
      if (message.fit) {
        // Fit-to-width before the first render: the available scroller width
        // is known, the page point sizes are not.
        const widest = Math.max(...message.sizes.map((size) => size[0]), 1);
        const available = Math.max(240, scroller.clientWidth - 48);
        const fit = available / (widest * (96 / 72));
        state.zoom = Math.min(1.5, Math.max(MIN_ZOOM, fit));
        state.dpi = BASE_DPI * state.zoom * DPR;
        zoomEl.textContent = `${Math.round(state.zoom * 100)}%`;
        post({ type: 'sizes', id: state.docId, dpi: state.dpi });
      } else if (message.dpi === state.dpi) {
        state.sizes = message.sizes;
        buildPages();
      }
      break;
    case 'progress':
      setStatus(`rendering page (${message.done}/${message.total})`);
      break;
    case 'done':
      if (message.renderer) {
        document.documentElement.dataset.renderer = message.renderer;
      }
      onPageDone(message);
      break;
    case 'text':
      onPageText(message);
      break;
    case 'links':
      onPageLinks(message);
      break;
    case 'thumbnail':
      onThumbnail(message);
      break;
    case 'form-fields':
      state.formFields = message.fields || [];
      attachForms();
      renderFieldList();
      break;
    case 'signatures':
      state.signatures = message.signatures || [];
      renderSignatures();
      break;
    case 'saved':
      downloadBytes(message.bytes);
      state.assignments.clear();
      renderFieldList();
      setStatus('saved');
      break;
    case 'search':
      renderSearchResults(message.hits);
      setStatus(`${message.hits.length} hit(s) for ${JSON.stringify(message.query)}`);
      break;
    case 'cancelled': {
      // The worker stopped a render the viewer no longer needs (it scrolled
      // out of the window).  The page stays unrendered and is re-requested on
      // return.
      state.pending.delete(message.page);
      const entry = state.pageEls[message.page - 1];
      if (entry) {
        entry.rendered = false;
        entry.pageEl.classList.add('loading');
        entry.textLayer.replaceChildren();
        entry.linkLayer.replaceChildren();
        for (const hit of entry.pageEl.querySelectorAll('.search-hit')) hit.remove();
      }
      break;
    }
    case 'stats':
      state.statsResolve?.({
        ...message,
        renderedPages: document.querySelectorAll('.page[data-rendered]').length,
        thumbnailCanvases: document.querySelectorAll('.thumb[data-drawn]').length,
        textSpans: document.querySelectorAll('.page .text-layer span').length,
        pendingPages: [...state.pending],
        visiblePages: [...state.visiblePages],
      });
      state.statsResolve = null;
      break;
    case 'error':
      setStatus(`error: ${message.message}`);
      break;
  }
}

function onReady(message) {
  if (hostFonts.length > 0) {
    post({ type: 'fonts', id: message.id, fonts: hostFonts });
  }
  state.pages = message.pages;
  state.labels = message.labels || [];
  state.sizes = [];
  state.zoom = 1;
  state.dpi = BASE_DPI;
  zoomEl.textContent = '100%';
  state.rendered.clear();
  state.pending.clear();
  state.visiblePages.clear();
  state.drawnThumbs = [];
  state.waiters.clear();
  state.formFields = [];
  state.signatures = message.signatures || [];
  state.assignments.clear();
  state.rotation = 0;
  pagesEl.replaceChildren();
  thumbsEl.replaceChildren();
  state.pageEls = [];
  state.thumbEls = [];
  renderOutline(message.outline || []);
  renderSignatures();
  const title = message.metadata?.title;
  document.title = title ? `${title} — Torcular` : 'Torcular viewer';
  if (typeof message.pages === 'number' && message.pages > 0) {
    post({ type: 'sizes', id: state.docId, dpi: 72, fit: true });
    post({ type: 'form-fields', id: state.docId });
    if (message.signatures === undefined) {
      post({ type: 'signatures', id: state.docId });
    }
  }
  const total = message.pages;
  setStatus(total ? `${total} page(s) — ${title || 'untitled'}` : 'empty document');
}

function pageLabel(page) {
  return state.labels.find((entry) => entry.page === page)?.label || String(page);
}

function buildPages() {
  // A zoom/rotate rebuild creates fresh page canvases; drop the old bitmaps
  // and caches instead of keeping a second window alive.
  const stale = [];
  for (let page = 1; page <= state.pageEls.length; page += 1) {
    if (state.pageEls[page - 1].rendered) stale.push(page);
  }
  if (stale.length) {
    post({ type: 'release', id: state.docId, pages: stale });
  }
  state.renderGeneration += 1;
  state.rendered.clear();
  state.pending.clear();
  state.visiblePages.clear();
  state.drawnThumbs = [];
  state.waiters.clear();
  pagesEl.replaceChildren();
  thumbsEl.replaceChildren();
  state.pageEls = [];
  state.thumbEls = [];
  const generation = state.renderGeneration;
  const pageObserver = new IntersectionObserver(
    (entries) => {
      for (const entry of entries) {
        const page = Number(entry.target.dataset.page);
        if (entry.isIntersecting) {
          state.visiblePages.add(page);
          ensureRendered(page, generation);
        } else {
          state.visiblePages.delete(page);
        }
      }
      scheduleTrim();
    },
    { root: scroller, rootMargin: '300px 0px' },
  );
  const thumbObserver = new IntersectionObserver(
    (entries) => {
      for (const entry of entries) {
        if (entry.isIntersecting) {
          // Keep observing: an evicted thumbnail is requested again when the
          // user scrolls back to it.
          requestThumbnail(Number(entry.target.dataset.page));
        }
      }
    },
    // The aside scrolls, not the grid: rooting at `thumbsEl` would make every
    // thumbnail "intersect" its own full-height box and force a fetch of every
    // page at open time (which defeats lazy ranged loading).
    { root: thumbsEl.closest('aside') ?? scroller, rootMargin: '200px' },
  );

  for (let page = 1; page <= state.pages; page += 1) {
    const [width, height] = state.sizes[page - 1] || [1, 1];
    const cssWidth = width / DPR;
    const cssHeight = height / DPR;
    const quarter = state.rotation === 90 || state.rotation === 270;
    const pageEl = document.createElement('div');
    pageEl.className = 'page loading';
    pageEl.dataset.page = String(page);
    pageEl.dataset.label = `page ${page}`;
    pageEl.setAttribute('role', 'document');
    pageEl.setAttribute('aria-label', `page ${page} of ${state.pages}`);
    pageEl.style.width = `${quarter ? cssHeight : cssWidth}px`;
    pageEl.style.height = `${quarter ? cssWidth : cssHeight}px`;

    const inner = document.createElement('div');
    inner.className = 'page-inner';
    inner.style.width = `${cssWidth}px`;
    inner.style.height = `${cssHeight}px`;
    inner.style.transform = {
      0: 'none',
      90: `translateX(${cssHeight}px) rotate(90deg)`,
      180: `translate(${cssWidth}px, ${cssHeight}px) rotate(180deg)`,
      270: `translateY(${cssWidth}px) rotate(270deg)`,
    }[state.rotation];
    pageEl.appendChild(inner);

    const canvas = document.createElement('canvas');
    // Do not allocate a full-page backing store for every page at open time:
    // a 1000-page document would reserve gigabytes before the first paint.
    // The CSS box carries the final size (so layout and scroll height are
    // correct); the worker sizes the bitmap when it actually renders the page.
    canvas.width = 1;
    canvas.height = 1;
    canvas.style.width = `${cssWidth}px`;
    canvas.style.height = `${cssHeight}px`;
    canvas.setAttribute('aria-hidden', 'true');
    inner.appendChild(canvas);

    const textLayer = document.createElement('div');
    textLayer.className = 'text-layer';
    inner.appendChild(textLayer);

    const linkLayer = document.createElement('div');
    linkLayer.className = 'link-layer';
    inner.appendChild(linkLayer);

    const formLayer = document.createElement('div');
    formLayer.className = 'form-layer';
    inner.appendChild(formLayer);

    pagesEl.appendChild(pageEl);
    state.pageEls.push({ pageEl, inner, canvas, textLayer, linkLayer, formLayer, rendered: false });
    pageObserver.observe(pageEl);

    const thumb = document.createElement('div');
    thumb.className = 'thumb';
    thumb.dataset.page = String(page);
    thumb.setAttribute('role', 'button');
    thumb.setAttribute('tabindex', '0');
    thumb.setAttribute('aria-label', `go to page ${page}`);
    thumb.addEventListener('keydown', (event) => {
      if (event.key === 'Enter' || event.key === ' ') {
        event.preventDefault();
        scrollToPage(page);
      }
    });
    const thumbCanvas = document.createElement('canvas');
    const label = document.createElement('span');
    label.textContent = pageLabel(page);
    thumb.append(thumbCanvas, label);
    thumb.addEventListener('click', () => scrollToPage(page));
    thumbsEl.appendChild(thumb);
    state.thumbEls.push({ thumb, canvas: thumbCanvas, drawn: false });
    thumbObserver.observe(thumb);
  }
  state.pageObservers = { pageObserver, thumbObserver };
  attachForms();
  setStatus(`${state.pages} page(s) at ${Math.round(state.zoom * 100)}%`);
}

function scrollToPage(page) {
  const entry = state.pageEls[page - 1];
  if (!entry) return;
  entry.pageEl.scrollIntoView({ block: 'start', behavior: 'smooth' });
  highlightPage(page);
}

let activeThumb = null;
function highlightPage(page) {
  activeThumb?.classList.remove('active');
  activeThumb = state.thumbEls[page - 1]?.thumb ?? null;
  activeThumb?.classList.add('active');
}

/// Fraction of the page currently inside the scroll viewport, so a heavy page
/// begins rasterising at the visible slice instead of always at its top.
/// Rotation by 90/270 maps the page onto the perpendicular axis and is left
/// without a hint; 180 flips the page coordinates.
function visiblePageSlice(entry) {
  if (state.rotation !== 0 && state.rotation !== 180) return null;
  const scrollerRect = scroller.getBoundingClientRect();
  const pageRect = entry.pageEl.getBoundingClientRect();
  if (pageRect.height <= 0) return null;
  const top = Math.max(0, scrollerRect.top - pageRect.top);
  const bottom = Math.min(pageRect.height, scrollerRect.bottom - pageRect.top);
  if (bottom <= top) return null;
  let start = top / pageRect.height;
  let end = bottom / pageRect.height;
  if (state.rotation === 180) {
    const flippedStart = 1 - end;
    const flippedEnd = 1 - start;
    start = flippedStart;
    end = flippedEnd;
  }
  return { top: start, bottom: end };
}

function ensureRendered(page, generation) {
  if (generation !== state.renderGeneration) return;
  const entry = state.pageEls[page - 1];
  if (!entry || entry.rendered || state.pending.has(page)) return;
  state.pending.add(page);
  entry.pageEl.classList.add('loading');
  let canvas = null;
  try {
    canvas = entry.canvas.transferControlToOffscreen();
  } catch {
    // Already transferred (for example after a cache hit); the worker keeps
    // the previous canvas for this page.
    canvas = null;
  }
  const render = {
    type: 'render',
    id: state.docId,
    page,
    dpi: state.dpi,
    renderer: state.renderer,
  };
  const viewport = visiblePageSlice(entry);
  if (viewport) render.viewport = viewport;
  if (canvas) {
    // An OffscreenCanvas is only cloneable through the transfer list.
    render.canvas = canvas;
    state.worker.postMessage(render, [canvas]);
  } else {
    state.worker.postMessage(render);
  }
  post({ type: 'text', id: state.docId, page });
  post({ type: 'links', id: state.docId, page });
  armWatchdog();
}

function onPageDone(message) {
  // A cancelled or superseded render may finish after its page was dropped
  // from the queue; ignore it instead of resurrecting the page.
  if (!state.pending.has(message.page)) return;
  state.pending.delete(message.page);
  armWatchdog();
  const waiters = state.waiters.get(message.page);
  if (waiters) {
    state.waiters.delete(message.page);
    for (const resolve of waiters) resolve();
  }
  const entry = state.pageEls[message.page - 1];
  if (!entry) return;
  entry.rendered = true;
  state.rendered.add(message.page);
  entry.pageEl.dataset.rendered = '1';
  entry.pageEl.classList.remove('loading');
  setStatus(`page ${message.page} of ${state.pages} — ${Math.round(state.zoom * 100)}%`);
  scheduleTrim();
}

function scheduleTrim() {
  if (state.trimScheduled) return;
  state.trimScheduled = true;
  requestAnimationFrame(() => {
    state.trimScheduled = false;
    trimPageWindow();
  });
}

function cancelPendingPage(page) {
  if (!state.pending.has(page)) return false;
  state.pending.delete(page);
  const entry = state.pageEls[page - 1];
  if (entry) {
    entry.pageEl.classList.add('loading');
    entry.textLayer.replaceChildren();
    entry.linkLayer.replaceChildren();
    for (const hit of entry.pageEl.querySelectorAll('.search-hit')) hit.remove();
  }
  return true;
}

function releasePage(page) {
  const entry = state.pageEls[page - 1];
  if (!entry || !entry.rendered) return false;
  entry.rendered = false;
  entry.pageEl.classList.add('loading');
  delete entry.pageEl.dataset.rendered;
  // The text layer and link layer are per-page DOM; dropping them keeps the
  // working set bounded together with the bitmap.
  entry.textLayer.replaceChildren();
  entry.linkLayer.replaceChildren();
  for (const hit of entry.pageEl.querySelectorAll('.search-hit')) hit.remove();
  // Replace the transferred canvas with an empty placeholder: the worker
  // drops the OffscreenCanvas, and re-rendering transfers this fresh element.
  // A zero-sized bitmap here costs nothing; the worker sizes it when drawing.
  const canvas = document.createElement('canvas');
  canvas.width = 0;
  canvas.height = 0;
  canvas.style.cssText = entry.canvas.style.cssText;
  canvas.setAttribute('aria-hidden', 'true');
  entry.canvas.replaceWith(canvas);
  entry.canvas = canvas;
  state.rendered.delete(page);
  return true;
}

/// Keeps at most RENDER_WINDOW pages rendered around the viewport.  Visible
/// and in-flight pages are never released; everything else drops its bitmap
/// (in the worker), display list and text layer.
function trimPageWindow() {
  if (state.printing) return;
  const keep = new Set(state.visiblePages);
  if (keep.size === 0) return;
  let lo = Number.POSITIVE_INFINITY;
  let hi = 0;
  for (const page of keep) {
    lo = Math.min(lo, page);
    hi = Math.max(hi, page);
  }
  while (keep.size < RENDER_WINDOW) {
    let grown = false;
    if (lo > 1 && keep.size < RENDER_WINDOW) {
      keep.add((lo -= 1));
      grown = true;
    }
    if (hi < state.pages && keep.size < RENDER_WINDOW) {
      keep.add((hi += 1));
      grown = true;
    }
    if (!grown) break;
  }
  // A page whose render is still queued but scrolled far away is not needed
  // any more: cancelling it frees the worker before it starts (or between
  // tiles) and keeps rapid jumps from building a long queue.
  const cancelled = [];
  for (const page of [...state.pending]) {
    if (!keep.has(page) && cancelPendingPage(page)) cancelled.push(page);
  }
  if (cancelled.length) {
    post({ type: 'cancel', id: state.docId, pages: cancelled });
  }
  const released = [];
  for (let page = 1; page <= state.pages; page += 1) {
    const entry = state.pageEls[page - 1];
    if (entry?.rendered && !keep.has(page) && releasePage(page)) {
      released.push(page);
    }
  }
  if (released.length) {
    post({ type: 'release', id: state.docId, pages: released });
  }
}

function trimThumbnails() {
  if (state.drawnThumbs.length <= THUMB_RETENTION) return;
  const aside = thumbsEl.closest('aside');
  const view = aside?.getBoundingClientRect();
  for (
    let index = 0;
    index < state.drawnThumbs.length && state.drawnThumbs.length > THUMB_RETENTION;

  ) {
    const page = state.drawnThumbs[index];
    const entry = state.thumbEls[page - 1];
    const rect = entry?.thumb.getBoundingClientRect();
    const visible = !view || (rect && rect.bottom > view.top && rect.top < view.bottom);
    if (!entry || visible) {
      index += 1;
      continue;
    }
    state.drawnThumbs.splice(index, 1);
    entry.canvas.width = 0;
    entry.canvas.height = 0;
    entry.drawn = false;
    entry.requested = false;
    delete entry.thumb.dataset.drawn;
  }
}

function onPageText(message) {
  const entry = state.pageEls[message.page - 1];
  // A page that was released while this response was in flight must not
  // rebuild its text layer.
  if (!entry || (!entry.rendered && !state.pending.has(message.page))) return;
  entry.pointWidth = message.width;
  entry.pointHeight = message.height;
  buildTextLayer(entry.textLayer, entry.canvas, message.items, message.width, message.height);
}

function onPageLinks(message) {
  const entry = state.pageEls[message.page - 1];
  if (!entry || (!entry.rendered && !state.pending.has(message.page))) return;
  const pageWidth = entry.canvas.clientWidth || 1;
  const pageHeight = entry.canvas.clientHeight || 1;
  // Link rects are in display points; the page's point size comes from the
  // text response, but before it arrives the raster size is close enough.
  const pointWidth = message.pageWidth || entry.pointWidth || pageWidth;
  const pointHeight = message.pageHeight || entry.pointHeight || pageHeight;
  const sx = pageWidth / pointWidth;
  const sy = pageHeight / pointHeight;
  entry.linkLayer.replaceChildren();
  for (const link of message.links || []) {
    const anchor = document.createElement('a');
    anchor.style.left = `${link.left * sx}px`;
    anchor.style.top = `${link.top * sy}px`;
    anchor.style.width = `${link.width * sx}px`;
    anchor.style.height = `${link.height * sy}px`;
    const target = link.target || {};
    if (target.type === 'page') {
      anchor.addEventListener('click', (event) => {
        event.preventDefault();
        scrollToPage(target.page);
      });
    } else if (target.type === 'uri' || target.type === 'remote') {
      anchor.href = target.uri || target.file || '#';
      anchor.target = '_blank';
      anchor.rel = 'noopener noreferrer';
    } else {
      anchor.addEventListener('click', (event) => event.preventDefault());
    }
    entry.linkLayer.appendChild(anchor);
  }
}

function waitForPage(page, generation) {
  const entry = state.pageEls[page - 1];
  if (entry?.rendered) return Promise.resolve();
  return new Promise((resolve, reject) => {
    const waiters = state.waiters.get(page) || [];
    const timer = setTimeout(() => {
      const list = state.waiters.get(page) || [];
      state.waiters.set(page, list.filter((waiter) => waiter !== done));
      reject(new Error(`page ${page} did not render`));
    }, 30000);
    const done = () => {
      clearTimeout(timer);
      resolve();
    };
    waiters.push(done);
    state.waiters.set(page, waiters);
    ensureRendered(page, generation);
  });
}

async function renderAllPages() {
  const generation = state.renderGeneration;
  for (let page = 1; page <= state.pages; page += 1) {
    await waitForPage(page, generation);
    if ((page & 3) === 0 || page === state.pages) {
      setStatus(`preparing print: ${page}/${state.pages}`);
      await new Promise((resolve) => setTimeout(resolve, 0));
    }
  }
}

function requestThumbnail(page) {
  const entry = state.thumbEls[page - 1];
  if (!entry || entry.drawn || entry.requested) return;
  entry.requested = true;
  post({ type: 'thumbnail', id: state.docId, page, width: 120 });
}

function onThumbnail(message) {
  const entry = state.thumbEls[message.page - 1];
  if (!entry) return;
  entry.canvas.width = message.width;
  entry.canvas.height = message.height;
  const context = entry.canvas.getContext('2d');
  const pixels = new Uint8ClampedArray(message.data);
  context.putImageData(new ImageData(pixels, message.width, message.height), 0, 0);
  entry.drawn = true;
  entry.thumb.dataset.drawn = '1';
  state.drawnThumbs.push(message.page);
  trimThumbnails();
}

function attachForms() {
  if (!state.pageEls.length || !state.formFields.length) return;
  const scale = (96 / 72) * state.zoom;
  for (const entry of state.pageEls) {
    entry.formLayer.replaceChildren();
  }
  const place = (control, rect) => {
    control.style.left = `${rect.left * scale}px`;
    control.style.top = `${rect.top * scale}px`;
    control.style.width = `${Math.max(14, rect.width * scale)}px`;
    control.style.height = `${Math.max(14, rect.height * scale)}px`;
  };
  // Every control announces itself on focus and tracks the focused field so
  // the sidebar and screen readers know where the user is.
  const wire = (control, field) => {
    control.dataset.fieldName = field.name;
    control.setAttribute('aria-label', field.name);
    control.addEventListener('focus', () => {
      state.focusedField = field.name;
      setStatus(`field: ${field.name}${field.value ? ` — ${field.value}` : ''}`);
    });
    control.addEventListener('blur', () => {
      if (state.focusedField === field.name) state.focusedField = null;
    });
  };
  for (const field of state.formFields) {
    if (!field.page || field.displayRect === undefined || field.readOnly) continue;
    const entry = state.pageEls[field.page - 1];
    if (!entry) continue;
    const flags = Number(field.flags || 0);
    if (field.fieldType === 'button') {
      if (flags & (1 << 16)) continue; // push button
      const widgets = field.widgets || [];
      if (flags & (1 << 15)) {
        // Radio group: one control per widget, same HTML name.
        for (const widget of widgets) {
          if (!widget.displayRect) continue;
          const input = document.createElement('input');
          input.type = 'radio';
          input.name = `field-${field.name}`;
          input.checked =
            !!widget.currentState &&
            widget.currentState !== 'Off' &&
            widget.currentState === widget.onState;
          wire(input, field);
          input.addEventListener('change', () => {
            if (input.checked) {
              state.assignments.set(field.name, widget.onState || 'On');
              markFieldFilled(field.name);
            }
          });
          place(input, widget.displayRect);
          entry.formLayer.appendChild(input);
        }
      } else {
        const widget = widgets[0];
        if (!widget?.displayRect) continue;
        const input = document.createElement('input');
        input.type = 'checkbox';
        input.checked = !!widget.currentState && widget.currentState !== 'Off';
        wire(input, field);
        input.addEventListener('change', () => {
          state.assignments.set(field.name, input.checked ? widget.onState || 'On' : 'Off');
          markFieldFilled(field.name);
        });
        place(input, widget.displayRect);
        entry.formLayer.appendChild(input);
      }
      continue;
    }
    if (field.fieldType !== 'text' && field.fieldType !== 'choice') continue;
    const rect = field.displayRect;
    let control;
    if (field.fieldType === 'choice') {
      control = document.createElement('select');
      const options = field.optionLabels?.length ? field.optionLabels : field.options || [];
      const exports = field.options || [];
      options.forEach((label, index) => {
        const option = document.createElement('option');
        option.textContent = label;
        option.value = exports[index] ?? label;
        control.appendChild(option);
      });
      const selected = field.selectedIndices?.[0];
      if (selected !== undefined) {
        control.selectedIndex = selected;
      } else if (field.value) {
        const index = exports.indexOf(field.value);
        if (index >= 0) control.selectedIndex = index;
      }
      wire(control, field);
      control.addEventListener('change', () => {
        state.assignments.set(field.name, control.value);
        markFieldFilled(field.name);
      });
    } else if (Number(field.flags || 0) & (1 << 12)) {
      control = document.createElement('textarea');
      control.value = field.value ?? '';
      wire(control, field);
      control.addEventListener('input', () => {
        state.assignments.set(field.name, control.value);
      });
    } else {
      control = document.createElement('input');
      control.type = 'text';
      control.value = field.value ?? '';
      if (field.maxLen) control.maxLength = field.maxLen;
      wire(control, field);
      control.addEventListener('input', () => {
        state.assignments.set(field.name, control.value);
      });
      control.addEventListener('change', () => markFieldFilled(field.name));
    }
    place(control, rect);
    entry.formLayer.appendChild(control);
  }
}

/// Renders the sidebar field list: one link per fillable field.  Clicking
/// scrolls to the page and focuses the control.  Filled fields show a green
/// tint.  Re-run after form fields arrive and after a save.
function markFieldFilled(name) {
  const link = fieldListEl.querySelector(`[data-field-name="${CSS.escape(name)}"]`);
  if (link) link.classList.add('filled');
}

function renderFieldList() {
  const fillable = state.formFields.filter(
    (field) => !field.readOnly && field.page && field.displayRect !== undefined,
  );
  fieldsHeadingEl.hidden = fillable.length === 0;
  fieldListEl.replaceChildren();
  for (const field of fillable) {
    const link = document.createElement('a');
    link.setAttribute('role', 'listitem');
    link.textContent = field.name;
    link.dataset.fieldName = field.name;
    if (state.assignments.has(field.name)) link.classList.add('filled');
    link.addEventListener('click', () => {
      const entry = state.pageEls[field.page - 1];
      if (entry) entry.pageEl.scrollIntoView({ block: 'start' });
      const control = entry?.formLayer.querySelector(
        `[data-field-name="${CSS.escape(field.name)}"]`,
      );
      if (control) {
        control.focus();
      } else {
        setStatus(`field ${field.name} on page ${field.page} (not visible)`);
      }
    });
    fieldListEl.appendChild(link);
  }
  if (submitBtn) {
    submitBtn.hidden = fillable.length === 0;
  }
}

// The sidebar's submit button: posts the AcroForm /SubmitForm action
// (document-level, no field name).
if (submitBtn) {
  submitBtn.addEventListener('click', () => submitForm(null));
}

/// Requests the submit payload from the worker and performs the POST.
/// The response (usually an FDF or HTML acknowledgement) is surfaced as a
/// download because a worker cannot drive navigation.
async function submitForm(fieldName) {
  const id = state.docId;
  const reply = await new Promise((resolve, reject) => {
    const handler = (event) => {
      const message = event.data;
      if (message.type === 'submit-form' && message.id === id) {
        state.worker.removeEventListener('message', handler);
        resolve(message);
      } else if (message.type === 'error' && message.id === id) {
        state.worker.removeEventListener('message', handler);
        reject(new Error(message.message));
      }
    };
    state.worker.addEventListener('message', handler);
    post({ type: 'submit-form', id, fieldName: fieldName ?? null });
  });
  const body = reply.body; // already a Uint8Array transferred from the worker
  try {
    const response = await fetch(reply.url, {
      method: 'POST',
      headers: { 'Content-Type': reply.contentType },
      body,
    });
    setStatus(`submit → ${reply.url}: HTTP ${response.status}`);
    const blob = new Blob([await response.arrayBuffer()], {
      type: response.headers.get('Content-Type') || 'application/octet-stream',
    });
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement('a');
    anchor.href = url;
    anchor.download = 'submit-response';
    document.body.appendChild(anchor);
    anchor.click();
    anchor.remove();
    setTimeout(() => URL.revokeObjectURL(url), 10000);
  } catch (error) {
    // No HTTP server to talk to (file:// or cross-origin without CORS):
    // surface the payload as a download so the submission isn't lost.
    setStatus(`submit → ${reply.url} failed (${error.message}); saved payload`);
    const blob = new Blob([body], { type: reply.contentType });
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement('a');
    anchor.href = url;
    anchor.download = 'form-submit.fdf';
    document.body.appendChild(anchor);
    anchor.click();
    anchor.remove();
    setTimeout(() => URL.revokeObjectURL(url), 10000);
  }
}

function downloadBytes(bytes) {
  const data = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  const blob = new Blob([data], { type: 'application/pdf' });
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement('a');
  anchor.href = url;
  anchor.download = (document.title.replace(/ — Torcular$/, '') || 'document') + '-filled.pdf';
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10000);
}

function renderSignatures() {
  const signatures = state.signatures || [];
  signaturesHeadingEl.hidden = signatures.length === 0;
  signatureListEl.replaceChildren();
  for (const signature of signatures) {
    const row = document.createElement('div');
    row.className = 'signature';
    row.setAttribute('role', 'listitem');
    let status = 'unsigned';
    let label = 'unsigned';
    if (signature.signed) {
      if (signature.status === 'verified') {
        status = 'verified';
        label = signature.trusted
          ? 'signature valid · certificate trusted'
          : 'signature valid · certificate untrusted';
      } else if (signature.status === 'unsupported') {
        status = 'unsupported';
        label = 'unsupported';
      } else {
        status = 'failed';
        label = 'invalid signature';
      }
    }
    row.dataset.status = status;
    const name = document.createElement('strong');
    name.textContent = signature.name || 'Signature';
    row.appendChild(name);
    const details = [
      label,
      signature.signerSubject,
      signature.signerName,
      signature.reason,
      signature.signingTime,
      signature.subFilter,
      signature.coversDocument ? 'covers whole document' : 'partial / malformed range',
    ].filter(Boolean);
    for (const text of details) {
      const detail = document.createElement('div');
      detail.className = 'sig-detail';
      detail.textContent = text;
      row.appendChild(detail);
    }
    if (signature.error) {
      const error = document.createElement('div');
      error.className = 'sig-detail';
      error.textContent = signature.error;
      row.appendChild(error);
    }
    signatureListEl.appendChild(row);
  }
}

function renderOutline(items) {
  outlineEl.replaceChildren();
  if (!items || items.length === 0) {
    outlineEl.textContent = '';
    return;
  }
  const build = (nodes) => {
    const list = document.createElement('ul');
    for (const node of nodes) {
      const item = document.createElement('li');
      const link = document.createElement('a');
      link.textContent = node.title || '(untitled)';
      if (node.page) {
        link.addEventListener('click', () => scrollToPage(node.page));
      } else {
        link.style.color = '#66707c';
      }
      item.appendChild(link);
      if (node.children?.length) {
        item.appendChild(build(node.children));
      }
      list.appendChild(item);
    }
    return list;
  };
  outlineEl.appendChild(build(items));
}

function renderSearchResults(hits) {
  resultsEl.replaceChildren();
  for (const hit of hits.slice(0, 100)) {
    const link = document.createElement('a');
    const page = document.createElement('span');
    page.className = 'page';
    page.textContent = pageLabel(hit.page);
    link.append(page, document.createTextNode(hit.text.trim().slice(0, 90)));
    link.addEventListener('click', () => {
      scrollToPage(hit.page);
      showSearchHit(hit);
    });
    resultsEl.appendChild(link);
  }
}

function showSearchHit(hit) {
  const entry = state.pageEls[hit.page - 1];
  if (!entry) return;
  const sx = entry.canvas.clientWidth / (entry.pointWidth || entry.canvas.clientWidth || 1);
  const sy = entry.canvas.clientHeight / (entry.pointHeight || entry.canvas.clientHeight || 1);
  const box = document.createElement('div');
  box.className = 'search-hit';
  box.style.left = `${hit.left * sx}px`;
  box.style.top = `${hit.top * sy}px`;
  box.style.width = `${hit.width * sx}px`;
  box.style.height = `${hit.height * sy}px`;
  entry.pageEl.appendChild(box);
  setTimeout(() => box.remove(), 2500);
}

function setZoom(zoom) {
  state.zoom = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, zoom));
  state.dpi = BASE_DPI * state.zoom * DPR;
  zoomEl.textContent = `${Math.round(state.zoom * 100)}%`;
  post({ type: 'sizes', id: state.docId, dpi: state.dpi });
}

function clearWatchdog() {
  if (state.watchdog) {
    clearTimeout(state.watchdog);
    state.watchdog = null;
  }
}

function armWatchdog() {
  clearWatchdog();
  if (state.pending.size === 0) return;
  state.watchdog = setTimeout(onWatchdog, state.watchdogMs);
}

function reopenSource() {
  const source = state.source;
  if (!source) {
    setStatus('render stalled and no source to reopen');
    return;
  }
  if (source.kind === 'file') {
    openFile(source.file, { reset: false });
  } else {
    openUrl(source.url, { reset: false });
  }
}

function onWatchdog() {
  state.watchdog = null;
  if (state.pending.size === 0) return;
  if (state.restarts >= 2) {
    setStatus('render stalled; giving up after two worker restarts');
    return;
  }
  state.restarts += 1;
  document.body.dataset.restarts = String(state.restarts);
  setStatus(`render stalled; restarting worker (${state.restarts}/2)`);
  try {
    state.worker.terminate();
  } catch {
    // already gone
  }
  startWorker();
  reopenSource();
}

function closeCurrentDocument() {
  if (state.docId) {
    post({ type: 'close', id: state.docId });
  }
  state.visiblePages.clear();
  state.drawnThumbs = [];
  state.printing = false;
}

let trustStorePem = '';

async function loadTrustStore() {
  const url = new URLSearchParams(location.search).get('trust-store');
  if (!url) return;
  try {
    const response = await fetch(url);
    if (!response.ok) {
      console.warn('trust store ' + url + ': HTTP ' + response.status);
      return;
    }
    trustStorePem = await response.text();
  } catch (error) {
    console.warn('trust store ' + url + ':', error);
  }
}

loadTrustStore();

let hostFonts = [];

async function loadHostFonts() {
  const params = new URLSearchParams(location.search);
  for (const spec of params.getAll('font')) {
    const separator = spec.indexOf('|');
    if (separator <= 0) {
      console.warn('font parameter must be Family|URL:', spec);
      continue;
    }
    const family = spec.slice(0, separator);
    const url = spec.slice(separator + 1);
    try {
      const response = await fetch(url);
      if (!response.ok) {
        console.warn('font ' + family + ': HTTP ' + response.status);
        continue;
      }
      hostFonts.push({ family, data: await response.arrayBuffer() });
    } catch (error) {
      console.warn('font ' + family + ':', error);
    }
  }
}

loadHostFonts();

function trustFingerprints() {
  const values = new URLSearchParams(location.search).getAll('trust-sha256');
  return values.flatMap((value) => value.split(',')).map((value) => value.trim()).filter(Boolean);
}

function openFile(file, { reset = true } = {}) {
  closeCurrentDocument();
  state.docId += 1;
  state.source = { kind: 'file', file };
  if (reset) state.restarts = 0;
  state.rendered.clear();
  clearWatchdog();
  setStatus(`opening ${file.name}...`);
  // Prefer true random access; the worker falls back to uploading the whole
  // file if the bytes are encrypted or the xref cannot be read in ranges.
  post({
    type: 'open-file',
    id: state.docId,
    file,
    lazy: true,
    ranged: true,
    trust: trustFingerprints(),
    trustPem: trustStorePem,
  });
}

function openUrl(url, { reset = true } = {}) {
  closeCurrentDocument();
  state.docId += 1;
  state.source = { kind: 'url', url };
  if (reset) state.restarts = 0;
  state.rendered.clear();
  clearWatchdog();
  setStatus(`opening ${url}...`);
  post({
    type: 'open-url',
    id: state.docId,
    url,
    lazy: true,
    ranged: true,
    trust: trustFingerprints(),
    trustPem: trustStorePem,
  });
}

document.getElementById('file').addEventListener('change', (event) => {
  const file = event.target.files[0];
  if (file) openFile(file);
});

document.getElementById('zoom-in').addEventListener('click', () => setZoom(state.zoom * ZOOM_STEP));
document.getElementById('zoom-out').addEventListener('click', () => setZoom(state.zoom / ZOOM_STEP));
document.getElementById('rotate').addEventListener('click', () => {
  if (!state.pages || !state.sizes.length) return;
  state.rotation = (state.rotation + 90) % 360;
  buildPages();
});

document.getElementById('save').addEventListener('click', () => {
  if (state.assignments.size === 0) {
    setStatus('no changed form fields');
    return;
  }
  const assignments = [];
  for (const [name, value] of state.assignments) {
    if (value !== '') assignments.push({ name, value });
  }
  if (assignments.length === 0) {
    setStatus('no changed form fields to save');
    return;
  }
  setStatus('saving...');
  post({ type: 'save', id: state.docId, assignments, flatten: false, incremental: false });
});

document.getElementById('print').addEventListener('click', async () => {
  if (!state.pages) return;
  try {
    // Print needs every page rendered at once; the normal page window is
    // restored afterwards.
    state.printing = true;
    await renderAllPages();
    setStatus('printing...');
    window.print();
    setStatus(`${state.pages} page(s) at ${Math.round(state.zoom * 100)}%`);
  } catch (error) {
    setStatus(`print failed: ${error}`);
  } finally {
    state.printing = false;
    scheduleTrim();
  }
});

scroller.addEventListener('scroll', scheduleTrim, { passive: true });

searchEl.addEventListener('keydown', (event) => {
  if (event.key !== 'Enter') return;
  const query = searchEl.value.trim();
  if (!query || !state.pages) return;
  resultsEl.textContent = 'searching...';
  post({ type: 'search', id: state.docId, query });
});

window.addEventListener('error', (event) => {
  setStatus(`viewer error: ${event.message}`);
});
window.addEventListener('unhandledrejection', (event) => {
  setStatus(`viewer rejection: ${event.reason}`);
});
// Diagnostics for memory checks: resolves with worker cache/memory numbers
// plus the viewer's rendered-page and thumbnail counts.
window.torcularStats = () =>
  new Promise((resolve) => {
    if (!state.pages) {
      resolve(null);
      return;
    }
    state.statsResolve = resolve;
    post({ type: 'stats', id: state.docId });
    setTimeout(() => {
      if (state.statsResolve === resolve) {
        state.statsResolve = null;
        resolve(null);
      }
    }, 5000);
  });

const autoFile = new URLSearchParams(location.search).get('file');
startWorker();
if (autoFile) {
  openUrl(autoFile);
} else {
  setStatus('choose a PDF');
}
