// Continuous-scroll viewer built on the Torcular worker.
//
// The worker owns the wasm document; this page owns layout, lazy page
// rendering, the DOM text layer, links, thumbnails, outline and search.
// Page bitmaps stay cached until the document is closed by default.  A host
// can switch to the bounded viewport window through `window.torcularViewer`;
// thumbnails keep their own bounded cache (THUMB_RETENTION).

import { buildTextLayer } from './text-layer.js';
import { createCacheProvider } from './cache-provider.js';
import {
  createPageJumpScheduler,
  createPsPagePipeline,
  getCachedPageContent,
  getCachedPageSnapshot,
  pageContentCacheKey,
  pageSnapshotCacheKey,
  putCachedPageContent,
  putCachedPageSnapshot,
} from './ps-page-cache.js';
import { createPsPageFallback, runPageFallback } from './ps-page-fallback.js';

const ZOOM_STEP = 1.25;
const MIN_ZOOM = 0.25;
const MAX_ZOOM = 6;
const BASE_DPI = 96;
const DPR = Math.max(1, window.devicePixelRatio || 1);
// Pages rendered ahead of the viewport.  Visible pages use priority 2, this
// prefetch window priority 5, so a jump to a distant page is not delayed by
// speculative work.  Page bitmaps persist by default (see cachePolicy); the
// bounded window mode uses RENDER_WINDOW around the visible pages.
const RENDER_WINDOW = 10;
const PREFETCH_PAGES = 4;
const THUMB_RETENTION = 64;

const statusEl = document.getElementById('status');
const pagesEl = document.getElementById('pages');
const scroller = document.getElementById('scroller');
const thumbsEl = document.getElementById('thumbs');
const outlineEl = document.getElementById('outline');
const resultsEl = document.getElementById('results');
const searchEl = document.getElementById('search');
const zoomInput = document.getElementById('zoom-input');
const pageInput = document.getElementById('page-input');
const pageTotalEl = document.getElementById('page-total');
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
  geometries: [],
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
  currentPage: 1,
  rotations: new Map(),
  cachePolicy: { mode: 'persistent' },
  sourceKey: '',
  cacheProvider: createCacheProvider(),
  // 'worker' is the tile rasteriser; 'ps' runs a PSPC page on a main-thread
  // TorcularPsVm and paints the host command stream with Canvas2D.
  pageRenderMode: (() => {
    const params = new URLSearchParams(location.search);
    return params.get('ps') === '1' || params.get('render') === 'ps' ? 'ps' : 'worker';
  })(),
  psPath: null,
  psPathPromise: null,
  pageContentRequests: new Map(),
  thumbPreviewData: new Map(),
  thumbnailPrefetchScheduled: false,
  debug: {
    prefetchPages: PREFETCH_PAGES,
    renderDeadlineMs: 30000,
    thumbnailKv: true,
    traceRender: false,
    traceThumbnail: false,
  },
  counters: {
    renderRequested: 0,
    renderDone: 0,
    renderCancelled: 0,
    thumbnailRequested: 0,
    thumbnailCacheHits: 0,
    thumbnailCacheMisses: 0,
    thumbnailRendered: 0,
    pageCacheReleased: 0,
    previewShown: 0,
    previewLastMs: 0,
    psJumpCount: 0,
    psJumpCacheHits: 0,
    psJumpCacheMisses: 0,
    psJumpFetches: 0,
    psJumpCancelled: 0,
    psPrefetched: 0,
    psPrefetchCacheHits: 0,
    psPrefetchFailures: 0,
    psPrefetchCancelled: 0,
    psFetchLastMs: 0,
    psCacheLastMs: 0,
    psRestoreLastMs: 0,
    psRenderLastMs: 0,
    psTotalLastMs: 0,
  },
  renderGeneration: 0,
  lastJumpProfile: null,
  waiters: new Map(),
  formFields: [],
  signatures: [],
  assignments: new Map(),
  focusedField: null,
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

function setZoomDisplay() {
  zoomInput.value = String(Math.round(state.zoom * 100));
}

