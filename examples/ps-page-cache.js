// Page content/snapshot cache helpers over the viewer's unified CacheProvider.
//
// The viewer already owns a flat async K/V cache (`state.cacheProvider`,
// exposed as `viewer.cache`) used by thumbnails.  Page content (`PSPC`) and
// compact page snapshots (`PSPS`) are just two more caller-owned prefixes on
// that same provider; no separate wasm cache is needed.

export const PAGE_CONTENT_PREFIX = 'ps-content|';
export const PAGE_SNAPSHOT_PREFIX = 'ps-snapshot|';

function key(prefix, sourceKey, side, page) {
  return `${prefix}${sourceKey || 'unknown'}|${side || 'original'}|${page}`;
}

export function pageContentCacheKey(sourceKey, side, page) {
  return key(PAGE_CONTENT_PREFIX, sourceKey, side, page);
}

export function pageSnapshotCacheKey(sourceKey, side, page) {
  return key(PAGE_SNAPSHOT_PREFIX, sourceKey, side, page);
}

function asBytes(value) {
  if (!value) return null;
  if (value instanceof Uint8Array) return value;
  if (value instanceof ArrayBuffer) return new Uint8Array(value);
  if (value.bytes instanceof Uint8Array) return value.bytes;
  if (value.data instanceof Uint8Array) return value.data;
  return null;
}

async function getBytes(provider, cacheKey) {
  try {
    return asBytes(await provider.get(cacheKey));
  } catch {
    return null;
  }
}

async function putBytes(provider, cacheKey, bytes) {
  try {
    return await provider.set(cacheKey, new Uint8Array(bytes));
  } catch {
    return false;
  }
}

export function getCachedPageContent(provider, cacheKey) {
  return getBytes(provider, cacheKey);
}

export function putCachedPageContent(provider, cacheKey, bytes) {
  return putBytes(provider, cacheKey, bytes);
}

export function getCachedPageSnapshot(provider, cacheKey) {
  return getBytes(provider, cacheKey);
}

export function putCachedPageSnapshot(provider, cacheKey, bytes) {
  return putBytes(provider, cacheKey, bytes);
}

// Dual-VM page-jump scheduler.  The viewer owns one scheduler per document
// revision; `createVm` is normally `() => new TorcularPsVm()` from the wasm
// bundle.  Original and translated sides have independent VMs and cache keys;
// `invalidate()` advances an epoch so stale entries are never restored.
export function createPageJumpScheduler({
  provider,
  sourceKey,
  revision = 0,
  createVm,
  sides = ['original', 'translated'],
} = {}) {
  if (!provider || typeof provider.get !== 'function' || typeof provider.set !== 'function') {
    throw new TypeError('page scheduler needs a CacheProvider');
  }
  if (typeof createVm !== 'function') {
    throw new TypeError('page scheduler needs a createVm factory');
  }
  const sideNames = [...new Set(sides)];
  const states = new Map();
  let epoch = 0;
  let revisionValue = revision;

  const sideState = (side) => {
    const name = side || 'original';
    if (!sideNames.includes(name)) {
      sideNames.push(name);
    }
    let entry = states.get(name);
    if (!entry) {
      entry = { vm: createVm(), page: null };
      states.set(name, entry);
    }
    return entry;
  };

  const cacheKey = (side, page) =>
    pageContentCacheKey(`${sourceKey || 'unknown'}|r${revisionValue}|e${epoch}`, side, page);

  const load = async (page, side = 'original') => {
    const entry = sideState(side);
    const bytes = await getCachedPageContent(provider, cacheKey(side, page));
    if (!bytes) return null;
    entry.vm.restorePageContent(bytes);
    entry.page = page;
    return entry.vm;
  };

  const store = async (page, side = 'original', { full = false } = {}) => {
    const entry = sideState(side);
    const bytes = full ? entry.vm.pageContent() : entry.vm.pageProgramContent();
    await putCachedPageContent(provider, cacheKey(side, page), bytes);
    entry.page = page;
    return bytes;
  };

  // Compile a self-contained page PS program and store the minimal content
  // (page IR + context), which is the default page-jump entry.
  const compilePage = async (page, source, side = 'original', mode = 0) => {
    const entry = sideState(side);
    entry.vm.loadSource(source, mode);
    return store(page, side);
  };

  const vmFor = (side = 'original') => sideState(side).vm;

  return {
    loadPage: load,
    savePage: store,
    compilePage,
    vmFor,
    cacheKey,
    currentPage: (side = 'original') => sideState(side).page,
    invalidate(nextRevision = revisionValue) {
      revisionValue = nextRevision;
      epoch += 1;
      states.clear();
    },
    epoch: () => epoch,
    revision: () => revisionValue,
    sides: () => [...sideNames],
  };
}

function normalizeFetchedPage(fetched) {
  if (!fetched) return { bytes: null, geometry: null };
  const bytes =
    fetched instanceof Uint8Array || fetched instanceof ArrayBuffer
      ? asBytes(fetched)
      : asBytes(fetched.bytes ?? fetched.data ?? fetched);
  return {
    bytes,
    geometry: fetched && !(fetched instanceof Uint8Array) && !(fetched instanceof ArrayBuffer)
      ? fetched.geometry ?? null
      : null,
  };
}

function cloneRecord(record) {
  if (!record) return null;
  return { ...record, timings: { ...record.timings } };
}

// Priority page-jump pipeline over a `createPageJumpScheduler`.
//
// `prepare` reads the CacheProvider byte key (`scheduler.cacheKey`); on a miss
// it calls `fetchPageContent` (the worker's `page-content` request) and stores
// the PSPC bytes.  This stage is bounded by `concurrency` background slots,
// while an interactive jump (`priority === 0`) may take a reserved slot so it
// never waits behind prefetch traffic.  Prefetch tasks stop after caching.
//
// `render` is serialized per side (one VM per side is not re-entrant): it
// restores the cached PSPC into the scheduler VM and calls `renderPage`.
// Tasks are ordered by priority then insertion order.  A jump cancels lower
// priority tasks for other pages; `invalidate()` bumps the epoch and cancels
// everything without letting stale results touch the cache or VM.
export function createPsPagePipeline({
  scheduler,
  provider,
  fetchPageContent,
  renderPage,
  concurrency = 2,
  now = () =>
    typeof performance !== 'undefined' && typeof performance.now === 'function'
      ? performance.now()
      : Date.now(),
} = {}) {
  if (
    !scheduler ||
    typeof scheduler.cacheKey !== 'function' ||
    typeof scheduler.loadPage !== 'function'
  ) {
    throw new TypeError('page pipeline needs a page-jump scheduler');
  }
  if (!provider || typeof provider.get !== 'function' || typeof provider.set !== 'function') {
    throw new TypeError('page pipeline needs a CacheProvider');
  }
  if (typeof fetchPageContent !== 'function') {
    throw new TypeError('page pipeline needs fetchPageContent');
  }
  if (typeof renderPage !== 'function') {
    throw new TypeError('page pipeline needs renderPage');
  }
  const limit = Math.max(1, Math.floor(Number(concurrency) || 1));
  const prepareQueue = [];
  const renderQueue = [];
  const tasks = new Map();
  const renderingSides = new Set();
  const history = [];
  const HISTORY_LIMIT = 32;
  const counters = {
    scheduled: 0,
    deduped: 0,
    upgraded: 0,
    cancelled: 0,
    invalidations: 0,
    cacheHits: 0,
    cacheMisses: 0,
    fetched: 0,
    stored: 0,
    prefetched: 0,
    renders: 0,
    errors: 0,
    renderErrors: 0,
    cacheMs: 0,
    fetchMs: 0,
    restoreMs: 0,
    renderMs: 0,
  };
  let activePrepare = 0;
  let seq = 0;
  let epoch = 0;
  let lastJump = null;
  let lastRender = null;
  let lastPrefetch = null;

  const taskKey = (side, page) => `${side || 'original'}|${page}`;
  const sortQueues = () => {
    const order = (left, right) => left.priority - right.priority || left.seq - right.seq;
    prepareQueue.sort(order);
    renderQueue.sort(order);
  };
  const removeTask = (queue, task) => {
    const index = queue.indexOf(task);
    if (index >= 0) queue.splice(index, 1);
  };
  const recordFor = (task, stats = null) => ({
    page: task.page,
    side: task.side,
    kind: task.kind,
    cached: task.cached,
    timings: { ...task.timings },
    stats,
    at: now(),
  });
  const settleResolve = (task, value) => {
    if (task.settled) return;
    task.settled = true;
    task.stage = 'settled';
    const key = taskKey(task.side, task.page);
    if (tasks.get(key) === task) tasks.delete(key);
    task.resolve(value);
  };
  const settleReject = (task, error) => {
    if (task.settled) return;
    task.settled = true;
    task.stage = 'settled';
    const key = taskKey(task.side, task.page);
    if (tasks.get(key) === task) tasks.delete(key);
    task.reject(error);
  };
  const settleCancelled = (task) => {
    if (task.settled) return;
    counters.cancelled += 1;
    task.timings.totalMs = Math.max(0, now() - task.createdAt);
    settleResolve(task, {
      cancelled: true,
      prefetched: false,
      page: task.page,
      side: task.side,
      kind: task.kind,
      cached: task.cached,
      geometry: task.geometry,
      timings: { ...task.timings },
    });
  };
  const cancelTask = (task) => {
    if (!task || task.settled || task.cancelled) return;
    task.cancelled = true;
    removeTask(prepareQueue, task);
    removeTask(renderQueue, task);
    if (task.stage === 'queued-prepare' || task.stage === 'queued-render') {
      settleCancelled(task);
    }
  };

  let pumpPrepare;
  let pumpRender;

  const runRender = async (task) => {
    try {
      if (task.cancelled || task.epoch !== epoch) {
        settleCancelled(task);
        return;
      }
      const restoreStart = now();
      const vm = await scheduler.loadPage(task.page, task.side);
      task.timings.restoreMs = Math.max(0, now() - restoreStart);
      counters.restoreMs += task.timings.restoreMs;
      if (!vm) throw new Error(`page ${task.page} content could not be restored`);
      if (task.cancelled || task.epoch !== epoch) {
        settleCancelled(task);
        return;
      }
      const renderStart = now();
      const result = await renderPage(task.page, vm, {
        geometry: task.geometry,
        bytes: task.bytes,
        cached: task.cached,
        kind: task.kind,
        side: task.side,
        generation: task.generation,
      });
      task.timings.renderMs = Math.max(0, now() - renderStart);
      counters.renderMs += task.timings.renderMs;
      task.timings.totalMs = Math.max(0, now() - task.createdAt);
      if (task.cancelled || task.epoch !== epoch) {
        settleCancelled(task);
        return;
      }
      counters.renders += 1;
      const record = recordFor(task, result);
      lastRender = record;
      if (task.kind === 'jump') lastJump = record;
      history.push(record);
      if (history.length > HISTORY_LIMIT) history.shift();
      settleResolve(task, {
        cancelled: false,
        prefetched: false,
        page: task.page,
        side: task.side,
        kind: task.kind,
        cached: task.cached,
        geometry: task.geometry,
        timings: { ...task.timings },
        result,
      });
    } catch (error) {
      if (task.cancelled || task.epoch !== epoch) {
        settleCancelled(task);
        return;
      }
      counters.renderErrors += 1;
      counters.errors += 1;
      settleReject(task, error);
    }
  };

  pumpRender = () => {
    // Drop dead entries (cancelled/settled/never queued) so a stale task
    // cannot keep the queue "pending" forever.
    for (let index = renderQueue.length - 1; index >= 0; index -= 1) {
      const task = renderQueue[index];
      if (task.cancelled || task.settled || task.stage !== 'queued-render') {
        renderQueue.splice(index, 1);
      }
    }
    if (renderQueue.length === 0) return;
    sortQueues();
    const sides = new Set(renderQueue.map((task) => task.side));
    for (const side of sides) {
      if (renderingSides.has(side)) continue;
      const index = renderQueue.findIndex(
        (task) =>
          task.side === side &&
          !task.cancelled &&
          !task.settled &&
          task.stage === 'queued-render',
      );
      if (index < 0) continue;
      const [task] = renderQueue.splice(index, 1);
      renderingSides.add(side);
      task.stage = 'running-render';
      runRender(task)
        .catch((error) => settleReject(task, error))
        .finally(() => {
          renderingSides.delete(side);
          pumpRender();
        });
    }
  };

  const runPrepare = async (task) => {
    try {
      if (task.cancelled || task.epoch !== epoch) {
        settleCancelled(task);
        return;
      }
      const key = scheduler.cacheKey(task.side, task.page);
      const cacheStart = now();
      const cachedBytes = await getCachedPageContent(provider, key);
      task.timings.cacheMs = Math.max(0, now() - cacheStart);
      counters.cacheMs += task.timings.cacheMs;
      if (task.cancelled || task.epoch !== epoch) {
        settleCancelled(task);
        return;
      }
      const cached = Boolean(cachedBytes);
      task.cached = cached;
      let bytes = cachedBytes;
      let geometry = null;
      if (!cached) {
        counters.cacheMisses += 1;
        const fetchStart = now();
        const fetched = await fetchPageContent(task.page, task.side);
        task.timings.fetchMs = Math.max(0, now() - fetchStart);
        counters.fetchMs += task.timings.fetchMs;
        const normalized = normalizeFetchedPage(fetched);
        bytes = normalized.bytes;
        geometry = normalized.geometry;
        if (task.cancelled || task.epoch !== epoch) {
          settleCancelled(task);
          return;
        }
        if (!bytes) throw new Error(`no PSPC page content for page ${task.page}`);
        counters.fetched += 1;
        const storeStart = now();
        await putCachedPageContent(provider, key, bytes);
        task.timings.storeMs = Math.max(0, now() - storeStart);
        counters.stored += 1;
      } else {
        counters.cacheHits += 1;
      }
      task.bytes = bytes;
      task.geometry = geometry;
      if (!task.render) {
        task.timings.totalMs = Math.max(0, now() - task.createdAt);
        counters.prefetched += 1;
        const record = recordFor(task);
        lastPrefetch = record;
        settleResolve(task, {
          cancelled: false,
          prefetched: true,
          page: task.page,
          side: task.side,
          kind: task.kind,
          cached,
          geometry,
          timings: { ...task.timings },
        });
        return;
      }
      task.stage = 'queued-render';
      renderQueue.push(task);
      sortQueues();
      pumpRender();
    } catch (error) {
      if (task.cancelled || task.epoch !== epoch) {
        settleCancelled(task);
        return;
      }
      counters.errors += 1;
      settleReject(task, error);
    }
  };

  pumpPrepare = () => {
    if (prepareQueue.length === 0) return;
    sortQueues();
    while (prepareQueue.length > 0) {
      const next = prepareQueue[0];
      if (next.priority > 0 && activePrepare >= limit) break;
      prepareQueue.shift();
      if (next.cancelled || next.settled || next.stage !== 'queued-prepare') continue;
      activePrepare += 1;
      next.stage = 'running-prepare';
      runPrepare(next)
        .catch((error) => settleReject(next, error))
        .finally(() => {
          activePrepare -= 1;
          pumpPrepare();
        });
      sortQueues();
    }
  };

  const schedule = (page, options = {}) => {
    const side = options.side || 'original';
    const priority = Number.isFinite(options.priority) ? Number(options.priority) : 5;
    const defaultKind = priority <= 0 ? 'jump' : priority >= 5 ? 'prefetch' : 'visible';
    const kind = options.kind || defaultKind;
    const render = options.render !== undefined ? Boolean(options.render) : kind !== 'prefetch';
    if (priority <= 0) {
      for (const other of [...tasks.values()]) {
        if (other.side === side && other.page !== page && other.priority > 0) {
          cancelTask(other);
        }
      }
    }
    const key = taskKey(side, page);
    const existing = tasks.get(key);
    if (existing && !existing.settled) {
      counters.deduped += 1;
      let changed = false;
      if (priority < existing.priority) {
        existing.priority = priority;
        changed = true;
      }
      if (render && !existing.render) {
        existing.render = true;
        changed = true;
      }
      if (kind !== 'prefetch' && existing.kind === 'prefetch') {
        existing.kind = kind;
        changed = true;
      }
      if (kind === 'jump' && existing.kind !== 'jump') {
        existing.kind = 'jump';
        changed = true;
      }
      if (options.generation !== undefined) existing.generation = options.generation;
      if (changed) {
        counters.upgraded += 1;
        sortQueues();
        pumpPrepare();
        pumpRender();
      }
      return existing.promise;
    }
    const createdAt = now();
    let resolve;
    let reject;
    const promise = new Promise((res, rej) => {
      resolve = res;
      reject = rej;
    });
    const task = {
      page,
      side,
      kind,
      priority,
      render,
      cancelled: false,
      settled: false,
      stage: 'queued-prepare',
      seq: seq++,
      epoch,
      createdAt,
      generation: options.generation,
      cached: false,
      geometry: null,
      bytes: null,
      timings: {
        cacheMs: 0,
        fetchMs: 0,
        storeMs: 0,
        restoreMs: 0,
        renderMs: 0,
        totalMs: 0,
      },
      promise,
      resolve,
      reject,
    };
    tasks.set(key, task);
    counters.scheduled += 1;
    prepareQueue.push(task);
    sortQueues();
    pumpPrepare();
    return promise;
  };

  const metrics = () => ({
    epoch,
    concurrency: limit,
    counters: { ...counters },
    activePrepare,
    pendingPrepare: prepareQueue.length,
    pendingRender: renderQueue.length,
    renderingSides: [...renderingSides],
    queuedRender: renderQueue.map((task) => ({
      page: task.page,
      side: task.side,
      stage: task.stage,
      cancelled: task.cancelled,
      settled: task.settled,
      priority: task.priority,
    })),
    tasks: tasks.size,
    lastJump: cloneRecord(lastJump),
    lastRender: cloneRecord(lastRender),
    lastPrefetch: cloneRecord(lastPrefetch),
    history: history.map(cloneRecord),
  });

  return {
    schedule,
    jump: (page, options = {}) => schedule(page, { ...options, priority: 0, kind: 'jump' }),
    prefetch: (page, options = {}) =>
      schedule(page, {
        ...options,
        priority: options.priority ?? 5,
        kind: 'prefetch',
      }),
    cancelPending(predicate = null) {
      let count = 0;
      for (const task of [...tasks.values()]) {
        if (task.settled || task.cancelled) continue;
        if (predicate && !predicate(task)) continue;
        cancelTask(task);
        count += 1;
      }
      return count;
    },
    invalidate(nextRevision) {
      epoch += 1;
      counters.invalidations += 1;
      for (const task of [...tasks.values()]) task.cancelled = true;
      prepareQueue.length = 0;
      renderQueue.length = 0;
      for (const task of [...tasks.values()]) {
        if (task.stage === 'queued-prepare' || task.stage === 'queued-render') {
          settleCancelled(task);
        }
      }
      if (typeof scheduler.invalidate === 'function') {
        scheduler.invalidate(nextRevision);
      }
      return epoch;
    },
    metrics,
    epoch: () => epoch,
    resetMetrics() {
      for (const key of Object.keys(counters)) counters[key] = 0;
      history.length = 0;
      lastJump = null;
      lastRender = null;
      lastPrefetch = null;
    },
  };
}