function updatePageDisplay() {
  const total = Math.max(1, state.pages);
  pageInput.max = String(total);
  pageTotalEl.textContent = String(state.pages);
  pageInput.value = String(Math.min(Math.max(1, state.currentPage), total));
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
        setZoomDisplay();
        post({ type: 'sizes', id: state.docId, dpi: state.dpi });
      } else if (message.dpi === state.dpi) {
        state.sizes = message.sizes;
        state.geometries = message.geometries || [];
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
      state.counters.renderCancelled += 1;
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
    case 'page-content': {
      const request = state.pageContentRequests.get(message.page);
      if (!request) break;
      state.pageContentRequests.delete(message.page);
      if (message.error) request.reject(new Error(message.error));
      else request.resolve({ bytes: message.bytes, geometry: message.geometry });
      break;
    }
    case 'error':
      // Keep the worker stack in the console for diagnostics; the status bar
      // only needs the concise message.
      console.error('worker error', message.message, message.stack || '');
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
  state.geometries = [];
  state.zoom = (
    (() => {
      const value = new URLSearchParams(location.search).get('zoom');
      const parsed = Number(value);
      return Number.isFinite(parsed) && parsed > 0 ? parsed : 1;
    })()
  );
  state.dpi = BASE_DPI * state.zoom * DPR;
  setZoomDisplay();
  state.currentPage = 1;
  state.rotations = new Map();
  state.thumbPreviewData = new Map();
  state.thumbnailPrefetchScheduled = false;
  updatePageDisplay();
  state.rendered.clear();
  state.pending.clear();
  state.visiblePages.clear();
  state.drawnThumbs = [];
  state.waiters.clear();
  state.formFields = [];
  state.signatures = message.signatures || [];
  state.assignments.clear();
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

function pageRotationTransform(rotation, cssWidth, cssHeight) {
  switch (rotation) {
    case 90:
      return `translateX(${cssHeight}px) rotate(90deg)`;
    case 180:
      return `translate(${cssWidth}px, ${cssHeight}px) rotate(180deg)`;
    case 270:
      return `translateY(${cssWidth}px) rotate(270deg)`;
    default:
      return 'none';
  }
}

function applyPageRotation(page) {
  const entry = state.pageEls[page - 1];
  if (!entry) return;
  const [width, height] = state.sizes[page - 1] || [1, 1];
  const cssWidth = width / DPR;
  const cssHeight = height / DPR;
  const rotation = state.rotations.get(page) ?? 0;
  const quarter = rotation === 90 || rotation === 270;
  entry.rotation = rotation;
  entry.pageEl.style.width = `${quarter ? cssHeight : cssWidth}px`;
  entry.pageEl.style.height = `${quarter ? cssWidth : cssHeight}px`;
  entry.inner.style.width = `${cssWidth}px`;
  entry.inner.style.height = `${cssHeight}px`;
  entry.inner.style.transform = pageRotationTransform(rotation, cssWidth, cssHeight);
}

function buildPages() {
  // A zoom rebuild creates fresh page canvases; drop the old bitmaps and
  // caches instead of keeping a second set at the previous scale.
  const stale = [];
  for (let page = 1; page <= state.pageEls.length; page += 1) {
    if (state.pageEls[page - 1].rendered) stale.push(page);
  }
  if (stale.length) {
    post({ type: 'release', id: state.docId, pages: stale });
  }
  state.renderGeneration += 1;
  state.psPath?.pipeline?.cancelPending();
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
          ensureRendered(page, generation, { priority: 2 });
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
      const pages = [];
      for (const entry of entries) {
        if (entry.isIntersecting) {
          // Keep observing: an evicted thumbnail is requested again when the
          // user scrolls back to it.
          pages.push(Number(entry.target.dataset.page));
        }
      }
      if (pages.length) requestThumbnails(pages);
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
    const rotation = state.rotations.get(page) ?? 0;
    const quarter = rotation === 90 || rotation === 270;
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
    inner.style.transform = pageRotationTransform(rotation, cssWidth, cssHeight);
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

    const preview = document.createElement('canvas');
    preview.className = 'page-preview';
    preview.width = 1;
    preview.height = 1;
    preview.hidden = true;
    inner.appendChild(preview);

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
    state.pageEls.push({
      pageEl,
      inner,
      canvas,
      preview,
      textLayer,
      linkLayer,
      formLayer,
      rendered: false,
      rotation,
    });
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
  updatePageDisplay();
  prefetchAllThumbnails();
  setStatus(`${state.pages} page(s) at ${Math.round(state.zoom * 100)}%`);
}

function scrollToPage(page, { smooth = false } = {}) {
  const target = Math.min(Math.max(1, Number(page) || 1), Math.max(1, state.pages));
  const entry = state.pageEls[target - 1];
  if (!entry) return;
  const generation = state.renderGeneration;
  // A jump is interactive: cancel every queued page except the target, then
  // request the target with the highest render priority.  The worker also
  // supersedes an older render request for the same page.
  const cancelled = [];
  for (const pending of [...state.pending]) {
    if (pending !== target && cancelPendingPage(pending)) cancelled.push(pending);
  }
  if (cancelled.length) {
    post({ type: 'cancel', id: state.docId, pages: cancelled });
  }
  state.currentPage = target;
  highlightPage(target);
  updatePageDisplay();
  showPagePreview(target);
  entry.pageEl.scrollIntoView({ block: 'start', behavior: smooth ? 'smooth' : 'auto' });
  if (!entry.rendered) {
    state.lastJumpProfile = {
      page: target,
      startedAt: performance.now(),
      renderedAt: null,
      textAt: null,
      timing: null,
      profile: null,
    };
    ensureRendered(target, generation, { priority: 0, force: true });
  }
  prefetchFollowing(target);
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
  const rotation = entry.rotation ?? 0;
  if (rotation !== 0 && rotation !== 180) return null;
  const scrollerRect = scroller.getBoundingClientRect();
  const pageRect = entry.pageEl.getBoundingClientRect();
  if (pageRect.height <= 0) return null;
  const top = Math.max(0, scrollerRect.top - pageRect.top);
  const bottom = Math.min(pageRect.height, scrollerRect.bottom - pageRect.top);
  if (bottom <= top) return null;
  let start = top / pageRect.height;
  let end = bottom / pageRect.height;
  if (rotation === 180) {
    const flippedStart = 1 - end;
    const flippedEnd = 1 - start;
    start = flippedStart;
    end = flippedEnd;
  }
  return { top: start, bottom: end };
}

function requestPageContent(page) {
  return new Promise((resolve, reject) => {
    const previous = state.pageContentRequests.get(page);
    previous?.reject(new Error('superseded'));
    state.pageContentRequests.set(page, { resolve, reject });
    post({ type: 'page-content', id: state.docId, page });
  });
}

/// Lazily creates the main-thread wasm VM, the page scheduler and the
/// priority pipeline.  The worker still owns the parsed document; the main
/// thread only restores the PSPC page it receives from the worker.
async function ensurePsPath() {
  if (state.psPath) return state.psPath;
  if (state.psPathPromise) return state.psPathPromise;
  const docId = state.docId;
  const sourceKey = state.sourceKey;
  const promise = (async () => {
    const module = await import('./pkg/torcular_web.js');
    await module.default();
    if (docId !== state.docId) return null;
    const scheduler = createPageJumpScheduler({
      provider: state.cacheProvider,
      sourceKey,
      revision: docId,
      createVm: () => new module.TorcularPsVm(),
      sides: ['original'],
    });
    const pipeline = createPsPagePipeline({
      scheduler,
      provider: state.cacheProvider,
      // Background prefetch fetches run two at a time; an interactive jump
      // takes a reserved slot.  Restore+render is serialized per side.
      concurrency: 2,
      fetchPageContent: (page) => requestPageContent(page),
      renderPage: async (page, vm, meta) => {
        if (meta.generation !== undefined && meta.generation !== state.renderGeneration) {
          return null;
        }
        const entry = state.pageEls[page - 1];
        if (!entry) return null;
        const geometry = meta.geometry || state.geometries[page - 1] || null;
        const [width, height] = state.sizes[page - 1] || [1, 1];
        entry.canvas.width = Math.max(1, Math.round(width));
        entry.canvas.height = Math.max(1, Math.round(height));
        const renderer = await import('./ps-renderer.js');
        return renderer.renderPageContent(vm, entry.canvas, {
          dpi: state.dpi,
          geometry,
          width: entry.canvas.width,
          height: entry.canvas.height,
        });
      },
    });
    const fallback = createPsPageFallback({
      deletePageContent: (page) => {
        // A failed page must not leave its PSPC bytes behind for a later
        // prefetch/jump to retry, and any queued PS task for it is cancelled.
        pipeline.cancelPending((task) => task.page === page);
        const key = scheduler.cacheKey('original', page);
        if (typeof state.cacheProvider.delete !== 'function') return null;
        return state.cacheProvider.delete(key);
      },
    });
    if (docId !== state.docId) {
      pipeline.invalidate(docId + 1);
      return null;
    }
    state.psPath = { module, scheduler, pipeline, fallback };
    return state.psPath;
  })();
  state.psPathPromise = promise;
  try {
    return await promise;
  } finally {
    if (state.psPathPromise === promise) state.psPathPromise = null;
  }
}

function psFallbackMetrics() {
  return (
    state.psPath?.fallback?.metrics?.() ?? {
      pagesFallback: 0,
      retriesBlocked: 0,
      lastPage: null,
      lastError: null,
      lastPhase: null,
      pages: [],
    }
  );
}

function psMetricsSnapshot() {
  const metrics = state.psPath?.pipeline?.metrics?.() ?? null;
  const fallback = psFallbackMetrics();
  if (!metrics && fallback.pagesFallback === 0) return null;
  return { ...(metrics || {}), fallback };
}

function recordPsRenderOutcome(outcome) {
  const timings = outcome.timings || {};
  const counters = state.counters;
  counters.psJumpCount += 1;
  if (outcome.cached) counters.psJumpCacheHits += 1;
  else {
    counters.psJumpCacheMisses += 1;
    counters.psJumpFetches += 1;
  }
  counters.psFetchLastMs = timings.fetchMs || 0;
  counters.psCacheLastMs = timings.cacheMs || 0;
  counters.psRestoreLastMs = timings.restoreMs || 0;
  counters.psRenderLastMs = timings.renderMs || 0;
  counters.psTotalLastMs = timings.totalMs || 0;
}

async function renderPsPage(page, generation, { priority = 0 } = {}) {
  const ps = await ensurePsPath();
  if (!ps || generation !== state.renderGeneration) return null;
  const outcome = await ps.pipeline.schedule(page, { priority, generation });
  if (!outcome || outcome.cancelled) {
    if (outcome?.cancelled) state.counters.psJumpCancelled += 1;
    return null;
  }
  if (outcome.prefetched) return null;
  recordPsRenderOutcome(outcome);
  if (generation !== state.renderGeneration) return null;
  const entry = state.pageEls[page - 1];
  if (!entry) return null;
  return {
    page,
    width: entry.canvas.width,
    height: entry.canvas.height,
    result: outcome.result,
    outcome,
  };
}

/// Caches PSPC content for pages neighbouring the current view without
/// drawing them.  Priority 5 keeps this behind visible/urgent work, and the
/// pipeline bounds background concurrency and dedupes pages already in flight.
function prefetchPsNeighbors(page) {
  if (!state.pages || state.printing || state.pageRenderMode !== 'ps') return;
  const ahead = Math.max(0, Math.min(32, Number(state.debug.prefetchPages) || 0));
  if (!ahead) return;
  const generation = state.renderGeneration;
  const candidates = new Set();
  for (let offset = 1; offset <= ahead; offset += 1) {
    const next = page + offset;
    if (next >= 1 && next <= state.pages) candidates.add(next);
  }
  if (page > 1) candidates.add(page - 1);
  for (const visible of state.visiblePages) {
    for (const offset of [1, -1]) {
      const neighbour = visible + offset;
      if (neighbour >= 1 && neighbour <= state.pages) candidates.add(neighbour);
    }
  }
  const limit = Math.max(1, ahead) + 1;
  const pages = [...candidates]
    .filter(
      (candidate) =>
        candidate !== page &&
        !state.pending.has(candidate) &&
        !state.pageEls[candidate - 1]?.rendered &&
        !state.psPath?.fallback?.has(candidate),
    )
    .slice(0, limit);
  if (!pages.length) return;
  ensurePsPath()
    .then((ps) => {
      if (!ps || generation !== state.renderGeneration || state.pageRenderMode !== 'ps') return;
      for (const candidate of pages) {
        ps.pipeline
          .prefetch(candidate, { generation })
          .then((outcome) => {
            if (!outcome || outcome.cancelled) {
              state.counters.psPrefetchCancelled += 1;
              return;
            }
            if (outcome.prefetched) {
              state.counters.psPrefetched += 1;
              if (outcome.cached) state.counters.psPrefetchCacheHits += 1;
            }
          })
          .catch((error) => {
            state.counters.psPrefetchFailures += 1;
            const entry = state.psPath?.fallback?.markFailure(candidate, error, 'prefetch');
            if (entry) {
              console.warn('PS prefetch failed; page will use worker raster', candidate, error);
            }
          });
      }
    })
    .catch((error) => {
      state.counters.psPrefetchFailures += 1;
      console.warn('PS prefetch unavailable', error);
    });
}

function resetPageCanvas(entry) {
  // A PS render creates a 2D context; such a canvas can no longer be
  // transferred to the worker.  Fallback installs a fresh placeholder.
  const canvas = document.createElement('canvas');
  canvas.width = 1;
  canvas.height = 1;
  canvas.style.cssText = entry.canvas.style.cssText;
  canvas.setAttribute('aria-hidden', 'true');
  entry.canvas.replaceWith(canvas);
  entry.canvas = canvas;
}

function ensureRenderedPs(page, generation, { force = false, priority = 2 } = {}) {
  if (generation !== state.renderGeneration) return;
  const entry = state.pageEls[page - 1];
  if (!entry || entry.rendered) return;
  if (state.pending.has(page)) return;
  showPagePreview(page);
  state.pending.add(page);
  entry.pageEl.classList.add('loading');
  state.counters.renderRequested += 1;
  post({ type: 'text', id: state.docId, page });
  post({ type: 'links', id: state.docId, page });
  armWatchdog();

  const fallbackToWorker = async () => {
    if (generation !== state.renderGeneration) return;
    if (state.pending.has(page)) state.pending.delete(page);
    entry.pageEl.classList.remove('loading');
    resetPageCanvas(entry);
    const failure = state.psPath?.fallback?.lastErrorFor(page);
    entry.pageEl.dataset.psFallback = '1';
    if (failure) entry.pageEl.title = `PS fallback: ${failure.error}`;
    ensureRenderedWorker(page, generation, { priority, force: true, skipLayers: true });
  };

  const run = async () => {
    const ps = await ensurePsPath();
    if (!ps) throw new Error('PS page path is unavailable');
    return runPageFallback({
      page,
      fallback: ps.fallback,
      renderPs: () => renderPsPage(page, generation, { priority }),
      renderWorker: fallbackToWorker,
      phase: 'ps',
    });
  };

  run()
    .then((result) => {
      if (!result) return;
      if (result.fallback) {
        const failure = state.psPath?.fallback?.lastErrorFor(page);
        if (failure) {
          setStatus(`page ${page}: PS unsupported, using worker raster`);
        }
        return;
      }
      if (result.result) onPageDone(result.result);
    })
    .catch((error) => {
      // The main-thread wasm path itself failed (import/init).  Fall back this
      // page too, but only if the worker fallback has not already started it.
      if (generation !== state.renderGeneration) return;
      if (state.pending.has(page)) {
        console.warn('PS page path failed; using worker raster', page, error);
        fallbackToWorker().catch((workerError) => {
          console.error('worker fallback failed', page, workerError);
          state.pending.delete(page);
          entry.pageEl.classList.remove('loading');
          setStatus(`page ${page} failed: ${workerError?.message ?? workerError}`);
        });
      }
    });
}

function ensureRenderedWorker(page, generation, { priority = 5, force = false, skipLayers = false } = {}) {
  if (generation !== state.renderGeneration) return;
  const entry = state.pageEls[page - 1];
  if (!entry || entry.rendered) return;
  if (state.pageRenderMode === 'ps' && state.psPath?.fallback?.has(page)) {
    entry.pageEl.dataset.psFallback = '1';
    const failure = state.psPath.fallback.lastErrorFor(page);
    if (failure) entry.pageEl.title = `PS fallback: ${failure.error}`;
  }
  const alreadyPending = state.pending.has(page);
  if (alreadyPending && !force) return;
  showPagePreview(page);
  if (!alreadyPending) {
    state.pending.add(page);
    entry.pageEl.classList.add('loading');
  }
  let canvas = null;
  if (!alreadyPending) {
    try {
      canvas = entry.canvas.transferControlToOffscreen();
    } catch {
      // Already transferred (for example after a cache hit); the worker keeps
      // the previous canvas for this page.
      canvas = null;
    }
  }
  const render = {
    type: 'render',
    id: state.docId,
    page,
    dpi: state.dpi,
    renderer: state.renderer,
    priority,
    deadlineMs: state.debug.renderDeadlineMs,
  };
  state.counters.renderRequested += 1;
  const viewport = visiblePageSlice(entry);
  if (viewport) render.viewport = viewport;
  if (canvas) {
    // An OffscreenCanvas is only cloneable through the transfer list.
    render.canvas = canvas;
    state.worker.postMessage(render, [canvas]);
  } else {
    state.worker.postMessage(render);
  }
  if (!alreadyPending && !skipLayers) {
    const layerPriority = page === state.currentPage ? 1 : 15;
    post({ type: 'text', id: state.docId, page, priority: layerPriority });
    post({ type: 'links', id: state.docId, page, priority: layerPriority });
  }
  armWatchdog();
}

function ensureRendered(page, generation, { priority = 5, force = false } = {}) {
  const fallback = state.psPath?.fallback;
  if (state.pageRenderMode === 'ps' && (!fallback || fallback.shouldUsePs(page))) {
    ensureRenderedPs(page, generation, { force, priority });
    return;
  }
  ensureRenderedWorker(page, generation, { priority, force });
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
  entry.pageEl.classList.remove('loading', 'has-preview');
  entry.preview.hidden = true;
  state.counters.renderDone += 1;
  if (state.lastJumpProfile?.page === message.page && state.lastJumpProfile.renderedAt === null) {
    state.lastJumpProfile.renderedAt = performance.now();
    state.lastJumpProfile.renderMs =
      state.lastJumpProfile.renderedAt - state.lastJumpProfile.startedAt;
    state.lastJumpProfile.timing = message.timing || null;
    state.lastJumpProfile.profile = message.profile || null;
  }
  if (state.debug.traceRender) {
    console.debug('torcular render done', message.page, message.width, message.height);
  }
  setStatus(`page ${message.page} of ${state.pages} — ${Math.round(state.zoom * 100)}%`);
  if (message.page === state.currentPage) prefetchFollowing(message.page);
  scheduleTrim();
}

function updateCurrentPageFromViewport() {
  if (!state.pageEls.length) return;
  const top = scroller.getBoundingClientRect().top + 1;
  let current = state.currentPage;
  for (let page = 1; page <= state.pageEls.length; page += 1) {
    const rect = state.pageEls[page - 1].pageEl.getBoundingClientRect();
    if (rect.bottom > top) {
      current = page;
      break;
    }
  }
  if (current !== state.currentPage) {
    state.currentPage = current;
    highlightPage(current);
    updatePageDisplay();
    prefetchFollowing(current);
  }
}

function prefetchFollowing(page) {
  if (!state.pages || state.printing) return;
  if (state.pageRenderMode === 'ps') {
    prefetchPsNeighbors(page);
    return;
  }
  const generation = state.renderGeneration;
  const end = Math.min(state.pages, page + Math.max(0, Number(state.debug.prefetchPages) || 0));
  for (let next = page + 1; next <= end; next += 1) {
    const entry = state.pageEls[next - 1];
    if (entry && !entry.rendered && !state.pending.has(next)) {
      ensureRendered(next, generation, { priority: 5 });
    }
  }
}

function scheduleTrim() {
  if (state.trimScheduled) return;
  state.trimScheduled = true;
  requestAnimationFrame(() => {
    state.trimScheduled = false;
    updateCurrentPageFromViewport();
    trimPageWindow();
  });
}

function cancelPendingPage(page) {
  if (!state.pending.has(page)) return false;
  state.pending.delete(page);
  state.psPath?.pipeline?.cancelPending((task) => task.page === page);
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
  entry.preview.hidden = true;
  entry.pageEl.classList.remove('has-preview');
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
  state.counters.pageCacheReleased += 1;
  return true;
}

/// In bounded-window mode keeps at most RENDER_WINDOW pages rendered around
/// the viewport.  The default persistent mode only cancels stale pending
/// renders; page bitmaps remain until the document is closed or the host
/// releases them.
function trimPageWindow() {
  if (state.printing) return;
  // The intersection observer can still report the previous window for one
  // frame after a jump.  Keep the explicitly selected page in the render
  // window so a stale trim cannot cancel the jump request before it starts.
  const keep = new Set(state.visiblePages);
  keep.add(Math.min(Math.max(1, state.currentPage), Math.max(1, state.pages)));
  if (keep.size === 0) return;
  let lo = Number.POSITIVE_INFINITY;
  let hi = 0;
  for (const page of keep) {
    lo = Math.min(lo, page);
    hi = Math.max(hi, page);
  }
  const renderWindow =
    state.cachePolicy.mode === 'window' && Number(state.cachePolicy.maxPages) > 0
      ? Number(state.cachePolicy.maxPages)
      : RENDER_WINDOW;
  while (keep.size < renderWindow) {
    let grown = false;
    if (lo > 1 && keep.size < renderWindow) {
      keep.add((lo -= 1));
      grown = true;
    }
    if (hi < state.pages && keep.size < renderWindow) {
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
  if (state.cachePolicy.mode === 'persistent') {
    return;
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
  if (state.lastJumpProfile?.page === message.page) {
    state.lastJumpProfile.textAt = performance.now();
    state.lastJumpProfile.textMs =
      state.lastJumpProfile.textAt - state.lastJumpProfile.startedAt;
  }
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

const THUMBNAIL_WIDTH = 120;
const THUMBNAIL_PREFIX = 'thumbnails|';

function thumbnailCacheKey(page, width) {
  return `${THUMBNAIL_PREFIX}${state.sourceKey || 'unknown'}|${page}|${width}`;
}

async function putCachedThumbnail(page, width, height, data) {
  if (!state.debug.thumbnailKv || !state.sourceKey) return false;
  try {
    return await state.cacheProvider.set(thumbnailCacheKey(page, width), {
      width,
      height,
      data: new Uint8Array(data),
    });
  } catch {
    return false;
  }
}

async function thumbnailCacheStats() {
  try {
    return await state.cacheProvider.stats(THUMBNAIL_PREFIX);
  } catch {
    return { available: false, entries: 0, bytes: 0 };
  }
}

async function clearThumbnailCache() {
  try {
    return await state.cacheProvider.clear(THUMBNAIL_PREFIX);
  } catch {
    return false;
  }
}

function paintPagePreview(entry, thumb) {
  if (!entry || !entry.preview || !thumb?.data || thumb.width <= 0 || thumb.height <= 0) {
    return false;
  }
  entry.preview.width = thumb.width;
  entry.preview.height = thumb.height;
  const context = entry.preview.getContext('2d');
  if (!context) return false;
  const bytes = thumb.data instanceof Uint8Array ? thumb.data : new Uint8Array(thumb.data);
  const pixels =
    bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength
      ? new Uint8ClampedArray(bytes.buffer)
      : new Uint8ClampedArray(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  context.putImageData(new ImageData(pixels, thumb.width, thumb.height), 0, 0);
  entry.preview.hidden = false;
  entry.pageEl.classList.add('has-preview');
  return true;
}

function showPagePreview(page) {
  const entry = state.pageEls[page - 1];
  if (!entry || entry.rendered) return;
  const started = performance.now();
  const cached = state.thumbPreviewData.get(page);
  if (cached) {
    if (paintPagePreview(entry, cached)) {
      state.counters.previewShown += 1;
      state.counters.previewLastMs = performance.now() - started;
    }
    return;
  }
  if (!state.debug.thumbnailKv || !state.sourceKey) return;
  const key = thumbnailCacheKey(page, THUMBNAIL_WIDTH);
  Promise.resolve(state.cacheProvider.get(key))
    .then((thumb) => {
      if (!thumb || !entry.preview || entry.rendered) return;
      state.thumbPreviewData.set(page, thumb);
      if (paintPagePreview(entry, thumb)) {
        state.counters.previewShown += 1;
        state.counters.previewLastMs = performance.now() - started;
      }
    })
    .catch(() => {});
}

function prefetchAllThumbnails() {
  if (state.thumbnailPrefetchScheduled || state.pages === 0) return;
  state.thumbnailPrefetchScheduled = true;
  const docId = state.docId;
  let next = 1;
  const schedule = (callback, timeout) =>
    typeof requestIdleCallback === 'function'
      ? requestIdleCallback(callback, { timeout })
      : setTimeout(callback, Math.min(timeout, 120));
  const pump = () => {
    if (state.docId !== docId || next > state.pages) return;
    // Thumbnails are background work.  A page jump or text layer build must
    // never wait behind the sidebar scan, so pause while any page render is
    // pending and resume only when the worker is idle.
    if (state.pending.size > 0 || state.waiters.size > 0) {
      setTimeout(pump, 120);
      return;
    }
    const batch = [];
    while (next <= state.pages && batch.length < 8) {
      batch.push(next);
      next += 1;
    }
    requestThumbnails(batch);
    if (next <= state.pages) schedule(pump, 1500);
  };
  schedule(pump, 1500);
}

function drawThumbnail(entry, page, width, height, data) {
  const bytes = data instanceof Uint8Array ? data : new Uint8Array(data);
  state.thumbPreviewData.set(page, { width, height, data: bytes });
  entry.canvas.width = width;
  entry.canvas.height = height;
  const context = entry.canvas.getContext('2d');
  const pixels =
    bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength
      ? new Uint8ClampedArray(bytes.buffer)
      : new Uint8ClampedArray(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  context.putImageData(new ImageData(pixels, width, height), 0, 0);
  entry.drawn = true;
  entry.thumb.dataset.drawn = '1';
  state.drawnThumbs.push(page);
  trimThumbnails();
}

function requestThumbnails(pages) {
  const width = THUMBNAIL_WIDTH;
  const selected = [];
  const seen = new Set();
  for (const page of pages) {
    if (seen.has(page)) continue;
    seen.add(page);
    const entry = state.thumbEls[page - 1];
    if (!entry || entry.drawn || entry.requested) continue;
    entry.requested = true;
    state.counters.thumbnailRequested += 1;
    selected.push({ page, entry });
  }
  if (selected.length === 0) return;

  const renderMissing = (records) => {
    for (const { page, entry } of records) {
      if (!entry.requested || entry.drawn) continue;
      state.counters.thumbnailCacheMisses += 1;
      post({ type: 'thumbnail', id: state.docId, page, width });
    }
  };

  if (!state.debug.thumbnailKv || !state.sourceKey) {
    renderMissing(selected);
    return;
  }

  const keys = selected.map(({ page }) => thumbnailCacheKey(page, width));
  Promise.resolve(cacheGetMany(keys))
    .then((values) => {
      const missing = [];
      selected.forEach(({ page, entry }, index) => {
        if (!entry.requested || entry.drawn) return;
        const cached = values?.[index];
        if (cached && cached.width > 0 && cached.height > 0 && cached.data) {
          entry.requested = false;
          state.counters.thumbnailCacheHits += 1;
          if (state.debug.traceThumbnail) {
            console.debug('torcular thumbnail cache hit', page, width);
          }
          drawThumbnail(entry, page, cached.width, cached.height, cached.data);
        } else {
          missing.push({ page, entry });
        }
      });
      renderMissing(missing);
    })
    .catch(() => renderMissing(selected));
}

function requestThumbnail(page) {
  requestThumbnails([page]);
}

function onThumbnail(message) {
  const entry = state.thumbEls[message.page - 1];
  if (!entry) return;
  entry.requested = false;
  state.counters.thumbnailRendered += 1;
  if (state.debug.traceThumbnail) {
    console.debug('torcular thumbnail render', message.page, message.width, message.height);
  }
  drawThumbnail(entry, message.page, message.width, message.height, message.data);
  const pageEntry = state.pageEls[message.page - 1];
  if (
    pageEntry &&
    !pageEntry.rendered &&
    (message.page === state.currentPage || state.visiblePages.has(message.page))
  ) {
    paintPagePreview(pageEntry, state.thumbPreviewData.get(message.page));
  }
  putCachedThumbnail(message.page, message.width, message.height, message.data).catch(
    () => {},
  );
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
  state.zoom = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, Number(zoom) || 1));
  state.dpi = BASE_DPI * state.zoom * DPR;
  setZoomDisplay();
  post({ type: 'sizes', id: state.docId, dpi: state.dpi });
}

function commitZoomInput() {
  const percent = Number(zoomInput.value);
  if (Number.isFinite(percent) && percent > 0) {
    setZoom(percent / 100);
  } else {
    setZoomDisplay();
  }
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
  for (const request of state.pageContentRequests.values()) {
    request.reject(new Error('document closed'));
  }
  state.pageContentRequests.clear();
  if (state.psPath?.pipeline) {
    state.psPath.pipeline.invalidate(state.docId + 1);
  } else {
    state.psPath?.scheduler?.invalidate(state.docId + 1);
  }
  state.psPath = null;
  state.psPathPromise = null;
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
  state.sourceKey = `file:${file.name}:${file.size}:${file.lastModified || 0}`;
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
  state.sourceKey = `url:${url}`;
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
function commitPageInput() {
  const page = Number(pageInput.value);
  if (Number.isFinite(page)) scrollToPage(page);
  else updatePageDisplay();
}
pageInput.addEventListener('change', commitPageInput);
pageInput.addEventListener('keydown', (event) => {
  if (event.key === 'Enter') {
    event.preventDefault();
    commitPageInput();
    pageInput.blur();
  }
});
document.getElementById('prev-page').addEventListener('click', () => scrollToPage(state.currentPage - 1));
document.getElementById('next-page').addEventListener('click', () => scrollToPage(state.currentPage + 1));
zoomInput.addEventListener('change', commitZoomInput);
zoomInput.addEventListener('keydown', (event) => {
  if (event.key === 'Enter') {
    event.preventDefault();
    commitZoomInput();
    zoomInput.blur();
  }
});
document.getElementById('rotate').addEventListener('click', () => {
  if (!state.pages || !state.sizes.length) return;
  const page = Math.min(Math.max(1, state.currentPage), state.pages);
  const rotation = ((state.rotations.get(page) ?? 0) + 90) % 360;
  state.rotations.set(page, rotation);
  applyPageRotation(page);
  setStatus(`page ${page} rotated ${rotation}° — ${Math.round(state.zoom * 100)}%`);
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

// Host cache policy and controls.  The default keeps every rendered page
// bitmap until the document is closed; an embedder can switch to a bounded
// viewport window or release individual pages from JS.
function setCachePolicy(policy = {}) {
  const mode = policy.mode === 'window' ? 'window' : 'persistent';
  const maxPages = Number(policy.maxPages);
  state.cachePolicy = {
    mode,
    maxPages: Number.isFinite(maxPages) && maxPages > 0 ? maxPages : RENDER_WINDOW,
  };
  scheduleTrim();
  return { ...state.cachePolicy };
}

function releaseViewerPage(page) {
  const target = Number(page);
  if (!Number.isInteger(target) || target < 1 || target > state.pages) return false;
  if (cancelPendingPage(target)) {
    post({ type: 'cancel', id: state.docId, pages: [target] });
  }
  if (!releasePage(target)) return false;
  post({ type: 'release', id: state.docId, pages: [target] });
  return true;
}

function releaseAllViewerPages() {
  const released = [];
  for (let page = 1; page <= state.pages; page += 1) {
    if (state.pageEls[page - 1]?.rendered && releasePage(page)) released.push(page);
  }
  if (released.length) {
    post({ type: 'release', id: state.docId, pages: released });
  }
  return released.length;
}

function debugRegisters() {
  return {
    'prefetch.pages': state.debug.prefetchPages,
    'render.deadline_ms': state.debug.renderDeadlineMs,
    'thumbnail.kv': state.debug.thumbnailKv,
    'trace.render': state.debug.traceRender,
    'trace.thumbnail': state.debug.traceThumbnail,
    'cache.mode': state.cachePolicy.mode,
    'cache.max_pages': state.cachePolicy.maxPages,
    'cache.provider': state.cacheProvider?.constructor?.name || 'custom',
    'render.requested': state.counters.renderRequested,
    'render.done': state.counters.renderDone,
    'render.cancelled': state.counters.renderCancelled,
    'thumbnail.requested': state.counters.thumbnailRequested,
    'thumbnail.cache_hits': state.counters.thumbnailCacheHits,
    'thumbnail.cache_misses': state.counters.thumbnailCacheMisses,
    'thumbnail.rendered': state.counters.thumbnailRendered,
    'page_cache.released': state.counters.pageCacheReleased,
    'preview.shown': state.counters.previewShown,
    'preview.last_ms': state.counters.previewLastMs,
    'render.last_visible_ms': state.lastJumpProfile?.renderMs ?? 0,
    'render.last_text_ms': state.lastJumpProfile?.textMs ?? 0,
    'render.last_display_build_ms':
      state.lastJumpProfile?.profile?.lastDisplayBuildMs ?? 0,
    'render.last_raster_ms': state.lastJumpProfile?.profile?.lastRasterMs ?? 0,
    'render.last_copy_ms': state.lastJumpProfile?.profile?.lastCopyMs ?? 0,
    'render.last_queue_ms': state.lastJumpProfile?.timing?.queueWaitMs ?? 0,
    'ps.jump.count': state.counters.psJumpCount,
    'ps.jump.cache_hits': state.counters.psJumpCacheHits,
    'ps.jump.cache_misses': state.counters.psJumpCacheMisses,
    'ps.jump.fetches': state.counters.psJumpFetches,
    'ps.jump.cancelled': state.counters.psJumpCancelled,
    'ps.prefetched': state.counters.psPrefetched,
    'ps.prefetch.cache_hits': state.counters.psPrefetchCacheHits,
    'ps.prefetch.cancelled': state.counters.psPrefetchCancelled,
    'ps.prefetch.failures': state.counters.psPrefetchFailures,
    'ps.jump.fetch_last_ms': state.counters.psFetchLastMs,
    'ps.jump.cache_last_ms': state.counters.psCacheLastMs,
    'ps.jump.restore_last_ms': state.counters.psRestoreLastMs,
    'ps.jump.render_last_ms': state.counters.psRenderLastMs,
    'ps.jump.total_last_ms': state.counters.psTotalLastMs,
    'ps.pages_fallback': psFallbackMetrics().pagesFallback,
    'ps.fallback.retries_blocked': psFallbackMetrics().retriesBlocked,
    'ps.fallback.last_page': psFallbackMetrics().lastPage ?? 0,
    'ps.fallback.last_error': psFallbackMetrics().lastError ?? '',
    'ps.fallback.last_phase': psFallbackMetrics().lastPhase ?? '',
  };
}

function debugRead(name) {
  const registers = debugRegisters();
  if (!(name in registers)) throw new Error(`unknown debug register ${name}`);
  return registers[name];
}

function debugWrite(name, value) {
  switch (name) {
    case 'prefetch.pages': {
      const pages = Math.max(0, Math.min(32, Number(value) || 0));
      state.debug.prefetchPages = pages;
      return pages;
    }
    case 'render.deadline_ms': {
      const deadline = Number(value);
      if (!Number.isFinite(deadline) || deadline <= 0) {
        throw new Error('render.deadline_ms must be positive');
      }
      state.debug.renderDeadlineMs = deadline;
      return deadline;
    }
    case 'thumbnail.kv':
      state.debug.thumbnailKv = Boolean(value);
      return state.debug.thumbnailKv;
    case 'trace.render':
      state.debug.traceRender = Boolean(value);
      return state.debug.traceRender;
    case 'trace.thumbnail':
      state.debug.traceThumbnail = Boolean(value);
      return state.debug.traceThumbnail;
    case 'cache.mode':
      return setCachePolicy({ mode: value, maxPages: state.cachePolicy.maxPages }).mode;
    case 'cache.max_pages':
      return setCachePolicy({
        mode: 'window',
        maxPages: Math.max(1, Number(value) || RENDER_WINDOW),
      }).maxPages;
    default:
      throw new Error(`debug register ${name} is read-only or unknown`);
  }
}

async function debugSnapshot() {
  const [worker, thumbnailCache] = await Promise.all([
    window.torcularStats(),
    thumbnailCacheStats(),
  ]);
  return {
    viewer: {
      cacheProvider: state.cacheProvider?.constructor?.name || 'custom',
      pages: state.pages,
      page: state.currentPage,
      zoom: state.zoom,
      rotation: state.pageEls[state.currentPage - 1]?.rotation ?? 0,
      renderedPages: state.rendered.size,
      pendingPages: [...state.pending],
      visiblePages: [...state.visiblePages],
      renderedThumbs: state.drawnThumbs.length,
      renderGeneration: state.renderGeneration,
    },
    registers: debugRegisters(),
    counters: { ...state.counters },
    psMetrics: psMetricsSnapshot(),
    worker,
    thumbnailCache,
  };
}

function setCacheProvider(provider) {
  if (!provider || typeof provider !== 'object') {
    throw new TypeError('setCacheProvider expects an object');
  }
  for (const method of ['get', 'set', 'delete', 'clear', 'stats']) {
    if (typeof provider[method] !== 'function') {
      throw new TypeError(`cache provider is missing ${method}()`);
    }
  }
  state.cacheProvider = provider;
  return provider;
}

function cacheGetMany(keys) {
  if (!Array.isArray(keys)) return Promise.reject(new TypeError('keys must be an array'));
  if (typeof state.cacheProvider.getMany === 'function') {
    return state.cacheProvider.getMany(keys);
  }
  return Promise.all(keys.map((key) => state.cacheProvider.get(key)));
}

const cacheApi = {
  get: (key) => state.cacheProvider.get(key),
  getMany: (keys) => cacheGetMany(keys),
  set: (key, value) => state.cacheProvider.set(key, value),
  delete: (key) => state.cacheProvider.delete(key),
  clear: (prefix = '') => state.cacheProvider.clear(prefix),
  stats: (prefix = '') => state.cacheProvider.stats(prefix),
};

const debugApi = {
  registers: debugRegisters,
  read: debugRead,
  write: debugWrite,
  snapshot: debugSnapshot,
};

window.torcularViewer = {
  setCachePolicy,
  getCachePolicy: () => ({ ...state.cachePolicy }),
  releasePage: releaseViewerPage,
  releaseAllPages: releaseAllViewerPages,
  clearCache: (kind = 'all') => post({ type: 'cache-clear', id: state.docId, kind }),
  setCacheLimits: (limits = {}) => post({ type: 'cache-limits', id: state.docId, limits }),
  setCacheProvider,
  getCacheProvider: () => state.cacheProvider,
  cache: cacheApi,
  // Page content/snapshot helpers over the same unified CacheProvider.
  // Per-document dual-VM page-jump scheduler over the same CacheProvider.
  // The caller supplies the wasm VM factory (`() => new TorcularPsVm()`).
  createPageScheduler: (createVm, options = {}) =>
    createPageJumpScheduler({
      provider: state.cacheProvider,
      sourceKey: options.sourceKey || state.sourceKey,
      revision: options.revision ?? 0,
      createVm,
      sides: options.sides,
    }),
  pageContentCache: {
    contentKey: (page, side = 'original') =>
      pageContentCacheKey(state.sourceKey, side, page),
    snapshotKey: (page, side = 'original') =>
      pageSnapshotCacheKey(state.sourceKey, side, page),
    getContent: (page, side = 'original') =>
      getCachedPageContent(
        state.cacheProvider,
        pageContentCacheKey(state.sourceKey, side, page),
      ),
    putContent: (page, bytes, side = 'original') =>
      putCachedPageContent(
        state.cacheProvider,
        pageContentCacheKey(state.sourceKey, side, page),
        bytes,
      ),
    getSnapshot: (page, side = 'original') =>
      getCachedPageSnapshot(
        state.cacheProvider,
        pageSnapshotCacheKey(state.sourceKey, side, page),
      ),
    putSnapshot: (page, bytes, side = 'original') =>
      putCachedPageSnapshot(
        state.cacheProvider,
        pageSnapshotCacheKey(state.sourceKey, side, page),
        bytes,
      ),
  },
  stats: () => window.torcularStats(),
  resources: () => window.torcularStats(),
  pageRenderMode: () => state.pageRenderMode,
  psMetrics: () => psMetricsSnapshot(),
  // Last click-to-raster/text profile: `renderMs` is until the page bitmap is
  // visible, `textMs` until the selectable text layer is built, while
  // `timing` (worker queue/render) and `profile` (display/raster/copy) split
  // the cost when the page was not already cached.
  renderProfile: () => (state.lastJumpProfile ? { ...state.lastJumpProfile } : null),
  resetRenderProfile: () => post({ type: 'profile-reset', id: state.docId }),
  goToPage: (page) => scrollToPage(page),
  setZoomPercent: (percent) => setZoom(Number(percent) / 100),
  thumbnailCache: {
    stats: thumbnailCacheStats,
    clear: clearThumbnailCache,
    setEnabled: (enabled) => {
      state.debug.thumbnailKv = Boolean(enabled);
      return state.debug.thumbnailKv;
    },
  },
  debug: debugApi,
};
window.torcularDebug = debugApi;

const cacheMode = new URLSearchParams(location.search).get('cache');
if (cacheMode === 'window' || cacheMode === 'persistent') {
  state.cachePolicy = { mode: cacheMode, maxPages: RENDER_WINDOW };
}
const autoFile = new URLSearchParams(location.search).get('file');
startWorker();
if (autoFile) {
  openUrl(autoFile);
} else {
  setStatus('choose a PDF');
}
